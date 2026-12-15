//! A computed tail call must still report its rejected operands and call line
//! when no more atoms can be created. This executable owns its atom table.

#[cfg(target_env = "msvc")]
#[path = "support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_runtime::atom_table::{global_atom_table, ATOM_BADARG, ATOM_LIMIT};
use nera_runtime::bif::format_term;
use nera_runtime::entry::nera_runtime_init;
use nera_runtime::process::{
    CompactFrame, Process, ProcessContext, ProcessId, STATUS_EXCEPTION, STATUS_TAIL_CALL,
};
use nera_runtime::term::ErlTerm;

unsafe extern "C" {
    fn nera_rt_set_func_info_table(
        mod_ids: *const u32,
        fun_ids: *const u32,
        arities: *const u32,
        count: u32,
    );
    // The FFI borrows the runtime context through a pointer; its fields stay private to Rust.
    fn nera_rt_get_exception_stacktrace(ctx: *mut std::ffi::c_void) -> u64;
}

const CALL_LINE: u32 = 12;

unsafe extern "C" fn from_remote(ctx: *mut ProcessContext, args: *const u64, _arity: u32) {
    // Leave the compact slot in the state produced by a compiled tail M:F call.
    // SAFETY: run_slice installs the compact stack and supplies the three live operands.
    unsafe {
        (*ctx).stack_cursor.write(CompactFrame {
            func_index: 0,
            line: CALL_LINE,
        });
        (*ctx).tail_call_mod = *args;
        (*ctx).tail_call_fun = *args.add(1);
        (*ctx).tail_call_arg1 = *args.add(2);
        (*ctx).tail_call_kind = 1;
        (*ctx).status = STATUS_TAIL_CALL;
    }
}

#[test]
fn computed_tail_call_reports_badarg_at_atom_limit() {
    nera_runtime_init();
    let atoms = global_atom_table();
    let module = atoms.intern("tail_apply_atom_limit");
    let caller = atoms.intern("from_remote");
    // Native module_info registers erlang even with no standard library.
    atoms.intern("erlang");
    let arity = 3;
    let hd = ErlTerm::atom(atoms.intern("hd"));
    let payload = ErlTerm::atom(atoms.intern("payload"));
    // SAFETY: each parallel array holds one initialized element and is copied by the call.
    unsafe { nera_rt_set_func_info_table(&module, &caller, &arity, 1) };
    // The computed caller need not have mentioned apply or line before dispatch.
    for i in atoms.count()..ATOM_LIMIT as usize {
        assert!(atoms.try_intern(&format!("request_{i}")).is_some());
    }
    assert!(atoms.try_intern("one_more_request").is_none());

    let mut process = Process::new(ProcessId::new(1));
    let input = process.heap.alloc_cons(payload, ErlTerm::nil());
    let args = process.heap.alloc_cons(input, ErlTerm::nil());
    process.initial_args = vec![ErlTerm::small_int(42), hd, args];
    process.initial_fn = Some(from_remote);
    // SAFETY: the exclusively owned process and its input graph stay live through both calls.
    unsafe { process.run_slice() };
    assert_eq!(process.context.status, STATUS_EXCEPTION);
    assert_eq!(process.context.result, ErlTerm::atom(ATOM_BADARG).to_raw());
    let trace = unsafe { nera_rt_get_exception_stacktrace((&raw mut process.context).cast()) };
    assert_eq!(
        unsafe { format_term(ErlTerm::from_raw(trace)) },
        "[{erlang,apply,[42,hd,[[payload]]],[]},{tail_apply_atom_limit,from_remote,3,[{line,12}]}]",
    );
}
