//! Erlang port BIFs and argument validation.

use super::helpers::{iodata_to_bytes, raise_badarg, raise_error, with_ctx_heap};
use crate::atom_table::{global_atom_table, ATOM_FALSE, ATOM_TRUE};
use crate::io_value::IoValue;
use crate::process::ProcessContext;
use crate::term::{BoxedHeader, ErlTerm, BOXED_TUPLE};
use std::process::Command;
use std::sync::atomic::Ordering;

unsafe fn tuple(term: ErlTerm) -> Option<Vec<ErlTerm>> {
    let ptr = term.as_boxed_ptr()?;
    let header = BoxedHeader(*ptr);
    if header.subtype() != BOXED_TUPLE {
        return None;
    }
    Some(
        (0..header.arity() as usize)
            .map(|i| ErlTerm(*ptr.add(i + 1)))
            .collect(),
    )
}

unsafe fn list(term: ErlTerm) -> Option<Vec<ErlTerm>> {
    let mut tail = term;
    let mut result = Vec::new();
    while let Some(cell) = tail.as_cons_ptr() {
        result.push((*cell).head);
        tail = (*cell).tail;
    }
    tail.is_nil().then_some(result)
}

fn atom_name(term: ErlTerm) -> Option<String> {
    term.as_atom_id()
        .and_then(|id| global_atom_table().resolve(id))
}

/// A command, argument, folder or environment text: UTF-8 in a binary, or a
/// flat list of code points.
unsafe fn text(term: ErlTerm) -> Option<String> {
    if term.is_binary() {
        let bytes = term.binary_bytes_any()?;
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    } else if term.is_cons() || term.is_nil() {
        crate::bif::term_to_string(term).ok()
    } else {
        None
    }
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_open_port(
    ctx: *mut ProcessContext,
    name: u64,
    options: u64,
) -> u64 {
    let Some(name) = tuple(ErlTerm(name)) else {
        return raise_badarg(ctx);
    };
    if name.len() != 2 {
        return raise_badarg(ctx);
    }
    let Some(kind) = atom_name(name[0]) else {
        return raise_badarg(ctx);
    };
    let Some(program) = text(name[1]) else {
        return raise_badarg(ctx);
    };
    let Some(options) = list(ErlTerm(options)) else {
        return raise_badarg(ctx);
    };
    let mut binary = false;
    let mut exit_status = false;
    let mut merge_stderr = false;
    let mut args = Vec::new();
    let mut cwd = None;
    let mut environment = Vec::new();
    for option in options {
        if let Some(name) = atom_name(option) {
            match name.as_str() {
                "binary" => binary = true,
                "exit_status" => exit_status = true,
                "stderr_to_stdout" => merge_stderr = true,
                "use_stdio" | "stream" => {}
                _ => return raise_badarg(ctx),
            }
        } else {
            let Some(pair) = tuple(option) else {
                return raise_badarg(ctx);
            };
            if pair.len() != 2 {
                return raise_badarg(ctx);
            }
            match atom_name(pair[0]).as_deref() {
                Some("args") if kind == "spawn_executable" => {
                    let Some(items) = list(pair[1]) else {
                        return raise_badarg(ctx);
                    };
                    for item in items {
                        let Some(arg) = text(item) else {
                            return raise_badarg(ctx);
                        };
                        args.push(arg);
                    }
                }
                Some("cd") => {
                    let Some(path) = text(pair[1]) else {
                        return raise_badarg(ctx);
                    };
                    cwd = Some(path);
                }
                Some("env") => {
                    let Some(items) = list(pair[1]) else {
                        return raise_badarg(ctx);
                    };
                    for item in items {
                        let Some(entry) = tuple(item) else {
                            return raise_badarg(ctx);
                        };
                        if entry.len() != 2 {
                            return raise_badarg(ctx);
                        }
                        let Some(key) = text(entry[0]) else {
                            return raise_badarg(ctx);
                        };
                        if key.is_empty() || key.contains(['=', '\0']) {
                            return raise_badarg(ctx);
                        }
                        let value = if atom_name(entry[1]).as_deref() == Some("false") {
                            None
                        } else {
                            let Some(value) = text(entry[1]) else {
                                return raise_badarg(ctx);
                            };
                            if value.contains('\0') {
                                return raise_badarg(ctx);
                            }
                            (!value.is_empty()).then_some(value)
                        };
                        environment.push((key, value));
                    }
                }
                _ => return raise_badarg(ctx),
            }
        }
    }
    let mut command = match kind.as_str() {
        "spawn" => {
            #[cfg(unix)]
            let mut shell = Command::new("/bin/sh");
            #[cfg(windows)]
            let mut shell = Command::new("cmd.exe");
            #[cfg(unix)]
            shell.arg("-c").arg(format!("exec {program}"));
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                shell.arg("/C").raw_arg(&program);
            }
            shell
        }
        "spawn_executable" => {
            let path = std::path::Path::new(&program);
            let path = if path.components().count() == 1 && path.is_relative() {
                std::path::Path::new(".").join(path)
            } else {
                path.to_owned()
            };
            let mut executable = Command::new(path);
            executable.args(&args);
            executable
        }
        _ => return raise_badarg(ctx),
    };
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    for (key, value) in environment {
        match value {
            Some(value) => {
                command.env(key, value);
            }
            None => {
                command.env_remove(key);
            }
        }
    }
    match crate::port::spawn(
        &mut command,
        program,
        (*ctx).pid,
        binary,
        exit_status,
        merge_stderr,
    ) {
        Ok(port) => ErlTerm::port(port.id).0,
        Err(error) => raise_error(
            ctx,
            ErlTerm::atom(global_atom_table().intern(crate::io_value::posix_name(&error))).0,
        ),
    }
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_port_command(
    ctx: *mut ProcessContext,
    port: u64,
    data: u64,
) -> u64 {
    let Some(port) = ErlTerm(port).as_port_id().and_then(crate::port::get) else {
        return raise_badarg(ctx);
    };
    let Some(data) = iodata_to_bytes(ErlTerm(data)) else {
        return raise_badarg(ctx);
    };
    if port.command(data) {
        ErlTerm::atom(ATOM_TRUE).0
    } else {
        raise_badarg(ctx)
    }
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_port_close(ctx: *mut ProcessContext, port: u64) -> u64 {
    let Some(port) = ErlTerm(port).as_port_id().and_then(crate::port::get) else {
        return raise_badarg(ctx);
    };
    match port.close() {
        Ok(true) => ErlTerm::atom(ATOM_TRUE).0,
        Ok(false) => raise_badarg(ctx),
        Err(error) => raise_error(
            ctx,
            ErlTerm::atom(global_atom_table().intern(crate::io_value::posix_name(&error))).0,
        ),
    }
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_ports(ctx: *mut ProcessContext) -> u64 {
    let terms: Vec<_> = crate::port::all().into_iter().map(ErlTerm::port).collect();
    with_ctx_heap(ctx, |heap| heap.alloc_list_from_slice(&terms)).0
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_port_to_list(ctx: *mut ProcessContext, port: u64) -> u64 {
    let Some(id) = ErlTerm(port).as_port_id() else {
        return raise_badarg(ctx);
    };
    with_ctx_heap(ctx, |heap| {
        IoValue::Text(format!("#Port<0.{}>", id)).into_term(heap)
    })
    .0
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_port_info(ctx: *mut ProcessContext, port: u64, item: u64) -> u64 {
    let Some(id) = ErlTerm(port).as_port_id() else {
        return raise_badarg(ctx);
    };
    let Some(item) = atom_name(ErlTerm(item)) else {
        return raise_badarg(ctx);
    };
    let Some(port) = crate::port::get(id) else {
        return ErlTerm::atom(global_atom_table().intern("undefined")).0;
    };
    if item == "registered_name" {
        return ErlTerm::nil().0;
    }
    let valid = matches!(
        item.as_str(),
        "name"
            | "connected"
            | "id"
            | "os_pid"
            | "links"
            | "monitors"
            | "input"
            | "output"
            | "memory"
            | "queue_size"
    );
    if !valid {
        return raise_badarg(ctx);
    }
    with_ctx_heap(ctx, |heap| {
        let value = match item.as_str() {
            "name" => IoValue::Text(port.name.clone()).into_term(heap),
            "connected" => ErlTerm::pid(port.owner),
            "id" => ErlTerm::small_int((id << 3) as i64),
            "os_pid" => ErlTerm::small_int(port.child.id() as i64),
            "links" => heap.alloc_list_from_slice(&[ErlTerm::pid(port.owner)]),
            "monitors" => ErlTerm::nil(),
            "input" => ErlTerm::small_int(port.input_bytes.load(Ordering::Relaxed) as i64),
            "output" => ErlTerm::small_int(port.output_bytes.load(Ordering::Relaxed) as i64),
            "queue_size" => ErlTerm::small_int(port.queued_bytes.load(Ordering::Relaxed) as i64),
            "memory" => {
                ErlTerm::small_int((std::mem::size_of_val(&*port) + port.name.capacity()) as i64)
            }
            _ => ErlTerm::atom(ATOM_FALSE),
        };
        heap.alloc_tuple(&[ErlTerm::atom(global_atom_table().intern(&item)), value])
    })
    .0
}
