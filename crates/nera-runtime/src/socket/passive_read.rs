//! The worker-side passive TCP read.
//!
//! A passive `gen_tcp:recv` whose first nonblocking read finds nothing parks
//! here: the receive's state stays on the process, and the reactor is asked
//! only to report readiness or the deadline. It signals through
//! `ProcessEntry::io_ready` and queues the process; the worker that resumes it
//! does the read on its own thread, into the process heap, with no process
//! lock or copy on the reactor thread.
//!
//! Wake order. Reactor: store the flag (SeqCst), then CAS IO_WAIT -> READY
//! (SeqCst). Worker: publish IO_WAIT, fence SeqCst, load the flag and wake
//! itself if it is set. Only one CAS out of IO_WAIT succeeds, so the process
//! is queued and counted once.

use super::tcp::{ReadPath, ReceiveKind};
use super::{SocketEntry, SocketHandle};
use crate::process::{IoResult, OtpProcessState, ProcessEntry, ProcessId};
use std::sync::atomic::{fence, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// The signal carries no owed registration.
pub(crate) const READY: u8 = 1;
/// The signal took over a counted socket's read registration, which whoever
/// ends the receive must give back.
pub(crate) const READY_OWED: u8 = 2;

/// A receive waiting for readiness. `entry` keeps the socket's descriptor and
/// pending error readable after a close removes the handle.
#[derive(Clone)]
pub(crate) struct ParkedReceive {
    pub handle: SocketHandle,
    pub kind: ReceiveKind,
    pub bytes: Vec<u8>,
    pub deadline: Option<Instant>,
    pub entry: Arc<SocketEntry>,
}

impl std::fmt::Debug for ParkedReceive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParkedReceive")
            .field("handle", &self.handle)
            .field("prefix", &self.bytes.len())
            .field("deadline", &self.deadline)
            .finish()
    }
}

/// Park a receive whose first read found nothing: reset the flag, keep the
/// state on the process and register for a readiness signal.
pub(crate) fn park(
    process: &Arc<ProcessEntry>,
    otp: &mut OtpProcessState,
    pid: ProcessId,
    parked: ParkedReceive,
) {
    let handle = parked.handle;
    let deadline = parked.deadline;
    // Bytes a receive handed back (the rest of a rejected line, say) wait in
    // the socket's own buffer, where no readiness edge will report them. The
    // process is ready at once instead: the worker sees the flag after it
    // publishes IO_WAIT and resumes the read.
    let buffered = !parked.entry.opts.lock().recv_buffer.lock().is_empty();
    // The command channel orders this store before the reactor's signal.
    process
        .io_ready
        .store(if buffered { READY } else { 0 }, Ordering::Relaxed);
    otp.parked_recv = Some(parked);
    if buffered {
        return;
    }
    if let Some(reactor) = crate::reactor::global_reactor() {
        reactor.register_op(crate::reactor::PendingOp::RecvNotify {
            pid,
            stream_handle: handle,
            deadline,
            process: Arc::clone(process),
        });
    }
}

/// The worker's read after a signal. `None` means park again: nothing to read
/// and the deadline has not passed. Data, end of stream and errors map as the
/// reactor's own read maps them.
pub(crate) fn read_parked(parked: &mut ParkedReceive) -> Option<IoResult> {
    let handle = parked.handle;
    if super::get_entry(handle).is_none() {
        // Closed between signal and read. A reset that reached the socket first
        // still wins, as on the reactor's close path.
        return Some(
            super::pending_peer_reset(&parked.entry).map_or(IoResult::Closed, IoResult::Err),
        );
    }
    if let Some(result) = super::try_receive(
        handle,
        parked.kind,
        &mut parked.bytes,
        parked.deadline,
        false,
        ReadPath::Reactor,
    ) {
        return Some(super::report_local_close(handle, result));
    }
    if super::tcp::deadline_reached(parked.deadline) {
        return Some(super::tcp::timed_out(handle, &parked.bytes));
    }
    None
}

/// Give back a counted socket's read registration taken by the receive.
pub(crate) fn give_back(handle: SocketHandle) {
    if let Some(reactor) = crate::reactor::global_reactor() {
        reactor.send_command(crate::reactor::ReactorCommand::ResumeActive { handle });
    }
}

/// Resume a signalled process at worker pickup. Returns the result to store,
/// or `None` after parking again.
pub(crate) fn resume(
    process: &Arc<ProcessEntry>,
    otp: &mut OtpProcessState,
    pid: ProcessId,
    flag: u8,
) -> Option<IoResult> {
    let mut parked = otp.parked_recv.take()?;
    match read_parked(&mut parked) {
        Some(result) => {
            if flag == READY_OWED {
                give_back(parked.handle);
            }
            Some(result)
        }
        None => {
            park(process, otp, pid, parked);
            None
        }
    }
}

/// Exit path: a killed line reader leaves its prefix for the next reader, and
/// a registration owed to a count goes back.
pub(crate) fn abandon(process: &ProcessEntry, parked: Option<ParkedReceive>) {
    let Some(parked) = parked else { return };
    if parked.kind == ReceiveKind::Line {
        super::restore_recv_buffer(parked.handle, &parked.bytes);
    }
    // Pairs with the reactor's fence in `signal_parked`: one side sees the
    // other's write and only one of them gives the registration back.
    fence(Ordering::SeqCst);
    if process.io_ready.swap(0, Ordering::SeqCst) == READY_OWED {
        give_back(parked.handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Duration;

    fn pair(test: &str) -> Option<(SocketHandle, std::net::TcpStream)> {
        if super::super::isolate_socket_test(test) {
            return None;
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            super::super::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        Some((socket, peer))
    }

    fn parked(
        handle: SocketHandle,
        kind: ReceiveKind,
        bytes: &[u8],
        deadline: Option<Instant>,
    ) -> ParkedReceive {
        ParkedReceive {
            handle,
            kind,
            bytes: bytes.to_vec(),
            deadline,
            entry: super::super::get_entry(handle).unwrap(),
        }
    }

    fn settle() {
        std::thread::sleep(Duration::from_millis(20));
    }

    fn drain_buffer(handle: SocketHandle) -> Vec<u8> {
        super::super::with_entry_opts(handle, |opts| opts.recv_buffer.lock().drain(..).collect())
            .unwrap()
    }

    #[test]
    fn exact_receive_keeps_its_prefix_across_signals() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::exact_receive_keeps_its_prefix_across_signals")
        else {
            return;
        };
        let mut receive = parked(socket, ReceiveKind::Exact(6), b"", None);
        assert!(
            read_parked(&mut receive).is_none(),
            "nothing to read parks again"
        );
        peer.write_all(b"abc").unwrap();
        settle();
        assert!(read_parked(&mut receive).is_none());
        assert_eq!(receive.bytes, b"abc");
        peer.write_all(b"defg").unwrap();
        settle();
        assert!(matches!(read_parked(&mut receive), Some(IoResult::OkBytes(b)) if b == b"abcdef"));
        // The byte past the exact length stays for the next read.
        let mut next = parked(socket, ReceiveKind::Available, b"", None);
        assert!(matches!(read_parked(&mut next), Some(IoResult::OkBytes(b)) if b == b"g"));
        super::super::remove(socket);
    }

    #[test]
    fn deadline_without_data_times_out_and_returns_the_prefix() {
        let Some((socket, _peer)) = pair(
            "socket::passive_read::tests::deadline_without_data_times_out_and_returns_the_prefix",
        ) else {
            return;
        };
        let mut receive = parked(socket, ReceiveKind::Exact(4), b"ab", Some(Instant::now()));
        assert!(matches!(read_parked(&mut receive), Some(IoResult::Timeout)));
        assert_eq!(drain_buffer(socket), b"ab");
        super::super::remove(socket);
    }

    #[test]
    fn data_at_the_deadline_is_delivered() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::data_at_the_deadline_is_delivered")
        else {
            return;
        };
        peer.write_all(b"late").unwrap();
        settle();
        let mut receive = parked(socket, ReceiveKind::Available, b"", Some(Instant::now()));
        assert!(matches!(read_parked(&mut receive), Some(IoResult::OkBytes(b)) if b == b"late"));
        super::super::remove(socket);
    }

    #[test]
    fn line_receive_waits_for_the_terminator() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::line_receive_waits_for_the_terminator")
        else {
            return;
        };
        let mut receive = parked(socket, ReceiveKind::Line, b"", None);
        peer.write_all(b"par").unwrap();
        settle();
        assert!(read_parked(&mut receive).is_none());
        peer.write_all(b"tial\nnext").unwrap();
        settle();
        assert!(
            matches!(read_parked(&mut receive), Some(IoResult::OkBytes(b)) if b == b"partial\n")
        );
        assert_eq!(drain_buffer(socket), b"next");
        super::super::remove(socket);
    }

    #[test]
    fn close_between_signal_and_read_answers_closed() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::close_between_signal_and_read_answers_closed")
        else {
            return;
        };
        let mut receive = parked(socket, ReceiveKind::Available, b"", None);
        super::super::remove(socket);
        assert!(matches!(read_parked(&mut receive), Some(IoResult::Closed)));
    }

    #[test]
    fn close_after_a_peer_reset_answers_econnreset() {
        let Some((socket, peer)) =
            pair("socket::passive_read::tests::close_after_a_peer_reset_answers_econnreset")
        else {
            return;
        };
        let mut receive = parked(socket, ReceiveKind::Available, b"", None);
        let linger = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        let set = unsafe {
            use std::os::unix::io::AsRawFd;
            libc::setsockopt(
                peer.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                &linger as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::linger>() as libc::socklen_t,
            )
        };
        assert_eq!(set, 0);
        drop(peer);
        settle();
        super::super::remove(socket);
        assert!(matches!(read_parked(&mut receive),
            Some(IoResult::Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset));
    }

    #[test]
    fn bytes_in_the_socket_buffer_make_the_park_ready_at_once() {
        let Some((socket, _peer)) = pair(
            "socket::passive_read::tests::bytes_in_the_socket_buffer_make_the_park_ready_at_once",
        ) else {
            return;
        };
        let process = Arc::new(ProcessEntry::new(crate::process::Process::new(
            ProcessId::new(7),
        )));
        let mut otp = OtpProcessState::default();
        park(
            &process,
            &mut otp,
            ProcessId::new(7),
            parked(socket, ReceiveKind::Exact(8), b"", None),
        );
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            0,
            "an empty buffer waits for readiness"
        );
        super::super::restore_recv_buffer(socket, b"handed back");
        let mut receive = otp.parked_recv.take().unwrap();
        park(&process, &mut otp, ProcessId::new(7), receive.clone());
        assert_eq!(process.io_ready.load(Ordering::SeqCst), READY);
        assert!(
            matches!(read_parked(&mut receive), Some(IoResult::OkBytes(b)) if b == b"handed b")
        );
        super::super::remove(socket);
    }

    #[test]
    fn a_killed_line_reader_leaves_its_prefix_and_clears_the_flag() {
        let Some((socket, _peer)) = pair("socket::passive_read::tests::a_killed_line_reader_leaves_its_prefix_and_clears_the_flag") else { return };
        let process = ProcessEntry::new(crate::process::Process::new(ProcessId::new(7)));
        process.io_ready.store(READY_OWED, Ordering::SeqCst);
        abandon(
            &process,
            Some(parked(socket, ReceiveKind::Line, b"half", None)),
        );
        assert_eq!(drain_buffer(socket), b"half");
        assert_eq!(process.io_ready.load(Ordering::SeqCst), 0);
        // An exact reader's prefix is dropped, as the reactor's cancel does today.
        abandon(
            &process,
            Some(parked(socket, ReceiveKind::Exact(9), b"gone", None)),
        );
        assert!(drain_buffer(socket).is_empty());
        super::super::remove(socket);
    }
}
