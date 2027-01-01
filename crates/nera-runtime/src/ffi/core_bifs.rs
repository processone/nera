//! Primitives behind the `erlang`, `code`, `os`, `io` and `init` modules that
//! Erlang code in `erlang/stdlib/` cannot express: the function table, the
//! process table, the operating system and standard input and error.
//!
//! Each is reached as `nera_internal:Name/Arity`; the public OTP functions are
//! Erlang wrappers, so apply/3 and `fun M:F/A` reach them without extra
//! dispatch entries.

#![allow(unused_unsafe)]

use super::helpers::*;
use crate::atom_table::{global_atom_table, ATOM_FALSE, ATOM_TRUE};
use crate::entry::global_function_table;
use crate::process::{IoResult, ProcessContext, ProcessId};
use crate::term::ErlTerm;

fn boolean(value: bool) -> u64 {
    ErlTerm::atom(if value { ATOM_TRUE } else { ATOM_FALSE }).0
}

unsafe fn atom_name(term: u64) -> Option<String> {
    ErlTerm(term)
        .as_atom_id()
        .and_then(|id| global_atom_table().resolve(id))
}

/// Characters of a Unicode charlist or UTF-8 binary, `None` for anything else.
unsafe fn text_arg(term: u64) -> Option<String> {
    let term = ErlTerm(term);
    if term.is_binary() {
        let (ptr, len) = binary_data(term)?;
        return std::str::from_utf8(std::slice::from_raw_parts(ptr, len))
            .ok()
            .map(str::to_owned);
    }
    crate::bif::term_to_string(term).ok()
}

unsafe fn binary_term(ctx: *mut ProcessContext, bytes: &[u8]) -> u64 {
    with_ctx_heap(ctx, |heap| heap.alloc_binary_auto(bytes).0)
}

// ---------------------------------------------------------------------------
// Function table
// ---------------------------------------------------------------------------

/// `erlang:function_exported/3`: a compiled export or a native-only export.
/// Lookups do not intern atoms.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_function_exported(
    ctx: *mut ProcessContext,
    module: u64,
    function: u64,
    arity: u64,
) -> u64 {
    let (Some(m), Some(f), Some(a)) = (
        ErlTerm(module).as_atom_id(),
        ErlTerm(function).as_atom_id(),
        ErlTerm(arity).as_small_int(),
    ) else {
        return raise_badarg(ctx);
    };
    let Ok(a) = u32::try_from(a) else {
        return boolean(false);
    };
    boolean(
        global_function_table().lookup_exported(m, f, a).is_some()
            || super::native_exports::is_exported(m, f, a),
    )
}

/// `erlang:module_loaded/1`: the module has at least one exported function in the program.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_module_loaded(ctx: *mut ProcessContext, module: u64) -> u64 {
    let Some(m) = ErlTerm(module).as_atom_id() else {
        return raise_badarg(ctx);
    };
    boolean(
        global_function_table()
            .table
            .read()
            .iter()
            .any(|(&(module, _, _), entry)| module == m && entry.exported),
    )
}

/// Every module with an exported function, as a list of atoms.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_loaded_modules(ctx: *mut ProcessContext) -> u64 {
    let mut modules: Vec<u32> = global_function_table()
        .table
        .read()
        .iter()
        .filter(|(_, entry)| entry.exported)
        .map(|(&(module, _, _), _)| module)
        .collect();
    modules.sort_unstable();
    modules.dedup();
    let terms: Vec<_> = modules.into_iter().map(ErlTerm::atom).collect();
    with_ctx_heap(ctx, |heap| heap.alloc_list_from_slice(&terms).0)
}

// ---------------------------------------------------------------------------
// Processes and identifiers
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn nera_rt_restart_entry(ctx: *mut ProcessContext) -> u64 {
    let Some(&entry) = crate::entry::INITIAL_ENTRY.get() else {
        return raise_badarg(ctx);
    };
    with_sched_from_ctx(ctx, |scheduler| {
        let Some(scheduler) = scheduler else {
            return raise_badarg(ctx);
        };
        let Some(pid) = scheduler.try_next_pid() else {
            return raise_error(ctx, ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).0);
        };
        let process = crate::process::Process::with_entry(pid, entry, Vec::new());
        let process = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
        crate::scheduler::reset_initial_process(pid);
        scheduler
            .process_table
            .insert(pid, std::sync::Arc::clone(&process));
        scheduler
            .alive_count
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        scheduler
            .runnable_count
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        scheduler.dispatch_to_worker(process);
        ErlTerm::atom(crate::atom_table::ATOM_OK).0
    })
}

/// `erlang:processes/0`: the live processes.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_processes(ctx: *mut ProcessContext) -> u64 {
    let mut ids: Vec<ProcessId> = with_sched_from_ctx(ctx, |scheduler| match scheduler {
        Some(sched) => sched
            .process_table
            .iter()
            .filter(|entry| entry.value().published_status() != crate::process::ASTATUS_EXITED)
            .map(|entry| *entry.key())
            .collect(),
        None => Vec::new(),
    });
    ids.sort_unstable();
    let terms: Vec<_> = ids.into_iter().map(ErlTerm::pid).collect();
    with_ctx_heap(ctx, |heap| heap.alloc_list_from_slice(&terms).0)
}

/// `erlang:pid_to_list/1` and `erlang:ref_to_list/1`: the printed form as a charlist.
unsafe fn identifier_to_list(
    ctx: *mut ProcessContext,
    term: u64,
    accept: fn(ErlTerm) -> bool,
) -> u64 {
    let term = ErlTerm(term);
    if !accept(term) {
        return raise_badarg(ctx);
    }
    let text = crate::bif::format_term(term);
    let chars: Vec<_> = text
        .bytes()
        .map(|b| ErlTerm::small_int(i64::from(b)))
        .collect();
    with_ctx_heap(ctx, |heap| heap.alloc_list_from_slice(&chars).0)
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_pid_to_list(ctx: *mut ProcessContext, pid: u64) -> u64 {
    identifier_to_list(ctx, pid, |t| t.is_pid())
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_ref_to_list(ctx: *mut ProcessContext, reference: u64) -> u64 {
    identifier_to_list(ctx, reference, |t| unsafe { t.is_reference() })
}

/// `erlang:list_to_pid/1` for the `<0.N.0>` form this runtime prints.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_list_to_pid(ctx: *mut ProcessContext, list: u64) -> u64 {
    let Ok(text) = crate::bif::term_to_string(ErlTerm(list)) else {
        return raise_badarg(ctx);
    };
    let parsed = text
        .strip_prefix("<0.")
        .and_then(|rest| rest.strip_suffix(".0>"))
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|digits| digits.parse::<u64>().ok())
        .and_then(ProcessId::try_new);
    match parsed {
        Some(id) => ErlTerm::pid(id).0,
        None => raise_badarg(ctx),
    }
}

/// Runtime counters behind `erlang:system_info/1`; badarg for an unknown key.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_runtime_info(ctx: *mut ProcessContext, key: u64) -> u64 {
    match atom_name(key).as_deref() {
        Some("schedulers") => integer_term(ctx, crate::entry::runtime_scheduler_threads() as i64),
        Some("process_count") => {
            let live = with_sched_from_ctx(ctx, |scheduler| {
                scheduler.map_or(0, |sched| {
                    sched
                        .process_table
                        .iter()
                        .filter(|entry| {
                            entry.value().published_status() != crate::process::ASTATUS_EXITED
                        })
                        .count()
                })
            });
            integer_term(ctx, live as i64)
        }
        Some("atom_count") => integer_term(ctx, global_atom_table().count() as i64),
        _ => raise_badarg(ctx),
    }
}

// ---------------------------------------------------------------------------
// Operating system
// ---------------------------------------------------------------------------

/// `os:type/0`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_os_type(ctx: *mut ProcessContext) -> u64 {
    let atoms = global_atom_table();
    let (family, name) = match std::env::consts::OS {
        "windows" => ("win32", "nt"),
        "macos" => ("unix", "darwin"),
        other => ("unix", other),
    };
    let (family, name) = (
        ErlTerm::atom(atoms.intern(family)),
        ErlTerm::atom(atoms.intern(name)),
    );
    with_ctx_heap(ctx, |heap| heap.alloc_tuple(&[family, name]).0)
}

/// `os:version/0` as `{Major, Minor, Release}`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_os_version(ctx: *mut ProcessContext) -> u64 {
    let (major, minor, release) = os_version_numbers();
    let parts = [major, minor, release].map(ErlTerm::small_int);
    with_ctx_heap(ctx, |heap| heap.alloc_tuple(&parts).0)
}

/// The leading numbers of the kernel release, as `uname -r` prints them.
#[cfg(unix)]
fn os_version_numbers() -> (i64, i64, i64) {
    // SAFETY: utsname is plain data that uname fills.
    let mut info: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut info) } != 0 {
        return (0, 0, 0);
    }
    // SAFETY: uname NUL-terminates every field it fills.
    let release = unsafe { std::ffi::CStr::from_ptr(info.release.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let mut numbers = release
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap_or(0));
    (
        numbers.next().unwrap_or(0),
        numbers.next().unwrap_or(0),
        numbers.next().unwrap_or(0),
    )
}

/// RtlGetVersion reports the real version, where GetVersionEx reports the
/// manifest's compatibility version.
#[cfg(windows)]
fn os_version_numbers() -> (i64, i64, i64) {
    #[repr(C)]
    struct OsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
    }
    // SAFETY: the structure is plain data and `size` is set as the call requires.
    let mut info: OsVersionInfo = unsafe { std::mem::zeroed() };
    info.size = std::mem::size_of::<OsVersionInfo>() as u32;
    if unsafe { RtlGetVersion(&mut info) } != 0 {
        return (0, 0, 0);
    }
    (
        i64::from(info.major),
        i64::from(info.minor),
        i64::from(info.build),
    )
}

/// `os:getpid/0` as a charlist.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_os_getpid(ctx: *mut ProcessContext) -> u64 {
    let chars: Vec<_> = std::process::id()
        .to_string()
        .bytes()
        .map(|b| ErlTerm::small_int(i64::from(b)))
        .collect();
    with_ctx_heap(ctx, |heap| heap.alloc_list_from_slice(&chars).0)
}

/// `os:putenv/2`. A name with an `=` or NUL, as on BEAM, is badarg.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_os_putenv(ctx: *mut ProcessContext, name: u64, value: u64) -> u64 {
    let (Some(name), Some(value)) = (text_arg(name), text_arg(value)) else {
        return raise_badarg(ctx);
    };
    if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
        return raise_badarg(ctx);
    }
    // SAFETY: Rust makes set_var unsafe because libc's environment is not
    // thread safe; the runtime reads it only through std::env, which shares
    // the same lock.
    std::env::set_var(name, value);
    boolean(true)
}

/// `os:unsetenv/1`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_os_unsetenv(ctx: *mut ProcessContext, name: u64) -> u64 {
    let Some(name) = text_arg(name) else {
        return raise_badarg(ctx);
    };
    if name.is_empty() || name.contains(['=', '\0']) {
        return raise_badarg(ctx);
    }
    // SAFETY: as for putenv.
    std::env::remove_var(name);
    boolean(true)
}

/// `os:getenv/0`: every `Name=Value` pair as a list of charlists.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_os_getenv_all(ctx: *mut ProcessContext) -> u64 {
    let entries: Vec<String> = std::env::vars_os()
        .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy()))
        .collect();
    with_ctx_heap(ctx, |heap| {
        let lists: Vec<_> = entries
            .iter()
            .map(|entry| {
                let chars: Vec<_> = entry
                    .chars()
                    .map(|c| ErlTerm::small_int(i64::from(u32::from(c))))
                    .collect();
                heap.alloc_list_from_slice(&chars)
            })
            .collect();
        heap.alloc_list_from_slice(&lists).0
    })
}

/// `os:find_executable/1`: the first executable file named `Name` on `PATH`, as a binary, or `false`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_os_find_executable(ctx: *mut ProcessContext, name: u64) -> u64 {
    let Some(name) = text_arg(name) else {
        return raise_badarg(ctx);
    };
    match find_executable(&name) {
        Some(path) => binary_term(ctx, super::file_io::otp_path_text(&path).as_bytes()),
        None => boolean(false),
    }
}

fn find_executable(name: &str) -> Option<std::path::PathBuf> {
    let is_executable = |path: &std::path::Path| {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            meta.is_file()
        }
    };
    #[cfg(windows)]
    let suffixes: &[&str] = &["", ".exe", ".com", ".bat", ".cmd"];
    #[cfg(not(windows))]
    let suffixes: &[&str] = &[""];
    let candidates = |dir: &std::path::Path| {
        suffixes
            .iter()
            .map(|s| dir.join(format!("{name}{s}")))
            .collect::<Vec<_>>()
    };
    if name.contains(std::path::MAIN_SEPARATOR) {
        return candidates(std::path::Path::new(""))
            .into_iter()
            .find(|p| is_executable(p));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|dir| candidates(&dir))
        .find(|p| is_executable(p))
}

/// `nera_internal:os_cmd(Command)`: runs the command through the shell with
/// standard input closed and standard error merged into standard output, like
/// `os:cmd/1`. Returns `{ok, Output}` once the I/O pool has run it, so a slow
/// command never holds a scheduler thread.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_os_cmd(ctx: *mut ProcessContext, command: u64) -> u64 {
    let Some(command) = text_arg(command) else {
        return raise_badarg(ctx);
    };
    submit_io_and_wait(
        ctx,
        Box::new(move || {
            #[cfg(unix)]
            let mut child = {
                let mut c = std::process::Command::new("sh");
                c.arg("-c").arg(format!("({command}\n) 2>&1"));
                c
            };
            #[cfg(windows)]
            let mut child = {
                use std::os::windows::process::CommandExt;
                let mut c = std::process::Command::new("cmd");
                c.raw_arg(format!("/c ({command}) 2>&1"));
                c
            };
            child
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            match child.output() {
                Ok(output) => IoResult::OkBytes(output.stdout),
                Err(error) => IoResult::Err(error),
            }
        }),
    )
}

// ---------------------------------------------------------------------------
// Standard streams and arguments
// ---------------------------------------------------------------------------

/// `nera_internal:read_stdin_line()`: `{ok, Line}` with the newline, or `{ok, <<>>}` at end of input.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_read_stdin_line(ctx: *mut ProcessContext) -> u64 {
    submit_io_and_wait(
        ctx,
        Box::new(|| {
            use std::io::BufRead;
            let mut line = Vec::new();
            match std::io::stdin().lock().read_until(b'\n', &mut line) {
                Ok(_) => IoResult::OkBytes(line),
                Err(error) => IoResult::Err(error),
            }
        }),
    )
}

/// The program's command-line arguments after the program name, as binaries.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_program_args(ctx: *mut ProcessContext) -> u64 {
    let args: Vec<Vec<u8>> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned().into_bytes())
        .collect();
    with_ctx_heap(ctx, |heap| {
        let terms: Vec<_> = args.iter().map(|a| heap.alloc_binary_auto(a)).collect();
        heap.alloc_list_from_slice(&terms).0
    })
}

/// The path of the running executable as a binary, or `false` if the OS cannot tell.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_program_path(ctx: *mut ProcessContext) -> u64 {
    match std::env::current_exe() {
        Ok(path) => binary_term(ctx, path.to_string_lossy().as_bytes()),
        Err(_) => boolean(false),
    }
}

/// Bytes the allocator has handed out, for `erlang:memory/0`; 0 where the
/// allocator keeps no statistics.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_allocated_bytes(ctx: *mut ProcessContext) -> u64 {
    #[cfg(not(target_env = "msvc"))]
    let bytes = {
        let _ = tikv_jemalloc_ctl::epoch::advance();
        tikv_jemalloc_ctl::stats::allocated::read().unwrap_or(0)
    };
    #[cfg(target_env = "msvc")]
    let bytes = 0usize;
    integer_term(ctx, bytes as i64)
}

/// `ets:all/0`: the handle of every table.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_all(ctx: *mut ProcessContext) -> u64 {
    let handles = crate::ets::ets_all_handles();
    with_ctx_heap(ctx, |heap| heap.alloc_list_from_slice(&handles).0)
}

// ---------------------------------------------------------------------------
// Regular expressions (the re module)
// ---------------------------------------------------------------------------

mod regex_engine {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};

    pub const CASELESS: u32 = 1;
    pub const MULTILINE: u32 = 2;
    pub const DOTALL: u32 = 4;
    pub const EXTENDED: u32 = 8;
    pub const UNGREEDY: u32 = 16;
    pub const UNICODE: u32 = 32;
    pub const ANCHORED: u32 = 64;

    /// Subject or pattern bytes as text, with the byte position of each text
    /// byte in the original. Without the unicode option the bytes are
    /// Latin-1, as in PCRE's default mode; each byte above 127 is one character.
    pub struct Text {
        pub text: String,
        pub positions: Option<Vec<usize>>,
    }

    impl Text {
        pub fn new(bytes: &[u8], unicode: bool) -> Option<Text> {
            if unicode {
                return std::str::from_utf8(bytes).ok().map(|s| Text {
                    text: s.to_owned(),
                    positions: None,
                });
            }
            if bytes.is_ascii() {
                return Some(Text {
                    text: String::from_utf8_lossy(bytes).into_owned(),
                    positions: None,
                });
            }
            let mut text = String::with_capacity(bytes.len() * 2);
            let mut positions = Vec::with_capacity(bytes.len() * 2 + 1);
            for (index, &byte) in bytes.iter().enumerate() {
                let c = char::from(byte);
                for _ in 0..c.len_utf8() {
                    positions.push(index);
                }
                text.push(c);
            }
            positions.push(bytes.len());
            Some(Text {
                text,
                positions: Some(positions),
            })
        }

        /// Position in the original bytes of a byte position in `text`.
        pub fn original(&self, at: usize) -> usize {
            self.positions.as_ref().map_or(at, |p| p[at])
        }

        /// Position in `text` of a byte position in the original bytes.
        pub fn internal(&self, at: usize) -> usize {
            match &self.positions {
                None => at,
                Some(p) => p.iter().position(|&o| o >= at).unwrap_or(p.len() - 1),
            }
        }
    }

    type Key = (Vec<u8>, u32);
    static CACHE: OnceLock<Mutex<HashMap<Key, Arc<fancy_regex::Regex>>>> = OnceLock::new();

    pub fn compile(pattern: &[u8], flags: u32) -> Result<Arc<fancy_regex::Regex>, String> {
        let cache = CACHE.get_or_init(Default::default);
        let key = (pattern.to_vec(), flags);
        if let Some(found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Ok(found.clone());
        }
        let source = Text::new(pattern, flags & UNICODE != 0)
            .ok_or("this version of PCRE is not compiled with PCRE_UTF8 support")?;
        let mut inline = String::new();
        for (bit, letter) in [
            (CASELESS, 'i'),
            (MULTILINE, 'm'),
            (DOTALL, 's'),
            (EXTENDED, 'x'),
            (UNGREEDY, 'U'),
        ] {
            if flags & bit != 0 {
                inline.push(letter);
            }
        }
        let full = if inline.is_empty() {
            source.text
        } else {
            format!("(?{inline}){}", source.text)
        };
        let regex = fancy_regex::RegexBuilder::new(&full)
            .build()
            .map_err(|e| e.to_string())?;
        let regex = Arc::new(regex);
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(key, regex.clone());
        Ok(regex)
    }
}

unsafe fn binary_bytes<'a>(term: u64) -> Option<&'a [u8]> {
    let (ptr, len) = binary_data(ErlTerm(term))?;
    Some(std::slice::from_raw_parts(ptr, len))
}

/// `nera_internal:re_info(Pattern, Flags)`: `{NumberOfGroups, [{Name, Index}]}`,
/// or the error message as a binary when the pattern does not compile.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_re_info(
    ctx: *mut ProcessContext,
    pattern: u64,
    flags: u64,
) -> u64 {
    let (Some(pattern), Some(flags)) = (binary_bytes(pattern), ErlTerm(flags).as_small_int())
    else {
        return raise_badarg(ctx);
    };
    match regex_engine::compile(pattern, flags as u32) {
        Err(message) => binary_term(ctx, message.as_bytes()),
        Ok(regex) => with_ctx_heap(ctx, |heap| {
            let names: Vec<_> = regex
                .capture_names()
                .enumerate()
                .filter_map(|(index, name)| name.map(|n| (index, n.to_owned())))
                .collect();
            let pairs: Vec<_> = names
                .iter()
                .map(|(index, name)| {
                    let bin = heap.alloc_binary_auto(name.as_bytes());
                    heap.alloc_tuple(&[bin, ErlTerm::small_int(*index as i64)])
                })
                .collect();
            let list = heap.alloc_list_from_slice(&pairs);
            heap.alloc_tuple(&[ErlTerm::small_int(regex.captures_len() as i64 - 1), list])
                .0
        }),
    }
}

/// `nera_internal:re_exec(Pattern, Flags, Subject, Offset)`: `false` when
/// nothing matches at or after the byte `Offset`, else the list of `{Start,
/// Length}` byte ranges of the whole match and each group, `{-1, 0}` for a
/// group that took no part.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_re_exec(
    ctx: *mut ProcessContext,
    pattern: u64,
    flags: u64,
    subject: u64,
    offset: u64,
) -> u64 {
    let (Some(pattern), Some(flags), Some(subject), Some(offset)) = (
        binary_bytes(pattern),
        ErlTerm(flags).as_small_int(),
        binary_bytes(subject),
        ErlTerm(offset).as_small_int(),
    ) else {
        return raise_badarg(ctx);
    };
    let flags = flags as u32;
    let Ok(regex) = regex_engine::compile(pattern, flags) else {
        return raise_badarg(ctx);
    };
    let Some(text) = regex_engine::Text::new(subject, flags & regex_engine::UNICODE != 0) else {
        return raise_badarg(ctx);
    };
    let Ok(offset) = usize::try_from(offset) else {
        return raise_badarg(ctx);
    };
    if offset > subject.len() {
        return raise_badarg(ctx);
    }
    let start = text.internal(offset);
    if !text.text.is_char_boundary(start) {
        return raise_badarg(ctx);
    }
    let captures = match regex.captures_from_pos(&text.text, start) {
        Ok(Some(captures)) => captures,
        Ok(None) => return boolean(false),
        Err(_) => return boolean(false),
    };
    let whole = captures.get(0).expect("group 0 always matches");
    if flags & regex_engine::ANCHORED != 0 && whole.start() != start {
        return boolean(false);
    }
    with_ctx_heap(ctx, |heap| {
        let ranges: Vec<_> = (0..captures.len())
            .map(|index| {
                let (from, len) = match captures.get(index) {
                    Some(m) => {
                        let (from, to) = (text.original(m.start()), text.original(m.end()));
                        (from as i64, (to - from) as i64)
                    }
                    None => (-1, 0),
                };
                heap.alloc_tuple(&[ErlTerm::small_int(from), ErlTerm::small_int(len)])
            })
            .collect();
        heap.alloc_list_from_slice(&ranges).0
    })
}
