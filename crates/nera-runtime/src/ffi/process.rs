//! Process management: spawn, send, link, monitor, register, process_info.

#![allow(unused_unsafe)]

use super::helpers::*;
use crate::atom_table::{global_atom_table, ATOM_LINE};
use crate::entry::global_function_table;
use crate::heap::{FragmentHeap, MapPairs, ProcessHeap};
use crate::message::{deep_copy_term, deep_copy_terms, direct_copy_message};
use crate::process::{MonitorObject, OutgoingMonitor, Process, ProcessContext, ProcessEntry};
use crate::term::*;
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;

// Thread-local cache for the last send target. Avoids repeated RwLock +
// HashMap + Arc::clone on the process table when sending to the same PID.
thread_local! {
    static SEND_CACHE: RefCell<Option<(crate::process::ProcessId, Arc<ProcessEntry>)>> = const { RefCell::new(None) };
}

/// garbage_collect/0 must not move objects while compiled callers retain raw terms.
/// Suspend through the existing continuation protocol, then collect under the
/// scheduler's exclusive ownership before returning true to the caller.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_garbage_collect(ctx: *mut ProcessContext) -> u64 {
    unsafe {
        (*ctx).full_gc_requested = true;
        super::receive::nera_rt_set_resume(ctx, resume_garbage_collect, std::ptr::null(), 0, 0);
        (*ctx).reductions = 0;
        (*ctx).status = crate::process::STATUS_YIELD;
    }
    ErlTerm::nil().0
}

unsafe extern "C" fn resume_garbage_collect(ctx: *mut ProcessContext, _: *const u64, _: u32) {
    unsafe {
        (*ctx).result = ErlTerm::atom(crate::atom_table::ATOM_TRUE).0;
    }
}

/// The process a send goes to, or `None` for a successful drop.
/// `Err` is the return value when resolution stops the send (exception,
/// `noconnect`, or the caller's fallback when no scheduler is running).
type SendTarget = Result<Option<crate::process::ProcessId>, u64>;

/// # Safety
/// A non-null `ctx` and the exception state it accesses must be live and
/// exclusive to the calling thread. The scheduler must remain live during
/// lookup, and storage reachable from `dest` must be readable and unmoved.
#[inline(always)]
unsafe fn resolve_send_target(
    ctx: *mut ProcessContext,
    dest: ErlTerm,
    no_scheduler: u64,
    noconnect: Option<u32>,
) -> SendTarget {
    if let Some(id) = dest.as_pid_id() {
        Ok(Some(id))
    } else if let Some(name) = dest.as_atom_id() {
        // A bare name must be registered.
        match registered_pid(ctx, name) {
            Some(Some(pid)) => Ok(Some(pid)),
            Some(None) => Err(raise_badarg(ctx)),
            None => Err(no_scheduler),
        }
    } else {
        resolve_name_node_target(ctx, dest, no_scheduler, noconnect)
    }
}

/// # Safety
/// This requires the same context and destination lifetimes and access as
/// [`resolve_send_target`].
#[cold]
#[inline(never)]
unsafe fn resolve_name_node_target(
    ctx: *mut ProcessContext,
    dest: ErlTerm,
    no_scheduler: u64,
    noconnect: Option<u32>,
) -> SendTarget {
    let Some((name, node)) = name_node_pair(dest) else {
        return Err(raise_badarg(ctx));
    };
    // Nera is never distributed. Like non-distributed BEAM, it reports a
    // missing connection only when requested; otherwise the send is dropped.
    if !super::misc::is_local_node(node) {
        return match noconnect {
            Some(atom) => Err(ErlTerm::atom(atom).0),
            None => Ok(None),
        };
    }
    registered_pid(ctx, name).ok_or(no_scheduler)
}

/// The two atoms of a `{Name, Node}` tuple; `None` for any other term.
///
/// # Safety
/// Boxed storage identified by `dest` must remain readable and unmoved while
/// this reads the header and tuple elements.
unsafe fn name_node_pair(dest: ErlTerm) -> Option<(u32, u32)> {
    if !dest.is_tuple() {
        return None;
    }
    let ptr = dest.as_boxed_ptr()?;
    if BoxedHeader(*ptr).arity() != 2 {
        return None;
    }
    let name = ErlTerm(*ptr.add(1)).strip_external_bit().as_atom_id()?;
    let node = ErlTerm(*ptr.add(2)).strip_external_bit().as_atom_id()?;
    Some((name, node))
}

/// The pid registered under `name`; `None` when no scheduler is running.
///
/// # Safety
/// `ctx` and its scheduler must meet the access and lifetime requirements of
/// [`with_sched_from_ctx`].
#[inline(always)]
unsafe fn registered_pid(
    ctx: *mut ProcessContext,
    name: u32,
) -> Option<Option<crate::process::ProcessId>> {
    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| scheduler.map(|sched| sched.registered_names.read().get(&name).copied()),
    )
}

/// Send a message to a pid, a registered name, `{Name, Node}` or a local alias.
/// Deep-copies the message to the receiver's heap.
/// Returns the message term (Erlang convention: Pid ! Msg evaluates to Msg).
///
/// # Safety
/// `dest` and `msg` must encode Erlang terms. They and `ctx` must meet the
/// storage, lifetime and aliasing requirements of [`send_message`].
#[no_mangle]
pub unsafe extern "C" fn nera_rt_send_message(
    ctx: *mut ProcessContext,
    dest: u64,
    msg: u64,
) -> u64 {
    send_message(ctx, ErlTerm(dest), msg, msg, None)
}

/// # Safety
/// `dest`, `msg` and `options` must encode Erlang terms. `ctx` and the send
/// terms must meet the requirements of [`send_message`]; storage reachable
/// from `options` must also remain readable and unmoved during validation.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_send_3(
    ctx: *mut ProcessContext,
    dest: u64,
    msg: u64,
    options: u64,
) -> u64 {
    let mut tail = ErlTerm(options);
    let mut noconnect = None;
    if !tail.is_nil() {
        let atoms = global_atom_table();
        let noconnect_id = atoms.lookup_by_name("noconnect");
        let nosuspend_id = atoms.lookup_by_name("nosuspend");
        let priority_id = atoms.lookup_by_name("priority");
        // There is no distribution flow control, and priority affects only
        // sends through priority aliases. Neither option changes local delivery.
        while let Some(cell) = tail.as_cons_ptr() {
            let Some(atom) = (*cell).head.strip_external_bit().as_atom_id() else {
                return raise_badarg(ctx);
            };
            if Some(atom) == noconnect_id {
                noconnect = Some(atom);
            } else if Some(atom) != nosuspend_id && Some(atom) != priority_id {
                return raise_badarg(ctx);
            }
            tail = (*cell).tail;
        }
        if !tail.is_nil() {
            return raise_badarg(ctx);
        }
    }
    send_message(
        ctx,
        ErlTerm(dest),
        msg,
        ErlTerm::atom(crate::atom_table::ATOM_OK).0,
        noconnect,
    )
}

/// # Safety
/// The context must provide exclusive access to the current process and its
/// heap and mailbox, and the scheduler must remain live during the call.
pub(crate) unsafe fn send_alias(
    ctx: *mut ProcessContext,
    reference: crate::process::MonitorRef,
    copy: impl FnOnce() -> crate::message::MessageFragment,
) {
    with_sched_from_ctx(ctx, |scheduler| {
        let Some(sched) = scheduler else { return };
        let registry = &sched.process_table;
        let Some(owner) = registry.reply_alias_owner(reference) else {
            return;
        };
        let Some(entry) = registry.get(&owner).map(|entry| entry.clone()) else {
            return;
        };
        if !registry.admit_alias_reply(reference, owner, &entry, copy()) {
            return;
        }
        if !ctx.is_null() && (*ctx).pid == owner {
            // A subsequent ordinary self-send goes straight to the mailbox.
            // Transfer this self-send first so it cannot be overtaken.
            expose_current_inbox(ctx, &entry);
        } else if entry.try_wake() {
            sched.runnable_count.fetch_add(1, Ordering::AcqRel);
            sched.dispatch_to_worker(entry);
        }
    });
}

/// The caller owns entry's execution, and the context points to its live heap
/// and mailbox. No GC may run while the caller retains compiled term roots.
pub(super) unsafe fn expose_current_inbox(ctx: *mut ProcessContext, entry: &ProcessEntry) {
    let (heap, mailbox) = ((*ctx).heap_ptr, (*ctx).mailbox_ptr);
    if !heap.is_null() && !mailbox.is_null() {
        crate::process::expose_inbox_prefix(entry, (*ctx).pid, &mut *heap, &mut *mailbox);
    }
}

/// `expose_current_inbox` for `setopts`: readiness notifications in the
/// prefix do not read and go back to the end of the inbox, behind the
/// exposed mail.
#[cfg(mio_supported)]
pub(super) unsafe fn expose_current_inbox_without_reads(
    ctx: *mut ProcessContext,
    entry: &ProcessEntry,
) {
    let (heap, mailbox) = ((*ctx).heap_ptr, (*ctx).mailbox_ptr);
    if !heap.is_null() && !mailbox.is_null() {
        crate::process::expose_inbox_prefix_deferring_reads(
            entry,
            (*ctx).pid,
            &mut *heap,
            &mut *mailbox,
        );
    }
}

/// Make replies admitted before timeout cleanup visible to the final poll.
/// # Safety
/// `ctx` must describe the exclusively executing caller with live heap and
/// mailbox pointers.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_expose_call_replies(ctx: *mut ProcessContext) -> u64 {
    with_sched_from_ctx(ctx, |scheduler| {
        if let Some(entry) = scheduler.and_then(|sched| {
            sched
                .process_table
                .get(&(*ctx).pid)
                .map(|entry| entry.clone())
        }) {
            expose_current_inbox(ctx, &entry);
        }
    });
    ErlTerm::atom(crate::atom_table::ATOM_OK).0
}

/// The kind header and id word of a reference of any kind, which together name
/// it; `None` for a term that is not a reference.
///
/// # Safety
/// Boxed storage reachable from `term` must be live and unmoved for this read.
unsafe fn reference_identity(term: ErlTerm) -> Option<(u64, u64)> {
    let ptr = term.as_boxed_ptr()?;
    (BoxedHeader(*ptr).subtype() == BOXED_REFERENCE)
        .then(|| (*ptr, *ptr.add(REFERENCE_ID_WORD_INDEX)))
}

/// # Safety
/// Boxed storage reachable from `term` must be live and unmoved for this read.
unsafe fn ordinary_reference_id(term: ErlTerm) -> Option<crate::process::MonitorRef> {
    let ptr = term.as_boxed_ptr()?;
    (*ptr == ReferenceKind::Ordinary.header().0).then(|| *ptr.add(REFERENCE_ID_WORD_INDEX))
}

/// # Safety
/// `ctx` may be null. Otherwise, the current process must provide exclusive
/// access to its context, exception state and any non-null mailbox on the
/// calling thread. Any scheduler it references must remain live for the call.
/// `dest` and `msg` must remain readable and unmoved through delivery. A
/// self-send retains `msg` without copying, so its storage must stay valid
/// for the receiving mailbox after the call.
#[inline(always)]
unsafe fn send_message(
    ctx: *mut ProcessContext,
    dest: ErlTerm,
    msg: u64,
    success: u64,
    noconnect: Option<u32>,
) -> u64 {
    if let Some(reference) = ordinary_reference_id(dest) {
        send_alias(ctx, reference, || {
            crate::message::MessageFragment::from_term(ErlTerm(msg))
        });
        return success;
    }
    let target_pid = match resolve_send_target(ctx, dest, success, noconnect) {
        Ok(Some(pid)) => pid,
        Ok(None) => return success,
        Err(result) => return result,
    };

    // Self-send: push directly to our own mailbox via the ProcessContext
    // pointer. This avoids a deadlock since the worker thread already holds
    // the Mutex lock on the current process.
    if !ctx.is_null() {
        let self_pid = unsafe { (*ctx).pid };
        if self_pid == target_pid {
            let mailbox_ptr = unsafe { (*ctx).mailbox_ptr };
            if !mailbox_ptr.is_null() {
                let mailbox = unsafe { &mut *mailbox_ptr };
                mailbox.send(ErlTerm(msg));
            }
            return success;
        }
    }

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => {
                    return success;
                }
            };

            // Try thread-local cache first to avoid RwLock + HashMap lookup
            let entry = SEND_CACHE
                .with(|cache| {
                    let c = cache.borrow();
                    if let Some((cached_pid, ref e)) = *c {
                        if cached_pid == target_pid {
                            return Some(e.clone());
                        }
                    }
                    None
                })
                .or_else(|| {
                    let e = sched.process_table.get(&target_pid).map(|r| r.clone());
                    if let Some(ref e) = e {
                        SEND_CACHE.with(|cache| {
                            *cache.borrow_mut() = Some((target_pid, e.clone()));
                        });
                    }
                    e
                });
            if let Some(entry) = entry {
                // Try direct-to-heap send when the target process is not being
                // executed by any worker and has nothing queued in its inbox.
                // This bypasses the SegQueue entirely, eliminating fragment
                // allocation + copy-to-heap overhead.
                let direct_sent = if let Some(mut proc) = entry.try_lock_for_direct_send() {
                    let copied = direct_copy_message(ErlTerm(msg), &mut proc.heap);
                    proc.mailbox.send(copied);
                    drop(proc);
                    true
                } else {
                    false
                };
                // The receiver's timer is left to the worker that runs it, which
                // cancels it under the process lock. Once queued, the receiver can
                // run into a later timed receive, and cancelling here would remove
                // that receive's timer.
                if direct_sent {
                    if entry.try_wake() {
                        sched.runnable_count.fetch_add(1, Ordering::AcqRel);
                        sched.dispatch_to_worker(entry);
                    }
                    return success;
                }

                // Fallback: lock-free send via SegQueue fragment
                let fragment = crate::message::MessageFragment::from_term(ErlTerm(msg));
                entry.inbox.push(fragment);

                // Try to wake the process if it was waiting in a receive.
                if entry.try_wake() {
                    sched.runnable_count.fetch_add(1, Ordering::AcqRel);
                    sched.dispatch_to_worker(entry);
                }
            }
            success
        },
    )
}

// Keep the temporary root and deep-copy setup out of the simple send frame.
#[cold]
#[inline(never)]
unsafe fn copy_complex_tuple(heap: &mut ProcessHeap, arity: usize, raw: &[u64; 4]) -> ErlTerm {
    // The aligned tuple is a temporary root, not receiver-owned storage.
    // Copy the entire graph while it and the sender's children are live.
    // One copier preserves aliases and owns any binary descriptors it copies.
    let words = [
        BoxedHeader::new(crate::term::BoxedSubtype::Tuple, arity as u64).0,
        raw[0],
        raw[1],
        raw[2],
        raw[3],
    ];
    deep_copy_term(ErlTerm::boxed_unchecked(words.as_ptr()), heap)
}

// Build on the target heap. Only self-send may retain complex child pointers.
#[inline(always)]
unsafe fn build_tuple_on_heap(
    heap: &mut ProcessHeap,
    arity: usize,
    raw: &[u64; 4],
    copy_complex: bool,
) -> ErlTerm {
    // Try fast path: all elements are immediate or refc binary.
    let mut all_simple = true;
    for item in raw[..arity].iter() {
        let elem = ErlTerm(*item);
        let elem = if elem.is_external() {
            elem.strip_external_bit()
        } else {
            elem
        };
        match elem.tag() {
            TAG_SMALL_INT | TAG_ATOM | TAG_PID | TAG_PORT | TAG_NIL => {}
            TAG_BOXED if elem.is_refc_binary() => {}
            _ => {
                all_simple = false;
                break;
            }
        }
    }
    if all_simple {
        let tuple_ptr = heap.alloc_words(1 + arity);
        *tuple_ptr = BoxedHeader::new(crate::term::BoxedSubtype::Tuple, arity as u64).0;
        for (i, item) in raw[..arity].iter().enumerate() {
            let elem = ErlTerm(*item);
            let elem = if elem.is_external() {
                elem.strip_external_bit()
            } else {
                elem
            };
            let val = match elem.tag() {
                TAG_SMALL_INT | TAG_ATOM | TAG_PID | TAG_PORT | TAG_NIL => elem,
                _ => {
                    // Refc binary
                    let bp = elem.as_boxed_ptr().unwrap();
                    let bh = BoxedHeader(*bp);
                    let bit_count = bh.arity() as usize;
                    let raw_arc = *bp.add(REFC_BINARY_PTR_WORD_INDEX);
                    let off = *bp.add(REFC_BINARY_OFFSET_WORD_INDEX) as usize;
                    let data = crate::heap::clone_arc_from_raw(raw_arc);
                    heap.alloc_binary_slice(crate::binary::BinarySlice::from_runtime_bits(
                        data, off, bit_count,
                    ))
                }
            };
            *tuple_ptr.add(1 + i) = val.0;
        }
        ErlTerm::boxed_unchecked(tuple_ptr as *const u64)
    } else if copy_complex {
        copy_complex_tuple(heap, arity, raw)
    } else {
        // Self-send stays within one heap; retain the existing children.
        let tuple_ptr = heap.alloc_words(1 + arity);
        *tuple_ptr = BoxedHeader::new(crate::term::BoxedSubtype::Tuple, arity as u64).0;
        for (i, item) in raw[..arity].iter().enumerate() {
            *tuple_ptr.add(1 + i) = *item;
        }
        ErlTerm::boxed_unchecked(tuple_ptr as *const u64)
    }
}

// `Pid ! Msg` evaluates to Msg: build the sent tuple on the sender's heap,
// which may keep the sender's own children.
unsafe fn sender_tuple(ctx: *mut ProcessContext, arity: usize, raw: &[u64; 4]) -> u64 {
    if ctx.is_null() || (*ctx).heap_ptr.is_null() {
        return ErlTerm::nil().0;
    }
    let heap = &mut *(*ctx).heap_ptr;
    let tuple_ptr = heap.alloc_words(1 + arity);
    *tuple_ptr = BoxedHeader::new(crate::term::BoxedSubtype::Tuple, arity as u64).0;
    for (i, item) in raw[..arity].iter().enumerate() {
        *tuple_ptr.add(1 + i) = *item;
    }
    ErlTerm::boxed_unchecked(tuple_ptr as *const u64).0
}

/// Fused MakeTuple + Send: constructs an isolated receiver tuple and returns
/// the sender's message tuple. Arity ≤ 4.
/// Signature: (ctx, pid, arity, e0, e1, e2, e3) — unused elems are 0.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_send_tuple(
    ctx: *mut ProcessContext,
    pid_term: u64,
    arity: u64,
    e0: u64,
    e1: u64,
    e2: u64,
    e3: u64,
) -> u64 {
    let arity = arity as usize;
    let raw_elems = [e0, e1, e2, e3];

    // Helper: build a fragment from raw elements (for lock-free path).
    unsafe fn build_fragment(arity: usize, raw: &[u64; 4]) -> crate::message::MessageFragment {
        use crate::heap::clone_arc_from_raw;
        use crate::message::{FragmentElem, MessageFragment};

        // Check if all elements are simple (immediate or refc binary).
        let mut all_simple = true;
        for item in raw[..arity].iter() {
            let elem = ErlTerm(*item);
            let elem = if elem.is_external() {
                elem.strip_external_bit()
            } else {
                elem
            };
            match elem.tag() {
                TAG_SMALL_INT | TAG_ATOM | TAG_PID | TAG_PORT | TAG_NIL => {}
                TAG_BOXED if elem.is_refc_binary() => {}
                _ => {
                    all_simple = false;
                    break;
                }
            }
        }

        if all_simple && arity <= 2 {
            let mut elems: [FragmentElem; 2] = Default::default();
            for i in 0..arity {
                let elem = ErlTerm(raw[i]);
                let elem = if elem.is_external() {
                    elem.strip_external_bit()
                } else {
                    elem
                };
                elems[i] = match elem.tag() {
                    TAG_SMALL_INT | TAG_ATOM | TAG_PID | TAG_PORT | TAG_NIL => {
                        FragmentElem::Immediate(crate::message::ImmediateTerm::new(elem))
                    }
                    _ => {
                        let bp = elem.as_boxed_ptr().unwrap();
                        let bh = BoxedHeader(*bp);
                        let bit_count = bh.arity() as usize;
                        let raw_arc = *bp.add(REFC_BINARY_PTR_WORD_INDEX);
                        let off = *bp.add(REFC_BINARY_OFFSET_WORD_INDEX) as usize;
                        let data = clone_arc_from_raw(raw_arc);
                        FragmentElem::RefcBinary(unsafe {
                            crate::binary::BinarySlice::from_runtime_bits(data, off, bit_count)
                        })
                    }
                };
            }
            return MessageFragment::InlineTuple {
                arity: crate::message::InlineArity::new(arity as u32),
                elems,
            };
        }

        if all_simple {
            let mut elems = Vec::with_capacity(arity);
            for item in raw[..arity].iter() {
                let elem = ErlTerm(*item);
                let elem = if elem.is_external() {
                    elem.strip_external_bit()
                } else {
                    elem
                };
                elems.push(match elem.tag() {
                    TAG_SMALL_INT | TAG_ATOM | TAG_PID | TAG_PORT | TAG_NIL => {
                        FragmentElem::Immediate(crate::message::ImmediateTerm::new(elem))
                    }
                    _ => {
                        let bp = elem.as_boxed_ptr().unwrap();
                        let bh = BoxedHeader(*bp);
                        let bit_count = bh.arity() as usize;
                        let raw_arc = *bp.add(REFC_BINARY_PTR_WORD_INDEX);
                        let off = *bp.add(REFC_BINARY_OFFSET_WORD_INDEX) as usize;
                        let data = clone_arc_from_raw(raw_arc);
                        FragmentElem::RefcBinary(unsafe {
                            crate::binary::BinarySlice::from_runtime_bits(data, off, bit_count)
                        })
                    }
                });
            }
            return MessageFragment::SimpleTuple(elems);
        }

        // Complex: build tuple on a temporary heap, deep-copy to fragment.
        let mut heap = ProcessHeap::new_with_capacity(64);
        let tuple_ptr = heap.alloc_words(1 + arity);
        *tuple_ptr = BoxedHeader::new(crate::term::BoxedSubtype::Tuple, arity as u64).0;
        for (i, item) in raw[..arity].iter().enumerate() {
            *tuple_ptr.add(1 + i) = *item;
        }
        let root = ErlTerm::boxed_unchecked(tuple_ptr as *const u64);
        // Need to deep-copy because raw elements reference sender heap.
        let mut frag_heap = FragmentHeap::new_with_capacity(64);
        let copied = unsafe { frag_heap.copy_raw_term(root) };
        // SAFETY: this root was built/copied entirely into the transferred heap.
        unsafe { crate::message::MessageFragment::from_owned_heap(frag_heap, copied) }
    }

    if let Some(reference) = ordinary_reference_id(ErlTerm(pid_term)) {
        send_alias(ctx, reference, || build_fragment(arity, &raw_elems));
        return sender_tuple(ctx, arity, &raw_elems);
    }
    let target_pid = match resolve_send_target(ctx, ErlTerm(pid_term), ErlTerm::nil().0, None) {
        Ok(Some(pid)) => pid,
        Ok(None) => return sender_tuple(ctx, arity, &raw_elems),
        Err(result) => return result,
    };

    // Self-send: build tuple on own heap, push to own mailbox.
    if !ctx.is_null() {
        let self_pid = (*ctx).pid;
        if self_pid == target_pid {
            let heap_ptr = (*ctx).heap_ptr;
            let mailbox_ptr = (*ctx).mailbox_ptr;
            if !heap_ptr.is_null() && !mailbox_ptr.is_null() {
                let heap = &mut *heap_ptr;
                let tuple = build_tuple_on_heap(heap, arity, &raw_elems, false);
                let mailbox = &mut *mailbox_ptr;
                mailbox.send(tuple);
                return tuple.0;
            }
            return ErlTerm::nil().0;
        }
    }

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return ErlTerm::nil().0,
            };

            // Resolve target process entry (reuse SEND_CACHE).
            let entry = SEND_CACHE
                .with(|cache| {
                    let c = cache.borrow();
                    if let Some((cached_pid, ref e)) = *c {
                        if cached_pid == target_pid {
                            return Some(e.clone());
                        }
                    }
                    None
                })
                .or_else(|| {
                    let e = sched.process_table.get(&target_pid).map(|r| r.clone());
                    if let Some(ref e) = e {
                        SEND_CACHE.with(|cache| {
                            *cache.borrow_mut() = Some((target_pid, e.clone()));
                        });
                    }
                    e
                });

            let return_val = sender_tuple(ctx, arity, &raw_elems);

            if let Some(entry) = entry {
                // As in nera_rt_send_message, a queued inbox keeps this send there.
                let direct_sent = if let Some(mut proc) = entry.try_lock_for_direct_send() {
                    let tuple = build_tuple_on_heap(&mut proc.heap, arity, &raw_elems, true);
                    proc.mailbox.send(tuple);
                    drop(proc);
                    true
                } else {
                    false
                };
                // As in nera_rt_send_message, the worker cancels the timer.
                if direct_sent {
                    if entry.try_wake() {
                        sched.runnable_count.fetch_add(1, Ordering::AcqRel);
                        sched.dispatch_to_worker(entry);
                    }
                    return return_val;
                }

                // Fallback: lock-free fragment path.
                let fragment = build_fragment(arity, &raw_elems);
                entry.inbox.push(fragment);

                if entry.try_wake() {
                    sched.runnable_count.fetch_add(1, Ordering::AcqRel);
                    sched.dispatch_to_worker(entry);
                }
            }
            return_val
        },
    )
}

// Keep the compiled-entry fast path for exported definitions. Everything else
// (BIFs, native-only exports such as file:write_file/2, and functions that do
// not exist) dispatches through apply/3 inside the child, so spawn reaches
// exactly what apply/3 reaches and fails in the child with undef otherwise.
// A process woken from erlang:hibernate/3 makes its call the same way.
enum SpawnMfaEntry {
    Compiled(crate::process::ErlFn, Vec<ErlTerm>),
    Apply {
        module: ErlTerm,
        function: ErlTerm,
        args: ErlTerm,
    },
}

impl SpawnMfaEntry {
    // `args` gives the proper list of `arg_terms`, needed only for apply/3.
    fn new(
        mod_id: u32,
        fun_id: u32,
        arg_terms: Vec<ErlTerm>,
        args: impl FnOnce(&[ErlTerm]) -> ErlTerm,
    ) -> Self {
        let arity = arg_terms.len() as u32;
        // spawn/3 is an external call, like apply/3: private definitions, such
        // as the read_file/1 helper in the file module, are out of its reach.
        match global_function_table().lookup_exported(mod_id, fun_id, arity) {
            Some(func) => Self::Compiled(func, arg_terms),
            None => Self::Apply {
                module: ErlTerm::atom(mod_id),
                function: ErlTerm::atom(fun_id),
                args: args(&arg_terms),
            },
        }
    }

    // The spawning caller must keep every source argument live until copied.
    // The child's heap must already be the one it keeps, such as spawn_opt's
    // min_heap_size heap.
    unsafe fn init(self, process: &mut Process) {
        // The caller can collect or exit while the child is running or before
        // its first slice, so the child owns its arguments first.
        let owned = match self {
            Self::Compiled(func, mut args) => {
                unsafe {
                    deep_copy_terms(&mut args, &mut process.heap);
                }
                Self::Compiled(func, args)
            }
            Self::Apply {
                module,
                function,
                args,
            } => Self::Apply {
                module,
                function,
                args: unsafe { deep_copy_term(args, &mut process.heap) },
            },
        };
        owned.start(process);
    }

    // Every argument must already live on the process's heap.
    fn start(self, process: &mut Process) {
        match self {
            Self::Compiled(func, args) => {
                process.initial_fn = Some(func);
                process.initial_args = args;
            }
            Self::Apply {
                module,
                function,
                args,
            } => {
                process.initial_fn = Some(spawn_apply_entry);
                process.initial_args = vec![module, function, args];
            }
        }
    }

    unsafe fn into_process(self, pid: crate::process::ProcessId) -> Process {
        let mut process = Process::new(pid);
        unsafe {
            self.init(&mut process);
        }
        process
    }
}

// The elements of an MFA's argument list, or `None` when it is not a proper
// list. Args must be a live term owned by the caller.
unsafe fn mfa_arg_terms(args: ErlTerm) -> Option<Vec<ErlTerm>> {
    let mut arg_terms = Vec::new();
    let mut current = args;
    while let Some(ptr) = current.as_cons_ptr() {
        unsafe {
            arg_terms.push((*ptr).head);
            current = (*ptr).tail;
        }
    }
    current.is_nil().then_some(arg_terms)
}

// Args must be a live term owned by the spawning caller.
unsafe fn spawn_mfa_entry(mod_id: u32, fun_id: u32, args: ErlTerm) -> Option<SpawnMfaEntry> {
    let arg_terms = unsafe { mfa_arg_terms(args) }?;
    Some(SpawnMfaEntry::new(mod_id, fun_id, arg_terms, |_| args))
}

/// Set up the call a process woken from `erlang:hibernate/3` makes, on its
/// fresh heap. As on BEAM, it is the external call spawn/3 starts with: it
/// reaches BIFs and native calls, and a private or missing function exits
/// with `undef`.
pub(crate) fn init_hibernate_wake(
    process: &mut Process,
    mod_id: u32,
    fun_id: u32,
    args: Vec<crate::message::MessageFragment>,
) {
    let arg_terms: Vec<ErlTerm> = args
        .into_iter()
        .map(|arg| arg.copy_to_heap(&mut process.heap))
        .collect();
    let heap = &mut process.heap;
    let entry = SpawnMfaEntry::new(mod_id, fun_id, arg_terms, |terms| {
        terms
            .iter()
            .rev()
            .fold(ErlTerm::nil(), |tail, &head| heap.alloc_cons(head, tail))
    });
    entry.start(process);
}

unsafe extern "C" fn spawn_apply_entry(ctx: *mut ProcessContext, args: *const u64, arity: u32) {
    debug_assert_eq!(arity, 3);
    let result = unsafe { super::apply::nera_rt_apply(ctx, *args, *args.add(1), *args.add(2)) };
    // A raising call leaves its own reason in result, and a suspended call
    // gets its value there when it is woken.
    if unsafe { (*ctx).status } == crate::process::STATUS_OK {
        unsafe {
            (*ctx).result = result;
        }
    }
}

#[cfg(test)]
mod spawn_apply_tests {
    use super::*;
    use crate::process::{ProcessId, STATUS_EXCEPTION};

    #[test]
    fn entry_preserves_the_bifs_error_result() {
        // The spawn regression's improper iolist must keep badarg in the
        // context, not the nil returned by the FFI call after raising.
        let atoms = global_atom_table();
        let mut caller_heap = ProcessHeap::new();
        let input = caller_heap.alloc_cons(ErlTerm::small_int(1), ErlTerm::small_int(2));
        let args = caller_heap.alloc_cons(input, ErlTerm::nil());
        let entry = unsafe {
            spawn_mfa_entry(atoms.intern("erlang"), atoms.intern("list_to_binary"), args)
        }
        .expect("erlang BIFs need a child entry");
        let mut child = unsafe { entry.into_process(ProcessId::new(1)) };
        child.context.heap_ptr = &mut child.heap;
        let raw_args: Vec<u64> = child.initial_args.iter().map(|t| t.to_raw()).collect();
        unsafe {
            spawn_apply_entry(&mut child.context, raw_args.as_ptr(), raw_args.len() as u32);
        }
        assert_eq!(child.context.status, STATUS_EXCEPTION);
        assert_eq!(child.context.exception_class, 1);
        assert_eq!(
            ErlTerm(child.context.result),
            ErlTerm::atom(atoms.intern("badarg"))
        );
    }
}

/// A cipher handle and a monitor can carry the same payload number; only the
/// reference kind tells them apart, so demonitor must leave the monitor alone.
#[cfg(test)]
mod reference_kind_tests {
    use super::*;
    use crate::atom_table::{ATOM_FALSE, ATOM_TRUE};
    use crate::process::{OutgoingMonitor, ProcessId};

    fn reference(heap: &mut ProcessHeap, kind: ReferenceKind, id: u64) -> ErlTerm {
        let ptr = heap.alloc_words(REFERENCE_TOTAL_WORDS);
        // SAFETY: ptr is a fresh allocation of a whole reference descriptor.
        unsafe {
            *ptr = kind.header().0;
            *ptr.add(REFERENCE_ID_WORD_INDEX) = id;
            ErlTerm::boxed_unchecked(ptr as *const u64)
        }
    }

    #[test]
    fn a_handle_with_a_monitors_id_does_not_cancel_the_monitor() {
        let atoms = global_atom_table();
        let mut caller_heap = ProcessHeap::new();
        let args = caller_heap.alloc_cons(ErlTerm::small_int(1), ErlTerm::nil());
        let entry = unsafe {
            spawn_mfa_entry(atoms.intern("erlang"), atoms.intern("list_to_binary"), args)
        }
        .expect("erlang BIFs need a child entry");
        let mut child = unsafe { entry.into_process(ProcessId::new(1)) };
        child.context.heap_ptr = &mut child.heap;
        child.context.otp_ptr = &mut child.otp;
        // A private scheduler, so a regression that removes the monitor cannot
        // reach the global one that other tests use.
        let owner = Arc::new(crate::scheduler::SchedulerHandle {
            injector: Arc::new(crossbeam_deque::Injector::new()),
            process_table: Arc::new(crate::scheduler::ProcessRegistry::default()),
            next_pid: Arc::new(crate::process::ProcessIdAllocator::starting_at(2)),
            runnable_count: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            alive_count: Arc::new(std::sync::atomic::AtomicI64::new(1)),
            registered_names: Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            timer_wheel: Arc::new(crate::timer::TimerWheel::new()),
            worker_notify: Arc::new((parking_lot::Mutex::new(()), parking_lot::Condvar::new())),
            io_pool: Arc::new(crate::io_pool::IoPool::new(1)),
            #[cfg(reactor_supported)]
            reactor: crate::reactor::detached_reactor(),
            worker_inboxes: Arc::new(Vec::new()),
            num_workers: 0,
            worker_threads: Arc::new(Vec::new()),
            dispatch_rr: std::sync::atomic::AtomicU32::new(0),
            parked: std::sync::Arc::new(crate::scheduler::ParkedWorkers::new(1)),
        });
        child.context.runtime = Arc::as_ptr(&owner);
        let ctx: *mut ProcessContext = &mut child.context;
        let monitor_id = 77;
        // SAFETY: `child` and `owner` outlive this block; `child` is reached
        // only through `ctx` and the pointers stored in it.
        unsafe {
            let heap = &mut *(*ctx).heap_ptr;
            let info = heap.alloc_cons(ErlTerm::atom(atoms.intern("info")), ErlTerm::nil());
            let handle = reference(heap, ReferenceKind::Crypto, monitor_id);
            let ordinary = reference(heap, ReferenceKind::Ordinary, monitor_id);
            (*(*ctx).otp_ptr)
                .monitors_outgoing
                .insert(monitor_id, OutgoingMonitor::by_pid(ProcessId::new(9)));

            assert_eq!(ordinary_reference_id(ordinary), Some(monitor_id));
            assert_eq!(
                ordinary_reference_id(handle),
                None,
                "same payload, other kind"
            );
            assert_ne!(reference_identity(handle), reference_identity(ordinary));

            assert_eq!(nera_rt_demonitor(ctx, handle.0), ErlTerm::atom(ATOM_TRUE).0);
            assert_eq!(
                nera_rt_demonitor_2(ctx, handle.0, info.0),
                ErlTerm::atom(ATOM_FALSE).0,
                "a handle is not a monitor, so demonitor/2 with info reports false"
            );
            assert!(
                (*(*ctx).otp_ptr)
                    .monitors_outgoing
                    .contains_key(&monitor_id),
                "the handle left the monitor alone"
            );
        }
    }
}

#[cfg(test)]
mod spawn_mfa_tests {
    use super::*;
    use crate::process::{Continuation, ProcessId, STATUS_RECEIVE_WAIT};

    unsafe extern "C" fn return_payload(ctx: *mut ProcessContext, args: *const u64, _: u32) {
        unsafe {
            (*ctx).result = *args;
        }
    }

    #[test]
    fn compiled_entry_keeps_its_argument_after_the_caller_exits() {
        // The monitored stacktrace regression passes a heap-backed payload
        // whose lifetime must not depend on the caller's heap.
        let mut caller_heap = ProcessHeap::new();
        let argument = caller_heap.alloc_binary(b"payload");
        let entry = SpawnMfaEntry::Compiled(return_payload, vec![argument, argument]);
        let mut child = unsafe { entry.into_process(ProcessId::new(1)) };
        assert_ne!(
            child.initial_args[0], argument,
            "entry still points into the caller's heap"
        );
        assert_eq!(
            child.initial_args[0], child.initial_args[1],
            "shared payload copied twice"
        );
        drop(caller_heap);

        unsafe {
            child.run_slice();
            let (bytes, len) = binary_data(ErlTerm(child.context.result)).unwrap();
            assert_eq!(std::slice::from_raw_parts(bytes, len), b"payload");
        }
        assert!(
            child.initial_args.is_empty(),
            "completed entry still roots startup arguments"
        );
    }

    #[test]
    fn standalone_continuation_does_not_consume_the_initial_entry() {
        let entry_result = ErlTerm::atom(crate::atom_table::ATOM_OK);
        let continuation_result = ErlTerm::atom(crate::atom_table::ATOM_TRUE);
        let mut child = Process::with_entry(ProcessId::new(1), return_payload, vec![entry_result]);
        child.continuation = Some(Continuation {
            func: return_payload,
            args: vec![continuation_result],
            resume_receive_index: 0,
            saved_vars: Vec::new(),
        });
        unsafe { child.run_slice() };
        assert_eq!(ErlTerm(child.context.result), continuation_result);
        unsafe { child.run_slice() };
        assert_eq!(ErlTerm(child.context.result), entry_result);
    }

    #[test]
    fn compiled_entry_retires_its_startup_roots_on_handoff() {
        unsafe extern "C" fn receive_payload(
            ctx: *mut ProcessContext,
            args: *const u64,
            nargs: u32,
        ) {
            unsafe {
                super::super::receive::nera_rt_receive_wait(ctx);
                super::super::receive::nera_rt_set_resume(ctx, return_payload, args, nargs, 1);
            }
        }

        let mut caller_heap = ProcessHeap::new();
        let argument = caller_heap.alloc_binary(b"payload");
        let entry = SpawnMfaEntry::Compiled(receive_payload, vec![argument]);
        let mut child = unsafe { entry.into_process(ProcessId::new(1)) };
        unsafe { child.run_slice() };
        assert_eq!(child.context.status, STATUS_RECEIVE_WAIT);
        assert!(
            child.initial_fn.is_none() && child.initial_args.is_empty(),
            "suspended entry still roots startup arguments"
        );
        unsafe {
            child.collect_garbage_full();
            child.run_slice();
            let (bytes, len) = binary_data(ErlTerm(child.context.result)).unwrap();
            assert_eq!(std::slice::from_raw_parts(bytes, len), b"payload");
        }
    }
}

/// Spawn a new process running the given module:function/arity.
/// Exported compiled functions start directly; anything else dispatches
/// through apply/3 in the child.
/// Returns the new process's PID as a tagged PID term.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_spawn(
    ctx: *mut ProcessContext,
    mod_atom: u64,
    fun_atom: u64,
    args: u64,
) -> u64 {
    let mod_id = match ErlTerm(mod_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };
    let fun_id = match ErlTerm(fun_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    let entry = match spawn_mfa_entry(mod_id, fun_id, ErlTerm(args)) {
        Some(entry) => entry,
        None => return raise_badarg(ctx),
    };

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            let Some(pid) = sched.try_next_pid() else {
                return super::helpers::raise_error(
                    ctx,
                    ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).to_raw(),
                );
            };
            let process = entry.into_process(pid);
            let arc = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
            // Newly spawned processes inherit the caller's group leader.
            if !ctx.is_null() {
                if let Some(parent) = sched.process_table.get(&unsafe { (*ctx).pid }) {
                    arc.set_group_leader(parent.group_leader());
                }
            }
            sched.process_table.insert(pid, std::sync::Arc::clone(&arc));
            sched
                .alive_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched
                .runnable_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched.dispatch_to_worker(arc);

            ErlTerm::pid(pid).0
        },
    )
}

// The caller owns a live term. As on BEAM, link/monitor require fun/0;
// spawn and spawn_opt defer wrong invocation arity to the child dispatcher.
unsafe fn valid_spawn_closure(term: ErlTerm, require_zero_arity: bool) -> bool {
    let Some(ptr) = term.as_boxed_ptr() else {
        return false;
    };
    unsafe {
        BoxedHeader(*ptr).subtype() == BOXED_CLOSURE && (!require_zero_arity || *ptr.add(2) == 0)
    }
}

unsafe fn init_spawn_closure(process: &mut Process, closure: ErlTerm) {
    // Keep the fun itself on the child's heap. The ordinary closure-call path
    // handles both compiled closures and external funs' null-pointer sentinel.
    let closure = unsafe { deep_copy_term(closure, &mut process.heap) };
    process.initial_fn = Some(spawn_fun_entry);
    process.initial_args = vec![closure];
}

unsafe extern "C" fn spawn_fun_entry(ctx: *mut ProcessContext, args: *const u64, arity: u32) {
    debug_assert_eq!(arity, 1);
    let result = unsafe { super::closure::nera_rt_call_closure(ctx, *args, std::ptr::null(), 0) };
    if unsafe { (*ctx).status } == crate::process::STATUS_OK {
        unsafe {
            (*ctx).result = result;
        }
    }
}

/// Spawn a new process applying the given fun to no arguments.
/// The fun is copied to the child and called through the ordinary closure
/// dispatcher, preserving external funs and the standard resume mechanism.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_spawn_closure(ctx: *mut ProcessContext, closure_term: u64) -> u64 {
    let term = ErlTerm(closure_term);
    if !valid_spawn_closure(term, false) {
        return raise_badarg(ctx);
    }

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            let Some(pid) = sched.try_next_pid() else {
                return super::helpers::raise_error(
                    ctx,
                    ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).to_raw(),
                );
            };
            let mut process = Process::new(pid);

            init_spawn_closure(&mut process, term);

            let arc = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
            // Newly spawned processes inherit the caller's group leader.
            if !ctx.is_null() {
                if let Some(parent) = sched.process_table.get(&unsafe { (*ctx).pid }) {
                    arc.set_group_leader(parent.group_leader());
                }
            }
            sched.process_table.insert(pid, std::sync::Arc::clone(&arc));
            sched
                .alive_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched
                .runnable_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched.dispatch_to_worker(arc);

            ErlTerm::pid(pid).0
        },
    )
}

/// `link(Pid)` — establish a bidirectional link between the current process
/// and the target. If the target doesn't exist, raises `noproc` error.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_link(ctx: *mut ProcessContext, pid_term: u64) -> u64 {
    let target_pid = match ErlTerm(pid_term).as_pid_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };
    let self_pid = unsafe { (*ctx).pid };
    if self_pid == target_pid {
        return ErlTerm::atom(crate::atom_table::ATOM_TRUE).0;
    }

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_error(ctx, ErlTerm::atom(crate::atom_table::ATOM_NOPROC).0),
            };

            // Add link in target process
            let proc_arc = sched.process_table.get(&target_pid).map(|r| r.clone());
            match proc_arc {
                Some(arc) => {
                    let mut proc = arc.lock_for_runtime();
                    if proc.status() == crate::process::ProcessStatus::Exited {
                        return raise_error(ctx, ErlTerm::atom(crate::atom_table::ATOM_NOPROC).0);
                    }
                    proc.otp.links.insert(self_pid);
                }
                None => {
                    return raise_error(ctx, ErlTerm::atom(crate::atom_table::ATOM_NOPROC).0);
                }
            }

            // Add link in self via ctx.otp_ptr
            let otp = unsafe { &mut *(*ctx).otp_ptr };
            otp.links.insert(target_pid);

            ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
        },
    )
}

/// `unlink(Pid)` — remove the bidirectional link.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_unlink(ctx: *mut ProcessContext, pid_term: u64) -> u64 {
    let target_pid = match ErlTerm(pid_term).as_pid_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };
    let self_pid = unsafe { (*ctx).pid };
    if self_pid == target_pid {
        return ErlTerm::atom(crate::atom_table::ATOM_TRUE).0;
    }

    // Remove from self
    let otp = unsafe { &mut *(*ctx).otp_ptr };
    otp.links.remove(&target_pid);

    // Remove from target
    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            if let Some(sched) = scheduler {
                let proc_arc = sched.process_table.get(&target_pid).map(|r| r.clone());
                if let Some(arc) = proc_arc {
                    let mut proc = arc.lock_for_runtime();
                    proc.otp.links.remove(&self_pid);
                }
            }

            ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
        },
    )
}

/// `monitor(process, Target)` accepts a pid, a local registered name, or `{Name, node()}`.
/// A self-target returns a fresh reference without registering a monitor or sending `DOWN`.
/// A missing target queues `{'DOWN', Ref, process, Object, noproc}` immediately.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_monitor(
    ctx: *mut ProcessContext,
    type_term: u64,
    item: u64,
) -> u64 {
    use crate::atom_table::ATOM_PROCESS;

    let item = ErlTerm(item).strip_external_bit();
    let object = if let Some(pid) = item.as_pid_id() {
        MonitorObject::Pid(pid)
    } else if ErlTerm(type_term).strip_external_bit().as_atom_id() != Some(ATOM_PROCESS) {
        return raise_badarg(ctx);
    } else if let Some(name) = item.as_atom_id() {
        MonitorObject::Name {
            name,
            node: super::misc::local_node_atom(),
        }
    } else {
        let Some((name, node)) =
            name_node_pair(item).filter(|&(_, node)| super::misc::is_local_node(node))
        else {
            return raise_badarg(ctx);
        };
        MonitorObject::Name { name, node }
    };

    install_monitor(ctx, object, false)
}

/// Only the local, monitor-scoped reply alias is supported.
/// # Safety
/// `ctx` must own the caller's live OTP, heap and mailbox state. The terms
/// and their boxed storage must stay readable and unmoved through validation.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_monitor_3(
    ctx: *mut ProcessContext,
    type_term: u64,
    item: u64,
    options: u64,
) -> u64 {
    let Some(pid) = ErlTerm(item).strip_external_bit().as_pid_id() else {
        return raise_badarg(ctx);
    };
    if ErlTerm(type_term).as_atom_id() != Some(crate::atom_table::ATOM_PROCESS) {
        return raise_badarg(ctx);
    }
    let Some(option) = ErlTerm(options).as_cons_ptr() else {
        return raise_badarg(ctx);
    };
    let Some(tuple) = (*option).head.as_boxed_ptr() else {
        return raise_badarg(ctx);
    };
    let atoms = global_atom_table();
    if !(*option).tail.is_nil()
        || *tuple != BoxedHeader::new(BoxedSubtype::Tuple, 2).0
        || !atoms
            .lookup_by_name("alias")
            .is_some_and(|id| ErlTerm(*tuple.add(1)).as_atom_id() == Some(id))
        || !atoms
            .lookup_by_name("demonitor")
            .is_some_and(|id| ErlTerm(*tuple.add(2)).as_atom_id() == Some(id))
    {
        return raise_badarg(ctx);
    }
    install_monitor(ctx, MonitorObject::Pid(pid), true)
}

unsafe fn install_monitor(ctx: *mut ProcessContext, object: MonitorObject, alias: bool) -> u64 {
    use crate::atom_table::{ATOM_DOWN, ATOM_NOPROC, ATOM_PROCESS};

    let self_pid = unsafe { (*ctx).pid };
    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let Some(sched) = scheduler else {
                return raise_badarg(ctx);
            };
            // Bind a name once without holding the registry across the target's
            // monitor lock, which may have to wait for exit cleanup.
            let target = match object {
                MonitorObject::Pid(pid) => Some(pid),
                MonitorObject::Name { name, .. } => {
                    sched.registered_names.read().get(&name).copied()
                }
            };
            if target == Some(self_pid) {
                // BEAM does not register self-monitors, even when resolved by name.
                return unsafe { super::misc::nera_rt_make_ref(ctx) };
            }

            let mon_ref_id = NEXT_REF_ID.fetch_add(1, Ordering::Relaxed);
            let installed = target.filter(|pid| {
                let Some(entry) = sched.process_table.get(pid).map(|r| r.clone()) else {
                    return false;
                };
                // Publish the route before the incoming monitor. If the target
                // closes first, undo the route; otherwise its exit sees both.
                if alias {
                    sched.process_table.open_reply_alias(mon_ref_id, self_pid);
                }
                let installed = entry.add_incoming_monitor(mon_ref_id, self_pid);
                if alias && !installed {
                    sched.process_table.close_reply_alias(mon_ref_id);
                }
                installed
            });

            let ref_term = with_ctx_heap(ctx, |heap| {
                let ptr = heap.alloc_words(REFERENCE_TOTAL_WORDS);
                unsafe {
                    *ptr = ReferenceKind::Ordinary.header().0;
                    *ptr.add(REFERENCE_ID_WORD_INDEX) = mon_ref_id;
                }
                ErlTerm::boxed_unchecked(ptr as *const u64)
            });
            if let Some(pid) = installed {
                let otp = unsafe { &mut *(*ctx).otp_ptr };
                otp.monitors_outgoing
                    .insert(mon_ref_id, OutgoingMonitor { pid, object, alias });
            } else {
                let msg = with_ctx_heap(ctx, |heap| {
                    let object_term = object.term(|fields| heap.alloc_tuple(fields));
                    heap.alloc_tuple(&[
                        ErlTerm::atom(ATOM_DOWN),
                        ref_term,
                        ErlTerm::atom(ATOM_PROCESS),
                        object_term,
                        ErlTerm::atom(ATOM_NOPROC),
                    ])
                });
                let mailbox = unsafe { &mut *(*ctx).mailbox_ptr };
                mailbox.send(msg);
            }
            ref_term.0
        },
    )
}

/// `demonitor(Ref, Options)` — remove a monitor, optionally flushing its
/// notification or reporting whether the monitor was still active.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_demonitor_2(
    ctx: *mut ProcessContext,
    ref_term: u64,
    options: u64,
) -> u64 {
    use crate::atom_table::{ATOM_FALSE, ATOM_TRUE};

    let reference = ErlTerm(ref_term);
    if !reference.is_reference() {
        return raise_badarg(ctx);
    }
    // A resource reference is never a monitor: its payload is another domain,
    // so only an ordinary reference reaches the monitor table.
    let ref_id = ordinary_reference_id(reference);
    let identity = reference_identity(reference);
    let (mut flush, mut info) = (false, false);
    let mut tail = ErlTerm(options);
    if !tail.is_nil() {
        let atoms = global_atom_table();
        let flush_atom = atoms.lookup_by_name("flush");
        let info_atom = atoms.lookup_by_name("info");
        while let Some(cell) = tail.as_cons_ptr() {
            let Some(atom) = (*cell).head.strip_external_bit().as_atom_id() else {
                return raise_badarg(ctx);
            };
            if Some(atom) == flush_atom {
                flush = true;
            } else if Some(atom) == info_atom {
                info = true;
            } else {
                return raise_badarg(ctx);
            }
            tail = (*cell).tail;
        }
        if !tail.is_nil() {
            return raise_badarg(ctx);
        }
    }

    let removed = ref_id.is_some_and(|id| remove_monitor(ctx, id));
    if flush && !removed {
        // Exit propagation removes the monitor and pushes the DOWN under the
        // owner's lock. Compiled code runs under that same lock after draining
        // the inbox, so an already generated DOWN is now in the mailbox.
        let mailbox = &mut *(*ctx).mailbox_ptr;
        mailbox.remove_first_matching(|message| {
            // BEAM flushes the first five-tuple with this reference in the
            // second field, regardless of the notification tag.
            let Some(ptr) = message.as_boxed_ptr() else {
                return false;
            };
            let header = BoxedHeader(*ptr);
            header.subtype() == BOXED_TUPLE
                && header.arity() == 5
                && reference_identity(ErlTerm(*ptr.add(2))) == identity
        });
    }
    ErlTerm::atom(if info && !removed {
        ATOM_FALSE
    } else {
        ATOM_TRUE
    })
    .0
}

/// `demonitor(Ref)` — remove a monitor.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_demonitor(ctx: *mut ProcessContext, ref_term: u64) -> u64 {
    let reference = ErlTerm(ref_term);
    if !reference.is_reference() {
        return raise_badarg(ctx);
    }
    if let Some(ref_id) = ordinary_reference_id(reference) {
        remove_monitor(ctx, ref_id);
    }
    ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
}

/// # Safety
/// `ctx` must own the caller's live OTP state and meet the scheduler accessor's
/// lifetime requirements.
#[inline]
unsafe fn remove_monitor(ctx: *mut ProcessContext, ref_id: crate::process::MonitorRef) -> bool {
    let otp = &mut *(*ctx).otp_ptr;
    let Some(monitor) = otp.monitors_outgoing.remove(&ref_id) else {
        return false;
    };

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            if let Some(sched) = scheduler {
                if monitor.alias {
                    sched.process_table.close_reply_alias(ref_id);
                }
                let proc_arc = sched.process_table.get(&monitor.pid).map(|r| r.clone());
                if let Some(arc) = proc_arc {
                    arc.remove_incoming_monitor(ref_id);
                }
            }
        },
    );
    true
}

/// `process_flag(Flag, Value)` — set a process flag.
///
/// Supported flags: `trap_exit`, `fullsweep_after`, `max_heap_size`,
/// and `priority` (`normal`/`low`, using weighted reduction quanta).
#[no_mangle]
pub unsafe extern "C" fn nera_rt_process_flag(
    ctx: *mut ProcessContext,
    flag: u64,
    value: u64,
) -> u64 {
    let flag_term = ErlTerm(flag);
    let value_term = ErlTerm(value);

    let flag_atom = match flag_term.as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    if global_atom_table().resolve(flag_atom).as_deref() == Some("priority") {
        let value = value_term
            .as_atom_id()
            .and_then(|id| global_atom_table().resolve(id));
        let low = match value.as_deref() {
            Some("normal") => false,
            Some("low") => true,
            _ => return raise_badarg(ctx),
        };
        if ctx.is_null() || unsafe { (*ctx).otp_ptr.is_null() } {
            return raise_badarg(ctx);
        }
        let otp = unsafe { &mut *(*ctx).otp_ptr };
        let previous = if otp.low_priority { "low" } else { "normal" };
        otp.low_priority = low;
        if low {
            unsafe {
                (*ctx).reductions = (*ctx).reductions.min(crate::process::REDUCTION_LIMIT / 8);
            }
        }
        return ErlTerm::atom(global_atom_table().intern(previous)).0;
    }

    if flag_atom == crate::atom_table::ATOM_TRAP_EXIT {
        let otp = unsafe { &mut *(*ctx).otp_ptr };
        let old_val = otp.trap_exit;
        let old_term = if old_val {
            ErlTerm::atom(crate::atom_table::ATOM_TRUE)
        } else {
            ErlTerm::atom(crate::atom_table::ATOM_FALSE)
        };
        otp.trap_exit = value_term.as_atom_id() == Some(crate::atom_table::ATOM_TRUE);
        return old_term.0;
    }

    if flag_atom == crate::atom_table::ATOM_FULLSWEEP_AFTER {
        let Some(n) = fullsweep_after_value(value_term) else {
            return raise_badarg(ctx);
        };
        let heap = unsafe { &mut *(*ctx).heap_ptr };
        let old = heap.set_fullsweep_after(n);
        return ErlTerm::small_int(old as i64).0;
    }

    if flag_atom == crate::atom_table::ATOM_MAX_HEAP_SIZE {
        let atom = |name| ErlTerm::atom(global_atom_table().intern(name));
        let yes = ErlTerm::atom(crate::atom_table::ATOM_TRUE);
        let no = ErlTerm::atom(crate::atom_table::ATOM_FALSE);
        let size_key = atom("size");
        let kill_key = atom("kill");
        let log_key = atom("error_logger");
        let shared_key = atom("include_shared_binaries");
        let size = if value_term.is_map() {
            let get = |key: ErlTerm, default: ErlTerm| unsafe {
                ErlTerm(super::map_ops::nera_rt_map_get_3(
                    ctx, value, key.0, default.0,
                ))
            };
            // This runtime supports its existing kill-on-limit policy only.
            // Reject other policies rather than accepting options without effect.
            if get(kill_key, yes) != yes || get(log_key, yes) != yes || get(shared_key, no) != no {
                return raise_badarg(ctx);
            }
            get(size_key, ErlTerm::nil())
        } else {
            value_term
        };
        let words = match size.as_small_int() {
            Some(v) if v >= 0 => v as usize,
            _ => return raise_badarg(ctx),
        };
        let heap = unsafe { &mut *(*ctx).heap_ptr };
        let old = heap.set_max_heap_size(words);
        return heap
            .alloc_map(MapPairs::new(&[
                [size_key, ErlTerm::small_int(old as i64)],
                [kill_key, yes],
                [log_key, yes],
                [shared_key, no],
            ]))
            .0;
    }

    raise_badarg(ctx)
}

/// `register(Name, Pid)` — register the process `Pid` under atom `Name`.
///
/// Raises `badarg` if:
/// - `Name` is not an atom
/// - `Pid` is not a pid or does not refer to a living process
/// - `Name` is already registered
/// - `Pid` is already registered under a different name
#[no_mangle]
pub unsafe extern "C" fn nera_rt_register(
    ctx: *mut ProcessContext,
    name: u64,
    pid_term: u64,
) -> u64 {
    use crate::atom_table::ATOM_TRUE;

    let name_atom = match ErlTerm(name).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };
    let target_pid = match ErlTerm(pid_term).as_pid_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            // Check that the name is not already registered and that the process
            // is not already registered under a different name.
            {
                let names = sched.registered_names.read();
                if names.contains_key(&name_atom) {
                    return raise_badarg(ctx);
                }
                // Check if this pid is already registered under any name
                if names.values().any(|&p| p == target_pid) {
                    return raise_badarg(ctx);
                }
            }

            // Verify the target process exists and is alive, then set its registered_name.
            // If the target is the calling process, use otp_ptr directly (the worker
            // thread already holds the process Mutex — locking again would deadlock).
            let self_pid = if !ctx.is_null() {
                unsafe { (*ctx).pid }
            } else {
                crate::process::ProcessId::new(0)
            };
            if target_pid == self_pid && !ctx.is_null() {
                let otp = unsafe { &mut *(*ctx).otp_ptr };
                otp.registered_name = Some(name_atom);
            } else {
                let proc_arc = sched.process_table.get(&target_pid).map(|r| r.clone());
                match proc_arc {
                    Some(arc) => {
                        let mut proc = arc.lock_for_runtime();
                        if proc.status() == crate::process::ProcessStatus::Exited {
                            return raise_badarg(ctx);
                        }
                        proc.set_registered_name(name_atom);
                    }
                    None => return raise_badarg(ctx),
                }
            }

            // Insert into the global registry.
            sched.registered_names.write().insert(name_atom, target_pid);

            ErlTerm::atom(ATOM_TRUE).0
        },
    )
}

/// `whereis(Name)` — look up the PID registered under atom `Name`.
/// Returns the PID or `undefined` if not registered.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_whereis(ctx: *mut ProcessContext, name: u64) -> u64 {
    use crate::atom_table::ATOM_UNDEFINED;

    let name_atom = match ErlTerm(name).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return ErlTerm::atom(ATOM_UNDEFINED).0,
            };

            let names = sched.registered_names.read();
            match names.get(&name_atom) {
                Some(&pid) => ErlTerm::pid(pid).0,
                None => ErlTerm::atom(ATOM_UNDEFINED).0,
            }
        },
    )
}

/// `unregister(Name)` — remove the registration for atom `Name`.
/// Raises `badarg` if `Name` is not registered.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_unregister(ctx: *mut ProcessContext, name: u64) -> u64 {
    use crate::atom_table::ATOM_TRUE;

    let name_atom = match ErlTerm(name).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            // Remove from global registry.
            let removed_pid = sched.registered_names.write().remove(&name_atom);
            match removed_pid {
                Some(pid) => {
                    // Clear the process's registered_name field.
                    // If the target is the calling process, use otp_ptr directly
                    // to avoid deadlock (worker already holds process Mutex).
                    let self_pid = if !ctx.is_null() {
                        unsafe { (*ctx).pid }
                    } else {
                        crate::process::ProcessId::new(0)
                    };
                    if pid == self_pid && !ctx.is_null() {
                        let otp = unsafe { &mut *(*ctx).otp_ptr };
                        otp.registered_name = None;
                    } else {
                        if let Some(proc_arc) = sched.process_table.get(&pid).map(|r| r.clone()) {
                            let mut proc = proc_arc.lock_for_runtime();
                            proc.clear_registered_name();
                        }
                    }
                    ErlTerm::atom(ATOM_TRUE).0
                }
                None => raise_badarg(ctx),
            }
        },
    )
}

/// `registered()` — return a list of all registered atom names.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_registered(ctx: *mut ProcessContext) -> u64 {
    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return ErlTerm::nil().0,
            };

            let names = sched.registered_names.read();
            with_ctx_heap(ctx, |heap| {
                let mut list = ErlTerm::nil();
                for &name_atom in names.keys() {
                    list = heap.alloc_cons(ErlTerm::atom(name_atom), list);
                }
                list.0
            })
        },
    )
}

// ---------------------------------------------------------------------------
// process_info support
// ---------------------------------------------------------------------------

/// Process info drawn from the execution state and the entry's monitor registry.
/// Remote messages and dictionary terms are copied under the execution guard
/// into an owned heap, so releasing the guard cannot invalidate the snapshot.
/// Self-query terms already belong to the caller and need no copy.
struct ProcInfoSnapshot {
    // Keep scalar snapshots compact; allocate an owner only for boxed term graphs.
    source_heap: Option<Box<FragmentHeap>>,
    registered_name: Option<u32>,
    group_leader: crate::process::ProcessId,
    low_priority: bool,
    message_queue_len: usize,
    messages: Vec<ErlTerm>,
    links: Vec<crate::process::ProcessId>,
    monitors: Vec<MonitorObject>,
    monitored_by: Vec<crate::process::ProcessId>,
    trap_exit: bool,
    status: &'static str,
    reductions: i64,
    heap_bytes: usize,
    dictionary: Vec<(ErlTerm, ErlTerm)>,
    stacktrace: Vec<crate::process::StackFrame>,
}

impl ProcInfoSnapshot {
    #[inline]
    fn adopt_into(&mut self, heap: &mut ProcessHeap) {
        if let Some(source) = self.source_heap.take() {
            heap.adopt_fragment(*source);
        }
    }
}

enum ProcessInfoUnavailable {
    Dead,
    Busy,
}

unsafe fn gather_process_info_snapshot(
    ctx: *mut ProcessContext,
    target_pid: crate::process::ProcessId,
    copy_messages: bool,
    copy_dictionary: bool,
    copy_stacktrace: bool,
    wait_for_lock: bool,
) -> Result<ProcInfoSnapshot, ProcessInfoUnavailable> {
    let self_pid = if !ctx.is_null() {
        Some(unsafe { (*ctx).pid })
    } else {
        None
    };

    if Some(target_pid) == self_pid {
        // The current worker already holds the caller's execution guard.
        let mailbox = unsafe { (*ctx).mailbox_ptr };
        let (msgs, mlen) = if !mailbox.is_null() {
            let mb = unsafe { &*mailbox };
            (mb.messages().collect::<Vec<_>>(), mb.visible_len())
        } else {
            (Vec::new(), 0)
        };

        let (reg_name, links, monitors_out, trap_exit) = {
            let otp_ptr = unsafe { (*ctx).otp_ptr };
            if !otp_ptr.is_null() {
                let otp = unsafe { &*otp_ptr };
                (
                    otp.registered_name,
                    otp.links.iter().copied().collect::<Vec<_>>(),
                    otp.monitors_outgoing
                        .values()
                        .map(|monitor| monitor.object)
                        .collect(),
                    otp.trap_exit,
                )
            } else {
                (None, vec![], vec![], false)
            }
        };

        let dict = {
            let dp = unsafe { (*ctx).dict_ptr };
            if !dp.is_null() {
                unsafe { (*dp).clone() }
            } else {
                Vec::new()
            }
        };

        let stacktrace = if copy_stacktrace {
            let base = unsafe { (*ctx).stack_base };
            let cursor = unsafe { (*ctx).stack_cursor };
            if !base.is_null() && cursor > base {
                let depth = (cursor as usize - base as usize)
                    / std::mem::size_of::<crate::process::CompactFrame>();
                let frames = unsafe { std::slice::from_raw_parts(base, depth) };
                compact_stacktrace(frames)
                    .take(crate::process::BACKTRACE_DEPTH)
                    .collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let heap_bytes = {
            let hp = unsafe { (*ctx).heap_ptr };
            if !hp.is_null() {
                unsafe { (*hp).bytes_allocated() }
            } else {
                0
            }
        };

        let reductions = unsafe { (*ctx).reductions };
        let (group_leader, monitored_by) = with_sched_from_ctx(ctx, |scheduler| {
            scheduler
                .and_then(|sched| sched.process_table.get(&target_pid).map(|p| p.clone()))
                .map_or_else(
                    || (target_pid, Vec::new()),
                    |entry| (entry.group_leader(), entry.monitored_by()),
                )
        });

        return Ok(ProcInfoSnapshot {
            source_heap: None,
            low_priority: unsafe { (*ctx).otp_ptr.as_ref().is_some_and(|otp| otp.low_priority) },
            group_leader,
            registered_name: reg_name,
            message_queue_len: mlen,
            messages: msgs,
            links,
            monitors: monitors_out,
            monitored_by,
            trap_exit,
            status: "running",
            reductions,
            heap_bytes,
            dictionary: dict,
            stacktrace,
        });
    }

    // Keep the other process's heap stable while taking the snapshot.
    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let arc = scheduler
                .and_then(|sched| {
                    sched
                        .process_table
                        .get(&target_pid)
                        .map(|entry| entry.clone())
                })
                .ok_or(ProcessInfoUnavailable::Dead)?;
            let proc = if wait_for_lock {
                arc.lock_for_runtime()
            } else {
                arc.try_lock_for_runtime()
                    .ok_or(ProcessInfoUnavailable::Busy)?
            };
            let mut snapshot =
                snapshot_remote_process(&proc, copy_messages, copy_dictionary, copy_stacktrace)
                    .ok_or(ProcessInfoUnavailable::Dead)?;
            snapshot.group_leader = arc.group_leader();
            snapshot.monitored_by = arc.monitored_by();
            Ok(snapshot)
        },
    )
}

#[inline]
fn snapshot_remote_process(
    proc: &Process,
    copy_messages: bool,
    copy_dictionary: bool,
    copy_stacktrace: bool,
) -> Option<ProcInfoSnapshot> {
    use crate::process::ProcessStatus;

    let status = match proc.status() {
        ProcessStatus::Ready | ProcessStatus::Running => "running",
        ProcessStatus::Waiting => "waiting",
        // A monitor can receive DOWN before cleanup removes this entry.
        ProcessStatus::Exited => return None,
    };
    let mut source_heap = None;
    let mut copy = |term: ErlTerm| {
        if term.is_immediate() {
            return term;
        }
        let target =
            source_heap.get_or_insert_with(|| Box::new(FragmentHeap::new_with_capacity(64)));
        // SAFETY: the source process is locked through the whole snapshot copy.
        target.copy_term(unsafe { term.borrow(&proc.heap) })
    };
    let messages = if copy_messages {
        proc.mailbox.messages().map(&mut copy).collect()
    } else {
        Vec::new()
    };
    let dictionary = if copy_dictionary {
        proc.dictionary
            .iter()
            .map(|&(key, value)| (copy(key), copy(value)))
            .collect()
    } else {
        Vec::new()
    };
    let stacktrace = if !copy_stacktrace {
        Vec::new()
    } else if proc.context.status == crate::process::STATUS_RECEIVE_WAIT {
        let suspended = proc
            .compact_stack
            .get(..proc.context.receive_stack_depth)
            .unwrap_or_default();
        compact_stacktrace(suspended)
            .take(crate::process::BACKTRACE_DEPTH)
            .collect()
    } else {
        // The snapshot outlives the lock and only needs the MFA and line.
        proc.exception_trace
            .iter()
            .copied()
            .map(crate::process::StackFrame::from)
            .collect()
    };
    Some(ProcInfoSnapshot {
        source_heap,
        group_leader: proc.id,
        low_priority: proc.otp.low_priority,
        registered_name: proc.otp.registered_name,
        message_queue_len: proc.mailbox.visible_len(),
        messages,
        links: proc.otp.links.iter().copied().collect(),
        monitors: proc
            .otp
            .monitors_outgoing
            .values()
            .map(|monitor| monitor.object)
            .collect(),
        monitored_by: Vec::new(),
        trap_exit: proc.otp.trap_exit,
        status,
        reductions: proc.reductions,
        heap_bytes: proc.heap.bytes_allocated(),
        dictionary,
        stacktrace,
    })
}

/// Build the value side of `{Item, Value}` for one item. Returns `None`
/// if `item_name` is not a recognised process_info key.
fn build_process_info_value(
    heap: &mut ProcessHeap,
    item_name: &str,
    snap: &ProcInfoSnapshot,
) -> Option<ErlTerm> {
    use crate::atom_table::{ATOM_FALSE, ATOM_NORMAL, ATOM_PROCESS, ATOM_TRUE};
    let atom_table = crate::atom_table::global_atom_table();

    Some(match item_name {
        "registered_name" => match snap.registered_name {
            Some(n) => ErlTerm::atom(n),
            None => ErlTerm::nil(),
        },
        "message_queue_len" => ErlTerm::small_int(snap.message_queue_len as i64),
        "messages" => {
            let mut list = ErlTerm::nil();
            for &msg in snap.messages.iter().rev() {
                list = heap.alloc_cons(msg, list);
            }
            list
        }
        "links" => {
            let mut list = ErlTerm::nil();
            for &pid in snap.links.iter().rev() {
                list = heap.alloc_cons(ErlTerm::pid(pid), list);
            }
            list
        }
        "monitors" => {
            let mut list = ErlTerm::nil();
            for &monitor in snap.monitors.iter().rev() {
                let object = monitor.term(|fields| heap.alloc_tuple(fields));
                let item = heap.alloc_tuple(&[ErlTerm::atom(ATOM_PROCESS), object]);
                list = heap.alloc_cons(item, list);
            }
            list
        }
        "monitored_by" => {
            let mut list = ErlTerm::nil();
            for &pid in snap.monitored_by.iter().rev() {
                list = heap.alloc_cons(ErlTerm::pid(pid), list);
            }
            list
        }
        "trap_exit" => {
            if snap.trap_exit {
                ErlTerm::atom(ATOM_TRUE)
            } else {
                ErlTerm::atom(ATOM_FALSE)
            }
        }
        "status" => ErlTerm::atom(atom_table.intern(snap.status)),
        "reductions" => ErlTerm::small_int(snap.reductions),
        "heap_size" => ErlTerm::small_int((snap.heap_bytes / 8) as i64),
        "memory" => ErlTerm::small_int(snap.heap_bytes as i64),
        "dictionary" => {
            let mut list = ErlTerm::nil();
            for &(k, v) in snap.dictionary.iter().rev() {
                let t = heap.alloc_tuple(&[k, v]);
                list = heap.alloc_cons(t, list);
            }
            list
        }
        "current_stacktrace" => {
            let line_atom = ErlTerm::atom(ATOM_LINE);
            let mut list = ErlTerm::nil();
            for frame in snap.stacktrace.iter().rev() {
                let line_tuple =
                    heap.alloc_tuple(&[line_atom, ErlTerm::small_int(frame.line as i64)]);
                let info_list = heap.alloc_cons(line_tuple, ErlTerm::nil());
                let frame_tuple = heap.alloc_tuple(&[
                    ErlTerm::atom(frame.module),
                    ErlTerm::atom(frame.function),
                    ErlTerm::small_int(frame.arity as i64),
                    info_list,
                ]);
                list = heap.alloc_cons(frame_tuple, list);
            }
            list
        }
        "group_leader" => ErlTerm::pid(snap.group_leader),
        "priority" => ErlTerm::atom(if snap.low_priority {
            atom_table.intern("low")
        } else {
            ATOM_NORMAL
        }),
        _ => return None,
    })
}

const PROCESS_INFO_ITEMS: &[&str] = &[
    "registered_name",
    "message_queue_len",
    "messages",
    "links",
    "monitors",
    "monitored_by",
    "trap_exit",
    "status",
    "reductions",
    "heap_size",
    "memory",
    "dictionary",
    "current_stacktrace",
    "group_leader",
    "priority",
];

struct ProcessInfoKey {
    atom: ErlTerm,
    name: &'static str,
}

fn resolve_process_info_key(atom: ErlTerm) -> Option<ProcessInfoKey> {
    let name = global_atom_table().resolve(atom.as_atom_id()?)?;
    let name = PROCESS_INFO_ITEMS
        .iter()
        .copied()
        .find(|&item| item == name)?;
    Some(ProcessInfoKey { atom, name })
}

enum ProcessInfoQuery {
    Scalar(ProcessInfoKey),
    List(Vec<ProcessInfoKey>),
}

unsafe fn parse_process_info_query(mut term: ErlTerm) -> Option<ProcessInfoQuery> {
    if !(term.is_nil() || term.is_cons()) {
        return resolve_process_info_key(term).map(ProcessInfoQuery::Scalar);
    }

    let mut keys = Vec::new();
    while let Some(ptr) = term.as_cons_ptr() {
        // SAFETY: the FFI caller keeps the item list live and immutable.
        let cell = unsafe { &*ptr };
        keys.push(resolve_process_info_key(cell.head)?);
        term = cell.tail;
    }
    term.is_nil().then_some(ProcessInfoQuery::List(keys))
}

/// `process_info(Pid, Item)` or `process_info(Pid, [Item, ...])`.
///
/// - Returns `{Item, Value}` for a single item, except that `registered_name`
///   returns `[]` for a live unnamed process.
/// - Returns a list of `{Item, Value}` when called with a list of items.
/// - Returns `undefined` if the process is dead or unknown and the query is valid.
/// - Raises `badarg` if `Pid` is not a pid or the item specification is invalid.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_process_info(
    ctx: *mut ProcessContext,
    pid_term: u64,
    item: u64,
) -> u64 {
    process_info(ctx, pid_term, item, true)
}

/// Diagnostic queries must not wait for unrelated code running in the target.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_try_process_info(
    ctx: *mut ProcessContext,
    pid_term: u64,
    item: u64,
) -> u64 {
    process_info(ctx, pid_term, item, false)
}

unsafe fn process_info(
    ctx: *mut ProcessContext,
    pid_term: u64,
    item: u64,
    wait_for_lock: bool,
) -> u64 {
    use crate::atom_table::{global_atom_table, ATOM_UNDEFINED};

    let Some(target_pid) = ErlTerm(pid_term).as_pid_id() else {
        return raise_badarg(ctx);
    };
    // Invalid items are errors even if the target has already exited.
    let Some(query) = (unsafe { parse_process_info_query(ErlTerm(item)) }) else {
        return raise_badarg(ctx);
    };
    let keys = match &query {
        ProcessInfoQuery::Scalar(key) => std::slice::from_ref(key),
        ProcessInfoQuery::List(keys) => keys.as_slice(),
    };
    let (copy_messages, copy_dictionary, copy_stacktrace) =
        keys.iter()
            .fold((false, false, false), |(msgs, dict, stack), key| {
                (
                    msgs || key.name == "messages",
                    dict || key.name == "dictionary",
                    stack || key.name == "current_stacktrace",
                )
            });
    let mut snap = match gather_process_info_snapshot(
        ctx,
        target_pid,
        copy_messages,
        copy_dictionary,
        copy_stacktrace,
        wait_for_lock,
    ) {
        Ok(snapshot) => snapshot,
        Err(ProcessInfoUnavailable::Dead) => return ErlTerm::atom(ATOM_UNDEFINED).0,
        Err(ProcessInfoUnavailable::Busy) => {
            return ErlTerm::atom(global_atom_table().intern("unavailable")).0
        }
    };

    with_ctx_heap(ctx, |heap| {
        snap.adopt_into(heap);
        match query {
            ProcessInfoQuery::Scalar(key) => {
                if key.name == "registered_name" && snap.registered_name.is_none() {
                    return ErlTerm::nil().0;
                }
                let value = build_process_info_value(heap, key.name, &snap)
                    .expect("process info key has been validated");
                heap.alloc_tuple(&[key.atom, value]).0
            }
            ProcessInfoQuery::List(keys) => {
                let mut result = ErlTerm::nil();
                for key in keys.into_iter().rev() {
                    let value = build_process_info_value(heap, key.name, &snap)
                        .expect("process info key has been validated");
                    let tuple = heap.alloc_tuple(&[key.atom, value]);
                    result = heap.alloc_cons(tuple, result);
                }
                result.0
            }
        }
    })
}

/// `erlang:process_info/1` — return a list of all info tuples for a process.
///
/// Returns a list of `{Item, Value}` tuples covering the standard items.
/// `registered_name` is omitted from the list when the process has no name
/// (matching OTP).
///
/// Returns `undefined` if the process is dead or unknown.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_process_info_1(ctx: *mut ProcessContext, pid_term: u64) -> u64 {
    use crate::atom_table::ATOM_UNDEFINED;

    let pid_erl = ErlTerm(pid_term);
    let target_pid = match pid_erl.as_pid_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    let Ok(mut snap) = gather_process_info_snapshot(ctx, target_pid, true, true, true, true) else {
        return ErlTerm::atom(ATOM_UNDEFINED).0;
    };

    let include_reg_name = snap.registered_name.is_some();
    let atom_table = crate::atom_table::global_atom_table();

    with_ctx_heap(ctx, |heap| {
        snap.adopt_into(heap);
        let mut tuples: Vec<ErlTerm> = Vec::with_capacity(PROCESS_INFO_ITEMS.len());
        for &name in PROCESS_INFO_ITEMS {
            if name == "registered_name" && !include_reg_name {
                continue;
            }
            let value = build_process_info_value(heap, name, &snap)
                .expect("process_info/1 item names are all known to build_process_info_value");
            let key_atom = ErlTerm::atom(atom_table.intern(name));
            tuples.push(heap.alloc_tuple(&[key_atom, value]));
        }

        let mut list = ErlTerm::nil();
        for t in tuples.into_iter().rev() {
            list = heap.alloc_cons(t, list);
        }
        list.0
    })
}

/// `spawn_link(Fun)` — spawn a new process running the given closure and
/// link it to the current process atomically.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_spawn_link_closure(
    ctx: *mut ProcessContext,
    closure_term: u64,
) -> u64 {
    let term = ErlTerm(closure_term);
    if !valid_spawn_closure(term, true) {
        return raise_badarg(ctx);
    }

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            let self_pid = unsafe { (*ctx).pid };
            let Some(pid) = sched.try_next_pid() else {
                return super::helpers::raise_error(
                    ctx,
                    ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).to_raw(),
                );
            };
            let mut process = Process::new(pid);

            init_spawn_closure(&mut process, term);

            // Establish bidirectional link BEFORE injecting
            process.otp.links.insert(self_pid);
            let otp = unsafe { &mut *(*ctx).otp_ptr };
            otp.links.insert(pid);

            let arc = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
            // Newly spawned processes inherit the caller's group leader.
            if !ctx.is_null() {
                if let Some(parent) = sched.process_table.get(&unsafe { (*ctx).pid }) {
                    arc.set_group_leader(parent.group_leader());
                }
            }
            sched.process_table.insert(pid, std::sync::Arc::clone(&arc));
            sched
                .alive_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched
                .runnable_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched.dispatch_to_worker(arc);

            ErlTerm::pid(pid).0
        },
    )
}

/// `spawn_link(Module, Function, Args)` — spawn a new process and link it
/// to the current process atomically.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_spawn_link(
    ctx: *mut ProcessContext,
    mod_atom: u64,
    fun_atom: u64,
    args: u64,
) -> u64 {
    let mod_id = match ErlTerm(mod_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };
    let fun_id = match ErlTerm(fun_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    let entry = match spawn_mfa_entry(mod_id, fun_id, ErlTerm(args)) {
        Some(entry) => entry,
        None => return raise_badarg(ctx),
    };

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            let self_pid = unsafe { (*ctx).pid };

            let Some(pid) = sched.try_next_pid() else {
                return super::helpers::raise_error(
                    ctx,
                    ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).to_raw(),
                );
            };
            let mut process = entry.into_process(pid);

            // Establish bidirectional link BEFORE injecting
            process.otp.links.insert(self_pid);
            let otp = unsafe { &mut *(*ctx).otp_ptr };
            otp.links.insert(pid);

            let arc = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
            // Newly spawned processes inherit the caller's group leader.
            if !ctx.is_null() {
                if let Some(parent) = sched.process_table.get(&unsafe { (*ctx).pid }) {
                    arc.set_group_leader(parent.group_leader());
                }
            }
            sched.process_table.insert(pid, std::sync::Arc::clone(&arc));
            sched
                .alive_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched
                .runnable_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched.dispatch_to_worker(arc);

            ErlTerm::pid(pid).0
        },
    )
}

/// `spawn_monitor(Fun)` — spawn a new process from a closure and establish
/// a monitor from the caller, atomically. Returns `{Pid, Ref}`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_spawn_monitor_closure(
    ctx: *mut ProcessContext,
    closure_term: u64,
) -> u64 {
    use crate::term::{BoxedHeader, REFERENCE_ID_WORD_INDEX, REFERENCE_TOTAL_WORDS};

    let term = ErlTerm(closure_term);
    if !valid_spawn_closure(term, true) {
        return raise_badarg(ctx);
    }

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            let self_pid = unsafe { (*ctx).pid };
            let Some(pid) = sched.try_next_pid() else {
                return super::helpers::raise_error(
                    ctx,
                    ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).to_raw(),
                );
            };
            let mut process = Process::new(pid);

            init_spawn_closure(&mut process, term);

            // Create monitor ref
            let mon_ref_id = NEXT_REF_ID.fetch_add(1, Ordering::Relaxed);

            let arc = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
            arc.add_incoming_monitor(mon_ref_id, self_pid);
            let otp = unsafe { &mut *(*ctx).otp_ptr };
            otp.monitors_outgoing
                .insert(mon_ref_id, OutgoingMonitor::by_pid(pid));

            // Newly spawned processes inherit the caller's group leader.
            if !ctx.is_null() {
                if let Some(parent) = sched.process_table.get(&unsafe { (*ctx).pid }) {
                    arc.set_group_leader(parent.group_leader());
                }
            }
            sched.process_table.insert(pid, std::sync::Arc::clone(&arc));
            sched
                .alive_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched
                .runnable_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched.dispatch_to_worker(arc);

            // Return {Pid, Ref} tuple on caller's heap
            let pid_term = ErlTerm::pid(pid);
            let ref_term = with_ctx_heap(ctx, |heap| {
                let ptr = heap.alloc_words(REFERENCE_TOTAL_WORDS);
                unsafe {
                    *ptr = BoxedHeader::new(crate::term::BoxedSubtype::Reference, 0).0;
                    *ptr.add(REFERENCE_ID_WORD_INDEX) = mon_ref_id;
                }
                ErlTerm::boxed_unchecked(ptr as *const u64)
            });

            with_ctx_heap(ctx, |heap| heap.alloc_tuple(&[pid_term, ref_term]).0)
        },
    )
}

/// `spawn_monitor(Module, Function, Args)` — spawn a new process and
/// establish a monitor from the caller, atomically. Returns `{Pid, Ref}`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_spawn_monitor(
    ctx: *mut ProcessContext,
    mod_atom: u64,
    fun_atom: u64,
    args: u64,
) -> u64 {
    use crate::term::{BoxedHeader, REFERENCE_ID_WORD_INDEX, REFERENCE_TOTAL_WORDS};
    let mod_id = match ErlTerm(mod_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };
    let fun_id = match ErlTerm(fun_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    let entry = match spawn_mfa_entry(mod_id, fun_id, ErlTerm(args)) {
        Some(entry) => entry,
        None => return raise_badarg(ctx),
    };

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            let self_pid = unsafe { (*ctx).pid };

            let Some(pid) = sched.try_next_pid() else {
                return super::helpers::raise_error(
                    ctx,
                    ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).to_raw(),
                );
            };
            let process = entry.into_process(pid);

            // Create monitor ref
            let mon_ref_id = NEXT_REF_ID.fetch_add(1, Ordering::Relaxed);

            let arc = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
            arc.add_incoming_monitor(mon_ref_id, self_pid);
            let otp = unsafe { &mut *(*ctx).otp_ptr };
            otp.monitors_outgoing
                .insert(mon_ref_id, OutgoingMonitor::by_pid(pid));

            // Newly spawned processes inherit the caller's group leader.
            if !ctx.is_null() {
                if let Some(parent) = sched.process_table.get(&unsafe { (*ctx).pid }) {
                    arc.set_group_leader(parent.group_leader());
                }
            }
            sched.process_table.insert(pid, std::sync::Arc::clone(&arc));
            sched
                .alive_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched
                .runnable_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched.dispatch_to_worker(arc);

            // Return {Pid, Ref} tuple on caller's heap
            let pid_term = ErlTerm::pid(pid);
            let ref_term = with_ctx_heap(ctx, |heap| {
                let ptr = heap.alloc_words(REFERENCE_TOTAL_WORDS);
                unsafe {
                    *ptr = BoxedHeader::new(crate::term::BoxedSubtype::Reference, 0).0;
                    *ptr.add(REFERENCE_ID_WORD_INDEX) = mon_ref_id;
                }
                ErlTerm::boxed_unchecked(ptr as *const u64)
            });

            with_ctx_heap(ctx, |heap| heap.alloc_tuple(&[pid_term, ref_term]).0)
        },
    )
}

/// erlang:is_process_alive/1 — check if a process is alive.
///
/// Read the published exit state: 'EXIT' or 'DOWN' can arrive before the
/// worker removes the table entry. Monitor installation uses the incoming
/// registry lock, which stays held from exit publication through the drain.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_is_process_alive(ctx: *mut ProcessContext, term: u64) -> u64 {
    let pid_id = match ErlTerm(term).as_pid_id() {
        Some(id) => id,
        None => return ErlTerm::atom(crate::atom_table::ATOM_FALSE).0,
    };
    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let alive = match scheduler {
                Some(sched) => sched.process_table.get(&pid_id).is_some_and(|entry| {
                    entry.published_status() != crate::process::ASTATUS_EXITED
                }),
                None => false,
            };
            if alive {
                ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
            } else {
                ErlTerm::atom(crate::atom_table::ATOM_FALSE).0
            }
        },
    )
}

/// erlang:exit/2 — send an exit signal, yielding immediately for a fatal self-signal.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_exit_2(
    ctx: *mut ProcessContext,
    pid_term: u64,
    reason: u64,
) -> u64 {
    let target_pid = match ErlTerm(pid_term).as_pid_id() {
        Some(id) => id,
        None => return raise_error(ctx, ErlTerm::atom(crate::atom_table::ATOM_BADARG).0),
    };
    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            if let Some(sched) = scheduler {
                let entry = sched.process_table.get(&target_pid).map(|r| r.clone());
                if let Some(entry) = entry {
                    // Send EXIT signal via inbox (preserves FIFO ordering)
                    let self_pid = if !ctx.is_null() {
                        unsafe { (*ctx).pid }
                    } else {
                        crate::process::ProcessId::new(0)
                    };
                    let exit_msg = with_ctx_heap(ctx, |heap| {
                        let exit_atom = ErlTerm::atom(crate::atom_table::ATOM_EXIT_SIGNAL);
                        let from_pid = ErlTerm::pid(self_pid);
                        heap.alloc_tuple(&[exit_atom, from_pid, ErlTerm(reason)])
                    });
                    let self_signal = !ctx.is_null() && target_pid == self_pid;
                    let trap_exit = self_signal && unsafe { (*(*ctx).otp_ptr).trap_exit };
                    let reason_atom = ErlTerm(reason).as_atom_id();
                    let fatal_self = self_signal
                        && (!trap_exit || reason_atom == Some(crate::atom_table::ATOM_KILL));
                    let fragment = crate::message::MessageFragment::from_term(exit_msg);
                    entry
                        .inbox
                        .push(crate::message::MessageFragment::ExitSignal {
                            message: Box::new(fragment),
                            normal_self_exit: fatal_self
                                && reason_atom == Some(crate::atom_table::ATOM_NORMAL),
                        });
                    if fatal_self {
                        // Return to the scheduler before the next expression.
                        // It consumes the queued signal before resuming any
                        // caller, so neither catch nor after can intercept it.
                        unsafe {
                            (*ctx).status = crate::process::STATUS_YIELD;
                        }
                    }
                    // Try waking the process. try_wake() handles receive-waiting
                    // (ASTATUS_WAITING), try_wake_io() handles IO-waiting
                    // (ASTATUS_IO_WAIT). Only one CAS can succeed.
                    // The worker cancels the receive timer; see nera_rt_send_message.
                    // An ignored signal returns the process to its wait, which
                    // keeps its timer.
                    if entry.try_wake() || entry.try_wake_io() {
                        sched
                            .runnable_count
                            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                        sched.dispatch_to_worker(entry);
                    }
                }
            }
            ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
        },
    )
}

/// `erlang:hibernate(Module, Function, Args)` — shrink process to zero heap
/// and suspend until a message arrives, then call `M:F(A)`.
///
/// Raises `badarg` in the caller when `Module` or `Function` is not an atom or
/// `Args` is not a proper list. Otherwise it never returns to the caller: it
/// sets `STATUS_HIBERNATE`, which the scheduler handles specially.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_hibernate(
    ctx: *mut ProcessContext,
    mod_atom: u64,
    fun_atom: u64,
    args: u64,
) -> u64 {
    let mod_id = match ErlTerm(mod_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };
    let fun_id = match ErlTerm(fun_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    let Some(arg_terms) = (unsafe { mfa_arg_terms(ErlTerm(args)) }) else {
        return raise_badarg(ctx);
    };

    // Store MFA in thread-local for the scheduler to pick up.
    // This is safe because we're in the worker thread and the scheduler
    // reads it immediately after run_slice returns.
    HIBERNATE_MFA.with(|cell| {
        *cell.borrow_mut() = Some((mod_id, fun_id, arg_terms));
    });

    unsafe {
        (*ctx).status = crate::process::STATUS_HIBERNATE;
    }

    // Return value doesn't matter — hibernate never returns to caller.
    ErlTerm::nil().0
}

thread_local! {
    /// Thread-local storage for hibernate MFA, set by `nera_rt_hibernate`
    /// and consumed by the scheduler in the same worker thread.
    pub static HIBERNATE_MFA: RefCell<Option<(u32, u32, Vec<ErlTerm>)>> = const { RefCell::new(None) };
}

/// `spawn_opt(Fun, Opts)` — spawn a process from a closure with options.
/// Options: `link`, `monitor`, `{fullsweep_after, N}`, `{max_heap_size, N}`, `{min_heap_size, N}`
/// Returns `{Pid, Ref}` if `monitor` is in opts, else `Pid`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_spawn_opt_closure(
    ctx: *mut ProcessContext,
    closure_term: u64,
    opts_term: u64,
) -> u64 {
    let term = ErlTerm(closure_term);
    if !valid_spawn_closure(term, false) {
        return raise_badarg(ctx);
    }

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            let self_pid = unsafe { (*ctx).pid };

            // Parse options early so min_heap_size is available for process creation
            let Ok(opts) = parse_spawn_opts(ErlTerm(opts_term)) else {
                return raise_badarg(ctx);
            };

            let Some(pid) = sched.try_next_pid() else {
                return super::helpers::raise_error(
                    ctx,
                    ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).to_raw(),
                );
            };
            let mut process = if let Some(min_words) = opts.min_heap_size {
                Process::new_with_heap_size(pid, min_words)
            } else {
                Process::new(pid)
            };

            init_spawn_closure(&mut process, term);

            // Apply heap options
            if let Some(n) = opts.fullsweep_after {
                process.heap.set_fullsweep_after(n);
            }
            if let Some(n) = opts.max_heap_size {
                process.heap.set_max_heap_size(n);
            }

            // Link
            if opts.link {
                process.otp.links.insert(self_pid);
                let otp = unsafe { &mut *(*ctx).otp_ptr };
                otp.links.insert(pid);
            }

            let arc = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
            let mon_ref_id = if opts.monitor {
                let ref_id = NEXT_REF_ID.fetch_add(1, Ordering::Relaxed);
                arc.add_incoming_monitor(ref_id, self_pid);
                let otp = unsafe { &mut *(*ctx).otp_ptr };
                otp.monitors_outgoing
                    .insert(ref_id, OutgoingMonitor::by_pid(pid));
                Some(ref_id)
            } else {
                None
            };

            // Newly spawned processes inherit the caller's group leader.
            if !ctx.is_null() {
                if let Some(parent) = sched.process_table.get(&unsafe { (*ctx).pid }) {
                    arc.set_group_leader(parent.group_leader());
                }
            }
            sched.process_table.insert(pid, std::sync::Arc::clone(&arc));
            sched
                .alive_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched
                .runnable_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched.dispatch_to_worker(arc);

            let pid_term = ErlTerm::pid(pid);

            if let Some(ref_id) = mon_ref_id {
                use crate::term::{REFERENCE_ID_WORD_INDEX, REFERENCE_TOTAL_WORDS};
                let ref_term = with_ctx_heap(ctx, |heap| {
                    let ptr = heap.alloc_words(REFERENCE_TOTAL_WORDS);
                    unsafe {
                        *ptr = BoxedHeader::new(crate::term::BoxedSubtype::Reference, 0).0;
                        *ptr.add(REFERENCE_ID_WORD_INDEX) = ref_id;
                    }
                    ErlTerm::boxed_unchecked(ptr as *const u64)
                });
                with_ctx_heap(ctx, |heap| heap.alloc_tuple(&[pid_term, ref_term]).0)
            } else {
                pid_term.0
            }
        },
    )
}

/// `spawn_opt(M, F, A, Opts)` — spawn a process with options.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_spawn_opt(
    ctx: *mut ProcessContext,
    mod_atom: u64,
    fun_atom: u64,
    args: u64,
    opts_term: u64,
) -> u64 {
    let mod_id = match ErlTerm(mod_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };
    let fun_id = match ErlTerm(fun_atom).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    let entry = match spawn_mfa_entry(mod_id, fun_id, ErlTerm(args)) {
        Some(entry) => entry,
        None => return raise_badarg(ctx),
    };

    with_sched_from_ctx(
        ctx,
        #[inline(always)]
        |scheduler| {
            let sched = match scheduler {
                Some(s) => s,
                None => return raise_badarg(ctx),
            };

            let self_pid = unsafe { (*ctx).pid };

            // Parse options early so min_heap_size is available for process creation
            let Ok(opts) = parse_spawn_opts(ErlTerm(opts_term)) else {
                return raise_badarg(ctx);
            };

            let Some(pid) = sched.try_next_pid() else {
                return super::helpers::raise_error(
                    ctx,
                    ErlTerm::atom(crate::atom_table::ATOM_SYSTEM_LIMIT).to_raw(),
                );
            };
            let mut process = Process::new(pid);
            if let Some(min_words) = opts.min_heap_size {
                process.heap = ProcessHeap::new_with_capacity(min_words);
            }

            // Apply heap options
            if let Some(n) = opts.fullsweep_after {
                process.heap.set_fullsweep_after(n);
            }
            if let Some(n) = opts.max_heap_size {
                process.heap.set_max_heap_size(n);
            }
            unsafe {
                entry.init(&mut process);
            }

            // Link
            if opts.link {
                process.otp.links.insert(self_pid);
                let otp = unsafe { &mut *(*ctx).otp_ptr };
                otp.links.insert(pid);
            }

            let arc = std::sync::Arc::new(crate::process::ProcessEntry::new(process));
            let mon_ref_id = if opts.monitor {
                let ref_id = NEXT_REF_ID.fetch_add(1, Ordering::Relaxed);
                arc.add_incoming_monitor(ref_id, self_pid);
                let otp = unsafe { &mut *(*ctx).otp_ptr };
                otp.monitors_outgoing
                    .insert(ref_id, OutgoingMonitor::by_pid(pid));
                Some(ref_id)
            } else {
                None
            };

            // Newly spawned processes inherit the caller's group leader.
            if !ctx.is_null() {
                if let Some(parent) = sched.process_table.get(&unsafe { (*ctx).pid }) {
                    arc.set_group_leader(parent.group_leader());
                }
            }
            sched.process_table.insert(pid, std::sync::Arc::clone(&arc));
            sched
                .alive_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched
                .runnable_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            sched.dispatch_to_worker(arc);

            let pid_term = ErlTerm::pid(pid);

            if let Some(ref_id) = mon_ref_id {
                use crate::term::{REFERENCE_ID_WORD_INDEX, REFERENCE_TOTAL_WORDS};
                let ref_term = with_ctx_heap(ctx, |heap| {
                    let ptr = heap.alloc_words(REFERENCE_TOTAL_WORDS);
                    unsafe {
                        *ptr = BoxedHeader::new(crate::term::BoxedSubtype::Reference, 0).0;
                        *ptr.add(REFERENCE_ID_WORD_INDEX) = ref_id;
                    }
                    ErlTerm::boxed_unchecked(ptr as *const u64)
                });
                with_ctx_heap(ctx, |heap| heap.alloc_tuple(&[pid_term, ref_term]).0)
            } else {
                pid_term.0
            }
        },
    )
}

/// Parsed spawn options. Construction succeeds only for a proper options list.
#[derive(Default, Debug)]
struct SpawnOpts {
    link: bool,
    monitor: bool,
    fullsweep_after: Option<u32>,
    max_heap_size: Option<usize>,
    min_heap_size: Option<usize>,
}

#[derive(Debug)]
struct InvalidSpawnOptions;

#[inline]
fn fullsweep_after_value(term: ErlTerm) -> Option<u32> {
    u32::try_from(term.as_small_int()?).ok()
}

/// Parse a proper list and check numeric domains before creating a process.
///
/// # Safety
/// The complete options graph must remain live, initialized and unmoved by GC
/// for this call. No references into it are retained in the parsed result.
unsafe fn parse_spawn_opts(opts: ErlTerm) -> Result<SpawnOpts, InvalidSpawnOptions> {
    let mut result = SpawnOpts::default();
    let mut current = opts;
    while current.is_cons() {
        let ptr = current.as_cons_ptr().ok_or(InvalidSpawnOptions)?;
        let head = (*ptr).head;
        current = (*ptr).tail;

        if let Some(atom_id) = head.as_atom_id() {
            if atom_id == crate::atom_table::ATOM_LINK {
                result.link = true;
                continue;
            }
            if atom_id == crate::atom_table::ATOM_MONITOR_OPT {
                result.monitor = true;
                continue;
            }
            return Err(InvalidSpawnOptions);
        }

        let bptr = head.as_boxed_ptr().ok_or(InvalidSpawnOptions)?;
        let hdr = BoxedHeader(*bptr);
        if hdr.subtype() != BOXED_TUPLE || hdr.arity() != 2 {
            return Err(InvalidSpawnOptions);
        }
        let key = ErlTerm(*bptr.add(1))
            .as_atom_id()
            .ok_or(InvalidSpawnOptions)?;
        let value = ErlTerm(*bptr.add(2));
        if key == crate::atom_table::ATOM_FULLSWEEP_AFTER {
            result.fullsweep_after = Some(fullsweep_after_value(value).ok_or(InvalidSpawnOptions)?);
        } else {
            let words = usize::try_from(value.as_small_int().ok_or(InvalidSpawnOptions)?)
                .map_err(|_| InvalidSpawnOptions)?;
            if key == crate::atom_table::ATOM_MAX_HEAP_SIZE {
                result.max_heap_size = Some(words);
            } else if key == crate::atom_table::ATOM_MIN_HEAP_SIZE {
                result.min_heap_size = Some(words);
            } else {
                return Err(InvalidSpawnOptions);
            }
        }
    }
    if !current.is_nil() {
        return Err(InvalidSpawnOptions);
    }
    Ok(result)
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn spawn_options_require_proper_lists_and_checked_domains() {
        let mut heap = ProcessHeap::new();
        let key = ErlTerm::atom(crate::atom_table::ATOM_FULLSWEEP_AFTER);
        let maximum = heap.alloc_tuple(&[key, ErlTerm::small_int(u32::MAX as i64)]);
        let overflow = heap.alloc_tuple(&[key, ErlTerm::small_int(u32::MAX as i64 + 1)]);
        let valid = heap.alloc_cons(maximum, ErlTerm::nil());
        let invalid = heap.alloc_cons(overflow, ErlTerm::nil());
        let improper = heap.alloc_cons(maximum, ErlTerm::small_int(7));
        // SAFETY: all reachable terms are initialized and remain live in heap.
        unsafe {
            assert_eq!(
                parse_spawn_opts(valid).unwrap().fullsweep_after,
                Some(u32::MAX)
            );
            assert!(parse_spawn_opts(invalid).is_err());
            assert!(parse_spawn_opts(improper).is_err());
            assert!(parse_spawn_opts(key).is_err());
            assert!(parse_spawn_opts(ErlTerm::nil()).is_ok());
        }
    }

    #[test]
    fn remote_snapshot_survives_source_collection_and_drop() {
        let mut source = Process::new(crate::process::ProcessId::new(101));
        let term = source.heap.alloc_binary(b"snapshot payload");
        source.mailbox.send(term);
        source.dictionary.push((ErlTerm::atom(0), term));
        let mut snapshot = snapshot_remote_process(&source, true, true, false).unwrap();
        assert_ne!(snapshot.messages[0], term);
        unsafe { source.heap.collect_full(&mut []) };
        drop(source);
        let mut target = ProcessHeap::new();
        snapshot.adopt_into(&mut target);
        let message = snapshot.messages[0];
        let value = snapshot.dictionary[0].1;
        drop(snapshot);
        // SAFETY: adoption moved the independent snapshot storage to target.
        for term in [message, value] {
            assert_eq!(
                unsafe { term.borrow(&target) }.binary_bytes(),
                Some(&b"snapshot payload"[..])
            );
        }
    }
}

#[cfg(test)]
mod delivery_timer_tests {
    use super::*;
    use crate::process::{ProcessId, ProcessState, WaitReason, ASTATUS_READY};
    use crate::scheduler::SchedulerHandle;
    use std::sync::atomic::{AtomicI64, AtomicU32};

    // Cowlib's cow_cookie EUnit suite hung natively in a few runs out of a
    // hundred. A sender cancelled the receiver's receive timer after queueing
    // the receiver. By then the receiver could have run into a later
    // `receive ... after`, whose timer the cancel removed, so it never timed out.
    #[test]
    fn delivery_leaves_the_receive_timer_to_the_worker() {
        #[cfg(reactor_supported)]
        let (reactor, reactor_thread) = crate::reactor::spawn_reactor();
        let owner = Arc::new(SchedulerHandle {
            injector: Arc::new(crossbeam_deque::Injector::new()),
            process_table: Arc::new(crate::scheduler::ProcessRegistry::default()),
            next_pid: Arc::new(crate::process::ProcessIdAllocator::starting_at(2)),
            runnable_count: Arc::new(AtomicI64::new(0)),
            alive_count: Arc::new(AtomicI64::new(1)),
            registered_names: Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            timer_wheel: Arc::new(crate::timer::TimerWheel::new()),
            worker_notify: Arc::new((parking_lot::Mutex::new(()), parking_lot::Condvar::new())),
            io_pool: Arc::new(crate::io_pool::IoPool::new(1)),
            #[cfg(reactor_supported)]
            reactor: reactor.clone(),
            worker_inboxes: Arc::new(Vec::new()),
            num_workers: 0,
            worker_threads: Arc::new(Vec::new()),
            dispatch_rr: AtomicU32::new(0),
            parked: std::sync::Arc::new(crate::scheduler::ParkedWorkers::new(1)),
        });
        // A receiver waiting in `receive ... after`, with its timer registered.
        let receiver = ProcessId::new(4_242);
        let entry = Arc::new(ProcessEntry::new(Process::new(receiver)));
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::Receive {
                timeout_deadline_ms: Some(10),
            }));
        owner.process_table.insert(receiver, Arc::clone(&entry));
        owner.timer_wheel.insert(10, receiver);

        let mut sender = ProcessContext::new(ProcessId::new(1));
        sender.runtime = Arc::as_ptr(&owner);
        let message = ErlTerm::atom(crate::atom_table::ATOM_OK).0;
        // SAFETY: the sender context and its scheduler outlive the call; the
        // message is an immediate, so no sender heap is read.
        unsafe { nera_rt_send_message(&mut sender, ErlTerm::pid(receiver).0, message) };

        assert_eq!(entry.published_status(), ASTATUS_READY);
        assert_eq!(owner.runnable_count.load(Ordering::Acquire), 1);
        assert!(matches!(
            owner.injector.steal(),
            crossbeam_deque::Steal::Success(_)
        ));
        assert!(
            owner.timer_wheel.has_pending_for(receiver),
            "the worker that runs the receiver cancels its timer, not the sender"
        );
        #[cfg(reactor_supported)]
        {
            reactor.shutdown();
            reactor_thread.join().unwrap();
        }
    }
}

#[cfg(test)]
mod delivery_order_tests {
    use super::*;
    use crate::process::{ProcessId, ProcessState, WaitReason};
    use crate::scheduler::SchedulerHandle;
    use std::sync::atomic::{AtomicI64, AtomicU32};

    // The receive_nil_message end-to-end test sometimes got [[], [], e]
    // instead of [[], e, []] on macOS arm64. A sender's first message went to
    // the inbox of a running receiver. The receiver's worker then published
    // its receive wait and released the lock, so the sender's second message
    // took the direct path into the mailbox. The first one left the inbox
    // only on the receiver's next run, behind the second.
    fn received_after_two_sends(send: impl Fn(&mut ProcessContext, ProcessId, i64)) -> Vec<i64> {
        #[cfg(reactor_supported)]
        let (reactor, reactor_thread) = crate::reactor::spawn_reactor();
        let owner = Arc::new(SchedulerHandle {
            injector: Arc::new(crossbeam_deque::Injector::new()),
            process_table: Arc::new(crate::scheduler::ProcessRegistry::default()),
            next_pid: Arc::new(crate::process::ProcessIdAllocator::starting_at(2)),
            runnable_count: Arc::new(AtomicI64::new(0)),
            alive_count: Arc::new(AtomicI64::new(1)),
            registered_names: Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            timer_wheel: Arc::new(crate::timer::TimerWheel::new()),
            worker_notify: Arc::new((parking_lot::Mutex::new(()), parking_lot::Condvar::new())),
            io_pool: Arc::new(crate::io_pool::IoPool::new(1)),
            #[cfg(reactor_supported)]
            reactor: reactor.clone(),
            worker_inboxes: Arc::new(Vec::new()),
            num_workers: 0,
            worker_threads: Arc::new(Vec::new()),
            dispatch_rr: AtomicU32::new(0),
            parked: std::sync::Arc::new(crate::scheduler::ParkedWorkers::new(1)),
        });
        let receiver = ProcessId::new(4_243);
        let entry = Arc::new(ProcessEntry::new(Process::new(receiver)));
        owner.process_table.insert(receiver, Arc::clone(&entry));
        let mut sender = ProcessContext::new(ProcessId::new(1));
        sender.runtime = Arc::as_ptr(&owner);
        // Forget any entry an earlier test on this thread cached for the PID.
        SEND_CACHE.with(|cache| *cache.borrow_mut() = None);

        // The receiver is running, so the first message waits in its inbox.
        entry.lock_for_runtime().transition(ProcessState::Running);
        send(&mut sender, receiver, 1);
        assert_eq!(entry.inbox.len(), 1);
        // Its worker publishes the receive wait and releases the lock while
        // the first message is still in the inbox.
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::Receive {
                timeout_deadline_ms: None,
            }));
        send(&mut sender, receiver, 2);

        // The receiver's next run drains its inbox into the mailbox.
        let mut proc = entry.lock_for_runtime();
        proc.drain_inbox();
        let received = proc
            .mailbox
            .messages()
            .map(|message| {
                let number = match message.as_boxed_ptr() {
                    // SAFETY: a boxed message is a 2-tuple on the heap of the
                    // receiver, which stays locked and alive here.
                    Some(tuple) => ErlTerm(unsafe { *tuple.add(2) }),
                    None => message,
                };
                number.as_small_int().expect("a numbered message")
            })
            .collect();
        drop(proc);
        #[cfg(reactor_supported)]
        {
            reactor.shutdown();
            reactor_thread.join().unwrap();
        }
        received
    }

    #[test]
    fn a_later_message_does_not_overtake_a_queued_one() {
        let received = received_after_two_sends(|sender, receiver, n| {
            // SAFETY: the sender context and its scheduler outlive the call;
            // the message is an immediate, so no sender heap is read.
            unsafe {
                nera_rt_send_message(sender, ErlTerm::pid(receiver).0, ErlTerm::small_int(n).0)
            };
        });
        assert_eq!(received, [1, 2]);
    }

    #[test]
    fn a_later_tuple_does_not_overtake_a_queued_one() {
        let received = received_after_two_sends(|sender, receiver, n| {
            let tag = ErlTerm::atom(crate::atom_table::ATOM_OK).0;
            // SAFETY: as above; both tuple elements are immediates.
            unsafe {
                nera_rt_send_tuple(
                    sender,
                    ErlTerm::pid(receiver).0,
                    2,
                    tag,
                    ErlTerm::small_int(n).0,
                    0,
                    0,
                )
            };
        });
        assert_eq!(received, [1, 2]);
    }
}

#[cfg(test)]
mod send_tuple_tests {
    use super::*;

    #[test]
    fn direct_tuple_copy_does_not_borrow_sender_heap() {
        let mut sender = ProcessHeap::new();
        let binary = sender.alloc_binary_auto(&[42; 4096]);
        let list = sender.alloc_cons(binary, ErlTerm::nil());
        let mut receiver = ProcessHeap::new();
        let tuple = unsafe { build_tuple_on_heap(&mut receiver, 2, &[list.0, list.0, 0, 0], true) };
        let ptr = tuple.as_boxed_ptr().unwrap();
        let first = ErlTerm(unsafe { *ptr.add(1) });
        // Fail before freeing sender: the pre-fix failure never reads dangling data.
        assert_ne!(
            first, list,
            "receiver must own its copy of the sender's list"
        );
        assert_eq!(
            first,
            ErlTerm(unsafe { *ptr.add(2) }),
            "preserve shared children"
        );
        let received_binary = unsafe { (*first.as_cons_ptr().unwrap()).head };
        assert_ne!(
            received_binary, binary,
            "binary descriptors must be receiver-owned"
        );
        drop(sender);
        let mut roots = [tuple];
        unsafe {
            receiver.collect_full(&mut roots);
        }
        let ptr = roots[0].as_boxed_ptr().unwrap();
        let first = ErlTerm(unsafe { *ptr.add(1) });
        assert_eq!(first, ErlTerm(unsafe { *ptr.add(2) }));
        let binary = unsafe { (*first.as_cons_ptr().unwrap()).head };
        assert_eq!(
            unsafe { binary.borrow(&receiver) }.binary_bytes(),
            Some(&[42; 4096][..])
        );
    }

    #[test]
    fn self_tuple_send_keeps_sender_children_and_return_value() {
        let mut heap = ProcessHeap::new();
        let list = heap.alloc_cons(ErlTerm::small_int(7), ErlTerm::nil());
        let mut mailbox = crate::process::Mailbox::new();
        let mut context = ProcessContext::new(crate::process::ProcessId::new(1));
        context.heap_ptr = &mut heap;
        context.mailbox_ptr = &mut mailbox;
        let result = ErlTerm(unsafe {
            nera_rt_send_tuple(
                &mut context,
                ErlTerm::pid(crate::process::ProcessId::new(1)).0,
                2,
                list.0,
                list.0,
                0,
                0,
            )
        });
        assert_eq!(mailbox.get(0), result);
        let ptr = result.as_boxed_ptr().unwrap();
        assert_eq!(ErlTerm(unsafe { *ptr.add(1) }), list);
        assert_eq!(ErlTerm(unsafe { *ptr.add(2) }), list);
    }
}

/// Return the current process's group leader without acquiring any process lock.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_group_leader(ctx: *mut ProcessContext) -> u64 {
    if ctx.is_null() {
        return raise_badarg(ctx);
    }
    let pid = unsafe { (*ctx).pid };
    with_sched_from_ctx(ctx, |scheduler| {
        scheduler
            .and_then(|s| {
                s.process_table
                    .get(&pid)
                    .map(|p| ErlTerm::pid(p.group_leader()).0)
            })
            .unwrap_or_else(|| raise_badarg(ctx))
    })
}

/// Assign the group leader of a live local process.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_group_leader_2(
    ctx: *mut ProcessContext,
    leader: u64,
    target: u64,
) -> u64 {
    let (Some(leader), Some(target)) = (ErlTerm(leader).as_pid_id(), ErlTerm(target).as_pid_id())
    else {
        return raise_badarg(ctx);
    };
    with_sched_from_ctx(ctx, |scheduler| {
        let Some(scheduler) = scheduler else {
            return raise_badarg(ctx);
        };
        let Some(leader_entry) = scheduler.process_table.get(&leader) else {
            return raise_badarg(ctx);
        };
        let Some(target_entry) = scheduler.process_table.get(&target) else {
            return raise_badarg(ctx);
        };
        if leader_entry.published_status() == crate::process::ASTATUS_EXITED
            || target_entry.published_status() == crate::process::ASTATUS_EXITED
        {
            return raise_badarg(ctx);
        }
        target_entry.set_group_leader(leader);
        ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
    })
}

#[cfg(test)]
mod garbage_collect_tests {
    use super::*;
    use crate::binary::BinaryData;
    use crate::process::{ProcessId, STATUS_OK, STATUS_YIELD};

    #[test]
    fn worker_fulfils_explicit_gc_before_resuming_caller() {
        // NERA-21 F3: cow_hpack's GC must reclaim unreachable old backing
        // storage through the real worker, before resuming its caller. A BIF
        // success stub or a removed worker safe-point call must fail this test.
        use crate::binary::BinaryData;
        use crate::process::ProcessContext;
        use crate::scheduler::Scheduler;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{Mutex, Weak};

        static DEAD: Mutex<Option<Weak<BinaryData>>> = Mutex::new(None);
        static OBSERVED: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn observe(ctx: *mut ProcessContext, _: *const u64, _: u32) {
            let freed = DEAD.lock().unwrap().as_ref().unwrap().upgrade().is_none();
            let returned_true =
                unsafe { (*ctx).result == ErlTerm::atom(crate::atom_table::ATOM_TRUE).0 };
            eprintln!("worker_gc_observation: returned_true={returned_true} old_backing_reclaimed={freed}");
            OBSERVED.store(if freed && returned_true { 2 } else { 1 }, Ordering::SeqCst);
        }

        unsafe extern "C" fn request(ctx: *mut ProcessContext, _: *const u64, _: u32) {
            let result = unsafe { nera_rt_garbage_collect(ctx) };
            // Follow the compiled caller's continuation protocol, including
            // the non-suspending path so a success-only stub is observable.
            if unsafe { (*ctx).status == crate::process::STATUS_OK } {
                unsafe {
                    (*ctx).result = result;
                    observe(ctx, std::ptr::null(), 0);
                }
            } else {
                unsafe {
                    super::super::receive::nera_rt_set_resume(ctx, observe, std::ptr::null(), 0, 0);
                }
            }
        }

        let scheduler = Scheduler::new(1);
        let mut process = Process::with_entry(scheduler.next_pid(), request, vec![]);
        let backing = Arc::new(BinaryData::new(vec![17; 1000]));
        let owner = Arc::downgrade(&backing);
        let term = process.heap.alloc_refc_binary_from_arc(backing, 0, 1000);
        process.dictionary.push((ErlTerm::small_int(1), term));
        unsafe {
            process.collect_garbage_full();
        }
        process.dictionary.clear();
        assert!(
            owner.upgrade().is_some(),
            "fixture retains unreachable old storage"
        );
        assert!(
            !process.heap.needs_gc(),
            "pressure GC must not mask a missing explicit GC"
        );
        *DEAD.lock().unwrap() = Some(owner);
        OBSERVED.store(0, Ordering::SeqCst);
        scheduler.spawn_process(process);
        assert!(unsafe { scheduler.run() });
        assert_eq!(
            OBSERVED.load(Ordering::SeqCst),
            2,
            "caller resumed without reclaiming old storage"
        );
        *DEAD.lock().unwrap() = None;
    }

    #[test]
    fn explicit_gc_waits_for_roots_then_collects_old_garbage() {
        // cow_hpack's garbage_collect/0 is a real full collection, not a success stub.
        let mut process = Process::new(ProcessId::new(19));
        let live = Arc::new(BinaryData::new(vec![42; 1000]));
        let dead = Arc::new(BinaryData::new(vec![17; 1000]));
        let live_owner = Arc::downgrade(&live);
        let dead_owner = Arc::downgrade(&dead);
        let live_term = process.heap.alloc_refc_binary_from_arc(live, 0, 1000);
        let dead_term = process.heap.alloc_refc_binary_from_arc(dead, 0, 1000);
        process.dictionary = vec![
            (ErlTerm::small_int(1), live_term),
            (ErlTerm::small_int(2), dead_term),
        ];
        unsafe {
            process.collect_garbage_full();
        }
        process.dictionary.pop();
        assert!(
            dead_owner.upgrade().is_some(),
            "old binary retained until full GC"
        );
        process.context.heap_ptr = &mut process.heap;
        unsafe {
            nera_rt_garbage_collect(&mut process.context);
        }
        assert_eq!(process.context.status, STATUS_YIELD);
        assert!(
            dead_owner.upgrade().is_some(),
            "BIF must not collect through compiled frames"
        );
        process.resume_continuations = super::super::receive::take_pending_resumes();
        assert_eq!(process.resume_continuations.len(), 1);
        unsafe {
            assert!(process.collect_requested_garbage());
        }
        assert!(
            dead_owner.upgrade().is_none(),
            "explicit GC must reclaim unreachable old backing storage"
        );
        assert!(live_owner.upgrade().is_some());
        let (ptr, len) = unsafe { binary_data(process.dictionary[0].1).unwrap() };
        assert_eq!(unsafe { std::slice::from_raw_parts(ptr, len) }, &[42; 1000]);
        unsafe {
            assert!(!process.collect_requested_garbage());
            process.run_slice();
        }
        assert_eq!(process.context.status, STATUS_OK);
        assert_eq!(
            process.context.result,
            ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
        );
    }
}
