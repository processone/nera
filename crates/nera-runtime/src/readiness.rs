//! Readiness waits for sockets.
//!
//! A process that finds no datagram queued (or no room to send) parks here
//! instead of holding a worker or polling on a timer: one thread polls every
//! waited-on socket and wakes the process when it is ready, when its deadline
//! passes, or when the socket is closed. On Windows, which has no reactor,
//! TCP accepts, passive receives, sends and connects that cannot finish at
//! once park here too, and the thread finishes them when their socket is
//! ready, as the Unix reactor does; it also reads every active TCP socket for
//! its owner, as the reactor's workers do, so no socket needs a thread of its
//! own. The wait protocol, deadlines and cancellation are shared by every
//! platform; `sys` is the only part that differs, one level-triggered
//! descriptor poll per OS and the wake channel that interrupts it.
//! Level-triggered, so a socket that is already ready when its wait is
//! registered (or whose edge arrived between a failed try and the
//! registration) is seen at once. The wake channel is created at startup and
//! needs no new descriptor and no datagram delivery to signal, so a close can
//! always reach a poll that holds the closed socket's descriptor.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;

use crate::io_value::IoValue;
use crate::process::{IoResult, ProcessId};

#[cfg(windows)]
mod stream;
#[cfg(windows)]
use stream::Actives;
#[cfg(windows)]
pub(crate) use stream::{
    accept, closed as stream_closed, connect, nudge, receive, send, watch_active,
};

/// Only Windows reads active sockets here; the Unix reactor reads its own.
#[cfg(not(windows))]
#[derive(Default)]
struct Actives(());

#[cfg(not(windows))]
impl Actives {
    fn probe(&mut self, _probes: &mut Vec<(Source, Probe)>) {}
    fn serve(&mut self, _probes: &[(Source, Probe)]) {}
    fn fail_all(&mut self, _error: &std::io::Error) {}
}

/// Commands handled per loop turn, so a burst of exits cannot hold back the
/// readiness and deadline work that follows the drain.
const COMMANDS_PER_TURN: usize = 64;
/// Wake bytes read per loop turn, for the same reason.
const DRAIN_PER_TURN: usize = 16;

/// A waited-on socket. UDP and TCP handles are numbered apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Source {
    Udp(u64),
    #[cfg(windows)]
    Tcp(crate::socket::SocketHandle),
    /// A stream still connecting, which has no handle yet; numbered by its
    /// connect.
    #[cfg(windows)]
    Connect(u64),
}

struct Waiter {
    pid: ProcessId,
    op: Op,
    deadline: Option<Instant>,
    /// Names this wait in `PARKED`; the thread acts on the waiter only while
    /// that entry still carries this id.
    id: u64,
}

enum Op {
    /// A UDP socket's readiness in one direction, answered with an atom; the
    /// process then does its own receive or send.
    Ready { write: bool },
    /// A TCP operation the thread finishes for the process.
    #[cfg(windows)]
    Stream(stream::StreamOp),
}

/// How a wait ended without its socket becoming ready.
#[derive(Clone, Copy)]
enum End {
    Ready,
    Timeout,
    Closed,
    Error,
}

enum Command {
    Wait {
        source: Source,
        waiter: Waiter,
    },
    /// Read an active TCP socket for its owner while it stays active.
    #[cfg(windows)]
    Active(stream::Active),
    /// Nothing to apply: the thread drops waiters that were completed or
    /// cancelled elsewhere at the start of every turn, and this starts one.
    Sweep,
}

struct Channel {
    tx: Sender<Command>,
    wake: sys::WakeTx,
    /// Waits this channel's thread holds.
    held: Arc<AtomicUsize>,
    send_wake: SendWake,
    /// Whether a wake byte was written that the thread has not drained and
    /// cleared yet, so a burst of commands writes one byte instead of one each. One byte
    /// per command outran the bounded drain: after a burst, every poll found
    /// the wake channel readable and ran a turn with nothing to do until the
    /// backlog was read.
    signalled: Arc<Mutex<bool>>,
}

/// Creates, before any program code can start a child process, the wake pipe
/// of a platform whose pipes are inheritable until configured, so the later
/// first wait neither waits on nor races a child launch. Elsewhere pipes are
/// created close-on-exec atomically and there is nothing to do.
pub(crate) fn prepare() {
    sys::prepare();
}

type SendWake = fn(&sys::WakeTx) -> std::io::Result<()>;

/// The shared thread, or why it could not start. A failed start is answered
/// to every wait as an error rather than as readiness.
static CHANNEL: OnceLock<Result<Channel, ()>> = OnceLock::new();
/// Each parked process with its wait's id and socket. Whoever removes the
/// entry owns the wait's single outcome: the thread when it completes the
/// wait, a closer or a cancelling exit directly, or `submit` when the thread
/// could not be told. A stale waiter in the thread can then never act on a
/// later wait of the same process, and close and cancel do not depend on the
/// thread being reachable. Exits of processes with no entry queue nothing.
static PARKED: LazyLock<Mutex<HashMap<ProcessId, (u64, Source)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_WAIT: AtomicU64 = AtomicU64::new(1);
#[cfg(test)]
static CANCELS_SENT: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static OUTCOMES: LazyLock<Mutex<Vec<(ProcessId, IoResult)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

type PollFn =
    fn(&sys::WakeRx, &mut [(Source, Probe)], Option<Duration>, &mut bool) -> std::io::Result<()>;

fn start(poll: PollFn) -> std::io::Result<Channel> {
    start_with(poll, sys::WakeTx::signal)
}

fn start_with(poll: PollFn, send_wake: SendWake) -> std::io::Result<Channel> {
    let (wake, wake_rx) = sys::wake_pair()?;
    let (tx, rx) = crossbeam_channel::unbounded();
    let held = Arc::new(AtomicUsize::new(0));
    let thread_held = Arc::clone(&held);
    let signalled = Arc::new(Mutex::new(false));
    let thread_signalled = Arc::clone(&signalled);
    std::thread::Builder::new()
        .name("nera-readiness".into())
        .spawn(move || run(wake_rx, rx, poll, thread_held, thread_signalled))?;
    Ok(Channel {
        tx,
        wake,
        held,
        send_wake,
        signalled,
    })
}

fn channel() -> Result<&'static Channel, ()> {
    CHANNEL
        .get_or_init(|| start(sys::poll).map_err(|_| ()))
        .as_ref()
        .map_err(|_| ())
}

/// Queues a command and wakes the thread. `Err` means the thread may not see
/// the command until something else wakes it, or never: a poll already
/// blocked cannot be shortened afterwards, so the caller must fail its wait
/// rather than park on it.
fn notify(channel: &Channel, command: Command) -> Result<(), ()> {
    channel.tx.send(command).map_err(|_| ())?;
    // The lock spans the write, so the mark is set only once a byte is in the
    // channel, and a notifier that finds it set can rely on that byte: the
    // thread clears the mark only after draining it, and the turns after the
    // clear apply every command queued before it. A failed write leaves the
    // mark clear, so the next notifier writes its own byte.
    let mut signalled = channel.signalled.lock();
    if *signalled {
        return Ok(());
    }
    (channel.send_wake)(&channel.wake).map_err(|_| ())?;
    *signalled = true;
    Ok(())
}

/// Parks `pid` until `handle` is readable (or writable), `deadline` passes or
/// the socket closes. The caller sets its status to I/O wait. `Err` means the
/// readiness thread is unavailable and nothing was parked.
pub(crate) fn wait(
    handle: u64,
    pid: ProcessId,
    write: bool,
    deadline: Option<Instant>,
) -> Result<(), ()> {
    submit(channel()?, handle, pid, write, deadline)
}

fn submit(
    channel: &Channel,
    handle: u64,
    pid: ProcessId,
    write: bool,
    deadline: Option<Instant>,
) -> Result<(), ()> {
    park(
        channel,
        Source::Udp(handle),
        pid,
        Op::Ready { write },
        deadline,
    )
}

/// Hands `op` to the thread. `Err` means the thread could not be told and
/// nothing was parked; the operation is dropped, here or at the thread's
/// next turn.
fn park(
    channel: &Channel,
    source: Source,
    pid: ProcessId,
    op: Op,
    deadline: Option<Instant>,
) -> Result<(), ()> {
    let id = NEXT_WAIT.fetch_add(1, Ordering::Relaxed);
    PARKED.lock().insert(pid, (id, source));
    let waiter = Waiter {
        pid,
        op,
        deadline,
        id,
    };
    match notify(channel, Command::Wait { source, waiter }) {
        Ok(()) => Ok(()),
        // Unless the thread already took the wait and is publishing its
        // outcome, in which case the caller is parked on that outcome.
        Err(()) if claim(pid, id) => Err(()),
        Err(()) => Ok(()),
    }
}

/// Whether `waiter` is still its process's wait, which nobody has ended.
#[cfg(windows)]
fn held(waiter: &Waiter) -> bool {
    in_parked(&PARKED.lock(), waiter)
}

fn in_parked(parked: &HashMap<ProcessId, (u64, Source)>, waiter: &Waiter) -> bool {
    parked
        .get(&waiter.pid)
        .is_some_and(|(id, _)| *id == waiter.id)
}

/// Takes the outcome of `pid`'s wait `id`; false when someone else has it.
fn claim(pid: ProcessId, id: u64) -> bool {
    let mut parked = PARKED.lock();
    if parked
        .get(&pid)
        .is_some_and(|(parked_id, _)| *parked_id == id)
    {
        parked.remove(&pid);
        true
    } else {
        false
    }
}

/// Drops the wait of an exited process, if it has one.
pub(crate) fn cancel_for_pid(pid: ProcessId) {
    cancel_waits(CHANNEL.get().and_then(|c| c.as_ref().ok()), pid);
}

fn cancel_waits(channel: Option<&Channel>, pid: ProcessId) {
    if PARKED.lock().remove(&pid).is_some() {
        #[cfg(test)]
        CANCELS_SENT.fetch_add(1, Ordering::SeqCst);
        // The thread drops its copy at its next turn; a failed nudge only
        // delays that, as the wait can no longer complete.
        if let Some(channel) = channel {
            let _ = notify(channel, Command::Sweep);
        }
    }
}

/// Wakes the waiters of a UDP socket that was closed.
pub(crate) fn closed(handle: u64) {
    close_waits(CHANNEL.get().and_then(|c| c.as_ref().ok()), handle);
}

fn close_waits(channel: Option<&Channel>, handle: u64) {
    close_source(channel, Source::Udp(handle));
}

fn close_source(channel: Option<&Channel>, source: Source) {
    let hit: Vec<ProcessId> = {
        let mut parked = PARKED.lock();
        let hit: Vec<_> = parked
            .iter()
            .filter(|(_, (_, s))| *s == source)
            .map(|(pid, _)| *pid)
            .collect();
        for pid in &hit {
            parked.remove(pid);
        }
        hit
    };
    // The waiters are answered here, not by the thread, so a closer never
    // depends on the thread being reachable.
    for pid in hit {
        publish(pid, answer(source, End::Closed));
    }
    if let Some(channel) = channel {
        let _ = notify(channel, Command::Sweep);
    }
}

/// Number of waits the readiness thread holds.
pub(crate) fn waiting() -> usize {
    CHANNEL
        .get()
        .and_then(|c| c.as_ref().ok())
        .map_or(0, |c| c.held.load(Ordering::Acquire))
}

/// What a wait on `source` that ended as `end` answers. A UDP wait answers an
/// atom and the process acts on it; a TCP operation answers as its call does.
fn answer(source: Source, end: End) -> IoResult {
    match source {
        Source::Udp(_) => IoResult::Value(IoValue::atom(match end {
            End::Ready => "ready",
            End::Timeout => "timeout",
            End::Closed => "closed",
            End::Error => "error",
        })),
        #[cfg(windows)]
        Source::Tcp(_) | Source::Connect(_) => stream::answer(end),
    }
}

/// Ends `waiter` as `how` unless someone else took its outcome.
fn end(source: Source, waiter: Waiter, how: End) {
    if !claim(waiter.pid, waiter.id) {
        return discard(waiter);
    }
    let result = match waiter.op {
        Op::Ready { .. } => answer(source, how),
        #[cfg(windows)]
        Op::Stream(op) => stream::conclude(op, how),
    };
    publish(waiter.pid, result);
}

/// Drops a waiter whose outcome someone else took: its process exited, or
/// its socket was closed and the closer answered it.
fn discard(waiter: Waiter) {
    match waiter.op {
        Op::Ready { .. } => {}
        #[cfg(windows)]
        Op::Stream(op) => stream::abandon(op),
    }
}

fn publish(pid: ProcessId, result: IoResult) {
    #[cfg(test)]
    OUTCOMES.lock().push((pid, copy(&result)));
    crate::io_pool::wake_process_with_result(pid, result);
}

#[cfg(test)]
fn copy(result: &IoResult) -> IoResult {
    match result {
        IoResult::OkBytes(bytes) => IoResult::OkBytes(bytes.clone()),
        IoResult::OkNames(names) => IoResult::OkNames(names.clone()),
        IoResult::OkHandle(handle) => IoResult::OkHandle(*handle),
        IoResult::Ok => IoResult::Ok,
        IoResult::Value(value) => IoResult::Value(value.clone()),
        IoResult::Closed => IoResult::Closed,
        IoResult::Timeout => IoResult::Timeout,
        IoResult::MessageTooLarge => IoResult::MessageTooLarge,
        IoResult::Interrupted => IoResult::Interrupted,
        IoResult::Err(error) => IoResult::Err(std::io::Error::new(error.kind(), error.to_string())),
    }
}

/// The outcome recorded for `pid` as tests compare it: a UDP wait's atom, or
/// a TCP result's debug form.
#[cfg(test)]
pub(crate) fn outcome(pid: ProcessId) -> Option<String> {
    OUTCOMES
        .lock()
        .iter()
        .find(|(p, _)| *p == pid)
        .map(|(_, result)| match result {
            IoResult::Value(IoValue::Atom(name)) => name.clone(),
            other => format!("{other:?}"),
        })
}

/// The result `pid`'s wait ended with, once it has.
#[cfg(all(test, windows))]
pub(crate) fn result(pid: ProcessId) -> Option<IoResult> {
    OUTCOMES
        .lock()
        .iter()
        .find(|(p, _)| *p == pid)
        .map(|(_, result)| copy(result))
}

/// A polled socket, kept open while the poll holds its descriptor.
enum Watched {
    Udp(Arc<crate::udp_handle::UdpEntry>),
    #[cfg(windows)]
    Tcp(Arc<crate::socket::SocketEntry>),
    #[cfg(windows)]
    Connect(Arc<std::net::TcpStream>),
}

impl Watched {
    fn raw(&self) -> sys::Raw {
        match self {
            Watched::Udp(socket) => sys::raw(&socket.socket),
            #[cfg(windows)]
            Watched::Tcp(entry) => match &entry.socket {
                crate::socket::Socket::Stream(stream) => sys::raw(&**stream),
                crate::socket::Socket::Listener(listener) => sys::raw(&**listener),
            },
            #[cfg(windows)]
            Watched::Connect(stream) => sys::raw(&**stream),
        }
    }
}

/// One descriptor to poll, with the directions asked for and found ready.
struct Probe {
    socket: Watched,
    want_read: bool,
    want_write: bool,
    can_read: bool,
    can_write: bool,
    /// The thread can make progress on the source without readiness, such as
    /// a receive with bytes already queued in front of the kernel's, so the
    /// poll only looks and does not wait.
    now: bool,
    /// The poll can miss the source's change, so the thread looks at the
    /// source every turn and waits at most `RECHECK` between turns.
    recheck: bool,
}

/// Longest wait between looks at a source whose poll can miss its change.
/// Before Windows 10 version 2004, WSAPoll does not report a connect that
/// failed, so a refused connect would otherwise wait for its deadline.
const RECHECK: Duration = Duration::from_millis(250);

/// The probe for `source`, or `None` when its socket is gone.
fn watch(source: Source, waiters: &[Waiter]) -> Option<Probe> {
    match source {
        Source::Udp(handle) => {
            let socket = crate::udp_handle::get(handle)?;
            Some(Probe {
                socket: Watched::Udp(socket),
                want_read: waiters
                    .iter()
                    .any(|w| matches!(w.op, Op::Ready { write: false })),
                want_write: waiters
                    .iter()
                    .any(|w| matches!(w.op, Op::Ready { write: true })),
                can_read: false,
                can_write: false,
                now: false,
                recheck: false,
            })
        }
        #[cfg(windows)]
        Source::Tcp(_) | Source::Connect(_) => stream::watch(source, waiters),
    }
}

/// Acts on the waiters of a source its poll found ready, or that can make
/// progress without readiness.
fn serve(source: Source, probe: &Probe, waiters: &mut Vec<Waiter>) {
    match source {
        Source::Udp(_) => {
            let (ready, rest): (Vec<_>, Vec<_>) =
                std::mem::take(waiters)
                    .into_iter()
                    .partition(|w| match w.op {
                        Op::Ready { write } => {
                            if write {
                                probe.can_write
                            } else {
                                probe.can_read
                            }
                        }
                        #[cfg(windows)]
                        Op::Stream(_) => false,
                    });
            *waiters = rest;
            for w in ready {
                end(source, w, End::Ready);
            }
        }
        #[cfg(windows)]
        Source::Tcp(_) | Source::Connect(_) => stream::serve(source, probe, waiters),
    }
}

fn apply(command: Command, watches: &mut HashMap<Source, Vec<Waiter>>, actives: &mut Actives) {
    match command {
        Command::Wait { source, waiter } => watches.entry(source).or_default().push(waiter),
        #[cfg(windows)]
        Command::Active(active) => actives.insert(active),
        Command::Sweep => {}
    }
    #[cfg(not(windows))]
    let _ = actives;
}

/// Ends every held wait with an error.
fn fail_all(watches: &mut HashMap<Source, Vec<Waiter>>, held: &AtomicUsize) {
    for (source, waiters) in watches.iter_mut() {
        for w in waiters.drain(..) {
            end(*source, w, End::Error);
        }
    }
    watches.clear();
    held.store(0, Ordering::Release);
}

fn run(
    wake_socket: sys::WakeRx,
    rx: Receiver<Command>,
    poll: PollFn,
    held: Arc<AtomicUsize>,
    signalled: Arc<Mutex<bool>>,
) {
    let mut watches: HashMap<Source, Vec<Waiter>> = HashMap::new();
    let mut actives = Actives::default();
    loop {
        for _ in 0..COMMANDS_PER_TURN {
            match rx.try_recv() {
                Ok(command) => apply(command, &mut watches, &mut actives),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                // No sender is left to wake or answer: nothing can start a
                // wait again, so end the ones held and stop.
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    fail_all(&mut watches, &held);
                    actives.fail_all(&std::io::Error::other(
                        "the socket readiness thread stopped",
                    ));
                    return;
                }
            }
        }
        let gone: Vec<Waiter> = {
            let parked = PARKED.lock();
            watches
                .values_mut()
                .flat_map(|waiters| waiters.extract_if(.., |w| !in_parked(&parked, w)))
                .collect()
        };
        // After the lock is released: giving a receive's prefix back takes
        // its socket's lock, and every park and exit waits on this one.
        gone.into_iter().for_each(discard);

        let mut probes: Vec<(Source, Probe)> = Vec::new();
        for (source, waiters) in &mut watches {
            if waiters.is_empty() {
                continue;
            }
            match watch(*source, waiters) {
                Some(probe) => probes.push((*source, probe)),
                None => {
                    for w in waiters.drain(..) {
                        end(*source, w, End::Closed);
                    }
                }
            }
        }
        watches.retain(|_, waiters| !waiters.is_empty());
        held.store(watches.values().map(Vec::len).sum(), Ordering::Release);
        let first_active = probes.len();
        actives.probe(&mut probes);

        let timeout = if rx.is_empty() && !probes.iter().any(|(_, p)| p.now) {
            let deadline = watches
                .values()
                .flatten()
                .filter_map(|w| w.deadline)
                .min()
                .map(|d| d.saturating_duration_since(Instant::now()));
            if probes.iter().any(|(_, p)| p.recheck) {
                Some(deadline.map_or(RECHECK, |left| left.min(RECHECK)))
            } else {
                deadline
            }
        } else {
            Some(Duration::ZERO)
        };
        let mut woken = false;
        if let Err(error) = poll(&wake_socket, &mut probes, timeout, &mut woken) {
            // A poll that fails for good cannot report readiness: every wait
            // is ended with an error instead of parking with no source, and
            // every active socket's reads end with it.
            fail_all(&mut watches, &held);
            // A blocked thread must not keep the watched sockets' descriptors.
            drop(probes);
            actives.fail_all(&error);
            // Nothing can be polled, so block for the next command rather
            // than retry a failing poll in a tight loop.
            match rx.recv() {
                Ok(command) => apply(command, &mut watches, &mut actives),
                Err(_) => return,
            }
            continue;
        }
        if woken {
            // Every notification means the same thing, so a bounded drain
            // loses nothing: the next poll sees the wake channel again if
            // bytes remain.
            if let Err(error) = wake_socket.drain(DRAIN_PER_TURN) {
                // The wake channel is gone, so no later poll can be
                // interrupted: end every wait and active read, and answer
                // later ones the same way instead of parking them.
                drop(probes);
                fail_all(&mut watches, &held);
                actives.fail_all(&error);
                while let Ok(command) = rx.recv() {
                    match command {
                        Command::Wait { source, waiter } => end(source, waiter, End::Error),
                        #[cfg(windows)]
                        Command::Active(active) => active.fail(&error),
                        Command::Sweep => {}
                    }
                }
                return;
            }
            // After the drain, not before, so a byte written after the clear
            // stays in the channel for the next poll.
            *signalled.lock() = false;
        }

        // Deadlines first: a packet that arrives after a waiter's deadline
        // stays queued for a later receive instead of being reported ready.
        let now = Instant::now();
        for (source, waiters) in watches.iter_mut() {
            let (expired, rest): (Vec<_>, Vec<_>) = std::mem::take(waiters)
                .into_iter()
                .partition(|w| w.deadline.is_some_and(|d| d <= now));
            *waiters = rest;
            for w in expired {
                end(*source, w, End::Timeout);
            }
        }
        for (source, probe) in &probes[..first_active] {
            let Some(waiters) = watches.get_mut(source) else {
                continue;
            };
            serve(*source, probe, waiters);
        }
        actives.serve(&probes[first_active..]);
        watches.retain(|_, waiters| !waiters.is_empty());
        held.store(watches.values().map(Vec::len).sum(), Ordering::Release);
    }
}

#[cfg(unix)]
mod sys {
    use super::{Probe, Source};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::time::Duration;

    pub(super) type Raw = RawFd;

    pub(super) fn raw(socket: &impl AsRawFd) -> Raw {
        socket.as_raw_fd()
    }

    /// Write end of the wake pipe. A pipe is created once at startup, so
    /// signalling needs neither a fresh descriptor nor a datagram that can be
    /// dropped.
    pub(super) struct WakeTx(OwnedFd);
    pub(super) struct WakeRx(OwnedFd);

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    ))]
    pub(super) fn wake_pair() -> std::io::Result<(WakeTx, WakeRx)> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (rx, tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        Ok((WakeTx(above_std(tx)?), WakeRx(above_std(rx)?)))
    }

    /// Keeps the private descriptors out of the standard slots, which a
    /// process started with a standard stream closed would otherwise hand to
    /// the lowest free descriptor. The duplicate is close-on-exec and shares
    /// the original's nonblocking state; the original closes here.
    fn above_std(fd: OwnedFd) -> std::io::Result<OwnedFd> {
        if fd.as_raw_fd() > 2 {
            return Ok(fd);
        }
        let lifted = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
        if lifted < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(lifted) })
    }

    #[cfg(test)]
    impl WakeTx {
        pub(super) fn raw_fd(&self) -> i32 {
            self.0.as_raw_fd()
        }
    }

    #[cfg(test)]
    impl WakeRx {
        pub(super) fn raw_fd(&self) -> i32 {
            self.0.as_raw_fd()
        }
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    ))]
    pub(super) fn prepare() {}

    /// The one-use pipe made at runtime start. Preparing, taking and the
    /// terminal state change under a single lock, so a concurrent start can
    /// never see a gap and create a second pipe after child launches can
    /// overlap, which would let a child keep its descriptors. A failed or
    /// missing preparation is reported by the first wait and never repaired.
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    )))]
    enum Slot {
        Unprepared,
        Ready(std::io::Result<(WakeTx, WakeRx)>),
        Taken,
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    )))]
    pub(super) struct Prepared(parking_lot::Mutex<Slot>);

    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    )))]
    impl Prepared {
        pub(super) const fn new() -> Self {
            Prepared(parking_lot::Mutex::new(Slot::Unprepared))
        }

        pub(super) fn prepare(&self, create: impl FnOnce() -> std::io::Result<(WakeTx, WakeRx)>) {
            let mut slot = self.0.lock();
            if matches!(*slot, Slot::Unprepared) {
                *slot = Slot::Ready(create());
            }
        }

        pub(super) fn take(&self) -> std::io::Result<(WakeTx, WakeRx)> {
            match std::mem::replace(&mut *self.0.lock(), Slot::Taken) {
                Slot::Ready(pair) => pair,
                Slot::Unprepared => Err(std::io::Error::other(
                    "the wake pipe was not prepared at runtime start",
                )),
                Slot::Taken => Err(std::io::Error::other("the wake pipe was already taken")),
            }
        }
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    )))]
    static PREPARED: Prepared = Prepared::new();

    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    )))]
    pub(super) fn prepare() {
        PREPARED.prepare(create_inheritable_then_configured);
    }

    /// Test watchers get their own pair so they neither consume the runtime's
    /// one-use pipe nor depend on whether another test prepared it.
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    )))]
    #[cfg(test)]
    pub(super) fn wake_pair() -> std::io::Result<(WakeTx, WakeRx)> {
        create_inheritable_then_configured()
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    )))]
    #[cfg(not(test))]
    pub(super) fn wake_pair() -> std::io::Result<(WakeTx, WakeRx)> {
        PREPARED.take()
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "illumos"
    )))]
    fn create_inheritable_then_configured() -> std::io::Result<(WakeTx, WakeRx)> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // Owned first so an error below closes both ends.
        let (rx, tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (rx, tx) = (above_std(rx)?, above_std(tx)?);
        for fd in [&rx, &tx] {
            let raw = fd.as_raw_fd();
            let cloexec = unsafe { libc::fcntl(raw, libc::F_SETFD, libc::FD_CLOEXEC) };
            let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
            if cloexec < 0
                || flags < 0
                || unsafe { libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok((WakeTx(tx), WakeRx(rx)))
    }

    impl WakeTx {
        /// Writes one wake byte. `Ok(false)` means the pipe is full: it is
        /// readable already, so the thread will run.
        pub(super) fn try_signal(&self) -> std::io::Result<bool> {
            loop {
                let written = unsafe { libc::write(self.0.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
                if written >= 0 {
                    return Ok(true);
                }
                let error = std::io::Error::last_os_error();
                match error.kind() {
                    std::io::ErrorKind::Interrupted => continue,
                    std::io::ErrorKind::WouldBlock => return Ok(false),
                    _ => return Err(error),
                }
            }
        }
    }

    impl WakeRx {
        /// Reads at most `limit` pending bytes and returns how many. `Err` means
        /// the write end is gone or the descriptor failed, which no later poll
        /// can repair.
        pub(super) fn drain(&self, limit: usize) -> std::io::Result<usize> {
            let mut buf = [0u8; 64];
            let n = limit.min(buf.len());
            let read = unsafe { libc::read(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), n) };
            if read > 0 {
                return Ok(read as usize);
            }
            if read == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            let error = std::io::Error::last_os_error();
            match error.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted => Ok(0),
                _ => Err(error),
            }
        }
    }

    pub(super) fn poll(
        wake: &WakeRx,
        probes: &mut [(Source, Probe)],
        timeout: Option<Duration>,
        woken: &mut bool,
    ) -> std::io::Result<()> {
        let mut fds = vec![libc::pollfd {
            fd: wake.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        for (_, p) in probes.iter() {
            let mut events = 0;
            if p.want_read {
                events |= libc::POLLIN;
            }
            if p.want_write {
                events |= libc::POLLOUT;
            }
            fds.push(libc::pollfd {
                fd: p.socket.raw(),
                events,
                revents: 0,
            });
        }
        let ms = timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128 - 1) as i32 + 1);
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            // An interrupted poll only runs the loop again.
            return if error.kind() == std::io::ErrorKind::Interrupted {
                Ok(())
            } else {
                Err(error)
            };
        }
        if ready == 0 {
            return Ok(());
        }
        *woken = fds[0].revents != 0;
        let failed = libc::POLLERR | libc::POLLHUP | libc::POLLNVAL;
        for ((_, p), fd) in probes.iter_mut().zip(&fds[1..]) {
            p.can_read = p.want_read && fd.revents & (libc::POLLIN | failed) != 0;
            p.can_write = p.want_write && fd.revents & (libc::POLLOUT | failed) != 0;
        }
        Ok(())
    }
}

#[cfg(windows)]
mod sys {
    use super::{Probe, Source};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::os::windows::io::{AsRawSocket, RawSocket};
    use std::time::Duration;
    use windows_sys::Win32::Networking::WinSock::{
        WSAPoll, POLLERR, POLLHUP, POLLNVAL, POLLRDNORM, POLLWRNORM, WSAPOLLFD,
    };

    pub(super) type Raw = RawSocket;

    pub(super) fn raw(socket: &impl AsRawSocket) -> Raw {
        socket.as_raw_socket()
    }

    /// Windows has no pipe WSAPoll accepts, so the wake channel is a loopback
    /// stream pair connected once at startup.
    pub(super) struct WakeTx(TcpStream);
    pub(super) struct WakeRx(TcpStream);

    pub(super) fn prepare() {}

    pub(super) fn wake_pair() -> std::io::Result<(WakeTx, WakeRx)> {
        let (tx, rx) = super::tcp_pair(super::SETUP_BUDGET)?;
        Ok((WakeTx(tx), WakeRx(rx)))
    }

    impl WakeTx {
        /// Writes one wake byte. `Ok(false)` means the send buffer is full:
        /// the other side is readable already, so the thread will run.
        pub(super) fn try_signal(&self) -> std::io::Result<bool> {
            loop {
                match (&self.0).write(&[1]) {
                    Ok(_) => return Ok(true),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
        }
    }

    impl WakeRx {
        /// Reads at most `limit` pending bytes and returns how many. `Err`
        /// means the peer is gone or the socket failed.
        pub(super) fn drain(&self, limit: usize) -> std::io::Result<usize> {
            let mut buf = [0u8; 64];
            let n = limit.min(buf.len());
            match (&self.0).read(&mut buf[..n]) {
                Ok(0) => Err(std::io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => Ok(n),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    Ok(0)
                }
                Err(e) => Err(e),
            }
        }
    }

    pub(super) fn poll(
        wake: &WakeRx,
        probes: &mut [(Source, Probe)],
        timeout: Option<Duration>,
        woken: &mut bool,
    ) -> std::io::Result<()> {
        let mut fds = vec![WSAPOLLFD {
            fd: wake.0.as_raw_socket() as usize,
            events: POLLRDNORM,
            revents: 0,
        }];
        for (_, p) in probes.iter() {
            let mut events = 0;
            if p.want_read {
                events |= POLLRDNORM;
            }
            if p.want_write {
                events |= POLLWRNORM;
            }
            fds.push(WSAPOLLFD {
                fd: p.socket.raw() as usize,
                events,
                revents: 0,
            });
        }
        let ms = timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128 - 1) as i32 + 1);
        let ready = unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, ms) };
        if ready < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if ready == 0 {
            return Ok(());
        }
        *woken = fds[0].revents != 0;
        let failed = POLLERR | POLLHUP | POLLNVAL;
        for ((_, p), fd) in probes.iter_mut().zip(&fds[1..]) {
            p.can_read = p.want_read && fd.revents & (POLLRDNORM | failed) != 0;
            p.can_write = p.want_write && fd.revents & (POLLWRNORM | failed) != 0;
        }
        Ok(())
    }
}

/// Longest the Windows startup rendezvous may take. It runs inside the first
/// wait, on a scheduler, so a loopback that does not answer must fail the wait
/// rather than hold the scheduler.
#[cfg(windows)]
const SETUP_BUDGET: Duration = Duration::from_millis(500);

/// A connected loopback stream pair `(writer, reader)`, both nonblocking,
/// made within `budget` in total.
#[cfg(any(windows, test))]
fn tcp_pair(budget: Duration) -> std::io::Result<(std::net::TcpStream, std::net::TcpStream)> {
    tcp_pair_with(budget, std::net::TcpStream::connect_timeout)
}

/// `connect` receives only the time left of `budget`, and the pair is refused
/// if configuring it ran past the budget.
#[cfg(any(windows, test))]
fn tcp_pair_with(
    budget: Duration,
    connect: impl FnOnce(&std::net::SocketAddr, Duration) -> std::io::Result<std::net::TcpStream>,
) -> std::io::Result<(std::net::TcpStream, std::net::TcpStream)> {
    let end = Instant::now() + budget;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let remaining = end.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    let tx = connect(&listener.local_addr()?, remaining)?;
    let rx = accept_own(|| listener.accept(), tx.local_addr()?, end)?;
    tx.set_nodelay(true)?;
    tx.set_nonblocking(true)?;
    rx.set_nonblocking(true)?;
    if Instant::now() >= end {
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    Ok((tx, rx))
}

/// Accepts until the connection from `own` arrives; another local process
/// could connect first. The budget is checked before every accept and once
/// more at completion, so a stream of other peers cannot hold the caller.
#[cfg(any(windows, test))]
fn accept_own<S>(
    mut accept: impl FnMut() -> std::io::Result<(S, std::net::SocketAddr)>,
    own: std::net::SocketAddr,
    end: Instant,
) -> std::io::Result<S> {
    loop {
        if Instant::now() >= end {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        match accept() {
            Ok((stream, from)) if from == own => {
                return if Instant::now() < end {
                    Ok(stream)
                } else {
                    Err(std::io::ErrorKind::TimedOut.into())
                };
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1))
            }
            Err(e) => return Err(e),
        }
    }
}

impl sys::WakeTx {
    fn signal(&self) -> std::io::Result<()> {
        self.try_signal().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::UdpSocket;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    /// The readiness thread and its tables are process-wide.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn socket() -> (u64, UdpSocket, std::net::SocketAddr) {
        let socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let addr = socket.local_addr().unwrap();
        let handle = crate::udp_handle::register(socket.try_clone().unwrap(), ProcessId::new(9000));
        (handle, socket, addr)
    }

    fn until(what: &str, mut check: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !check() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn reset() {
        OUTCOMES.lock().clear();
        until("idle thread", || waiting() == 0);
    }

    // A datagram queued before the wait is registered, and a socket that is
    // always writable, are seen without any edge to catch.
    #[test]
    fn ready_when_already_ready() {
        let _serial = SERIAL.lock();
        reset();
        let (handle, _keep, addr) = socket();
        let sender = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sender.send_to(b"x", addr).unwrap();
        let (reader, writer) = (ProcessId::new(9101), ProcessId::new(9102));
        wait(handle, reader, false, None).unwrap();
        wait(handle, writer, true, None).unwrap();
        until("both ready", || {
            outcome(reader).is_some() && outcome(writer).is_some()
        });
        assert_eq!(outcome(reader).as_deref(), Some("ready"));
        assert_eq!(outcome(writer).as_deref(), Some("ready"));
        crate::udp_handle::close(handle);
    }

    // A reader with nothing to read stays parked while a writer on the same
    // socket is released: the directions are tracked apart.
    #[test]
    fn mixed_directions_release_only_the_ready_one() {
        let _serial = SERIAL.lock();
        reset();
        let (handle, _keep, addr) = socket();
        let (reader, writer) = (ProcessId::new(9111), ProcessId::new(9112));
        wait(handle, reader, false, None).unwrap();
        wait(handle, writer, true, None).unwrap();
        until("writer released", || outcome(writer).is_some());
        assert_eq!(outcome(writer).as_deref(), Some("ready"));
        until("only the reader held", || waiting() == 1);
        assert_eq!(outcome(reader), None);
        UdpSocket::bind(("127.0.0.1", 0))
            .unwrap()
            .send_to(b"x", addr)
            .unwrap();
        until("reader released", || outcome(reader).is_some());
        assert_eq!(outcome(reader).as_deref(), Some("ready"));
        crate::udp_handle::close(handle);
    }

    // A wait whose deadline passed ends in timeout even when the socket has a
    // datagram, so the datagram stays for a later receive.
    #[test]
    fn expired_wait_times_out_before_it_reports_ready() {
        let _serial = SERIAL.lock();
        reset();
        let (handle, _keep, addr) = socket();
        UdpSocket::bind(("127.0.0.1", 0))
            .unwrap()
            .send_to(b"x", addr)
            .unwrap();
        let pid = ProcessId::new(9121);
        wait(
            handle,
            pid,
            false,
            Some(Instant::now() - Duration::from_millis(1)),
        )
        .unwrap();
        until("outcome", || outcome(pid).is_some());
        assert_eq!(outcome(pid).as_deref(), Some("timeout"));
        crate::udp_handle::close(handle);
    }

    #[test]
    fn deadline_and_close_end_a_wait() {
        let _serial = SERIAL.lock();
        reset();
        let (first, _keep1, _) = socket();
        let (second, _keep2, _) = socket();
        let (timed, closing) = (ProcessId::new(9131), ProcessId::new(9132));
        wait(
            first,
            timed,
            false,
            Some(Instant::now() + Duration::from_millis(30)),
        )
        .unwrap();
        wait(second, closing, false, None).unwrap();
        until("timeout", || outcome(timed).is_some());
        assert_eq!(outcome(timed).as_deref(), Some("timeout"));
        assert_eq!(outcome(closing), None);
        crate::udp_handle::close(second);
        until("closed", || outcome(closing).is_some());
        assert_eq!(outcome(closing).as_deref(), Some("closed"));
        crate::udp_handle::close(first);
    }

    // Cancelling an exited process removes its wait and no other, and a
    // process that never waited queues no command.
    #[test]
    fn cancel_removes_only_the_exited_process_wait() {
        let _serial = SERIAL.lock();
        reset();
        let (handle, _keep, _) = socket();
        let (gone, stays) = (ProcessId::new(9141), ProcessId::new(9142));
        wait(handle, gone, false, None).unwrap();
        wait(handle, stays, false, None).unwrap();
        until("two waits", || waiting() == 2);
        let sent = CANCELS_SENT.load(Ordering::SeqCst);
        cancel_for_pid(ProcessId::new(9143));
        assert_eq!(
            CANCELS_SENT.load(Ordering::SeqCst),
            sent,
            "a process that never waited queues no cancel"
        );
        cancel_for_pid(gone);
        assert_eq!(CANCELS_SENT.load(Ordering::SeqCst), sent + 1);
        until("one wait", || waiting() == 1);
        assert_eq!(
            outcome(gone),
            None,
            "a cancelled wait is dropped, not woken"
        );
        assert_eq!(outcome(stays), None);
        crate::udp_handle::close(handle);
        until("closed", || outcome(stays).is_some());
    }

    fn failing_poll(
        _: &sys::WakeRx,
        _: &mut [(Source, Probe)],
        _: Option<Duration>,
        _: &mut bool,
    ) -> std::io::Result<()> {
        Err(std::io::Error::from_raw_os_error(9))
    }

    // A poll that cannot work must end every wait with an error, and later
    // waits too, instead of leaving them parked or spinning.
    #[test]
    fn failing_poll_ends_every_wait_with_an_error() {
        let _serial = SERIAL.lock();
        reset();
        let channel = start(failing_poll).unwrap();
        let (handle, _keep, _) = socket();
        let (first, second) = (ProcessId::new(9151), ProcessId::new(9152));
        submit(&channel, handle, first, false, None).unwrap();
        until("first error", || outcome(first).is_some());
        assert_eq!(outcome(first).as_deref(), Some("error"));
        submit(&channel, handle, second, true, None).unwrap();
        until("second error", || outcome(second).is_some());
        assert_eq!(outcome(second).as_deref(), Some("error"));
        // The count is published after the waiters are woken.
        until("no held waits", || {
            channel.held.load(Ordering::Acquire) == 0
        });
        crate::udp_handle::close(handle);
    }

    static FLOOD_READY: AtomicBool = AtomicBool::new(false);
    static FLOOD_POLLS: AtomicUsize = AtomicUsize::new(0);
    static FLOOD_LEFT: AtomicUsize = AtomicUsize::new(usize::MAX);

    /// A poll whose first turn reports the wake socket readable once the test
    /// has queued its datagrams, and whose second turn counts what the first
    /// turn left behind before failing, which ends the thread.
    fn flood_poll(
        wake: &sys::WakeRx,
        _: &mut [(Source, Probe)],
        _: Option<Duration>,
        woken: &mut bool,
    ) -> std::io::Result<()> {
        if FLOOD_POLLS.fetch_add(1, Ordering::SeqCst) == 0 {
            while !FLOOD_READY.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            *woken = true;
            return Ok(());
        }
        let mut left = 0;
        while let Ok(n @ 1..) = wake.drain(64) {
            left += n;
        }
        FLOOD_LEFT.store(left, Ordering::SeqCst);
        Err(std::io::Error::from_raw_os_error(9))
    }

    // Notifications are drained a bounded number at a time, so a stream of
    // them cannot keep readiness and deadline work from running.
    #[test]
    fn wake_drain_is_bounded_per_turn() {
        let _serial = SERIAL.lock();
        FLOOD_READY.store(false, Ordering::SeqCst);
        FLOOD_POLLS.store(0, Ordering::SeqCst);
        FLOOD_LEFT.store(usize::MAX, Ordering::SeqCst);
        let channel = start(flood_poll).unwrap();
        let sent = DRAIN_PER_TURN * 4;
        for _ in 0..sent {
            channel.wake.signal().unwrap();
        }
        FLOOD_READY.store(true, Ordering::SeqCst);
        until("second poll", || {
            FLOOD_LEFT.load(Ordering::SeqCst) != usize::MAX
        });
        assert_eq!(FLOOD_LEFT.load(Ordering::SeqCst), sent - DRAIN_PER_TURN);
    }

    static BURST_POLLS: AtomicUsize = AtomicUsize::new(0);
    static BURST_RELEASED: AtomicBool = AtomicBool::new(false);
    static BURST_WOKEN: AtomicUsize = AtomicUsize::new(0);
    static BURST_IDLE: AtomicBool = AtomicBool::new(false);

    /// The real poll, held at its first call until the test has queued its
    /// burst, counting the turns the wake channel woke. The thread asks to
    /// block only once every command is applied; such a poll looks without
    /// waiting instead, and when nothing woke it the thread is idle and the
    /// poll fails, which ends the count.
    fn burst_poll(
        wake: &sys::WakeRx,
        probes: &mut [(Source, Probe)],
        timeout: Option<Duration>,
        woken: &mut bool,
    ) -> std::io::Result<()> {
        let first = BURST_POLLS.fetch_add(1, Ordering::SeqCst) == 0;
        while !BURST_RELEASED.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        // The first turn chose its timeout before the burst was queued.
        let idle = !first && timeout.is_none();
        sys::poll(
            wake,
            probes,
            if idle { Some(Duration::ZERO) } else { timeout },
            woken,
        )?;
        if *woken {
            BURST_WOKEN.fetch_add(1, Ordering::SeqCst);
        } else if idle {
            BURST_IDLE.store(true, Ordering::SeqCst);
            return Err(std::io::Error::from_raw_os_error(9));
        }
        Ok(())
    }

    // A burst of parks used to write one wake byte each, more than the bounded
    // drain reads in the turns that apply them, so the thread kept running
    // woken turns with nothing to do after the last one was applied. The burst
    // now leaves one byte, which wakes the turn that starts applying it.
    #[test]
    fn a_burst_of_parks_wakes_one_turn() {
        let _serial = SERIAL.lock();
        reset();
        BURST_POLLS.store(0, Ordering::SeqCst);
        BURST_RELEASED.store(false, Ordering::SeqCst);
        BURST_WOKEN.store(0, Ordering::SeqCst);
        BURST_IDLE.store(false, Ordering::SeqCst);
        let channel = start(burst_poll).unwrap();
        let (handle, _keep, _) = socket();
        let parked: Vec<ProcessId> = (0..200).map(|n| ProcessId::new(9_400 + n)).collect();
        for pid in &parked {
            submit(&channel, handle, *pid, false, None).unwrap();
        }
        BURST_RELEASED.store(true, Ordering::SeqCst);
        until("idle thread", || BURST_IDLE.load(Ordering::SeqCst));
        assert_eq!(
            BURST_WOKEN.load(Ordering::SeqCst),
            1,
            "woken turns for one burst"
        );
        // The failed idle poll ends every held wait, so each park was applied.
        until("every wait ended", || {
            parked.iter().all(|pid| outcome(*pid).is_some())
        });
        assert!(parked
            .iter()
            .all(|pid| outcome(*pid).as_deref() == Some("error")));
        crate::udp_handle::close(handle);
    }

    // A thread that is gone answers a new wait with an error and leaves
    // nothing parked, instead of reporting a wait that can never end.
    #[test]
    fn wait_on_a_stopped_thread_fails() {
        let _serial = SERIAL.lock();
        let (tx, rx) = crossbeam_channel::unbounded();
        drop(rx);
        let (wake, _wake_rx) = sys::wake_pair().unwrap();
        let channel = Channel {
            tx,
            wake,
            held: Arc::new(AtomicUsize::new(0)),
            send_wake: sys::WakeTx::signal,
            signalled: Arc::default(),
        };
        let pid = ProcessId::new(9171);
        assert!(submit(&channel, 1, pid, false, None).is_err());
        assert!(!PARKED.lock().contains_key(&pid));
    }

    static ARMED: AtomicBool = AtomicBool::new(false);
    static RELEASE: AtomicBool = AtomicBool::new(false);
    static FAIL_SEND: AtomicBool = AtomicBool::new(false);
    static POLLS: AtomicUsize = AtomicUsize::new(0);
    static HOLDS_SOCKET: AtomicBool = AtomicBool::new(false);

    /// A poll that is blocked, as an idle one is, until released; after the
    /// release it fails, which parks the thread on its command queue.
    fn blocked_poll(
        _: &sys::WakeRx,
        _: &mut [(Source, Probe)],
        _: Option<Duration>,
        _: &mut bool,
    ) -> std::io::Result<()> {
        POLLS.fetch_add(1, Ordering::SeqCst);
        ARMED.store(true, Ordering::SeqCst);
        while !RELEASE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(std::io::Error::from_raw_os_error(9))
    }

    /// A poll that stays blocked, holding the sockets it watches, until a
    /// wake byte arrives, as the real one does.
    fn wake_aware_poll(
        wake: &sys::WakeRx,
        probes: &mut [(Source, Probe)],
        _: Option<Duration>,
        woken: &mut bool,
    ) -> std::io::Result<()> {
        POLLS.fetch_add(1, Ordering::SeqCst);
        ARMED.store(true, Ordering::SeqCst);
        if !probes.is_empty() {
            HOLDS_SOCKET.store(true, Ordering::SeqCst);
        }
        loop {
            if RELEASE.load(Ordering::SeqCst) {
                return Err(std::io::Error::from_raw_os_error(9));
            }
            if wake.drain(8).is_ok_and(|n| n > 0) {
                *woken = true;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The wake fails while `FAIL_SEND` is set.
    fn switchable_send(wake: &sys::WakeTx) -> std::io::Result<()> {
        if FAIL_SEND.load(Ordering::SeqCst) {
            return Err(std::io::Error::from_raw_os_error(9));
        }
        wake.signal()
    }

    /// A readiness thread under test. Dropping it, also when an assertion
    /// failed, releases its poll and waits for the thread to end, so the next
    /// test never shares its flags with it.
    struct Running {
        channel: Option<Channel>,
        thread_refs: Arc<AtomicUsize>,
    }

    impl Running {
        fn start(poll: PollFn, send: SendWake) -> Self {
            reset();
            for flag in [&ARMED, &RELEASE, &FAIL_SEND, &HOLDS_SOCKET] {
                flag.store(false, Ordering::SeqCst);
            }
            POLLS.store(0, Ordering::SeqCst);
            let channel = start_with(poll, send).unwrap();
            Running {
                thread_refs: Arc::clone(&channel.held),
                channel: Some(channel),
            }
        }

        fn armed(poll: PollFn, send: SendWake) -> Self {
            let running = Running::start(poll, send);
            until("poll armed", || ARMED.load(Ordering::SeqCst));
            running
        }

        fn channel(&self) -> &Channel {
            self.channel.as_ref().unwrap()
        }

        fn end(&mut self) {
            RELEASE.store(true, Ordering::SeqCst);
            self.channel = None;
            let end = Instant::now() + Duration::from_secs(5);
            while Arc::strong_count(&self.thread_refs) > 1 {
                assert!(
                    Instant::now() < end || std::thread::panicking(),
                    "the readiness thread did not end"
                );
                if Instant::now() >= end {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Releases the poll, waits for the thread to process what was
        /// queued (its second poll follows the command that ends the first
        /// turn), checks it holds nothing, and ends it.
        fn finish(mut self) {
            RELEASE.store(true, Ordering::SeqCst);
            until("queued commands processed", || {
                POLLS.load(Ordering::SeqCst) >= 2
            });
            assert_eq!(self.channel().held.load(Ordering::Acquire), 0);
            self.end();
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.end();
        }
    }

    // A wake that cannot be sent while the thread is blocked in poll cannot be
    // made up later by shortening future polls: the new wait fails, and the
    // thread drops the command it finds afterwards instead of waking a
    // process that was told the wait failed.
    #[test]
    fn failed_wake_on_a_blocked_poll_fails_the_wait_and_drops_it() {
        let _serial = SERIAL.lock();
        let blocked = Running::armed(blocked_poll, switchable_send);
        let (handle, _keep, _) = socket();
        FAIL_SEND.store(true, Ordering::SeqCst);
        let pid = ProcessId::new(9181);
        assert!(submit(blocked.channel(), handle, pid, false, None).is_err());
        assert!(!PARKED.lock().contains_key(&pid));
        blocked.finish();
        assert_eq!(outcome(pid), None);
        crate::udp_handle::close(handle);
    }

    // A wait already parked behind a blocked poll is ended by its socket's
    // close even when no wake can be sent.
    #[test]
    fn close_ends_a_parked_wait_when_its_wake_fails() {
        let _serial = SERIAL.lock();
        let blocked = Running::armed(blocked_poll, switchable_send);
        let (handle, _keep, _) = socket();
        let (waiting_pid, other) = (ProcessId::new(9191), ProcessId::new(9192));
        submit(blocked.channel(), handle, waiting_pid, false, None).unwrap();
        submit(blocked.channel(), handle + 1000, other, false, None).unwrap();
        FAIL_SEND.store(true, Ordering::SeqCst);
        close_waits(Some(blocked.channel()), handle);
        assert_eq!(outcome(waiting_pid).as_deref(), Some("closed"));
        assert_eq!(outcome(other), None, "another socket's wait stays parked");
        assert!(PARKED.lock().contains_key(&other));
        cancel_waits(None, other);
        blocked.finish();
        assert_eq!(outcome(other), None);
        crate::udp_handle::close(handle);
    }

    // The same for an exiting process: its wait is gone at once, whether or
    // not the thread can be woken, and never completes afterwards.
    #[test]
    fn cancel_ends_a_parked_wait_when_its_wake_fails() {
        let _serial = SERIAL.lock();
        let blocked = Running::armed(blocked_poll, switchable_send);
        let (handle, _keep, _) = socket();
        let (gone, stays) = (ProcessId::new(9193), ProcessId::new(9194));
        submit(blocked.channel(), handle, gone, false, None).unwrap();
        submit(blocked.channel(), handle, stays, false, None).unwrap();
        FAIL_SEND.store(true, Ordering::SeqCst);
        cancel_waits(Some(blocked.channel()), gone);
        assert!(!PARKED.lock().contains_key(&gone));
        assert!(
            PARKED.lock().contains_key(&stays),
            "another process keeps its wait"
        );
        cancel_waits(None, stays);
        blocked.finish();
        assert_eq!((outcome(gone), outcome(stays)), (None, None));
        crate::udp_handle::close(handle);
    }

    // The poll holds the descriptor of every socket it watches, so a closed
    // socket's port stays bound until the poll returns. The wake channel is
    // not a datagram socket and is made at startup, so close reaches the poll
    // whatever the UDP stack does, and the poll then lets go of the descriptor.
    #[test]
    fn close_releases_the_port_held_by_an_armed_poll() {
        let _serial = SERIAL.lock();
        let mut running = Running::armed(wake_aware_poll, sys::WakeTx::signal);
        let socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let addr = socket.local_addr().unwrap();
        let handle = crate::udp_handle::register(socket, ProcessId::new(9000));
        let pid = ProcessId::new(9196);
        submit(running.channel(), handle, pid, false, None).unwrap();
        until("poll holds the socket", || {
            HOLDS_SOCKET.load(Ordering::SeqCst)
        });
        assert!(UdpSocket::bind(addr).is_err(), "the watched port is bound");
        crate::udp_handle::close(handle);
        close_waits(Some(running.channel()), handle);
        assert_eq!(outcome(pid).as_deref(), Some("closed"));
        until("port released", || UdpSocket::bind(addr).is_ok());
        running.end();
    }

    static RACE_PID: AtomicUsize = AtomicUsize::new(0);

    /// A poll that finds every wanted direction ready at once.
    fn ready_poll(
        _: &sys::WakeRx,
        probes: &mut [(Source, Probe)],
        _: Option<Duration>,
        _: &mut bool,
    ) -> std::io::Result<()> {
        if RELEASE.load(Ordering::SeqCst) {
            return Err(std::io::Error::from_raw_os_error(9));
        }
        if probes.is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        for (_, p) in probes.iter_mut() {
            p.can_read = p.want_read;
            p.can_write = p.want_write;
        }
        Ok(())
    }

    /// A wake send that returns its error only after the thread has taken the
    /// wait and published its outcome.
    fn send_failing_after_completion(_: &sys::WakeTx) -> std::io::Result<()> {
        let pid = ProcessId::new(RACE_PID.load(Ordering::SeqCst) as u64);
        let end = Instant::now() + Duration::from_secs(5);
        while outcome(pid).is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(std::io::Error::from_raw_os_error(9))
    }

    // A wait the thread completed before the failed send returned has one
    // outcome, and the caller is told it parked rather than that it failed:
    // an error answer next to a delivered result would let the result reach
    // that process's next wait.
    #[test]
    fn a_wait_completed_before_its_wake_error_is_reported_parked() {
        let _serial = SERIAL.lock();
        let running = Running::start(ready_poll, send_failing_after_completion);
        let (handle, _keep, _) = socket();
        let pid = ProcessId::new(9195);
        RACE_PID.store(9195, Ordering::SeqCst);
        let result = submit(running.channel(), handle, pid, false, None);
        assert!(
            result.is_ok(),
            "the wait completed, so the caller parks on its outcome"
        );
        assert_eq!(outcome(pid).as_deref(), Some("ready"));
        assert_eq!(OUTCOMES.lock().iter().filter(|(p, _)| *p == pid).count(), 1);
        drop(running);
        crate::udp_handle::close(handle);
    }

    static IN_FAILING_SEND: AtomicBool = AtomicBool::new(false);
    static LET_FAIL: AtomicBool = AtomicBool::new(false);
    static OTHER_RETURNED: AtomicBool = AtomicBool::new(false);

    /// While `FAIL_SEND` is set, the next wake is held until `LET_FAIL` and
    /// then fails; every other wake is sent.
    fn held_failing_send(wake: &sys::WakeTx) -> std::io::Result<()> {
        if !FAIL_SEND.swap(false, Ordering::SeqCst) {
            return wake.signal();
        }
        IN_FAILING_SEND.store(true, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(5);
        while !LET_FAIL.load(Ordering::SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(std::io::Error::from_raw_os_error(9))
    }

    // A notifier that queues its command while another one's wake write is
    // failing must not count on that write: it writes its own byte once the
    // failure is known, so the thread, blocked in a poll that only a wake
    // byte ends, still takes its wait. Counting on the failed write would
    // leave the wait parked for good. This is notify's rule that the mark is
    // set only once a byte is written, and stays clear when the write fails.
    #[test]
    fn a_notifier_behind_a_failing_wake_writes_its_own() {
        let _serial = SERIAL.lock();
        let running = Running::armed(wake_aware_poll, held_failing_send);
        for flag in [&IN_FAILING_SEND, &LET_FAIL, &OTHER_RETURNED] {
            flag.store(false, Ordering::SeqCst);
        }
        let (handle, _keep, _) = socket();
        let (failed, other) = (ProcessId::new(9301), ProcessId::new(9302));
        let channel = running.channel();
        FAIL_SEND.store(true, Ordering::SeqCst);
        std::thread::scope(|scope| {
            let failing = scope.spawn(|| submit(channel, handle, failed, false, None));
            until("the failing wake is being written", || {
                IN_FAILING_SEND.load(Ordering::SeqCst)
            });
            let notifying = scope.spawn(|| {
                let result = submit(channel, handle, other, false, None);
                OTHER_RETURNED.store(true, Ordering::SeqCst);
                result
            });
            until("both commands queued", || channel.tx.len() == 2);
            // The other notifier now waits on the mark's lock until the
            // failing write returns, which nothing can observe. One that read
            // the mark without that lock would find it set and return well
            // within this bound, before the write fails.
            let overlap = Instant::now() + Duration::from_millis(100);
            while !OTHER_RETURNED.load(Ordering::SeqCst) && Instant::now() < overlap {
                std::thread::sleep(Duration::from_millis(1));
            }
            LET_FAIL.store(true, Ordering::SeqCst);
            assert!(
                failing.join().unwrap().is_err(),
                "the failed wake fails its own wait"
            );
            assert!(notifying.join().unwrap().is_ok());
        });
        until("the thread holds the other wait", || {
            channel.held.load(Ordering::Acquire) == 1
        });
        assert!(!PARKED.lock().contains_key(&failed));
        cancel_waits(None, other);
        drop(running);
        crate::udp_handle::close(handle);
    }

    // A pipe nobody drains fills up. The send that finds it full is counted as
    // signalled because the pipe is readable. Some kernels free write room
    // only after a whole buffer is consumed, so the drain is repeated.
    #[cfg(unix)]
    #[test]
    fn a_full_wake_channel_counts_as_signalled_and_is_readable() {
        let (tx, rx) = sys::wake_pair().unwrap();
        let mut sent = 0usize;
        while tx.try_signal().unwrap() {
            sent += 1;
            assert!(sent < 10_000_000, "the wake pipe never filled");
        }
        assert!(tx.signal().is_ok(), "a full channel is still signalled");
        assert!(rx.drain(8).unwrap() > 0, "a full channel is readable");
        let mut drains = 0;
        while !tx.try_signal().unwrap() {
            assert!(rx.drain(64).unwrap() > 0, "still readable while full");
            drains += 1;
            assert!(drains < 100_000, "draining never made room");
        }
    }

    // The pair is made within its budget.
    #[test]
    fn the_tcp_pair_is_made() {
        let (tx, rx) = tcp_pair(Duration::from_secs(5)).unwrap();
        use std::io::{Read, Write};
        (&tx).write_all(&[1]).unwrap();
        let mut byte = [0u8; 1];
        until("byte arrives", || {
            (&rx).read(&mut byte).is_ok_and(|n| n == 1)
        });
    }

    // Connect gets only what is left of the budget, not the whole budget again,
    // and a pair that is not finished within the budget is refused.
    #[test]
    fn the_tcp_pair_connect_gets_the_time_left_and_a_late_pair_is_refused() {
        let budget = Duration::from_secs(5);
        let mut offered = None;
        let pair = tcp_pair_with(budget, |addr, remaining| {
            offered = Some(remaining);
            std::net::TcpStream::connect_timeout(addr, remaining)
        });
        assert!(pair.is_ok());
        assert!(
            offered.unwrap() < budget,
            "connect was offered the whole budget again: {offered:?}"
        );

        let late = tcp_pair_with(Duration::from_millis(40), |addr, remaining| {
            let stream = std::net::TcpStream::connect_timeout(addr, remaining);
            std::thread::sleep(Duration::from_millis(60));
            stream
        });
        assert_eq!(late.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    // A stream of other peers that never stops cannot hold the rendezvous past
    // its budget, and the own connection arriving after the budget is refused.
    #[test]
    fn other_peers_cannot_hold_the_rendezvous_past_its_budget() {
        let own: std::net::SocketAddr = "127.0.0.1:50001".parse().unwrap();
        let other: std::net::SocketAddr = "127.0.0.1:50002".parse().unwrap();
        let start = Instant::now();
        let mut calls = 0;
        let result = accept_own(
            || {
                calls += 1;
                std::thread::sleep(Duration::from_millis(1));
                if start.elapsed() > Duration::from_secs(3) {
                    return Err(std::io::Error::other("held past the budget"));
                }
                Ok(((), other))
            },
            own,
            start + Duration::from_millis(50),
        );
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{calls} accepts held the rendezvous"
        );

        let late = Instant::now();
        let result = accept_own(
            || {
                std::thread::sleep(Duration::from_millis(30));
                Ok(((), own))
            },
            own,
            late + Duration::from_millis(10),
        );
        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::TimedOut,
            "an own connection after the budget is refused"
        );
        assert!(accept_own(
            || Ok(((), own)),
            own,
            Instant::now() + Duration::from_secs(5)
        )
        .is_ok());
    }

    /// The thread's side of a wake channel whose write end is gone, running
    /// the real poll adapter. `queued` runs first, so its commands are the
    /// thread's first turn. The test owns the auxiliary endpoint and the thread.
    struct DeadWake {
        channel: Option<Channel>,
        _live_rx: sys::WakeRx,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl DeadWake {
        fn start(queued: impl FnOnce(&Channel)) -> Self {
            let (live_tx, live_rx) = sys::wake_pair().unwrap();
            let (dead_tx, wake_rx) = sys::wake_pair().unwrap();
            drop(dead_tx);
            let (tx, rx) = crossbeam_channel::unbounded();
            let held = Arc::new(AtomicUsize::new(0));
            let thread_held = Arc::clone(&held);
            let signalled: Arc<Mutex<bool>> = Arc::default();
            let thread_signalled = Arc::clone(&signalled);
            let channel = Channel {
                tx,
                wake: live_tx,
                held,
                send_wake: sys::WakeTx::signal,
                signalled,
            };
            queued(&channel);
            let thread = std::thread::spawn(move || {
                run(wake_rx, rx, sys::poll, thread_held, thread_signalled)
            });
            DeadWake {
                channel: Some(channel),
                _live_rx: live_rx,
                thread: Some(thread),
            }
        }

        fn channel(&self) -> &Channel {
            self.channel.as_ref().unwrap()
        }
    }

    impl Drop for DeadWake {
        // The thread ends when the last sender is dropped.
        fn drop(&mut self) {
            self.channel.take();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    // A wake channel that has lost its peer ends the waits with an error, lets
    // go of the watched socket and answers later waits the same way, instead of
    // spinning on the dead channel or leaving receivers parked.
    #[test]
    fn a_dead_wake_channel_fails_waits_and_releases_the_socket() {
        let _serial = SERIAL.lock();
        reset();
        let bound = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let addr = bound.local_addr().unwrap();
        let handle = crate::udp_handle::register(bound, ProcessId::new(9000));
        let first = ProcessId::new(9197);
        // Queued before the thread starts, so it holds the socket in its
        // first poll, which finds the wake channel dead.
        let dead = DeadWake::start(|channel| submit(channel, handle, first, false, None).unwrap());
        until("first wait ends", || outcome(first).is_some());
        assert_eq!(outcome(first).as_deref(), Some("error"));
        crate::udp_handle::close(handle);
        assert!(
            UdpSocket::bind(addr).is_ok(),
            "the thread kept the closed socket"
        );
        let later = ProcessId::new(9198);
        let (handle, _keep, _) = socket();
        let _ = submit(dead.channel(), handle, later, false, None);
        until("later wait ends", || outcome(later).is_some());
        assert_eq!(outcome(later).as_deref(), Some("error"));
        crate::udp_handle::close(handle);
    }

    fn no_wake(_: &sys::WakeTx) -> std::io::Result<()> {
        Ok(())
    }

    // The real poll adapter, not a stand-in, is interrupted by close and lets
    // go of the descriptor it was holding. The wait is queued without any
    // wake byte and before the thread starts, so its only watched poll blocks on a clean pipe and
    // the close notification is the one thing that can end it.
    #[test]
    fn close_interrupts_the_real_poll_and_releases_the_port() {
        let _serial = SERIAL.lock();
        reset();
        let (wake, wake_rx) = sys::wake_pair().unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let held = Arc::new(AtomicUsize::new(0));
        let thread_held = Arc::clone(&held);
        let (spare_tx, _spare_rx) = sys::wake_pair().unwrap();
        let silent = Channel {
            tx: tx.clone(),
            wake: spare_tx,
            held: Arc::clone(&held),
            send_wake: no_wake,
            signalled: Arc::default(),
        };
        let signalled: Arc<Mutex<bool>> = Arc::default();
        let thread_signalled = Arc::clone(&signalled);
        let channel = Channel {
            tx,
            wake,
            held,
            send_wake: sys::WakeTx::signal,
            signalled,
        };
        let bound = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let addr = bound.local_addr().unwrap();
        let handle = crate::udp_handle::register(bound, ProcessId::new(9000));
        let pid = ProcessId::new(9199);
        submit(&silent, handle, pid, false, None).unwrap();
        let thread =
            std::thread::spawn(move || run(wake_rx, rx, sys::poll, thread_held, thread_signalled));
        until("thread holds the wait", || {
            channel.held.load(Ordering::Acquire) == 1
        });
        assert!(UdpSocket::bind(addr).is_err(), "the watched port is bound");
        crate::udp_handle::close(handle);
        close_waits(Some(&channel), handle);
        assert_eq!(outcome(pid).as_deref(), Some("closed"));
        until("port released", || UdpSocket::bind(addr).is_ok());
        // Closing the write end is what ends the thread: it finds the wake
        // channel dead and returns once the command senders are gone.
        drop((silent, channel));
        thread.join().unwrap();
    }

    // A process whose standard streams are closed would give the lowest free
    // descriptors to the wake pipe. The child closes them, as an embedding
    // might have, and reports whether either end landed in a standard slot.
    // Its success code is not 0, which is what the test binary exits with
    // when the filter names no test.
    #[cfg(unix)]
    #[test]
    fn the_wake_pipe_stays_out_of_the_standard_descriptor_slots() {
        const OUT_OF_THE_SLOTS: i32 = 42;
        if std::env::var_os("NERA_WAKE_STD_PROBE").is_some() {
            for fd in 0..3 {
                unsafe { libc::close(fd) };
            }
            let code = match sys::wake_pair() {
                Ok((tx, rx)) if tx.raw_fd() > 2 && rx.raw_fd() > 2 => OUT_OF_THE_SLOTS,
                Ok(_) => 17,
                Err(_) => 18,
            };
            std::process::exit(code);
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "readiness::tests::the_wake_pipe_stays_out_of_the_standard_descriptor_slots",
                "--test-threads=1",
            ])
            .env("NERA_WAKE_STD_PROBE", "1")
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(OUT_OF_THE_SLOTS), "a wake pipe end was placed in a standard slot (17), setup failed (18) or the probe did not run");
    }

    // Startup-state contract of the one-use pipe, on a private instance so
    // it neither takes nor depends on the runtime's own prepared pair.
    #[cfg(all(
        unix,
        not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly",
            target_os = "illumos"
        ))
    ))]
    #[test]
    fn the_prepared_pipe_is_taken_once_and_never_recreated() {
        let prepared = sys::Prepared::new();
        assert!(prepared
            .take()
            .err()
            .unwrap()
            .to_string()
            .contains("not prepared"));
        // The failed take is terminal: a later start cannot reopen creation.
        prepared.prepare(|| panic!("created after a take"));

        let prepared = sys::Prepared::new();
        prepared.prepare(sys::wake_pair);
        prepared.prepare(|| panic!("created twice"));
        assert!(prepared.take().is_ok());
        assert!(prepared
            .take()
            .err()
            .unwrap()
            .to_string()
            .contains("already taken"));
        prepared.prepare(|| panic!("created after a take"));
    }

    #[cfg(all(
        unix,
        not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly",
            target_os = "illumos"
        ))
    ))]
    #[test]
    fn a_failed_preparation_fails_the_pipe_take_and_is_not_retried() {
        let prepared = sys::Prepared::new();
        prepared.prepare(|| Err(std::io::Error::other("pipe limit")));
        prepared.prepare(|| panic!("retried after failure"));
        assert!(prepared
            .take()
            .err()
            .unwrap()
            .to_string()
            .contains("pipe limit"));
        assert!(prepared
            .take()
            .err()
            .unwrap()
            .to_string()
            .contains("already taken"));
    }

    // Concurrent takes see exactly one pair; no interleaving can find the
    // slot empty and unprepared between the take and its terminal mark.
    #[cfg(all(
        unix,
        not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly",
            target_os = "illumos"
        ))
    ))]
    #[test]
    fn concurrent_takes_get_one_pair_and_creation_never_reruns() {
        for _ in 0..200 {
            let prepared = std::sync::Arc::new(sys::Prepared::new());
            prepared.prepare(sys::wake_pair);
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let prepared = prepared.clone();
                    std::thread::spawn(move || {
                        prepared.prepare(|| panic!("created while taking"));
                        prepared.take().is_ok()
                    })
                })
                .collect();
            let wins = handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|won| *won)
                .count();
            assert_eq!(wins, 1);
        }
    }
}
