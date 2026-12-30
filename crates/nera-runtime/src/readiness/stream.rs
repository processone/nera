//! Windows TCP operations on the readiness thread: passive receives and
//! accepts that could not finish when their process started them. Each
//! socket's operations run in the order they parked, and only the first
//! reads, so bytes and connections go out in order. The thread runs the
//! receive and accept steps the Unix reactor runs, with the socket's Winsock
//! reads, when the socket's descriptor is ready.

use super::{claim, publish, End, Op, Probe, Source, Waiter, Watched};
use crate::process::{IoResult, ProcessId};
use crate::socket::windows::ParkedReceive;
use crate::socket::{self, SocketHandle};
use std::time::Instant;

pub(super) enum StreamOp {
    Receive(ParkedReceive),
    Accept,
}

/// Parks a receive its process could not finish at once. `Err` is the
/// process's answer when the thread is unavailable.
pub(crate) fn receive(pid: ProcessId, parked: ParkedReceive, deadline: Option<Instant>) -> Result<(), IoResult> {
    let source = Source::Tcp(parked.handle());
    park(source, pid, StreamOp::Receive(parked), deadline)
}

/// Parks an accept until a connection is queued or the listener closes.
pub(crate) fn accept(handle: SocketHandle, pid: ProcessId) -> Result<(), IoResult> {
    park(Source::Tcp(handle), pid, StreamOp::Accept, None)
}

fn park(source: Source, pid: ProcessId, op: StreamOp, deadline: Option<Instant>) -> Result<(), IoResult> {
    let channel = super::channel().map_err(|()| failed())?;
    super::park(channel, source, pid, Op::Stream(op), deadline).map_err(|()| failed())
}

/// Answers the operations parked on a TCP socket that was closed.
pub(crate) fn closed(handle: SocketHandle) {
    super::close_source(super::CHANNEL.get().and_then(|c| c.as_ref().ok()), Source::Tcp(handle));
}

/// Makes the thread look at its sockets again, for bytes queued in front of a
/// parked receive's socket without the socket becoming readable.
pub(crate) fn nudge() {
    if let Some(Ok(channel)) = super::CHANNEL.get() {
        let _ = super::notify(channel, super::Command::Sweep);
    }
}

fn failed() -> IoResult {
    IoResult::Err(std::io::Error::other("the socket readiness thread is unavailable"))
}

/// What a stream operation the thread no longer holds answers as. It never
/// ends as ready: the thread finishes it instead.
pub(super) fn answer(end: End) -> IoResult {
    match end {
        End::Timeout => IoResult::Timeout,
        End::Closed => IoResult::Closed,
        End::Ready | End::Error => failed(),
    }
}

/// Ends `op` as `end`, before its process is answered: a receive that timed
/// out gives its prefix back, so the process's next receive starts with it.
pub(super) fn conclude(op: StreamOp, end: End) -> IoResult {
    match (op, end) {
        (StreamOp::Receive(parked), End::Timeout) => parked.time_out(),
        (_, end) => answer(end),
    }
}

/// Ends an operation whose process exited while it was parked.
pub(super) fn abandon(op: StreamOp) {
    if let StreamOp::Receive(parked) = op {
        parked.abandon();
    }
}

/// The probe for a TCP socket, or `None` when it is closed. A receive that
/// can finish without readiness runs without waiting.
pub(super) fn watch(handle: SocketHandle, waiters: &[Waiter]) -> Option<Probe> {
    let entry = socket::get_entry(handle)?;
    let now = matches!(
        waiters.first().map(|w| &w.op),
        Some(Op::Stream(StreamOp::Receive(parked))) if parked.runs_without_readiness()
    );
    Some(Probe { socket: Watched::Tcp(entry), want_read: true, want_write: false, can_read: false, can_write: false, now })
}

/// Operations one socket finishes per turn, so a socket with many parked
/// operations and bytes or connections to serve them all cannot hold back
/// the other sockets. The poll is level-triggered: a socket that still has
/// work is ready again on the next turn.
const OPERATIONS_PER_TURN: usize = 16;

/// Runs the socket's operations in order until one cannot finish yet.
pub(super) fn serve(handle: SocketHandle, waiters: &mut Vec<Waiter>) {
    for _ in 0..OPERATIONS_PER_TURN {
        let Some(head) = waiters.first_mut() else { return };
        // A wait can be cancelled, or its process exit, during the poll that
        // follows the turn's sweep. Bytes or a connection taken for it would
        // be lost to the live waiters behind it.
        if !super::held(head) || socket::has_exited(head.pid) {
            super::discard(waiters.remove(0));
            continue;
        }
        // Serving earlier sockets takes time: an operation whose deadline
        // passed since the turn's deadline sweep ends as timed out rather
        // than reading bytes a later receive should get.
        if head.deadline.is_some_and(|at| at <= Instant::now()) {
            super::end(Source::Tcp(handle), waiters.remove(0), End::Timeout);
            continue;
        }
        let pid = head.pid;
        let deadline = head.deadline;
        let result = match &mut head.op {
            Op::Stream(StreamOp::Receive(parked)) => parked.attempt(deadline),
            Op::Stream(StreamOp::Accept) => socket::accept_parked(handle, pid),
            Op::Ready { .. } => None,
        };
        let Some(result) = result else { return };
        finish(handle, waiters.remove(0), result);
    }
}

/// Answers `waiter` with `result`. When its process is gone, a connection the
/// operation took is closed, and bytes it received are left as an exit leaves
/// a parked receive's.
fn finish(handle: SocketHandle, waiter: Waiter, result: IoResult) {
    let Waiter { pid, id, op, .. } = waiter;
    if claim(pid, id) {
        // A receive's reservation ends before its process wakes, so a zero
        // timeout receive it makes next reads the bytes queued behind it
        // instead of waiting behind a receive that has finished.
        drop(op);
        publish(pid, result);
        return;
    }
    match (result, op) {
        (IoResult::OkHandle(accepted), _) => {
            socket::remove(accepted);
        }
        (IoResult::OkBytes(bytes), Op::Stream(StreamOp::Receive(parked))) => {
            crate::socket::tcp::abandon_receive(handle, parked.kind(), &bytes);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::socket::tcp::ReceiveKind;
    use std::io::Write;
    use std::time::Duration;

    #[test]
    fn a_cancelled_head_leaves_the_bytes_to_the_waiter_behind_it() {
        const TEST: &str = "readiness::stream::tests::a_cancelled_head_leaves_the_bytes_to_the_waiter_behind_it";
        if socket::isolate_socket_test(TEST) {
            return;
        }
        // The head's wait was cancelled after the turn's sweep, as when its
        // process exits during the poll. Reading for it would drop the bytes
        // the live waiter behind it is waiting for.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let handle = socket::register(socket::Socket::Stream(std::sync::Arc::new(stream))).unwrap();
        let (gone, live) = (ProcessId::new(69_995), ProcessId::new(69_994));
        let waiter = |pid, id| Waiter {
            pid,
            op: Op::Stream(StreamOp::Receive(ParkedReceive::reserve(handle, ReceiveKind::Available))),
            deadline: None,
            id,
        };
        let live_id = super::super::NEXT_WAIT.fetch_add(2, std::sync::atomic::Ordering::Relaxed);
        super::super::PARKED.lock().insert(live, (live_id, Source::Tcp(handle)));
        let mut waiters = vec![waiter(gone, live_id + 1), waiter(live, live_id)];
        peer.write_all(b"ping").unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !waiters.is_empty() && Instant::now() < until {
            serve(handle, &mut waiters);
            std::thread::yield_now();
        }
        let received = super::super::result(live);
        let gone_answered = super::super::result(gone).is_some();
        assert!(socket::remove(handle));

        assert!(matches!(&received, Some(IoResult::OkBytes(bytes)) if bytes == b"ping"), "{received:?}");
        assert!(!gone_answered, "the cancelled wait was answered");
    }
}
