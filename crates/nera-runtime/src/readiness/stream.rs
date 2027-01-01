//! Windows TCP operations on the readiness thread: passive receives, accepts,
//! sends and connects that could not finish when their process started them,
//! and the reads of active sockets. Each socket's operations run in the order
//! they parked, the reading ones (receives and accepts) apart from the writing
//! ones (sends), and only the first of each runs, so bytes and connections go
//! out in order; an active socket is read only while no passive receive holds
//! it. The thread runs the steps the Unix reactor and its workers run, with
//! the socket's Winsock calls, when the socket's descriptor is ready.

use super::{claim, publish, End, Op, Probe, Source, Waiter, Watched};
use crate::process::{IoResult, ProcessId};
use crate::socket::connect::ParkedConnect;
use crate::socket::windows::{Deliver, Look, ParkedReceive, ParkedSend, Turn};
use crate::socket::{self, SocketHandle};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

pub(super) enum StreamOp {
    Receive(ParkedReceive),
    Accept,
    Send(ParkedSend),
    Connect(ParkedConnect),
}

impl StreamOp {
    /// Whether the operation waits for room to write, rather than for
    /// something to read. A connect waits for its stream to become writable.
    fn writes(&self) -> bool {
        matches!(self, StreamOp::Send(_) | StreamOp::Connect(_))
    }
}

fn writes(waiter: &Waiter) -> bool {
    matches!(&waiter.op, Op::Stream(op) if op.writes())
}

/// Parks a receive its process could not finish at once. `Err` is the
/// process's answer when the thread is unavailable.
pub(crate) fn receive(
    pid: ProcessId,
    parked: ParkedReceive,
    deadline: Option<Instant>,
) -> Result<(), IoResult> {
    let source = Source::Tcp(parked.handle());
    park(source, pid, StreamOp::Receive(parked), deadline)
}

/// Parks an accept until a connection is queued or the listener closes.
pub(crate) fn accept(handle: SocketHandle, pid: ProcessId) -> Result<(), IoResult> {
    park(Source::Tcp(handle), pid, StreamOp::Accept, None)
}

/// Parks the rest of a send its socket could not take at once.
pub(crate) fn send(
    pid: ProcessId,
    parked: ParkedSend,
    deadline: Option<Instant>,
) -> Result<(), IoResult> {
    let source = Source::Tcp(parked.handle());
    park(source, pid, StreamOp::Send(parked), deadline)
}

static NEXT_CONNECT: AtomicU64 = AtomicU64::new(1);

/// Parks a connect still in progress.
pub(crate) fn connect(
    pid: ProcessId,
    parked: ParkedConnect,
    deadline: Option<Instant>,
) -> Result<(), IoResult> {
    let source = Source::Connect(NEXT_CONNECT.fetch_add(1, Ordering::Relaxed));
    park(source, pid, StreamOp::Connect(parked), deadline)
}

fn park(
    source: Source,
    pid: ProcessId,
    op: StreamOp,
    deadline: Option<Instant>,
) -> Result<(), IoResult> {
    let channel = super::channel().map_err(|()| failed())?;
    super::park(channel, source, pid, Op::Stream(op), deadline).map_err(|()| failed())
}

/// Has the thread read active socket `handle` for its owner, through
/// `deliver`, until the socket leaves active mode or closes. `Err` means the
/// thread could not be told.
pub(crate) fn watch_active(handle: SocketHandle, deliver: Deliver) -> Result<(), ()> {
    let channel = super::channel()?;
    super::notify(
        channel,
        super::Command::Active(Active {
            handle,
            deliver,
            again: false,
        }),
    )
}

/// Answers the operations parked on a TCP socket that was closed.
pub(crate) fn closed(handle: SocketHandle) {
    super::close_source(
        super::CHANNEL.get().and_then(|c| c.as_ref().ok()),
        Source::Tcp(handle),
    );
}

/// Makes the thread look at its sockets again, for bytes queued in front of a
/// parked receive's socket without the socket becoming readable.
pub(crate) fn nudge() {
    if let Some(Ok(channel)) = super::CHANNEL.get() {
        let _ = super::notify(channel, super::Command::Sweep);
    }
}

fn failed() -> IoResult {
    IoResult::Err(std::io::Error::other(
        "the socket readiness thread is unavailable",
    ))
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
/// out gives its prefix back, so the process's next receive starts with it,
/// and a connect that timed out answers as its call does.
pub(super) fn conclude(op: StreamOp, end: End) -> IoResult {
    match (op, end) {
        (StreamOp::Receive(parked), End::Timeout) => parked.time_out(),
        (StreamOp::Connect(parked), End::Timeout) => parked.time_out(),
        (_, end) => answer(end),
    }
}

/// Ends an operation whose process exited while it was parked. The rest of a
/// send is dropped, as the Unix reactor drops it.
pub(super) fn abandon(op: StreamOp) {
    if let StreamOp::Receive(parked) = op {
        parked.abandon();
    }
}

/// The probe for a TCP socket, or `None` when it is closed. A receive that
/// can finish without readiness runs without waiting.
pub(super) fn watch(source: Source, waiters: &[Waiter]) -> Option<Probe> {
    let socket = match source {
        Source::Tcp(handle) => Watched::Tcp(socket::get_entry(handle)?),
        Source::Connect(_) => Watched::Connect(waiters.iter().find_map(|w| match &w.op {
            Op::Stream(StreamOp::Connect(parked)) => parked.stream().cloned(),
            _ => None,
        })?),
        Source::Udp(_) => return None,
    };
    let reader = waiters.iter().find(|w| !writes(w));
    let now = matches!(
        reader.map(|w| &w.op),
        Some(Op::Stream(StreamOp::Receive(parked))) if parked.runs_without_readiness()
    );
    Some(Probe {
        socket,
        want_read: reader.is_some(),
        want_write: waiters.iter().any(writes),
        can_read: false,
        can_write: false,
        now,
        recheck: matches!(source, Source::Connect(_)),
    })
}

/// Operations one socket finishes per turn and direction, so a socket with
/// many parked operations and bytes, room or connections to serve them all
/// cannot hold back the other sockets. The poll is level-triggered: a socket
/// that still has work is ready again on the next turn.
const OPERATIONS_PER_TURN: usize = 16;

/// Runs the source's operations on each side its poll found ready.
pub(super) fn serve(source: Source, probe: &Probe, waiters: &mut Vec<Waiter>) {
    if probe.can_read || probe.now {
        serve_side(source, waiters, false);
    }
    if probe.can_write || probe.recheck {
        serve_side(source, waiters, true);
    }
}

/// Runs one side's operations in order until one cannot finish yet.
fn serve_side(source: Source, waiters: &mut Vec<Waiter>, side_writes: bool) {
    for _ in 0..OPERATIONS_PER_TURN {
        let Some(at) = waiters.iter().position(|w| writes(w) == side_writes) else {
            return;
        };
        let head = &mut waiters[at];
        // A wait can be cancelled, or its process exit, during the poll that
        // follows the turn's sweep. Bytes or a connection taken for it would
        // be lost to the live waiters behind it.
        if !super::held(head) || socket::has_exited(head.pid) {
            super::discard(waiters.remove(at));
            continue;
        }
        // Serving earlier sockets takes time: an operation whose deadline
        // passed since the turn's deadline sweep ends as timed out rather
        // than reading bytes a later receive should get.
        if head
            .deadline
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            super::end(source, waiters.remove(at), End::Timeout);
            continue;
        }
        let Some(result) = attempt(source, head) else {
            return;
        };
        finish(waiters.remove(at), result);
    }
}

fn attempt(source: Source, waiter: &mut Waiter) -> Option<IoResult> {
    let Op::Stream(op) = &mut waiter.op else {
        return None;
    };
    match (op, source) {
        (StreamOp::Receive(parked), _) => parked.attempt(waiter.deadline),
        (StreamOp::Accept, Source::Tcp(handle)) => socket::accept_parked(handle, waiter.pid),
        (StreamOp::Accept, _) => None,
        (StreamOp::Send(parked), _) => parked.attempt(),
        (StreamOp::Connect(parked), _) => parked.attempt(),
    }
}

/// Answers `waiter` with `result`. When its process is gone, a connection the
/// operation took or made is closed, and bytes it received are left as an
/// exit leaves a parked receive's.
fn finish(waiter: Waiter, result: IoResult) {
    let Waiter { pid, id, op, .. } = waiter;
    let claimed = claim(pid, id);
    if let Op::Stream(StreamOp::Receive(parked)) = &op {
        crate::socket::tcp::close_on_connection_timeout(parked.handle(), &result);
    }
    if claimed {
        // A receive's or send's reservation ends before its process wakes,
        // so the call it makes next is not queued behind an operation that
        // has finished.
        drop(op);
        publish(pid, result);
        return;
    }
    match (result, op) {
        (IoResult::OkHandle(opened), _) => {
            socket::remove(opened);
        }
        (IoResult::OkBytes(bytes), Op::Stream(StreamOp::Receive(parked))) => {
            crate::socket::tcp::abandon_receive(parked.handle(), parked.kind(), &bytes);
        }
        _ => {}
    }
}

/// An active socket the thread reads for its owner.
pub(super) struct Active {
    handle: SocketHandle,
    deliver: Deliver,
    /// The last turn stopped at the read step's bound.
    again: bool,
}

impl Active {
    /// Ends the socket's active reads with `error`.
    pub(super) fn fail(self, error: &std::io::Error) {
        socket::windows::active_fail(self.handle, &self.deliver, error);
    }
}

/// The active sockets the thread reads, by socket. Their probes follow the
/// waits' in a turn's poll.
#[derive(Default)]
pub(super) struct Actives(HashMap<SocketHandle, Active>);

impl Actives {
    pub(super) fn insert(&mut self, active: Active) {
        self.0.insert(active.handle, active);
    }

    /// Adds the probe of every active socket to read this turn, and lets go
    /// of those that closed or left active mode.
    pub(super) fn probe(&mut self, probes: &mut Vec<(Source, Probe)>) {
        self.0.retain(
            |handle, active| match socket::windows::active_look(*handle) {
                Look::Ended => false,
                Look::Held => true,
                Look::Poll { entry, now } => {
                    let socket = Watched::Tcp(entry);
                    let now = now || active.again;
                    let probe = Probe {
                        socket,
                        want_read: true,
                        want_write: false,
                        can_read: false,
                        can_write: false,
                        now,
                        recheck: false,
                    };
                    probes.push((Source::Tcp(*handle), probe));
                    true
                }
            },
        );
    }

    /// Reads the active sockets whose probes, the ones `probe` added, found
    /// something to read.
    pub(super) fn serve(&mut self, probes: &[(Source, Probe)]) {
        for (source, probe) in probes {
            let Source::Tcp(handle) = source else {
                continue;
            };
            if !(probe.can_read || probe.now) {
                continue;
            }
            let Some(active) = self.0.get_mut(handle) else {
                continue;
            };
            match socket::windows::active_turn(*handle, &active.deliver) {
                Turn::Ended => {
                    self.0.remove(handle);
                }
                turn => active.again = matches!(turn, Turn::Again),
            }
        }
    }

    /// Ends every active socket's reads with `error`.
    pub(super) fn fail_all(&mut self, error: &std::io::Error) {
        for (_, active) in self.0.drain() {
            active.fail(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::socket::tcp::ReceiveKind;
    use std::io::Write;
    use std::time::Duration;

    #[test]
    fn a_parked_receive_keeps_the_connection_error_that_closed_its_socket() {
        use windows_sys::Win32::Networking::WinSock::WSAETIMEDOUT;
        const TEST: &str = "readiness::stream::tests::a_parked_receive_keeps_the_connection_error_that_closed_its_socket";
        if socket::isolate_socket_test(TEST) {
            return;
        }
        // The receive that met the error must answer etimedout, not the
        // closed result sent to other operations when its descriptor closes.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let handle = socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let receiver = ProcessId::new(69_992);
        let waiting = ProcessId::new(69_993);
        let source = Source::Tcp(handle);
        let id = super::super::NEXT_WAIT.fetch_add(2, Ordering::Relaxed);
        {
            let mut parked = super::super::PARKED.lock();
            parked.insert(receiver, (id, source));
            parked.insert(waiting, (id + 1, source));
        }
        let waiter = Waiter {
            pid: receiver,
            op: Op::Stream(StreamOp::Receive(ParkedReceive::reserve(
                handle,
                ReceiveKind::Available,
            ))),
            deadline: None,
            id,
        };
        finish(
            waiter,
            IoResult::Err(std::io::Error::from_raw_os_error(WSAETIMEDOUT)),
        );
        let result = super::super::result(receiver).unwrap();
        let mut heap = crate::heap::ProcessHeap::new();
        let term = crate::io_pool::io_result_to_term(&mut heap, result);
        // SAFETY: the process heap still owns `term`.
        assert_eq!(
            unsafe { crate::bif::format_term(term) },
            "{error,etimedout}"
        );
        assert!(matches!(
            super::super::result(waiting),
            Some(IoResult::Closed)
        ));
        assert!(socket::is_unconnected(handle));
        socket::remove(handle);
    }

    #[test]
    fn a_cancelled_head_leaves_the_bytes_to_the_waiter_behind_it() {
        const TEST: &str =
            "readiness::stream::tests::a_cancelled_head_leaves_the_bytes_to_the_waiter_behind_it";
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
            op: Op::Stream(StreamOp::Receive(ParkedReceive::reserve(
                handle,
                ReceiveKind::Available,
            ))),
            deadline: None,
            id,
        };
        let live_id = super::super::NEXT_WAIT.fetch_add(2, std::sync::atomic::Ordering::Relaxed);
        super::super::PARKED
            .lock()
            .insert(live, (live_id, Source::Tcp(handle)));
        let mut waiters = vec![waiter(gone, live_id + 1), waiter(live, live_id)];
        peer.write_all(b"ping").unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !waiters.is_empty() && Instant::now() < until {
            serve_side(Source::Tcp(handle), &mut waiters, false);
            std::thread::yield_now();
        }
        let received = super::super::result(live);
        let gone_answered = super::super::result(gone).is_some();
        assert!(socket::remove(handle));

        assert!(
            matches!(&received, Some(IoResult::OkBytes(bytes)) if bytes == b"ping"),
            "{received:?}"
        );
        assert!(!gone_answered, "the cancelled wait was answered");
    }
}
