use super::file_io::{
    nera_rt_file_get_cwd, nera_rt_file_list_dir, nera_rt_file_read_file, nera_rt_file_write_file,
};
use super::gen_tcp::{
    nera_rt_gen_tcp_accept, nera_rt_gen_tcp_close, nera_rt_gen_tcp_connect,
    nera_rt_gen_tcp_controlling_process, nera_rt_gen_tcp_listen, nera_rt_gen_tcp_recv,
    nera_rt_gen_tcp_recv_3, nera_rt_gen_tcp_send, nera_rt_inet_port, nera_rt_inet_setopts,
};
use super::inet_ops::{nera_rt_gen_tcp_shutdown, nera_rt_gen_tcp_unrecv};
use crate::atom_table::global_atom_table;
use crate::process::ProcessContext;

enum NativeExport {
    Nullary(unsafe extern "C" fn(*mut ProcessContext) -> u64),
    Unary(unsafe extern "C" fn(*mut ProcessContext, u64) -> u64),
    Binary(unsafe extern "C" fn(*mut ProcessContext, u64, u64) -> u64),
    Ternary(unsafe extern "C" fn(*mut ProcessContext, u64, u64, u64) -> u64),
}

// These exports have no Erlang definition, so they are not in the compiled
// function table. Dispatch and function_exported/3 must agree on their exact
// module, function and arity.
fn lookup(module: Option<&str>, function: Option<&str>, arity: usize) -> Option<NativeExport> {
    use NativeExport::{Binary, Nullary, Ternary, Unary};

    Some(match (module, function, arity) {
        (Some("gen_tcp"), Some("listen"), 2) => Binary(nera_rt_gen_tcp_listen),
        (Some("gen_tcp"), Some("connect"), 3) => Ternary(nera_rt_gen_tcp_connect),
        (Some("gen_tcp"), Some("accept"), 1) => Unary(nera_rt_gen_tcp_accept),
        (Some("gen_tcp"), Some("send"), 2) => Binary(nera_rt_gen_tcp_send),
        (Some("gen_tcp"), Some("recv"), 2) => Binary(nera_rt_gen_tcp_recv),
        (Some("gen_tcp"), Some("recv"), 3) => Ternary(nera_rt_gen_tcp_recv_3),
        (Some("gen_tcp"), Some("controlling_process"), 2) => {
            Binary(nera_rt_gen_tcp_controlling_process)
        }
        (Some("gen_tcp"), Some("unrecv"), 2) => Binary(nera_rt_gen_tcp_unrecv),
        (Some("gen_tcp"), Some("shutdown"), 2) => Binary(nera_rt_gen_tcp_shutdown),
        (Some("gen_tcp"), Some("close"), 1) => Unary(nera_rt_gen_tcp_close),
        (Some("inet"), Some("port"), 1) => Unary(nera_rt_inet_port),
        (Some("inet"), Some("setopts"), 2) => Binary(nera_rt_inet_setopts),
        (Some("file"), Some("read_file"), 1) => Unary(nera_rt_file_read_file),
        (Some("file"), Some("write_file"), 2) => Binary(nera_rt_file_write_file),
        (Some("file"), Some("list_dir"), 1) => Unary(nera_rt_file_list_dir),
        (Some("file"), Some("get_cwd"), 0) => Nullary(nera_rt_file_get_cwd),
        _ => return None,
    })
}

pub(super) fn is_exported(module: u32, function: u32, arity: u32) -> bool {
    let atoms = global_atom_table();
    let module = atoms.resolve(module);
    if !matches!(module.as_deref(), Some("gen_tcp" | "inet" | "file")) {
        return false;
    }
    let function = atoms.resolve(function);
    lookup(module.as_deref(), function.as_deref(), arity as usize).is_some()
}

/// # Safety
/// The context and arguments must obey the compiled call ABI.
pub(super) unsafe fn call(
    ctx: *mut ProcessContext,
    module: Option<&str>,
    function: Option<&str>,
    args: &[u64],
) -> Option<u64> {
    let entry = lookup(module, function, args.len())?;
    Some(unsafe {
        match entry {
            NativeExport::Nullary(f) => f(ctx),
            NativeExport::Unary(f) => f(ctx, args[0]),
            NativeExport::Binary(f) => f(ctx, args[0], args[1]),
            NativeExport::Ternary(f) => f(ctx, args[0], args[1], args[2]),
        }
    })
}
