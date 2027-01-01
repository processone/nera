//! ETS (Erlang Term Storage) table operations.

#![allow(unused_unsafe)]

use super::helpers::*;
use crate::atom_table::global_atom_table;
use crate::ets::{Access, CheckedTable};
use crate::process::ProcessContext;
use crate::term::*;

/// # Safety
/// Boxed storage reachable from `table` must be live and unmoved for this read.
unsafe fn table_handle(table: u64) -> ErlTerm {
    let term = ErlTerm(table);
    if let Some(descriptor) = term.as_boxed_ptr() {
        if descriptor.read() == ReferenceKind::Ets.header().0 {
            return ErlTerm::small_int(descriptor.add(REFERENCE_ID_WORD_INDEX).read() as i64);
        }
    }
    term
}

/// Run `op` on the table `table_term` names when the calling process may use
/// it with this access; otherwise raise badarg, as OTP does.
unsafe fn with_table(
    ctx: *mut ProcessContext,
    table_term: u64,
    access: Access,
    op: impl FnOnce(CheckedTable) -> u64,
) -> u64 {
    match crate::ets::check_access(table_handle(table_term), (*ctx).pid, access) {
        Ok(table) => op(table),
        Err(crate::ets::AccessDenied) => raise_badarg(ctx),
    }
}

/// `nera_internal:ets_access/2`: `true` when the calling process may `read`
/// or `write` the table. The `ets` functions written in Erlang call it before
/// work that may end without a native read or write, such as deleting an
/// object the table does not hold.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_access(
    ctx: *mut ProcessContext,
    table_term: u64,
    access_term: u64,
) -> u64 {
    let access = match ErlTerm(access_term)
        .as_atom_id()
        .and_then(|id| global_atom_table().resolve(id))
        .as_deref()
    {
        Some("read") => Access::Read,
        Some("write") => Access::Write,
        _ => return raise_badarg(ctx),
    };
    with_table(ctx, table_term, access, |_| {
        ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
    })
}

/// ets:new/2 — create a new ETS table.
/// Options: named_table, {keypos, N}, set, public, etc.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_new(
    ctx: *mut ProcessContext,
    name_term: u64,
    opts_term: u64,
) -> u64 {
    let name_atom = match ErlTerm(name_term).as_atom_id() {
        Some(id) => id,
        None => return raise_badarg(ctx),
    };

    // Parse options list
    let mut opts = Vec::new();
    let mut heir = None;
    let mut cursor = ErlTerm(opts_term);
    while cursor.is_cons() {
        if let Some(ptr) = cursor.as_cons_ptr() {
            unsafe {
                let elem = (*ptr).head;
                // Check for atoms like 'set', 'public', 'named_table', etc.
                if let Some(atom_id) = elem.as_atom_id() {
                    if let Some(name) = global_atom_table().resolve(atom_id) {
                        if name == "heir" {
                            return raise_badarg(ctx);
                        }
                        opts.push((name, ErlTerm::nil()));
                    }
                }
                // Heir options have two or three elements; retain an owned
                // copy of gift data, never a pointer into the creator's heap.
                if elem.is_tuple() {
                    let tptr = elem.as_boxed_ptr().unwrap();
                    let arity = crate::term::BoxedHeader(*tptr).arity();
                    if arity > 0 {
                        let key = ErlTerm(*tptr.add(1));
                        let name = key
                            .as_atom_id()
                            .and_then(|id| global_atom_table().resolve(id));
                        if name.as_deref() == Some("heir") {
                            heir = match parse_heir_option(ctx, elem) {
                                Ok(heir) => heir,
                                Err(()) => return raise_badarg(ctx),
                            };
                        } else if arity == 2 {
                            if let Some(name) = name {
                                opts.push((name, ErlTerm(*tptr.add(2))));
                            }
                        }
                    }
                }
                cursor = (*ptr).tail;
            }
        } else {
            break;
        }
    }

    let owner_pid = unsafe { (*ctx).pid };
    match crate::ets::ets_new_handle_with_heir(name_atom, &opts, owner_pid, heir) {
        Some(handle) => handle.0,
        None => raise_badarg(ctx), // duplicate named table
    }
}

unsafe fn parse_heir_option(
    ctx: *mut ProcessContext,
    option: ErlTerm,
) -> Result<Option<crate::ets::EtsHeir>, ()> {
    let ptr = option.as_boxed_ptr().ok_or(())?;
    let header = BoxedHeader(*ptr);
    if header.subtype() != BOXED_TUPLE || !(header.arity() == 2 || header.arity() == 3) {
        return Err(());
    }
    let name = ErlTerm(*ptr.add(1))
        .as_atom_id()
        .and_then(|id| global_atom_table().resolve(id));
    if name.as_deref() != Some("heir") {
        return Err(());
    }
    let value = ErlTerm(*ptr.add(2));
    if header.arity() == 2
        && value
            .as_atom_id()
            .and_then(|id| global_atom_table().resolve(id))
            .as_deref()
            == Some("none")
    {
        return Ok(None);
    }
    let pid = value.as_pid_id().ok_or(())?;
    // Exit cleanup rechecks liveness under the heir's process lock before transfer.
    let alive = with_sched_from_ctx(ctx, |sched| {
        sched.is_some_and(|sched| {
            sched
                .process_table
                .get(&pid)
                .is_some_and(|entry| entry.published_status() != crate::process::ASTATUS_EXITED)
        })
    });
    let gift = (header.arity() == 3).then(|| ErlTerm(*ptr.add(3)));
    Ok(alive.then(|| crate::ets::EtsHeir::new(pid, gift)))
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_setopts(
    ctx: *mut ProcessContext,
    table: u64,
    options: u64,
) -> u64 {
    let option = ErlTerm(options);
    let update = if option.is_nil() {
        None
    } else {
        let option = if let Some(cell) = option.as_cons_ptr() {
            if !(*cell).tail.is_nil() {
                return raise_badarg(ctx);
            }
            (*cell).head
        } else {
            option
        };
        match parse_heir_option(ctx, option) {
            Ok(heir) => Some(heir),
            Err(()) => return raise_badarg(ctx),
        }
    };
    if crate::ets::ets_set_heir(ErlTerm(table), (*ctx).pid, update) {
        ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
    } else {
        raise_badarg(ctx)
    }
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_replace_if_equal(
    ctx: *mut ProcessContext,
    table: u64,
    old: u64,
    new: u64,
) -> u64 {
    with_table(
        ctx,
        table,
        Access::Write,
        |checked| match crate::ets::ets_replace_if_equal(checked, ErlTerm(old), ErlTerm(new)) {
            Ok(true) => ErlTerm::atom(crate::atom_table::ATOM_TRUE).0,
            Ok(false) => ErlTerm::atom(crate::atom_table::ATOM_FALSE).0,
            Err(_) => raise_badarg(ctx),
        },
    )
}

/// ets:insert/2 — insert a tuple or list of tuples.
/// Raises badarg if the table doesn't exist, an element is not a valid tuple,
/// or the list is improper.  Matches BEAM semantics.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_insert(
    ctx: *mut ProcessContext,
    table_term: u64,
    object_term: u64,
) -> u64 {
    with_table(
        ctx,
        table_term,
        Access::Write,
        |table| match crate::ets::ets_insert(table, ErlTerm(object_term)) {
            Ok(_) => ErlTerm::atom(crate::atom_table::ATOM_TRUE).0,
            Err(crate::ets::InsertError) => raise_badarg(ctx),
        },
    )
}

/// ets:lookup/2 — look up tuples by key.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_lookup(
    ctx: *mut ProcessContext,
    table_term: u64,
    key_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Read, |table| {
        with_ctx_heap(ctx, |heap| {
            crate::ets::ets_lookup(table, ErlTerm(key_term), heap).0
        })
    })
}

/// ets:delete/2 — delete a key from a table.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_delete(
    ctx: *mut ProcessContext,
    table_term: u64,
    key_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Write, |table| {
        crate::ets::ets_delete(table, ErlTerm(key_term));
        ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
    })
}

/// ets:delete/1 — delete an entire table and free all its data.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_delete_table(
    ctx: *mut ProcessContext,
    table_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Write, |table| {
        if crate::ets::ets_delete_table(table) {
            ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
        } else {
            raise_badarg(ctx)
        }
    })
}

/// ets:delete_all_objects/1 — clear all objects from a table.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_delete_all_objects(
    ctx: *mut ProcessContext,
    table_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Write, |table| {
        crate::ets::ets_delete_all_objects(table);
        ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
    })
}

/// ets:update_element/3 — update specific elements of a stored tuple.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_update_element(
    ctx: *mut ProcessContext,
    table_term: u64,
    key_term: u64,
    update_term: u64,
) -> u64 {
    let update = ErlTerm(update_term);
    let mut updates = Vec::new();

    if update.is_boxed() {
        // Single {Pos, Value} tuple
        if let Some(ptr) = update.as_boxed_ptr() {
            let header = crate::term::BoxedHeader(unsafe { *ptr });
            if header.subtype() == crate::term::BOXED_TUPLE && header.arity() == 2 {
                let pos = match ErlTerm(unsafe { *ptr.add(1) }).as_small_int() {
                    Some(p) => p as usize,
                    None => return raise_badarg(ctx),
                };
                let val = ErlTerm(unsafe { *ptr.add(2) });
                updates.push((pos, val));
            }
        }
    } else if update.is_cons() {
        // List of {Pos, Value} tuples
        let mut cursor = update;
        while cursor.is_cons() {
            if let Some(cptr) = cursor.as_cons_ptr() {
                unsafe {
                    let elem = (*cptr).head;
                    if let Some(ptr) = elem.as_boxed_ptr() {
                        let header = crate::term::BoxedHeader(*ptr);
                        if header.subtype() == crate::term::BOXED_TUPLE && header.arity() == 2 {
                            let pos = match ErlTerm(*ptr.add(1)).as_small_int() {
                                Some(p) => p as usize,
                                None => return raise_badarg(ctx),
                            };
                            let val = ErlTerm(*ptr.add(2));
                            updates.push((pos, val));
                        }
                    }
                    cursor = (*cptr).tail;
                }
            } else {
                break;
            }
        }
    }

    with_table(ctx, table_term, Access::Write, |table| {
        if crate::ets::ets_update_element(table, ErlTerm(key_term), &updates) {
            ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
        } else {
            ErlTerm::atom(crate::atom_table::ATOM_FALSE).0
        }
    })
}

/// ets:select_delete/2 — delete matching records.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_select_delete(
    ctx: *mut ProcessContext,
    table_term: u64,
    match_spec_term: u64,
) -> u64 {
    with_table(
        ctx,
        table_term,
        Access::Write,
        |table| match crate::ets::ets_select_delete(table, ErlTerm(match_spec_term)) {
            Ok(count) => ErlTerm::small_int(count).0,
            Err(_) => raise_badarg(ctx),
        },
    )
}

/// ets:member/2 — check if a key exists in the table.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_member(
    ctx: *mut ProcessContext,
    table_term: u64,
    key_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Read, |table| {
        if crate::ets::ets_member(table, ErlTerm(key_term)) {
            ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
        } else {
            ErlTerm::atom(crate::atom_table::ATOM_FALSE).0
        }
    })
}

/// ets:update_counter/3 — atomically update integer counter(s).
/// Fast path: in-place read-modify-write, no deep-copy.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_update_counter(
    ctx: *mut ProcessContext,
    table_term: u64,
    key_term: u64,
    update_op_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Write, |table| {
        update_counter(ctx, table, key_term, update_op_term)
    })
}

unsafe fn update_counter(
    ctx: *mut ProcessContext,
    table: CheckedTable,
    key_term: u64,
    update_op_term: u64,
) -> u64 {
    match crate::ets::ets_update_counter(table, ErlTerm(key_term), ErlTerm(update_op_term)) {
        Ok(crate::ets::CounterResult::Single(term)) => term.0,
        Ok(crate::ets::CounterResult::Multi(values)) => {
            with_ctx_heap(ctx, |heap| {
                // Build a proper list in reverse order via cons cells.
                let mut list = ErlTerm::nil();
                for &val in values.iter().rev() {
                    list = heap.alloc_cons(ErlTerm::small_int(val), list);
                }
                list.0
            })
        }
        Ok(crate::ets::CounterResult::BigSingle(value)) => {
            with_ctx_heap(ctx, |heap| crate::bigint::bigint_to_term(heap, value).0)
        }
        Ok(crate::ets::CounterResult::BigMulti(values)) => with_ctx_heap(ctx, |heap| {
            let mut list = ErlTerm::nil();
            for value in values.into_iter().rev() {
                let term = crate::bigint::bigint_to_term(heap, value);
                list = heap.alloc_cons(term, list);
            }
            list.0
        }),
        Err(_) => raise_badarg(ctx),
    }
}

/// ets:insert_new/2 — insert only if key does not exist.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_insert_new(
    ctx: *mut ProcessContext,
    table_term: u64,
    object_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Write, |table| {
        if crate::ets::ets_insert_new(table, ErlTerm(object_term)) {
            ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
        } else {
            ErlTerm::atom(crate::atom_table::ATOM_FALSE).0
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_match(
    ctx: *mut ProcessContext,
    table: u64,
    pattern: u64,
) -> u64 {
    with_table(ctx, table, Access::Read, |table| {
        match with_ctx_heap(ctx, |heap| {
            crate::ets::match_rows(table, ErlTerm(pattern), heap)
        }) {
            Ok(result) => result.0,
            Err(_) => raise_badarg(ctx),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_select(
    ctx: *mut ProcessContext,
    table: u64,
    spec: u64,
) -> u64 {
    with_table(ctx, table, Access::Read, |table| {
        match with_ctx_heap(ctx, |heap| {
            crate::ets::select_rows(table, ErlTerm(spec), heap)
        }) {
            Ok(result) => result.0,
            Err(_) => raise_badarg(ctx),
        }
    })
}

/// ets:tab2list/1 — return all entries as a list.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_tab2list(ctx: *mut ProcessContext, table_term: u64) -> u64 {
    with_table(ctx, table_term, Access::Read, |table| {
        with_ctx_heap(ctx, |heap| crate::ets::ets_tab2list(table, heap).0)
    })
}

/// ets:first/1 — return an arbitrary key from the table.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_first(ctx: *mut ProcessContext, table_term: u64) -> u64 {
    with_table(ctx, table_term, Access::Read, |table| {
        with_ctx_heap(ctx, |heap| crate::ets::ets_first(table, heap).0)
    })
}

/// ets:next/2 — return the next key after a given key.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_next(
    ctx: *mut ProcessContext,
    table_term: u64,
    prev_key_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Read, |table| {
        with_ctx_heap(ctx, |heap| {
            crate::ets::ets_next(table, ErlTerm(prev_key_term), heap).0
        })
    })
}

/// ets:last/1 — return the last key from the table.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_last(ctx: *mut ProcessContext, table_term: u64) -> u64 {
    with_table(ctx, table_term, Access::Read, |table| {
        with_ctx_heap(ctx, |heap| crate::ets::ets_last(table, heap).0)
    })
}

/// ets:prev/2 — return the previous key before a given key.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_prev(
    ctx: *mut ProcessContext,
    table_term: u64,
    next_key_term: u64,
) -> u64 {
    with_table(ctx, table_term, Access::Read, |table| {
        with_ctx_heap(ctx, |heap| {
            crate::ets::ets_prev(table, ErlTerm(next_key_term), heap).0
        })
    })
}

/// ets:info/1 — return table info as proplist.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_info_1(ctx: *mut ProcessContext, table_term: u64) -> u64 {
    let table = table_handle(table_term);
    with_ctx_heap(ctx, |heap| crate::ets::ets_info(table, None, heap).0)
}

/// ets:info/2 — return a specific info item.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_info_2(
    ctx: *mut ProcessContext,
    table_term: u64,
    item_term: u64,
) -> u64 {
    let item = ErlTerm(item_term);
    let item_name = if let Some(atom_id) = item.as_atom_id() {
        crate::atom_table::global_atom_table().resolve(atom_id)
    } else {
        None
    };
    let table = table_handle(table_term);
    with_ctx_heap(ctx, |heap| {
        crate::ets::ets_info(table, item_name.as_deref(), heap).0
    })
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_whereis(ctx: *mut ProcessContext, name: u64) -> u64 {
    let Some(name) = ErlTerm(name).as_atom_id() else {
        return raise_badarg(ctx);
    };
    with_ctx_heap(ctx, |heap| crate::ets::ets_whereis(name, heap).0)
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_ets_give_away(
    ctx: *mut ProcessContext,
    table_term: u64,
    pid_term: u64,
    gift_data_term: u64,
) -> u64 {
    let caller_pid = unsafe { (*ctx).pid };
    let new_owner = match ErlTerm(pid_term).as_pid_id() {
        Some(pid) => pid,
        None => return raise_badarg(ctx),
    };
    let Some(handle) = crate::ets::ets_transfer(table_handle(table_term), caller_pid, new_owner)
    else {
        return raise_badarg(ctx);
    };
    let ets_transfer_atom =
        ErlTerm::atom(crate::atom_table::global_atom_table().intern("ETS-TRANSFER"));
    let from_pid = ErlTerm::pid(caller_pid);
    super::process::nera_rt_send_tuple(
        ctx,
        ErlTerm::pid(new_owner).0,
        4,
        ets_transfer_atom.0,
        handle.0,
        from_pid.0,
        gift_data_term,
    );
    ErlTerm::atom(crate::atom_table::ATOM_TRUE).0
}
