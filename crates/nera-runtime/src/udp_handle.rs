//! Datagram sockets for `gen_udp`.
//!
//! Passive only: a datagram is taken by `recv`, never pushed to a process as
//! a message. Handles are never reused, as for open files, and a socket
//! closes when its owner exits. Every backend shares this registry; it holds
//! only `std::net::UdpSocket`, which behaves the same on each.

use std::collections::HashMap;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;

use crate::process::ProcessId;

pub(crate) struct UdpEntry {
    pub(crate) owner: Mutex<ProcessId>,
    pub(crate) socket: UdpSocket,
}

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);
static SOCKETS: LazyLock<Mutex<HashMap<u64, Arc<UdpEntry>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn register(socket: UdpSocket, owner: ProcessId) -> u64 {
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    SOCKETS.lock().insert(
        handle,
        Arc::new(UdpEntry {
            owner: Mutex::new(owner),
            socket,
        }),
    );
    handle
}

pub(crate) fn get(handle: u64) -> Option<Arc<UdpEntry>> {
    SOCKETS.lock().get(&handle).cloned()
}

pub(crate) fn close(handle: u64) -> bool {
    let removed = SOCKETS.lock().remove(&handle).is_some();
    if removed {
        announce_closed(&[handle]);
    }
    removed
}

/// Waiters on a closed socket must hear of it: the system forgets a closed
/// descriptor silently.
fn announce_closed(_handles: &[u64]) {
    #[cfg(any(unix, windows))]
    for handle in _handles {
        crate::readiness::closed(*handle);
    }
}

/// Why a hand-over was refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Transfer {
    Closed,
    NotOwner,
    TargetGone,
}

/// Hands a socket from its owner to `to`. The registry lock is held across the
/// owner check, the liveness check and the assignment, and the owner-exit sweep
/// takes the same lock after the exit is published: a target that exits first
/// is refused, one that exits later is swept with its new socket.
pub(crate) fn transfer(
    handle: u64,
    from: ProcessId,
    to: ProcessId,
    target_alive: impl FnOnce() -> bool,
) -> Result<(), Transfer> {
    let sockets = SOCKETS.lock();
    let entry = sockets.get(&handle).ok_or(Transfer::Closed)?;
    let mut owner = entry.owner.lock();
    if *owner != from {
        return Err(Transfer::NotOwner);
    }
    if !target_alive() {
        return Err(Transfer::TargetGone);
    }
    *owner = to;
    Ok(())
}

pub(crate) fn close_all_for_pid(pid: ProcessId) {
    sweep(pid, || {});
}

/// `on_contended` runs when the registry lock is already held, so a test can
/// observe the sweep waiting on a hand-over instead of guessing with a delay.
fn sweep(pid: ProcessId, on_contended: impl FnOnce()) {
    let mut sockets = match SOCKETS.try_lock() {
        Some(sockets) => sockets,
        None => {
            on_contended();
            SOCKETS.lock()
        }
    };
    let gone: Vec<u64> = sockets
        .iter()
        .filter(|(_, entry)| *entry.owner.lock() == pid)
        .map(|(handle, _)| *handle)
        .collect();
    for handle in &gone {
        sockets.remove(handle);
    }
    drop(sockets);
    announce_closed(&gone);
}

#[cfg(test)]
mod tests {
    use super::*;

    // Intent: gen_udp sockets close with their owner and a stale handle never
    // reaches a later socket.
    #[test]
    fn owner_exit_closes_and_handles_are_not_reused() {
        let open = || UdpSocket::bind("127.0.0.1:0").unwrap();
        let owner = ProcessId::new(7_101);
        let first = register(open(), owner);
        let kept = register(open(), ProcessId::new(7_102));
        close_all_for_pid(owner);
        assert!(get(first).is_none());
        let next = register(open(), owner);
        assert!(next > kept && next > first);
        assert!(close(next) && close(kept));
    }

    // Intent: a socket handed to a process that is gone, or by a process that
    // does not own it, stays with its owner.
    #[test]
    fn transfer_checks_owner_and_liveness_under_the_lock() {
        let (a, b) = (ProcessId::new(7_201), ProcessId::new(7_202));
        let handle = register(UdpSocket::bind("127.0.0.1:0").unwrap(), a);
        assert_eq!(transfer(handle, b, b, || true), Err(Transfer::NotOwner));
        assert_eq!(transfer(handle, a, b, || false), Err(Transfer::TargetGone));
        assert!(transfer(handle, a, b, || true).is_ok());
        close_all_for_pid(a);
        assert!(get(handle).is_some());
        close_all_for_pid(b);
        assert!(get(handle).is_none());
        assert_eq!(transfer(handle, b, a, || true), Err(Transfer::Closed));
    }

    // Intent: when the target's exit cleanup reaches the registry while a
    // hand-over is deciding, the cleanup waits for the assignment and then
    // closes the socket, so a dead process never keeps one. The liveness check
    // returns only after the sweep has found the lock held (bounded wait); a
    // transfer that released the lock before assigning would let the sweep pass
    // without contending and the wait would fail.
    #[test]
    fn exit_sweep_during_transfer_closes_the_new_socket() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (a, b) = (ProcessId::new(7_301), ProcessId::new(7_302));
        let handle = register(UdpSocket::bind("127.0.0.1:0").unwrap(), a);
        let contended = Arc::new(AtomicBool::new(false));
        let mut sweeper = None;
        let result = transfer(handle, a, b, || {
            let seen = contended.clone();
            sweeper = Some(std::thread::spawn(move || {
                sweep(b, || seen.store(true, Ordering::SeqCst))
            }));
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !contended.load(Ordering::SeqCst) {
                assert!(
                    std::time::Instant::now() < limit,
                    "the sweep never met the held lock"
                );
                std::thread::yield_now();
            }
            assert!(!sweeper.as_ref().unwrap().is_finished());
            true
        });
        sweeper.unwrap().join().unwrap();
        assert!(result.is_ok());
        assert!(get(handle).is_none(), "the sweep ran before the assignment");
    }
}
