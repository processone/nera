//! Windows TCP operations on the readiness thread: passive receives and
//! accepts that could not finish when their process started them. Each
//! socket's operations run in the order they parked, and only the first
//! reads, so bytes and connections go out in order. The thread runs the
//! receive and accept steps the Unix reactor runs, with the socket's Winsock
//! reads, when the socket's descriptor is ready.

use super::{claim, publish, release, End, Op, Probe, Source, Waiter, Watched};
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

/// A stream operation never ends as ready: the thread finishes it instead.
pub(super) fn answer(end: End) -> IoResult {
    match end {
        End::Timeout => IoResult::Timeout,
        End::Closed => IoResult::Closed,
        End::Ready | End::Error => failed(),
    }
}

/// The probe for a TCP socket, or `None` when it is closed. A receive with
/// bytes already queued in front of the kernel's runs without waiting.
pub(super) fn watch(handle: SocketHandle, waiters: &[Waiter]) -> Option<Probe> {
    let entry = socket::get_entry(handle)?;
    let now = matches!(
        waiters.first().map(|w| &w.op),
        Some(Op::Stream(StreamOp::Receive(parked))) if parked.has_retained()
    );
    Some(Probe { socket: Watched::Tcp(entry), want_read: true, want_write: false, can_read: false, can_write: false, now })
}

enum Step {
    Wait,
    Done(IoResult),
    Accepted(SocketHandle),
}

/// Runs the socket's operations in order until one cannot finish yet.
pub(super) fn serve(handle: SocketHandle, waiters: &mut Vec<Waiter>) {
    while let Some(head) = waiters.first_mut() {
        let deadline = head.deadline;
        let step = match &mut head.op {
            Op::Stream(StreamOp::Receive(parked)) => parked.attempt(deadline).map_or(Step::Wait, Step::Done),
            Op::Stream(StreamOp::Accept) => match socket::try_accept(handle) {
                Ok(accepted) => Step::Accepted(accepted),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Step::Wait,
                Err(error) => Step::Done(socket::accept_error(error)),
            },
            Op::Ready { .. } => Step::Wait,
        };
        match step {
            Step::Wait => return,
            Step::Done(result) => finish(handle, waiters.remove(0), result),
            Step::Accepted(accepted) => hand_over(accepted, waiters),
        }
    }
}

/// Answers `waiter` with `result`. When its process is gone, received bytes go
/// back to the front of the socket's queue for the next receive.
fn finish(handle: SocketHandle, waiter: Waiter, result: IoResult) {
    if claim(waiter.pid, waiter.id) {
        publish(release(waiter), result);
    } else if let IoResult::OkBytes(bytes) = &result {
        socket::restore_recv_buffer(handle, bytes);
    }
}

/// Gives a connection to the first acceptor still waiting, or closes it when
/// none is.
fn hand_over(accepted: SocketHandle, waiters: &mut Vec<Waiter>) {
    while !waiters.is_empty() {
        let waiter = waiters.remove(0);
        if claim(waiter.pid, waiter.id) {
            publish(waiter.pid, socket::accepted_outcome(Ok(Some(accepted)), waiter.pid));
            return;
        }
    }
    socket::remove(accepted);
}
