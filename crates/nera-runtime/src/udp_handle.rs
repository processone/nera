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
static SOCKETS: LazyLock<Mutex<HashMap<u64, Arc<UdpEntry>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn register(socket: UdpSocket, owner: ProcessId) -> u64 {
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    SOCKETS.lock().insert(handle, Arc::new(UdpEntry { owner: Mutex::new(owner), socket }));
    handle
}

pub(crate) fn get(handle: u64) -> Option<Arc<UdpEntry>> {
    SOCKETS.lock().get(&handle).cloned()
}

pub(crate) fn close(handle: u64) -> bool {
    SOCKETS.lock().remove(&handle).is_some()
}

pub(crate) fn close_all_for_pid(pid: ProcessId) {
    SOCKETS.lock().retain(|_, entry| *entry.owner.lock() != pid);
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
}
