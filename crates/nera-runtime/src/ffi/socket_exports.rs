use super::gen_tcp::{
    nera_rt_gen_tcp_accept, nera_rt_gen_tcp_close, nera_rt_gen_tcp_connect,
    nera_rt_gen_tcp_controlling_process, nera_rt_gen_tcp_listen, nera_rt_gen_tcp_recv,
    nera_rt_gen_tcp_recv_3, nera_rt_gen_tcp_send, nera_rt_inet_port, nera_rt_inet_setopts,
};
use super::inet_ops::{nera_rt_gen_tcp_shutdown, nera_rt_gen_tcp_unrecv};
use crate::atom_table::global_atom_table;
use crate::process::ProcessContext;

enum SocketExport {
    Unary(unsafe extern "C" fn(*mut ProcessContext, u64) -> u64),
    Binary(unsafe extern "C" fn(*mut ProcessContext, u64, u64) -> u64),
    Ternary(unsafe extern "C" fn(*mut ProcessContext, u64, u64, u64) -> u64),
}

// The runtime-only exports are not in the compiled function table. Dispatch
// and function_exported/3 must agree on their exact module, function and arity.
fn lookup(module: Option<&str>, function: Option<&str>, arity: usize) -> Option<SocketExport> {
    use SocketExport::{Binary, Ternary, Unary};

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
        _ => return None,
    })
}

pub(super) fn is_exported(module: u32, function: u32, arity: u32) -> bool {
    let atoms = global_atom_table();
    let module = atoms.resolve(module);
    if !matches!(module.as_deref(), Some("gen_tcp" | "inet")) {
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
            SocketExport::Unary(f) => f(ctx, args[0]),
            SocketExport::Binary(f) => f(ctx, args[0], args[1]),
            SocketExport::Ternary(f) => f(ctx, args[0], args[1], args[2]),
        }
    })
}
