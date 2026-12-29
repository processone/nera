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
//!
//! Read registration. From its first park until it ends, the receive holds
//! the socket's read registration (`SocketOpts::passive_reader`), so a count
//! armed by `{active, N}` meanwhile waits and never takes the bytes first, as
//! it waits for a receive the reactor reads. Whoever ends the receive, the
//! worker, a close the reactor answers or the exit path, releases it and
//! gives a waiting count its registration.

use super::active_read::MAX_READS;
use super::tcp::{ReadPath, ReceiveKind};
use super::{SocketEntry, SocketHandle};
use crate::process::{IoResult, OtpProcessState, ProcessEntry, ProcessId};
use crate::socket::ActiveMode;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

/// The socket is readable, or broke.
pub(crate) const READY: u8 = 1;
/// The reactor expired the receive's deadline. The answer is the timeout: the
/// worker does not read again, as the reactor's own expiry does not.
pub(crate) const EXPIRED: u8 = 2;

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

/// What a worker's read of a signalled receive found.
#[derive(Debug)]
pub(crate) enum Progress {
    Done(IoResult),
    /// Nothing to read: wait for the next readiness signal.
    Wait,
    /// `MAX_READS` reads and more may be waiting. The process yields its
    /// worker and resumes at once, with its prefix.
    Yield,
}

/// The first park of a receive whose first read found nothing: take the
/// socket's read registration, then park.
pub(crate) fn start(
    process: &Arc<ProcessEntry>,
    otp: &mut OtpProcessState,
    pid: ProcessId,
    parked: ParkedReceive,
) {
    parked.entry.opts.lock().passive_reader = true;
    park(process, otp, pid, parked, false);
}

/// Park a receive: reset the flag, keep the state on the process and register
/// for a readiness signal, or, when `ready`, make the process ready at once.
fn park(
    process: &Arc<ProcessEntry>,
    otp: &mut OtpProcessState,
    pid: ProcessId,
    parked: ParkedReceive,
    ready: bool,
) {
    let handle = parked.handle;
    let deadline = parked.deadline;
    // Bytes a receive handed back (the rest of a rejected line, say) wait in
    // the socket's own buffer, where no readiness edge will report them. The
    // process is ready at once instead: the worker sees the flag after it
    // publishes IO_WAIT and resumes the read.
    let ready = ready || !parked.entry.opts.lock().recv_buffer.lock().is_empty();
    // The command channel orders this store before the reactor's signal.
    process
        .io_ready
        .store(if ready { READY } else { 0 }, Ordering::Relaxed);
    otp.parked_recv = Some(parked);
    if ready {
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

/// The worker's read after a signal. Data, end of stream and errors map as
/// the reactor's own read maps them; a handle removed by a close reads as
/// closed there too.
pub(crate) fn read_parked(parked: &mut ParkedReceive) -> Progress {
    let handle = parked.handle;
    let mut reads = 0;
    // A large exact receive fed as fast as it is read would otherwise hold
    // this worker, as the active read's bound prevents. At the bound the
    // source reports nothing more to read, which leaves the prefix, deadline
    // and end-of-stream answers to the shared receive.
    let result = super::tcp::receive(
        handle,
        parked.kind,
        &mut parked.bytes,
        parked.deadline,
        false,
        ReadPath::Resumed,
        |chunk, packet| {
            if reads == MAX_READS {
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            reads += 1;
            super::recv_into_with_packet(handle, chunk, packet)
        },
    );
    match result {
        Some(result) => Progress::Done(closed_or_reset(
            parked,
            super::report_local_close(handle, result),
        )),
        None if super::tcp::deadline_reached(parked.deadline) => {
            Progress::Done(super::tcp::timed_out(handle, &parked.bytes))
        }
        None if reads == MAX_READS => Progress::Yield,
        None => Progress::Wait,
    }
}

/// A close that removed the handle before or during the read: a reset that
/// reached the socket first still wins, as on the reactor's close path.
fn closed_or_reset(parked: &ParkedReceive, result: IoResult) -> IoResult {
    match result {
        IoResult::Closed if super::get_entry(parked.handle).is_none() => {
            super::pending_peer_reset(&parked.entry).map_or(IoResult::Closed, IoResult::Err)
        }
        result => result,
    }
}

/// End the receive's hold on the socket's read registration. Returns whether
/// a count waits for it.
pub(crate) fn release(parked: &ParkedReceive) -> bool {
    let mut opts = parked.entry.opts.lock();
    opts.passive_reader = false;
    opts.active == ActiveMode::Counted
}

/// Release the registration and give it to a waiting count.
pub(crate) fn finish(parked: &ParkedReceive) {
    if release(parked) {
        if let Some(reactor) = crate::reactor::global_reactor() {
            reactor.send_command(crate::reactor::ReactorCommand::ResumeActive {
                handle: parked.handle,
            });
        }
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
    let progress = if flag == EXPIRED {
        Progress::Done(super::tcp::timed_out(parked.handle, &parked.bytes))
    } else {
        read_parked(&mut parked)
    };
    match progress {
        Progress::Done(result) => {
            finish(&parked);
            Some(result)
        }
        Progress::Wait => {
            park(process, otp, pid, parked, false);
            None
        }
        Progress::Yield => {
            park(process, otp, pid, parked, true);
            None
        }
    }
}

/// Exit path: a killed line reader leaves its prefix for the next reader, and
/// the registration goes to a waiting count.
pub(crate) fn abandon(parked: Option<ParkedReceive>) {
    let Some(parked) = parked else { return };
    if parked.kind == ReceiveKind::Line {
        super::restore_recv_buffer(parked.handle, &parked.bytes);
    }
    finish(&parked);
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
        Some(connected())
    }

    fn connected() -> (SocketHandle, std::net::TcpStream) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            super::super::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        (socket, peer)
    }

    /// Each receive kind, with a prefix where the kind keeps one.
    const KINDS: [(ReceiveKind, &[u8]); 3] = [
        (ReceiveKind::Available, b""),
        (ReceiveKind::Exact(4), b"ab"),
        (ReceiveKind::Line, b"par"),
    ];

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

    fn is_wait(progress: Progress) -> bool {
        matches!(progress, Progress::Wait)
    }

    fn bytes(progress: Progress) -> Option<Vec<u8>> {
        match progress {
            Progress::Done(IoResult::OkBytes(bytes)) => Some(bytes),
            _ => None,
        }
    }

    fn reset_by_peer(peer: std::net::TcpStream) {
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
    }

    fn process() -> (Arc<ProcessEntry>, OtpProcessState) {
        let process = Arc::new(ProcessEntry::new(crate::process::Process::new(
            ProcessId::new(7),
        )));
        (process, OtpProcessState::default())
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
            is_wait(read_parked(&mut receive)),
            "nothing to read parks again"
        );
        peer.write_all(b"abc").unwrap();
        settle();
        assert!(is_wait(read_parked(&mut receive)));
        assert_eq!(receive.bytes, b"abc");
        peer.write_all(b"defg").unwrap();
        settle();
        assert_eq!(bytes(read_parked(&mut receive)).unwrap(), b"abcdef");
        // The byte past the exact length stays for the next read.
        let mut next = parked(socket, ReceiveKind::Available, b"", None);
        assert_eq!(bytes(read_parked(&mut next)).unwrap(), b"g");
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
        assert!(matches!(
            read_parked(&mut receive),
            Progress::Done(IoResult::Timeout)
        ));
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
        assert_eq!(bytes(read_parked(&mut receive)).unwrap(), b"late");
        super::super::remove(socket);
    }

    // Goal: once the reactor expired the receive, its answer is the timeout
    // with the prefix handed back, though data or a close came after.
    #[test]
    fn an_expired_receive_answers_the_timeout_without_reading_again() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::an_expired_receive_answers_the_timeout_without_reading_again",
        ) else {
            return;
        };
        let (process, mut otp) = process();
        peer.write_all(b"cd").unwrap();
        settle();
        otp.parked_recv = Some(parked(socket, ReceiveKind::Exact(4), b"ab", None));
        let result = resume(&process, &mut otp, ProcessId::new(7), EXPIRED);
        assert!(matches!(result, Some(IoResult::Timeout)));
        assert!(otp.parked_recv.is_none());
        // The prefix leads, and the later bytes stay unread behind it.
        let mut next = parked(socket, ReceiveKind::Exact(4), b"", None);
        assert_eq!(bytes(read_parked(&mut next)).unwrap(), b"abcd");
        // A close after the expiry does not change the answer either.
        otp.parked_recv = Some(parked(socket, ReceiveKind::Available, b"", None));
        super::super::remove(socket);
        let result = resume(&process, &mut otp, ProcessId::new(7), EXPIRED);
        assert!(matches!(result, Some(IoResult::Timeout)));
    }

    // Goal: a large exact receive gives up its worker after `MAX_READS`
    // reads, keeps its prefix and comes back at once without the reactor.
    #[test]
    fn a_large_exact_receive_yields_after_the_read_bound() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::a_large_exact_receive_yields_after_the_read_bound")
        else {
            return;
        };
        let (process, mut otp) = process();
        let bound = MAX_READS as usize * 4096;
        // Bytes in the socket's own buffer make every read a full chunk.
        super::super::restore_recv_buffer(socket, &vec![1; bound]);
        otp.parked_recv = Some(parked(socket, ReceiveKind::Exact(bound + 3), b"", None));
        assert!(resume(&process, &mut otp, ProcessId::new(7), READY).is_none());
        assert_eq!(otp.parked_recv.as_ref().unwrap().bytes.len(), bound);
        assert!(drain_buffer(socket).is_empty());
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            READY,
            "the yield makes the process ready at once"
        );
        peer.write_all(b"end").unwrap();
        settle();
        let result = resume(&process, &mut otp, ProcessId::new(7), READY);
        assert!(
            matches!(result, Some(IoResult::OkBytes(b)) if b.len() == bound + 3 && b.ends_with(b"\x01end"))
        );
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
        assert!(is_wait(read_parked(&mut receive)));
        peer.write_all(b"tial\nnext").unwrap();
        settle();
        assert_eq!(bytes(read_parked(&mut receive)).unwrap(), b"partial\n");
        assert_eq!(drain_buffer(socket), b"next");
        super::super::remove(socket);
    }

    #[test]
    fn close_between_signal_and_read_answers_closed() {
        if super::super::isolate_socket_test(
            "socket::passive_read::tests::close_between_signal_and_read_answers_closed",
        ) {
            return;
        }
        for (kind, prefix) in KINDS {
            let (socket, _peer) = connected();
            let mut receive = parked(socket, kind, prefix, None);
            super::super::remove(socket);
            assert!(
                matches!(read_parked(&mut receive), Progress::Done(IoResult::Closed)),
                "a removed handle reads as closed for every kind"
            );
        }
    }

    #[test]
    fn close_after_a_peer_reset_answers_econnreset() {
        if super::super::isolate_socket_test(
            "socket::passive_read::tests::close_after_a_peer_reset_answers_econnreset",
        ) {
            return;
        }
        for (kind, prefix) in KINDS {
            let (socket, peer) = connected();
            let mut receive = parked(socket, kind, prefix, None);
            reset_by_peer(peer);
            super::super::remove(socket);
            assert!(matches!(read_parked(&mut receive),
                Progress::Done(IoResult::Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset));
        }
    }

    // Goal: a close that lands inside the read, after its handle check, still
    // leaves a reset that reached the socket first as the answer.
    #[test]
    fn a_close_during_the_read_still_answers_a_reset() {
        let Some((socket, peer)) =
            pair("socket::passive_read::tests::a_close_during_the_read_still_answers_a_reset")
        else {
            return;
        };
        let receive = parked(socket, ReceiveKind::Available, b"", None);
        reset_by_peer(peer);
        super::super::remove(socket);
        assert!(matches!(closed_or_reset(&receive, IoResult::Closed),
            IoResult::Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset));
    }

    #[test]
    fn bytes_in_the_socket_buffer_make_the_park_ready_at_once() {
        let Some((socket, _peer)) = pair(
            "socket::passive_read::tests::bytes_in_the_socket_buffer_make_the_park_ready_at_once",
        ) else {
            return;
        };
        let (process, mut otp) = process();
        start(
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
        park(
            &process,
            &mut otp,
            ProcessId::new(7),
            receive.clone(),
            false,
        );
        assert_eq!(process.io_ready.load(Ordering::SeqCst), READY);
        assert_eq!(bytes(read_parked(&mut receive)).unwrap(), b"handed b");
        super::super::remove(socket);
    }

    #[test]
    fn a_killed_line_reader_leaves_its_prefix_and_releases_the_registration() {
        let Some((socket, _peer)) = pair("socket::passive_read::tests::a_killed_line_reader_leaves_its_prefix_and_releases_the_registration") else { return };
        let (process, mut otp) = process();
        start(
            &process,
            &mut otp,
            ProcessId::new(7),
            parked(socket, ReceiveKind::Line, b"half", None),
        );
        assert!(super::super::with_entry_opts(socket, |opts| opts.passive_reader).unwrap());
        abandon(otp.parked_recv.take());
        assert_eq!(drain_buffer(socket), b"half");
        assert!(!super::super::with_entry_opts(socket, |opts| opts.passive_reader).unwrap());
        // An exact reader's prefix is dropped, as the reactor's cancel does today.
        abandon(Some(parked(socket, ReceiveKind::Exact(9), b"gone", None)));
        assert!(drain_buffer(socket).is_empty());
        super::super::remove(socket);
    }
}
