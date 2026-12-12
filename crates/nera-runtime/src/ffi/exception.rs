//! Exception handling: throw, error, exit, stack tracing.

#![allow(unused_unsafe)]

use crate::atom_table::global_atom_table;
use crate::process::{ProcessContext, StackFrame};
use crate::term::ErlTerm;
use super::helpers::*;

/// Push one frame (module:function/arity) on the process call stack.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_stack_push(
    ctx: *mut ProcessContext,
    module_term: u64,
    function_term: u64,
    arity: u64,
    line: u64,
) {
    if ctx.is_null() {
        return;
    }
    let module_id = ErlTerm(module_term).as_atom_id().unwrap_or(0);
    let function_id = ErlTerm(function_term).as_atom_id().unwrap_or(0);
    unsafe {
        if (*ctx).stack_ptr.is_null() {
            return;
        }
        let stack = &mut *((*ctx).stack_ptr);
        if stack.len() >= crate::process::STACK_DEPTH_LIMIT {
            capture_exception_trace(ctx);
            (*ctx).status = crate::process::STATUS_EXCEPTION;
            (*ctx).result = ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).0;
            (*ctx).exception_class = 1; // error
            return;
        }
        stack.push(StackFrame {
            module: module_id,
            function: function_id,
            arity: arity as u32,
            line: line as u32,
        });
    }
}

/// Update the line number of the top stack frame.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_stack_set_line(ctx: *mut ProcessContext, line: u64) {
    if ctx.is_null() {
        return;
    }
    unsafe {
        if (*ctx).stack_ptr.is_null() {
            return;
        }
        let stack = &mut *((*ctx).stack_ptr);
        if let Some(frame) = stack.last_mut() {
            frame.line = line as u32;
        }
    }
}

/// Pop one frame from the process call stack.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_stack_pop(ctx: *mut ProcessContext) {
    if ctx.is_null() {
        return;
    }
    unsafe {
        if (*ctx).stack_ptr.is_null() {
            return;
        }
        let stack = &mut *((*ctx).stack_ptr);
        let _ = stack.pop();
    }
}

/// Raise a throw exception. Sets ctx.status = EXCEPTION, stores reason and class.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_throw(ctx: *mut ProcessContext, reason: u64) -> u64 {
    capture_exception_trace(ctx);
    if !ctx.is_null() {
        unsafe {
            (*ctx).status = crate::process::STATUS_EXCEPTION;
            (*ctx).result = reason;
            (*ctx).exception_class = 0; // throw
        }
    }
    ErlTerm::nil().0
}

/// Raise an error exception.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_error(ctx: *mut ProcessContext, reason: u64) -> u64 {
    capture_exception_trace(ctx);
    if !ctx.is_null() {
        unsafe {
            (*ctx).status = crate::process::STATUS_EXCEPTION;
            (*ctx).result = reason;
            (*ctx).exception_class = 1; // error
        }
    }
    ErlTerm::nil().0
}

/// `erlang:error/2`: raise an error exception with `reason`.
///
/// On BEAM, `args` (normally the current function's arguments, or `none`)
/// replaces the arity in the top stacktrace frame, and any term is accepted.
/// Nera does not retain the explicit `args`; the class and reason are the
/// same as on BEAM.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_error_2(ctx: *mut ProcessContext, reason: u64, _args: u64) -> u64 {
    unsafe { nera_rt_error(ctx, reason) }
}

/// `erlang:error/3`: raise an error exception with `reason`.
///
/// Like OTP 29, accept arbitrary `args` and `options` without changing the
/// class or reason. Nera does not retain the explicit arguments or the
/// `error_info` metadata supplied in options.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_error_3(
    ctx: *mut ProcessContext,
    reason: u64,
    _args: u64,
    _options: u64,
) -> u64 {
    unsafe { nera_rt_error(ctx, reason) }
}

/// Raise an exit exception.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_exit(ctx: *mut ProcessContext, reason: u64) -> u64 {
    capture_exception_trace(ctx);
    if !ctx.is_null() {
        unsafe {
            (*ctx).status = crate::process::STATUS_EXCEPTION;
            (*ctx).result = reason;
            (*ctx).exception_class = 2; // exit
        }
    }
    ErlTerm::nil().0
}

/// Immediately terminate the runtime with status 0.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_halt_0(_ctx: *mut ProcessContext) -> u64 {
    std::process::exit(0);
}

/// Immediately terminate the runtime with the given integer status code.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_halt_1(_ctx: *mut ProcessContext, status: u64) -> u64 {
    let term = ErlTerm(status);
    let code = term.as_small_int().unwrap_or(1) as i32;
    std::process::exit(code);
}

/// Check if an exception is pending. Returns the 'true' atom if so, 'false' otherwise.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_check_exception(ctx: *mut ProcessContext) -> u64 {
    if !ctx.is_null() {
        let status = unsafe { (*ctx).status };
        if status == crate::process::STATUS_EXCEPTION {
            return ErlTerm::atom(crate::atom_table::ATOM_TRUE).0;
        }
    }
    ErlTerm::atom(crate::atom_table::ATOM_FALSE).0
}

/// Get the exception class as an atom: 'throw', 'error', or 'exit'.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_get_exception_class(ctx: *mut ProcessContext) -> u64 {
    if !ctx.is_null() {
        let class = unsafe { (*ctx).exception_class };
        let atom_name = match class {
            0 => "throw",
            1 => "error",
            2 => "exit",
            _ => "throw",
        };
        let atom_id = global_atom_table().intern(atom_name);
        return ErlTerm::atom(atom_id).0;
    }
    ErlTerm::nil().0
}

/// Get the exception reason (stored in ctx.result during exception).
#[no_mangle]
pub unsafe extern "C" fn nera_rt_get_exception_reason(ctx: *mut ProcessContext) -> u64 {
    if !ctx.is_null() {
        return unsafe { (*ctx).result };
    }
    ErlTerm::nil().0
}

/// Build the captured stacktrace as `{Module, Function, ArityOrArgs, Info}`
/// tuples. Erlang frames carry a line; a captured BIF frame has no source line.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_get_exception_stacktrace(ctx: *mut ProcessContext) -> u64 {
    if ctx.is_null() {
        return ErlTerm::nil().0;
    }
    let trace_ptr = unsafe { (*ctx).exception_trace_ptr };
    if trace_ptr.is_null() {
        return ErlTerm::nil().0;
    }
    let frames: &Vec<StackFrame> = unsafe { &*trace_ptr };
    if frames.is_empty() {
        return ErlTerm::nil().0;
    }
    let bif_args = unsafe { (*ctx).exception_bif_args };

    with_ctx_heap(ctx, |heap| {
        let atom_table = global_atom_table();
        let line_atom = ErlTerm::atom(atom_table.intern("line"));

        // Build list in reverse (last frame first on heap, then cons)
        let mut list = ErlTerm::nil();
        for (index, frame) in frames.iter().enumerate().rev() {
            let mod_atom = ErlTerm::atom(frame.module);
            let fun_atom = ErlTerm::atom(frame.function);
            let (arity_or_args, info) = match (index, bif_args) {
                (0, Some(args)) => (args, ErlTerm::nil()),
                _ => {
                    let line_term = ErlTerm::small_int(frame.line as i64);
                    let line_tuple = heap.alloc_tuple(&[line_atom, line_term]);
                    let info = heap.alloc_cons(line_tuple, ErlTerm::nil());
                    (ErlTerm::small_int(frame.arity as i64), info)
                }
            };
            let frame_tuple = heap.alloc_tuple(&[mod_atom, fun_atom, arity_or_args, info]);
            list = heap.alloc_cons(frame_tuple, list);
        }
        list.0
    })
}

/// `erlang:raise/3` — re-raise an exception with a given class, reason, and stacktrace.
///
/// Class must be one of `throw`, `error`, `exit`.
/// Stacktrace must be a proper list. Invalid classes and non-list stacktraces
/// return the atom `badarg` without changing the exception state, as on BEAM.
/// Frame-format validation is not implemented here.
///
/// Unlike throw/error/exit, raise does NOT capture the current call stack.
/// Instead it uses the provided stacktrace to populate the exception trace,
/// keeping its first `BACKTRACE_DEPTH` frames, as BEAM truncates it. The
/// leading native BIF frame retains its arguments across compiler rethrows.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_raise(
    ctx: *mut ProcessContext,
    class_term: u64,
    reason: u64,
    stacktrace: u64,
) -> u64 {
    use crate::atom_table::ATOM_BADARG;

    if ctx.is_null() {
        return ErlTerm::nil().0;
    }

    let class_erl = ErlTerm(class_term);
    let class_atom = match class_erl.as_atom_id() {
        Some(id) => id,
        None => return ErlTerm::atom(ATOM_BADARG).0,
    };

    let table = global_atom_table();
    let throw_id = table.intern("throw");
    let error_id = table.intern("error");
    let exit_id = table.intern("exit");

    let exception_class: u32 = if class_atom == throw_id {
        0
    } else if class_atom == error_id {
        1
    } else if class_atom == exit_id {
        2
    } else {
        return ErlTerm::atom(ATOM_BADARG).0;
    };

    // Reject non-lists and improper tails before changing any exception state.
    let st = ErlTerm(stacktrace);
    let mut tail = st;
    while let Some(cell) = tail.as_cons_ptr() {
        tail = (*cell).tail;
    }
    if !tail.is_nil() {
        return ErlTerm::atom(ATOM_BADARG).0;
    }

    // Set exception state
    (*ctx).status = crate::process::STATUS_EXCEPTION;
    (*ctx).result = reason;
    (*ctx).exception_class = exception_class;
    (*ctx).exception_bif_args = None;

    if !(*ctx).exception_trace_ptr.is_null() {
        let trace = &mut *((*ctx).exception_trace_ptr);
        trace.clear();

        let mut cursor = st;
        while cursor.is_cons() && trace.len() < crate::process::BACKTRACE_DEPTH {
            let cell = &*cursor.as_cons_ptr().unwrap();
            let elem = cell.head;
            if let Some(ptr) = elem.as_boxed_ptr() {
                let header = crate::term::BoxedHeader(*ptr);
                if header.subtype() == crate::term::BOXED_TUPLE && header.arity() >= 3 {
                    let mod_id = ErlTerm(*ptr.add(1)).as_atom_id().unwrap_or(0);
                    let fun_id = ErlTerm(*ptr.add(2)).as_atom_id().unwrap_or(0);
                    let third = ErlTerm(*ptr.add(3));
                    let info = if header.arity() >= 4 {
                        ErlTerm(*ptr.add(4))
                    } else {
                        ErlTerm::nil()
                    };
                    let mut arity = third.as_small_int().unwrap_or(0) as u32;
                    // Automatic rethrows round-trip the captured trace through
                    // Erlang terms. Recognize only our leading BIF frame shape.
                    if trace.is_empty()
                        && exception_class == 1
                        && header.arity() == 4
                        && info.is_nil()
                        && third.is_list()
                        && table.resolve_name(mod_id) == Some("erlang")
                    {
                        if let Some(count) = proper_argument_count(third) {
                            (*ctx).exception_bif_args = Some(third);
                            arity = count;
                        }
                    }
                    trace.push(StackFrame {
                        module: mod_id,
                        function: fun_id,
                        arity,
                        line: extract_line_from_info(info),
                    });
                }
            }
            cursor = cell.tail;
        }
    }

    ErlTerm::nil().0
}

/// # Safety
/// `args` must remain live and unmoved through the walk.
unsafe fn proper_argument_count(mut args: ErlTerm) -> Option<u32> {
    const MAX_ERLANG_ARITY: u32 = 255;
    for count in 0..MAX_ERLANG_ARITY {
        if args.is_nil() {
            return Some(count);
        }
        args = unsafe { (*args.as_cons_ptr()?).tail };
    }
    args.is_nil().then_some(MAX_ERLANG_ARITY)
}

/// Extract line number from a stacktrace info list.
/// Info is typically `[{line, N}, ...]`.
/// # Safety
/// The complete input term graph must be initialized, live and unmoved by GC
/// until this call returns. Binary backing bytes must not be concurrently mutated.
unsafe fn extract_line_from_info(info: ErlTerm) -> u32 {
    let table = global_atom_table();
    let line_id = table.intern("line");
    let mut cursor = info;
    while cursor.is_cons() {
        unsafe {
            let cell = &*cursor.as_cons_ptr().unwrap();
            // Look for {line, N} tuple
            if let Some(ptr) = cell.head.as_boxed_ptr() {
                let header = crate::term::BoxedHeader(*ptr);
                if header.subtype() == crate::term::BOXED_TUPLE && header.arity() == 2
                    && ErlTerm(*ptr.add(1)).as_atom_id() == Some(line_id) {
                        if let Some(n) = ErlTerm(*ptr.add(2)).as_small_int() {
                            return n as u32;
                        }
                    }
            }
            cursor = cell.tail;
        }
    }
    0
}

/// Clear exception state: set status back to OK.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_clear_exception(ctx: *mut ProcessContext) {
    if !ctx.is_null() {
        unsafe {
            (*ctx).status = crate::process::STATUS_OK;
            (*ctx).exception_class = 0;
            (*ctx).exception_bif_args = None;
            if !(*ctx).exception_trace_ptr.is_null() {
                (*(*ctx).exception_trace_ptr).clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::ProcessHeap;
    use crate::process::ProcessId;

    #[test]
    fn rethrow_does_not_retain_arguments_above_erlang_arity_limit() {
        let atoms = global_atom_table();
        let mut heap = ProcessHeap::new();
        let mut frames = Vec::new();
        let mut ctx = ProcessContext::new(ProcessId::new(1));
        ctx.exception_trace_ptr = &raw mut frames;
        let mut args = ErlTerm::nil();
        for value in (1..=255).rev() {
            args = heap.alloc_cons(ErlTerm::small_int(value), args);
        }
        let oversized = heap.alloc_cons(ErlTerm::small_int(0), args);
        for (supplied, expected) in [(args, args), (oversized, ErlTerm::small_int(0))] {
            let frame = heap.alloc_tuple(&[
                ErlTerm::atom(atoms.intern("erlang")),
                ErlTerm::atom(atoms.intern("element")),
                supplied,
                ErlTerm::nil(),
            ]);
            let trace = heap.alloc_cons(frame, ErlTerm::nil());
            ctx.heap_ptr = &raw mut heap;
            // SAFETY: all trace terms are live on this exclusive heap; neither
            // call runs GC before the serialized frame is read.
            let matches_expected = unsafe {
                nera_rt_raise(
                    &mut ctx,
                    ErlTerm::atom(atoms.intern("error")).0,
                    ErlTerm::atom(crate::atom_table::ATOM_BADARG).0,
                    trace.0,
                );
                let output = ErlTerm(nera_rt_get_exception_stacktrace(&mut ctx));
                let frame = (*output.as_cons_ptr().expect("trace frame")).head;
                let ptr = frame.as_boxed_ptr().expect("frame tuple");
                let header = crate::term::BoxedHeader(*ptr);
                assert_eq!(header.subtype(), crate::term::BOXED_TUPLE);
                assert_eq!(header.arity(), 4);
                super::super::compare::exact_equal(ErlTerm(*ptr.add(3)), expected)
            };
            assert!(matches_expected, "only argument lists of at most 255 items are retained");
        }
    }
}

