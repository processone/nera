//! Event-driven I/O reactor using mio (epoll/kqueue on Unix, the completion
//! port on Windows).
//!
//! Replaces the blocking I/O thread pool for TCP operations. A single
//! reactor thread runs `mio::Poll`, dispatching readiness events to perform
//! non-blocking I/O and wake suspended Erlang processes. On every target it
//! accepts for a parked process itself. On Unix it also sends, connects and
//! waits for a parked passive receive, which it only signals, and the worker it
//! wakes reads (`socket::passive_read`); on Windows those, active reads and UDP
//! stay on the readiness thread (`readiness.rs`).
//!
//! Live sockets are owned by the global registry (`socket.rs`). A removed
//! socket stays alive until it is deregistered. Poll registers the registry's
//! sockets through `source.rs`, which lends each one without owning it. This allows FFI threads
//! to attempt non-blocking I/O directly (fast path) while the reactor
//! handles the WouldBlock fallback. A connect still in progress has no
//! registry entry yet, so the reactor holds its stream (`connects.rs`) until
//! it answers, fails over or reaches its deadline.
//!
//! File I/O and name lookups still use the blocking thread pool (`io_pool.rs`)
//! since regular files do not support readiness polling on any OS and the
//! system resolver blocks.

use crate::socket::ActiveMode;
use std::collections::{HashMap, HashSet};

mod accept_waiters;
use accept_waiters::AcceptWaiters;
#[cfg(mio_supported)]
mod connects;
#[cfg(mio_supported)]
use connects::Connects;
mod sends_behind;
#[cfg(mio_supported)]
use crate::socket::tcp::ReadPath;
use crate::socket::tcp::ReceiveKind;
use sends_behind::SendsBehind;
mod source;
use source::Sources;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use mio::{Events, Interest, Poll, Token, Waker};

use crate::io_pool::complete_io;
use crate::process::{IoResult, ProcessId, ASTATUS_EXITED};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Token(0) is reserved for the Waker (command channel notification).
const WAKER_TOKEN: Token = Token(0);

/// Monotonic token counter shared between reactor and FFI threads.
/// Starts at 1 (0 is the Waker).
static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(1);

/// Number of live reactor registrations (both pending ops and active-mode sockets).
/// Updated by the reactor thread on add/remove for lock-free `has_pending()`.
static PENDING_COUNT: AtomicUsize = AtomicUsize::new(0);

// Makes the next `arm_for` on this thread fail, so tests reach the error
// path a poll that rejects a registration takes.
#[cfg(test)]
thread_local! {
    static ARM_FAULT: std::cell::Cell<Option<io::ErrorKind>> = const { std::cell::Cell::new(None) };
    // The interest each socket's registration was last armed with on this
    // thread, which the poll offers no way to read back.
    static ARMED: std::cell::RefCell<HashMap<crate::socket::SocketHandle, Interest>> = std::cell::RefCell::new(HashMap::new());
}

/// Connections a listener's parked accepts take per event on Windows, so one
/// busy listener does not hold the reactor while others wait; Unix edges
/// report a backlog once, which the drain must empty.
#[cfg(windows)]
const ACCEPTS_PER_TURN: usize = 16;

// -- Reactor diagnostic counters ------------------------------------------

/// Total readiness events dispatched (excluding waker events).
static COUNTER_EVENTS: AtomicUsize = AtomicUsize::new(0);
/// Events where the token was not found in the pending map (stale/spurious).
static COUNTER_MISSING_TOKEN: AtomicUsize = AtomicUsize::new(0);
/// Total active-mode reads dispatched to workers.
static COUNTER_ACTIVE_READS_DONE: AtomicUsize = AtomicUsize::new(0);
/// setopts fast-path hits: data was available immediately on the worker thread.
pub static COUNTER_SETOPTS_FASTPATH: AtomicUsize = AtomicUsize::new(0);

/// Reactor diagnostic snapshot.
#[derive(Debug, Clone)]
pub struct ReactorCounters {
    pub events: usize,
    pub missing_token: usize,
    pub active_reads_done: usize,
    pub setopts_fastpath: usize,
    pub pending: usize,
}

/// Read the current reactor diagnostic counters (lock-free).
pub fn reactor_counters() -> ReactorCounters {
    ReactorCounters {
        events: COUNTER_EVENTS.load(Ordering::Relaxed),
        missing_token: COUNTER_MISSING_TOKEN.load(Ordering::Relaxed),
        active_reads_done: COUNTER_ACTIVE_READS_DONE.load(Ordering::Relaxed),
        setopts_fastpath: COUNTER_SETOPTS_FASTPATH.load(Ordering::Relaxed),
        pending: PENDING_COUNT.load(Ordering::Relaxed),
    }
}

// ---------------------------------------------------------------------------
// Pending operation descriptors
// ---------------------------------------------------------------------------

/// Describes what a process is waiting for on a socket.
pub enum PendingOp {
    /// Waiting for a new connection on a listener.
    Accept {
        pid: ProcessId,
        listener_handle: crate::socket::SocketHandle,
    },
    /// Waiting for available bytes, an exact count, or a complete line.
    Recv {
        pid: ProcessId,
        stream_handle: crate::socket::SocketHandle,
        kind: ReceiveKind,
        buf: Vec<u8>,
        deadline: Option<Instant>,
    },
    /// A passive receive waiting for readiness only. The reactor signals and
    /// queues the process; the resuming worker reads. The receive waits in
    /// the socket's slot; see `socket::passive_read`.
    RecvNotify {
        pid: ProcessId,
        stream_handle: crate::socket::SocketHandle,
        deadline: Option<Instant>,
        process: Arc<crate::process::ProcessEntry>,
        /// The socket whose slot holds the receive, also after a close
        /// removes its handle.
        entry: Arc<crate::socket::SocketEntry>,
    },
    /// Waiting to write remaining bytes. Its place keeps newer sends on the
    /// socket behind it until it leaves.
    Send {
        pid: ProcessId,
        stream_handle: crate::socket::SocketHandle,
        buf: Vec<u8>,
        offset: usize,
        deadline: Option<Instant>,
        place: crate::socket::SendPlace,
    },
}

impl PendingOp {
    fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Recv { deadline, .. }
            | Self::Send { deadline, .. }
            | Self::RecvNotify { deadline, .. } => *deadline,
            Self::Accept { .. } => None,
        }
    }

    /// The process ID that owns this pending operation.
    fn pid(&self) -> ProcessId {
        match self {
            PendingOp::Accept { pid, .. } => *pid,
            PendingOp::Recv { pid, .. } => *pid,
            PendingOp::RecvNotify { pid, .. } => *pid,
            PendingOp::Send { pid, .. } => *pid,
        }
    }

    /// The socket handle this operation is waiting on.
    fn socket_handle(&self) -> crate::socket::SocketHandle {
        match self {
            PendingOp::Accept {
                listener_handle, ..
            } => *listener_handle,
            PendingOp::Recv { stream_handle, .. } => *stream_handle,
            PendingOp::RecvNotify { stream_handle, .. } => *stream_handle,
            PendingOp::Send { stream_handle, .. } => *stream_handle,
        }
    }

    /// The mio Interest needed for this operation.
    fn interest(&self) -> Interest {
        match self {
            PendingOp::Accept { .. } => Interest::READABLE,
            PendingOp::Recv { .. } | PendingOp::RecvNotify { .. } => Interest::READABLE,
            PendingOp::Send { .. } => Interest::WRITABLE,
        }
    }
}

// ---------------------------------------------------------------------------
// Commands sent from FFI threads to the reactor
// ---------------------------------------------------------------------------

pub enum ReactorCommand {
    /// Register a pending I/O operation for a process.
    Register { token: Token, op: PendingOp },
    /// Deregister a socket from the poll (on close).
    Deregister {
        handle: crate::socket::SocketHandle,
        entry: Arc<crate::socket::SocketEntry>,
    },
    /// Cancel all pending operations for a process (on exit).
    CancelForPid { pid: ProcessId },
    /// Wait for a connect still in progress, which has no socket handle yet.
    #[cfg(mio_supported)]
    Connect {
        token: Token,
        pid: ProcessId,
        parked: crate::socket::connect::ParkedConnect,
        deadline: Option<Instant>,
    },
    /// Shut down the reactor thread.
    Shutdown,
    /// Register a socket for persistent active-mode readiness notifications.
    /// The reactor will push `ActiveReadReady` fragments to the worker — no
    /// actual read happens on the reactor thread.
    RegisterActive {
        stream_handle: crate::socket::SocketHandle,
        controlling_pid: ProcessId,
    },
    /// Deregister a socket from active-mode (called when socket goes passive
    /// or is closed).
    DeregisterActive { handle: crate::socket::SocketHandle },
    /// Re-arm edge trigger for an active-mode socket after worker finishes
    /// reading, unless an `{active, N}` count or `once` just left it passive. Sent by worker threads instead of using shared_registry
    /// to ensure reliable re-arm on the reactor's own poll.
    RearmActive {
        stream_handle: crate::socket::SocketHandle,
    },
    /// A worker-side passive receive on a counted socket ended; give the
    /// count back the read registration the receive took over.
    ResumeActive { handle: crate::socket::SocketHandle },
    /// A newer receive took the socket's slot from `pid`'s parked receive:
    /// end its readiness wait and wake it, and its worker answers it.
    Interrupt {
        handle: crate::socket::SocketHandle,
        pid: ProcessId,
    },
    /// The call waiting, suspended, for the socket's slot while another
    /// receive reads changed: `deadline` is the new call's, or `None` when no
    /// call with a deadline waits. At it, a call still waiting answers the
    /// timeout. The socket is not kept open for it.
    TurnDeadline {
        handle: crate::socket::SocketHandle,
        deadline: Option<(Instant, std::sync::Weak<crate::socket::SocketEntry>)>,
    },
}

/// A descriptor's poll token and the way back from it. The token is made when
/// the descriptor first registers and kept until its socket closes, so a wait
/// that ends or takes over never changes what the kernel reports under.
#[derive(Default)]
struct Descriptors {
    token_of: HashMap<crate::socket::SocketHandle, Token>,
    handle_of: HashMap<Token, crate::socket::SocketHandle>,
    /// The descriptors the poll holds a registration for, which is not the
    /// same as having a wait: a registration outlives the wait that made it
    /// while another wait or an active read still needs it.
    in_kernel: HashSet<crate::socket::SocketHandle>,
    /// Kernel adds and removes, so a test can tell a registration that stayed
    /// from one that was removed and added again.
    #[cfg(test)]
    adds: usize,
    #[cfg(test)]
    removes: usize,
}

impl Descriptors {
    fn token(&mut self, handle: crate::socket::SocketHandle) -> Token {
        let token = *self
            .token_of
            .entry(handle)
            .or_insert_with(|| Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)));
        self.handle_of.insert(token, handle);
        token
    }

    fn handle(&self, token: Token) -> Option<crate::socket::SocketHandle> {
        self.handle_of.get(&token).copied()
    }

    fn forget(&mut self, handle: crate::socket::SocketHandle) {
        self.in_kernel.remove(&handle);
        if let Some(token) = self.token_of.remove(&handle) {
            self.handle_of.remove(&token);
        }
    }
}

/// The process an active read's notification goes to: a count follows the
/// live owner, the legacy modes keep the process that registered them.
fn read_recipient(mode: ActiveMode, owner: Option<ProcessId>, registered: ProcessId) -> ProcessId {
    match (mode, owner) {
        (ActiveMode::Counted, Some(owner)) if owner.get() != 0 => owner,
        _ => registered,
    }
}

/// Persistent active-mode registration. Kept across events — NOT removed
/// per readiness notification like `PendingOp`.
struct ActiveReg {
    controlling_pid: ProcessId,
    stream_handle: crate::socket::SocketHandle,
    /// Shared flag: reactor sets `true` before dispatch, worker clears after
    /// draining reads. Reactor skips dispatch when still `true`.
    in_flight: Arc<AtomicBool>,
    /// Whether the descriptor's registration listens for this reader's reads.
    /// A refused arm ends only a reader nothing has armed: one already armed
    /// keeps its registration, which a refused change leaves as it was.
    armed: bool,
}

// ---------------------------------------------------------------------------
// ReactorHandle — cloneable, send to the reactor from any thread
// ---------------------------------------------------------------------------

/// Tracks registration work from before enqueue until the reactor publishes
/// its live registration or finishes rejecting/discarding the command.
struct PendingRegistration(Arc<AtomicUsize>);

impl Drop for PendingRegistration {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

struct QueuedCommand {
    command: ReactorCommand,
    _registration: Option<PendingRegistration>,
}

/// A cheaply cloneable handle for communicating with the reactor thread.
#[derive(Clone)]
pub struct ReactorHandle {
    cmd_tx: Sender<QueuedCommand>,
    /// Shared by clones and queued/in-flight registration guards. Ordinary
    /// rearm/deregister traffic does not create a new future wake source.
    pending_registrations: Arc<AtomicUsize>,
    waker: Arc<Waker>,
    /// Coalescing flag: `true` means a wake-up has already been signalled
    /// and the reactor has not yet drained the command channel. Subsequent
    /// `send_command` calls observe the flag and skip the `waker.wake()`
    /// syscall — the pending wake will cause the reactor to drain all
    /// queued commands in one pass. The reactor keeps it set through its
    /// active phase and clears it only before blocking in `poll`, then
    /// rechecks the channel, so a command pushed after that point triggers a
    /// new wake.
    ///
    /// This is the dispatch-side half of Phase 5 workstream #1 — the
    /// 2026-04-14 park/unpark audit showed ~84% of worker wall time was
    /// in this single `Waker::wake` → `kevent(EVFILT_USER)` syscall due
    /// to kqueue lock contention across 8 workers hammering one shared
    /// kqueue at ~70k commands/sec.
    wake_pending: Arc<AtomicBool>,
}

impl ReactorHandle {
    /// Send a command to the reactor and wake it from poll() — coalescing
    /// back-to-back wakes via the `wake_pending` flag so that N commands
    /// pushed between reactor drains cost at most one `waker.wake()` syscall.
    /// Whether the reactor took the command; a reactor that has stopped drops
    /// it.
    pub fn send_command(&self, cmd: ReactorCommand) -> bool {
        // A queued `ResumeActive` may carry a socket's only read registration;
        // the runtime must not see no I/O and stop before it is handled.
        #[cfg(mio_supported)]
        let connecting = matches!(&cmd, ReactorCommand::Connect { .. });
        #[cfg(not(mio_supported))]
        let connecting = false;
        let registration = if connecting
            || matches!(
                &cmd,
                ReactorCommand::Register { .. }
                    | ReactorCommand::RegisterActive { .. }
                    | ReactorCommand::ResumeActive { .. }
            ) {
            self.pending_registrations.fetch_add(1, Ordering::AcqRel);
            Some(PendingRegistration(Arc::clone(&self.pending_registrations)))
        } else {
            None
        };
        if self
            .cmd_tx
            .send(QueuedCommand {
                command: cmd,
                _registration: registration,
            })
            .is_err()
        {
            // SendError drops the envelope and releases its guard as well.
            return false;
        }
        // swap(true, Release) publishes the cmd_tx.send above before any
        // concurrent drain_commands observes wake_pending=true. Only the
        // worker that flipped the flag from false to true issues the
        // actual wake syscall; the rest ride for free.
        if !self.wake_pending.swap(true, Ordering::Release) {
            let _ = self.waker.wake();
        }
        true
    }

    /// Allocate a unique Token and register a pending I/O operation. False
    /// when the reactor did not take it.
    pub fn register_op(&self, op: PendingOp) -> bool {
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        self.send_command(ReactorCommand::Register { token, op })
    }

    /// Cancel all pending operations for a process.
    pub fn cancel_for_pid(&self, pid: ProcessId) {
        self.send_command(ReactorCommand::CancelForPid { pid });
    }

    /// Wait for a connect still in progress, then answer its process.
    #[cfg(mio_supported)]
    pub(crate) fn park_connect(
        &self,
        pid: ProcessId,
        parked: crate::socket::connect::ParkedConnect,
        deadline: Option<Instant>,
    ) {
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        self.send_command(ReactorCommand::Connect {
            token,
            pid,
            parked,
            deadline,
        });
    }

    /// Includes registrations queued or being processed, not just live I/O.
    pub fn has_pending(&self) -> bool {
        // Read handoff ownership first: observing its release synchronizes
        // with publication of the live registration before the next load.
        self.pending_registrations.load(Ordering::Acquire) > 0
            || PENDING_COUNT.load(Ordering::Acquire) > 0
    }

    /// Shut down the reactor thread.
    pub fn shutdown(&self) {
        self.send_command(ReactorCommand::Shutdown);
    }
}

// ---------------------------------------------------------------------------
// IoReactor — the reactor state, owned by the reactor thread
// ---------------------------------------------------------------------------

struct IoReactor {
    poll: Poll,
    cmd_rx: Receiver<QueuedCommand>,
    shutdown: Arc<AtomicBool>,

    /// Shared with all `ReactorHandle` clones. See `ReactorHandle::wake_pending`
    /// for the coalescing protocol.
    wake_pending: Arc<AtomicBool>,

    /// Token → PendingOp mapping for active operations.
    pending: HashMap<Token, PendingOp>,

    /// Socket handle → Token. Tracks which handles are registered with poll
    /// and their current token. Used to decide register vs reregister.
    handle_to_token: HashMap<crate::socket::SocketHandle, Token>,

    /// Additional acceptors for each listener, in arrival order. The head
    /// lives in `pending`; all waiters share its one poll registration.
    accept_waiters: AcceptWaiters,

    /// Sends parked behind the operation holding their descriptor's
    /// registration, in arrival order, unregistered and indexed apart from
    /// `pending`.
    sends_behind: SendsBehind,

    /// The poll token each descriptor registers under, for as long as the
    /// socket lives. Waits come and go on it without the token changing.
    descriptors: Descriptors,

    /// Every socket's registration with `poll` goes through this one seam.
    sources: Sources,

    /// Persistent active-mode registrations (NOT removed per event).
    /// Reactor dispatches readiness notifications; workers do actual reads.
    active_regs: HashMap<Token, ActiveReg>,

    /// Socket handle → Token for active registrations (lookup + dedup).
    active_handle_to_token: HashMap<crate::socket::SocketHandle, Token>,

    /// Connects in progress, each under its own token. Windows connects wait
    /// on the readiness thread.
    #[cfg(mio_supported)]
    connects: Connects,

    /// Processes this loop pass queued on the injector and has not yet woken
    /// workers for; see `flush_wakes`.
    pending_wakes: usize,

    /// The deadline of the call waiting for each socket's slot.
    turn_deadlines: TurnDeadlines,
}

#[cfg(windows)]
impl Drop for IoReactor {
    // A Windows view is released without a deregistration of its own, so the
    // live ones are deregistered here, ahead of the field drops that release
    // them.
    fn drop(&mut self) {
        self.sources.release_all(self.poll.registry());
    }
}

/// One timer per socket, for the call waiting for its slot, as
/// `ReactorCommand::TurnDeadline` reports it: a call that left the wait has
/// none. Kept in deadline order for the poll bound and the expiry.
#[derive(Default)]
struct TurnDeadlines {
    by_socket: HashMap<crate::socket::SocketHandle, Instant>,
    due: std::collections::BTreeMap<
        (Instant, crate::socket::SocketHandle),
        std::sync::Weak<crate::socket::SocketEntry>,
    >,
}

impl TurnDeadlines {
    fn set(
        &mut self,
        handle: crate::socket::SocketHandle,
        deadline: Option<(Instant, std::sync::Weak<crate::socket::SocketEntry>)>,
    ) {
        if let Some(old) = self.by_socket.remove(&handle) {
            self.due.remove(&(old, handle));
        }
        if let Some((deadline, entry)) = deadline {
            self.by_socket.insert(handle, deadline);
            self.due.insert((deadline, handle), entry);
        }
    }

    fn first(&self) -> Option<Instant> {
        self.due.keys().next().map(|(deadline, _)| *deadline)
    }

    /// Remove the first timer due by `now`, and return its socket.
    #[cfg(mio_supported)]
    fn pop_due(&mut self, now: Instant) -> Option<std::sync::Weak<crate::socket::SocketEntry>> {
        let first = self
            .due
            .first_entry()
            .filter(|first| first.key().0 <= now)?;
        let ((_, handle), entry) = first.remove_entry();
        self.by_socket.remove(&handle);
        Some(entry)
    }
}

#[cfg(test)]
thread_local! {
    /// The answers this thread's reactor gave, in order, for tests that run
    /// one without a scheduler to take them.
    static ANSWERED: std::cell::RefCell<Vec<(ProcessId, std::mem::Discriminant<IoResult>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// What the answers carried, for tests that check the bytes or the error.
    static ANSWERED_WITH: std::cell::RefCell<Vec<(ProcessId, Answered)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
#[derive(Clone, PartialEq, Debug)]
enum Answered {
    Bytes(Vec<u8>),
    Handle,
    Error(io::ErrorKind),
    Other,
}

/// Commands handled, and processes completed, between two wake flushes inside
/// a pass. It is a flush interval, not a limit on a pass's work; the pass keeps
/// its order, so a close queued ahead of a readiness event or a deadline still
/// decides the result.
const WAKE_FLUSH_INTERVAL: usize = 256;

/// The directions an event serves. An error or a closed end is both: the
/// kernel may report it without the readable or writable flag, and a send's
/// retry and a receive's read are both how the wait learns of it.
fn event_directions(event: &mio::event::Event) -> (bool, bool) {
    directions(
        event.is_readable(),
        event.is_writable(),
        event.is_error() || event.is_write_closed() || event.is_read_closed(),
    )
}

fn directions(readable: bool, writable: bool, broken: bool) -> (bool, bool) {
    (readable || broken, writable || broken)
}

impl IoReactor {
    /// Finish a process's I/O. The wake for it waits for the next
    /// `flush_wakes`, which unparks at most one worker per queued process and
    /// never more than are parked. Waking inside each completion, one
    /// `dispatch_to_worker` per receive, saturated the reactor core in
    /// measurement.
    fn complete(&mut self, pid: ProcessId, result: IoResult) {
        #[cfg(test)]
        {
            ANSWERED.with(|answered| {
                answered
                    .borrow_mut()
                    .push((pid, std::mem::discriminant(&result)))
            });
            let carried = match &result {
                IoResult::OkBytes(bytes) => Answered::Bytes(bytes.clone()),
                IoResult::OkHandle(_) => Answered::Handle,
                IoResult::Err(e) => Answered::Error(e.kind()),
                _ => Answered::Other,
            };
            ANSWERED_WITH.with(|answered| answered.borrow_mut().push((pid, carried)));
        }
        if complete_io(pid, result) {
            self.note_queued();
        }
    }

    /// Count a queued process, and flush when `WAKE_FLUSH_INTERVAL` are
    /// waiting. A long run of completions, such as an accept backlog served in
    /// one call, so wakes workers every interval instead of only after the run.
    fn note_queued(&mut self) {
        self.pending_wakes += 1;
        if self.pending_wakes >= WAKE_FLUSH_INTERVAL {
            self.flush_wakes();
        }
    }

    /// Unpark up to as many parked workers as processes queued since the last
    /// flush, as one batch that claims only one of them; see
    /// `scheduler::wake_parked_batch`. Flushes happen before the first command
    /// of a drain and before every `WAKE_FLUSH_INTERVAL` commands after it,
    /// every `WAKE_FLUSH_INTERVAL` completions, and once at the end of each
    /// pass.
    fn flush_wakes(&mut self) {
        let pending = std::mem::take(&mut self.pending_wakes);
        if pending > 0 {
            if let Some(sched) = crate::scheduler::global_scheduler() {
                sched.wake_workers(pending);
            }
        }
    }

    /// The main reactor loop. Runs on a dedicated OS thread.
    ///
    /// **Wake-coalescing contract.** `wake_pending` is held `true` for the
    /// entire active phase of each iteration — draining, I/O event
    /// dispatch, and any cmds queued as a side effect of dispatch all fall
    /// inside the coalescing window, so concurrent worker `send_command`
    /// calls observe it and skip their `waker.wake()` syscall. The flag is
    /// cleared to `false` in exactly one place: right before we block in
    /// `poll.poll`. A `cmd_rx.is_empty()` re-check after the store
    /// catches workers that raced in between our last `try_recv` and the
    /// clear (saw `true`, skipped their wake, left the cmd in the channel).
    fn run(&mut self) {
        self.run_with_poll(|poll, events, timeout| poll.poll(events, Some(timeout)));
    }

    // Keep the real command loop observable without a wall-clock assertion.
    fn run_with_poll(
        &mut self,
        mut poll: impl FnMut(&mut Poll, &mut Events, Duration) -> std::io::Result<()>,
    ) {
        let mut events = Events::with_capacity(256);
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }

            // Drain queued commands and dispatch any I/O events from the
            // previous poll. Both phases may enqueue more commands as a
            // side effect (e.g. RearmActive after an active-read dispatch);
            // a second drain pass below catches those.
            let live_at_start = PENDING_COUNT.load(Ordering::Acquire) > 0;
            let mut registered = self.drain_commands();
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            for event in events.iter() {
                if event.token() == WAKER_TOKEN {
                    // Already handled by drain_commands above; no-op.
                    continue;
                }
                self.handle_polled(event);
            }
            // Edge-triggered readiness is consumed once: a pass that restarts
            // without polling must not handle this batch again.
            events.clear();
            registered |= self.drain_commands();
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }

            self.expire_waits(Instant::now());
            // Final flush of the pass, for what the last drain, events and
            // expiry queued; earlier flushes are listed on `flush_wakes`.
            self.flush_wakes();
            // A pass that ended the last registration, such as the receive of
            // a process that exited, can leave every process blocked; idle
            // workers sleep until woken and would not see it.
            if (live_at_start || registered) && PENDING_COUNT.load(Ordering::Acquire) == 0 {
                crate::scheduler::request_idle_check();
            }
            let timeout = self.poll_timeout(Instant::now());

            // About to block: publish wake_pending=false so the next worker
            // push triggers a fresh wake. Re-check the channel for racers
            // that pushed between our try_recv and the store.
            self.wake_pending.store(false, Ordering::SeqCst);
            if !self.cmd_rx.is_empty() {
                // A worker pushed after our last try_recv but before our
                // clear, and saw wake_pending=true so skipped its wake.
                // Reclaim the flag and drain another round.
                self.wake_pending.store(true, Ordering::SeqCst);
                continue;
            }

            // Poll for I/O events.
            match poll(&mut self.poll, &mut events, timeout) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    eprintln!("reactor: poll error: {}", e);
                    continue;
                }
            }
            // poll.poll returned. wake_pending may or may not already be
            // true at this point: if a worker's push woke us, it set the
            // flag. If the poll woke on an I/O event, the flag is still
            // false. Re-arm the coalescing regime for the next iteration.
            self.wake_pending.store(true, Ordering::SeqCst);
        }
    }

    /// Dispatch one event the poll returned.
    fn handle_polled(&mut self, event: &mio::event::Event) {
        let (readable, writable) = event_directions(event);
        self.handle_event_dir(event.token(), readable, writable);
        #[cfg(windows)]
        self.rearm_pending(event.token());
    }

    /// Windows reports a readiness once, and the poll forgets the wait until
    /// it is armed again; Unix edges stay armed. A wait the event left pending,
    /// such as an accept that found no connection, is armed again here, and a
    /// socket that is ready at that moment reports at once, which is the
    /// level-triggered answer the wait expects.
    #[cfg(windows)]
    fn rearm_pending(&mut self, token: Token) {
        let Some(handle) = self.descriptors.handle(token) else {
            return;
        };
        if !self.descriptors.in_kernel.contains(&handle)
            || !self.handle_to_token.contains_key(&handle)
        {
            return;
        }
        let Some(entry) = crate::socket::get_entry(handle) else {
            return;
        };
        #[cfg(test)]
        let fault = ARM_FAULT.with(|fault| fault.take());
        #[cfg(not(test))]
        let fault: Option<io::ErrorKind> = None;
        let rearmed = match fault {
            Some(kind) => Err(io::Error::from(kind)),
            None => self.sources.rearm(self.poll.registry(), &entry),
        };
        if let Err(e) = rearmed {
            self.retire_accepts(handle, &e);
        }
    }

    /// A listener whose wait cannot be armed again would leave its acceptors
    /// parked for an event that never comes: the registration goes, and the
    /// head and every queued acceptor answer with the error.
    #[cfg(windows)]
    fn retire_accepts(&mut self, handle: crate::socket::SocketHandle, e: &io::Error) {
        self.kernel_remove(handle);
        if let Some(token) = self.handle_to_token.remove(&handle) {
            if let Some(op) = self.pending.remove(&token) {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                self.complete(op.pid(), Self::unarmed_result(handle, e));
            }
        }
        while let Some(pid) = self.accept_waiters.pop(handle) {
            self.complete(pid, Self::unarmed_result(handle, e));
        }
    }

    /// How long the poll may wait at `now`: until the first deadline.
    fn poll_timeout(&self, now: Instant) -> Duration {
        let deadlines = self
            .pending
            .values()
            .filter_map(PendingOp::deadline)
            .chain(self.turn_deadlines.first())
            .chain(self.sends_behind.first_deadline());
        #[cfg(mio_supported)]
        let deadlines = deadlines.chain(self.connects.deadlines());
        deadlines
            .map(|deadline| deadline.saturating_duration_since(now))
            .fold(Duration::from_millis(100), Duration::min)
    }

    /// Answer the waits due by `now`. A receive that expires keeps its prefix
    /// for the next read. A send that expires stops writing; the peer may
    /// already have part of it. A connect that expires closes its stream and
    /// answers timeout.
    fn expire_waits(&mut self, now: Instant) {
        // Windows parks only accepts here, and an accept has no deadline.
        #[cfg(mio_supported)]
        let mut expired: Vec<(bool, Token)> = self
            .pending
            .iter()
            .filter(|(_, op)| op.deadline().is_some_and(|deadline| deadline <= now))
            .map(|(token, op)| (self.holds_registration(op.socket_handle(), *token), *token))
            .collect();
        // A receive beside the holder leaves first: the holder's leaving
        // promotes the next wait on the same registration.
        #[cfg(mio_supported)]
        expired.sort_unstable_by_key(|(holds, _)| *holds);
        for op in self.sends_behind.take_due(now) {
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            let pid = op.pid();
            // Its place goes before the answer, so the sender's next send is
            // not queued behind it.
            drop(op);
            self.complete(pid, IoResult::Timeout);
        }
        #[cfg(mio_supported)]
        for (holds, token) in expired {
            let Some(op) = self.pending.remove(&token) else {
                continue;
            };
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            let pid = op.pid();
            let handle = op.socket_handle();
            let result = match op {
                #[cfg(mio_supported)]
                PendingOp::Recv { buf, .. } => crate::socket::tcp::timed_out(handle, &buf),
                // The receive's slot decides: bytes already waiting are read
                // as data at the deadline, else the answer is the timeout. A
                // receive a newer one displaced is answered by its worker.
                #[cfg(mio_supported)]
                PendingOp::RecvNotify { process, entry, .. } => {
                    match crate::socket::passive_read::expire(handle, &entry, pid) {
                        crate::socket::passive_read::Expiry::Ready
                        | crate::socket::passive_read::Expiry::Gone => {
                            self.signal_parked(handle, token, process);
                            continue;
                        }
                        crate::socket::passive_read::Expiry::TimedOut => IoResult::Timeout,
                    }
                }
                // Its place goes before the answer, so the sender's next send
                // is not queued behind it.
                #[cfg(mio_supported)]
                PendingOp::Send { place, .. } => {
                    drop(place);
                    IoResult::Timeout
                }
                PendingOp::Accept { .. } => unreachable!("accepts have no deadline"),
            };
            if !holds {
                if self.leave_beside(handle, token) {
                    self.resume_active(handle);
                }
                self.complete(pid, result);
                continue;
            }
            self.release_holder(handle);
            self.resume_active(handle);
            self.complete(pid, result);
            self.register_next_send(handle);
        }
        #[cfg(mio_supported)]
        while let Some(entry) = self.turn_deadlines.pop_due(now) {
            let left = entry
                .upgrade()
                .and_then(|entry| crate::socket::passive_read::expire_wait(&entry));
            if left.is_some_and(crate::socket::passive_read::Left::wake) {
                self.note_queued();
            }
        }
        #[cfg(mio_supported)]
        for (pid, result) in self.connects.expire(self.poll.registry(), now) {
            self.complete(pid, result);
        }
    }

    /// Whether `token`'s operation holds `handle`'s registration, rather than
    /// waiting behind it as a send does.
    fn holds_registration(&self, handle: crate::socket::SocketHandle, token: Token) -> bool {
        self.handle_to_token.get(&handle) == Some(&token)
    }

    /// The operation holding `handle`'s registration left; the first send
    /// parked behind it registers in its place.
    fn register_next_send(&mut self, handle: crate::socket::SocketHandle) {
        while !self.handle_to_token.contains_key(&handle) {
            // With no send left, the receive that waited beside them takes
            // the registration, with a fresh interest so readiness already on
            // the descriptor reaches it.
            if let Some((token, op)) = self.sends_behind.pop(handle) {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                self.register_holder(token, op);
            } else if let Some(token) = self.sends_behind.pop_beside(handle) {
                let op = self
                    .pending
                    .remove(&token)
                    .expect("a receive waiting beside");
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                self.register_holder(token, op);
            } else {
                break;
            }
        }
        self.drop_idle(handle);
    }

    /// The receive at `token` stops waiting beside the send that holds the
    /// registration, which then listens for reads only if a count needs them.
    fn leave_beside(&mut self, handle: crate::socket::SocketHandle, token: Token) -> bool {
        if !self.sends_behind.take_beside(handle, token) {
            return false;
        }
        // A failed shrink leaves reads armed on the send, whose edges it
        // ignores, so the error needs no answer.
        let _ = self.arm(handle);
        true
    }

    /// Drain all queued commands. Does NOT touch `wake_pending` — the main
    /// `run` loop owns that flag, holding it `true` for the entire active
    /// phase of each iteration and only clearing it right before
    /// `poll.poll` blocks. This maximises the coalescing window so
    /// concurrent worker `send_command` calls all ride on a single wake.
    ///
    /// Drains until the channel is empty. It flushes wakes before the first
    /// command and again before the 257th, 513th and so on, so a process a
    /// command finished does not wait for the whole backlog; the amount of
    /// work a drain does is not limited. Returns whether it handled a
    /// registration.
    fn drain_commands(&mut self) -> bool {
        self.drain_commands_with(|_| {})
    }

    // The observation point lets tests freeze the actual processing handoff.
    // Production supplies a zero-capture no-op observer.
    fn drain_commands_with(&mut self, mut before_handle: impl FnMut(&mut Self)) -> bool {
        let mut handled = 0usize;
        let mut registered = false;
        while let Ok(QueuedCommand {
            command: cmd,
            _registration: registration,
        }) = self.cmd_rx.try_recv()
        {
            registered |= registration.is_some();
            if handled.is_multiple_of(WAKE_FLUSH_INTERVAL) {
                // Processes finished by the commands before this slice do not
                // wait for the rest of a backlog.
                self.flush_wakes();
            }
            handled += 1;
            // The guard survives dequeue and every handler, including an
            // early return or unwind. Drop only after the live state is set.
            before_handle(self);
            match cmd {
                ReactorCommand::Register { token, op } => {
                    self.register_pending(token, op);
                }
                ReactorCommand::Deregister { handle, entry } => {
                    self.deregister_handle(handle, entry);
                }
                ReactorCommand::CancelForPid { pid } => {
                    self.cancel_for_pid(pid);
                }
                #[cfg(mio_supported)]
                ReactorCommand::Connect {
                    token,
                    pid,
                    parked,
                    deadline,
                } => {
                    if let Some((pid, result)) =
                        self.connects
                            .park(self.poll.registry(), token, pid, parked, deadline)
                    {
                        self.complete(pid, result);
                    }
                }
                ReactorCommand::RegisterActive {
                    stream_handle,
                    controlling_pid,
                } => {
                    self.handle_register_active(stream_handle, controlling_pid);
                }
                ReactorCommand::DeregisterActive { handle } => {
                    self.handle_deregister_active(handle);
                }
                ReactorCommand::RearmActive { stream_handle } => {
                    if let Some(&token) = self.active_handle_to_token.get(&stream_handle) {
                        self.rearm_read(stream_handle);
                        if crate::socket::has_recv_buffer(stream_handle)
                            && self.active_regs.contains_key(&token)
                        {
                            self.handle_event(token);
                        }
                    }
                }
                ReactorCommand::ResumeActive { handle } => {
                    // A newer parked operation keeps the registration; the
                    // count then waits for it, as `handle_register_active` says.
                    self.resume_active(handle);
                }
                ReactorCommand::Interrupt { handle, pid } => self.interrupt(handle, pid),
                // A socket a close removed keeps no timer: its deregistration
                // answers the call waiting, and the read ahead answers one that
                // waits after it `{error, closed}` when its turn ends.
                ReactorCommand::TurnDeadline { handle, deadline } => {
                    let open = crate::socket::get_entry(handle).is_some();
                    self.turn_deadlines.set(handle, deadline.filter(|_| open));
                }
                ReactorCommand::Shutdown => {
                    let c = reactor_counters();
                    if c.events > 0 || c.setopts_fastpath > 0 {
                        eprintln!(
                            "reactor stats: events={} missing_token={} \
                             active_reads={} setopts_fastpath={} \
                             pending={} active_regs={}",
                            c.events,
                            c.missing_token,
                            c.active_reads_done,
                            c.setopts_fastpath,
                            c.pending,
                            self.active_regs.len(),
                        );
                    }
                    self.shutdown.store(true, Ordering::SeqCst);
                    return registered;
                }
            }
        }
        registered
    }

    fn register_pending(&mut self, token: Token, op: PendingOp) {
        // A send waits behind the sends already parked on its socket rather
        // than take the registration from the first of them.
        if let PendingOp::Send { stream_handle, .. } = &op {
            let handle = *stream_handle;
            let held_by_send = self.handle_to_token.get(&handle).is_some_and(|holder| {
                matches!(self.pending.get(holder), Some(PendingOp::Send { .. }))
            });
            if held_by_send || self.sends_behind.any(handle) {
                self.sends_behind.push(handle, token, op);
                PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        // A receive that finds a send holding the registration waits beside
        // it, as on OTP, and the registration listens for reads too.
        if matches!(op, PendingOp::Recv { .. } | PendingOp::RecvNotify { .. })
            && self.holder_is_send(op.socket_handle())
        {
            self.park_beside(token, op);
            return;
        }
        self.register_holder(token, op);
    }

    fn holder_is_send(&self, handle: crate::socket::SocketHandle) -> bool {
        self.handle_to_token
            .get(&handle)
            .is_some_and(|holder| matches!(self.pending.get(holder), Some(PendingOp::Send { .. })))
    }

    /// The receive `op` waits in `pending` beside the send that holds its
    /// socket's registration, unregistered. A newer receive replaces one
    /// already there, as it replaces a receive holding the registration. The
    /// registration listens for reads before the receive is published; if it
    /// cannot, the receive ends with the error and the send keeps waiting.
    // Windows parks no receive or send, so the bookkeeping of the wait a newer
    // one replaces is never assigned there.
    #[cfg_attr(not(mio_supported), allow(unused_mut))]
    fn park_beside(&mut self, token: Token, op: PendingOp) {
        let handle = op.socket_handle();
        if let Err(e) = self.arm_for(handle, true) {
            let result = Self::unarmed_result(handle, &e);
            self.answer(op, result);
            return;
        }
        let mut woken = None;
        let mut interrupted = None;
        let mut prefix_back = false;
        if let Some(old) = self.sends_behind.set_beside(handle, token) {
            if old != token {
                if let Some(old) = self.pending.remove(&old) {
                    PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                    match old {
                        #[cfg(mio_supported)]
                        PendingOp::RecvNotify { pid, process, .. } => {
                            crate::socket::passive_read::displace(handle, pid);
                            woken = Some(process);
                        }
                        #[cfg(mio_supported)]
                        PendingOp::Recv { pid, buf, .. } => {
                            crate::socket::restore_recv_buffer(handle, &buf);
                            prefix_back = !buf.is_empty();
                            interrupted = Some(pid);
                        }
                        _ => {}
                    }
                }
            }
        }
        let notify = matches!(op, PendingOp::RecvNotify { .. });
        self.pending.insert(token, op);
        PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
        if let Some(process) = woken {
            self.resume_active(handle);
            self.wake_parked(process);
        }
        if let Some(pid) = interrupted {
            self.complete(pid, IoResult::Interrupted);
        }
        // A readiness-only receive skips the eager read, as a holder does; a
        // reactor-read receive tries its read now.
        if !notify || prefix_back {
            self.dispatch_pending(token);
        }
    }

    /// Sets what the descriptor's registration listens for, adding it to the
    /// poll only if the poll does not hold it. A change of interest never
    /// removes the registration, so a wait that survives a holder leaving keeps
    /// the kernel's own state.
    fn kernel_set(
        &mut self,
        handle: crate::socket::SocketHandle,
        interest: Interest,
    ) -> io::Result<()> {
        let Some(entry) = crate::socket::get_entry(handle) else {
            return Ok(());
        };
        let token = self.descriptors.token(handle);
        let registry = self.poll.registry();
        let result = match self
            .descriptors
            .in_kernel
            .contains(&handle)
            .then(|| self.sources.reregister(registry, &entry, token, interest))
        {
            Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => Err(e),
            Some(Ok(())) => Ok(()),
            _ => {
                #[cfg(test)]
                {
                    self.descriptors.adds += 1;
                }
                self.sources.register(registry, &entry, token, interest)
            }
        };
        if result.is_ok() {
            self.descriptors.in_kernel.insert(handle);
        }
        result
    }

    /// Takes the descriptor out of the poll, if it is there.
    fn kernel_remove(&mut self, handle: crate::socket::SocketHandle) {
        if !self.descriptors.in_kernel.remove(&handle) {
            return;
        }
        if let Some(entry) = crate::socket::get_entry(handle) {
            let _ = self.sources.deregister(self.poll.registry(), &entry);
        }
        #[cfg(test)]
        {
            self.descriptors.removes += 1;
        }
    }

    /// Takes the registration out of the poll when nothing waits on the
    /// descriptor any more: no holder, no queued send, no active read.
    fn drop_idle(&mut self, handle: crate::socket::SocketHandle) {
        if !self.handle_to_token.contains_key(&handle)
            && !self.active_handle_to_token.contains_key(&handle)
            && !self.sends_behind.any(handle)
            && self.sends_behind.beside(handle).is_none()
        {
            self.kernel_remove(handle);
        }
    }

    /// The interest the descriptor's one registration needs, derived from its
    /// waits: a send adds reads while a receive waits beside it or an active
    /// read shares it (`extra_reads` names one about to join), and a read-only
    /// holder already listens for them. With no holder an active read's own
    /// interest is the registration. None means no wait needs a change.
    fn wanted_interest(
        &self,
        handle: crate::socket::SocketHandle,
        extra_reads: bool,
    ) -> Option<Interest> {
        match self.handle_to_token.get(&handle) {
            Some(&holder) => match self.pending.get(&holder) {
                Some(PendingOp::Send { .. }) => {
                    let reads = extra_reads
                        || self.sends_behind.beside(handle).is_some()
                        || self.active_handle_to_token.contains_key(&handle);
                    Some(if reads {
                        Interest::READABLE | Interest::WRITABLE
                    } else {
                        Interest::WRITABLE
                    })
                }
                _ => None,
            },
            None => self
                .active_handle_to_token
                .contains_key(&handle)
                .then_some(Interest::READABLE),
        }
    }

    /// Applies `wanted_interest` to the poll. Nothing the caller added is
    /// published until this succeeds, and a failure leaves the waits already
    /// armed as they were.
    fn arm_for(
        &mut self,
        handle: crate::socket::SocketHandle,
        extra_reads: bool,
    ) -> io::Result<()> {
        #[cfg(test)]
        if let Some(kind) = ARM_FAULT.with(|fault| fault.take()) {
            return Err(io::Error::from(kind));
        }
        let Some(interest) = self.wanted_interest(handle, extra_reads) else {
            return Ok(());
        };
        if crate::socket::get_entry(handle).is_none() {
            return Ok(());
        }
        let armed = self.kernel_set(handle, interest);
        #[cfg(test)]
        if armed.is_ok() {
            ARMED.with(|armed| armed.borrow_mut().insert(handle, interest));
        }
        if armed.is_ok() && interest.is_readable() {
            self.mark_active_armed(handle);
        }
        armed
    }

    fn mark_active_armed(&mut self, handle: crate::socket::SocketHandle) {
        if let Some(reg) = self
            .active_handle_to_token
            .get(&handle)
            .and_then(|token| self.active_regs.get_mut(token))
        {
            reg.armed = true;
        }
    }

    /// An arm the poll refused: the reader that the registration already
    /// listens for keeps it, and one nothing armed ends.
    fn arm_refused(&mut self, handle: crate::socket::SocketHandle, e: &io::Error) {
        eprintln!(
            "reactor: active register error for handle {}: {}",
            handle, e
        );
        let armed = self
            .active_handle_to_token
            .get(&handle)
            .and_then(|token| self.active_regs.get(token))
            .is_some_and(|reg| reg.armed);
        if !armed {
            self.handle_deregister_active(handle);
        }
    }

    fn arm(&mut self, handle: crate::socket::SocketHandle) -> io::Result<()> {
        self.arm_for(handle, false)
    }

    /// What a wait that could not be armed is answered with.
    fn unarmed_result(handle: crate::socket::SocketHandle, e: &io::Error) -> IoResult {
        eprintln!("reactor: poll register error for handle {}: {}", handle, e);
        crate::socket::report_local_close(
            handle,
            IoResult::Err(io::Error::new(e.kind(), format!("reactor register: {}", e))),
        )
    }

    /// `op` takes its descriptor's one registration.
    #[cfg_attr(not(mio_supported), allow(unused_mut))]
    fn register_holder(&mut self, token: Token, op: PendingOp) {
        let handle = op.socket_handle();
        // A send parked beside an armed active reader keeps its reads: the one
        // registration the descriptor has listens for both, and a read event
        // is passed on to the reader. A reader that met the end is not armed
        // even while the active option stays set, and a send never revives it.
        // A send that finds a receive holding the registration leaves the
        // receive waiting beside it.
        let beside_receive =
            matches!(op, PendingOp::Send { .. }) && self.sends_behind.beside(handle).is_some();
        let keeps_receive = matches!(op, PendingOp::Send { .. })
            && self.handle_to_token.get(&handle).is_some_and(|holder| {
                matches!(
                    self.pending.get(holder),
                    Some(PendingOp::Recv { .. } | PendingOp::RecvNotify { .. })
                )
            });
        let counted_send = matches!(op, PendingOp::Send { .. })
            && crate::socket::with_entry_opts(handle, |opts| opts.active_read_armed())
                .unwrap_or(false);
        let interest = if counted_send || beside_receive || keeps_receive {
            Interest::READABLE | Interest::WRITABLE
        } else {
            op.interest()
        };

        // Several processes may accept on the same listener. Keep the first
        // suspended process registered and queue the others behind it instead
        // of overwriting its token and leaving it in IO_WAIT forever.
        if let PendingOp::Accept { pid, .. } = &op {
            if let Some(token) = self.handle_to_token.get(&handle) {
                if matches!(self.pending.get(token), Some(PendingOp::Accept { .. })) {
                    self.accept_waiters.push(handle, *pid);
                    return;
                }
            }
        }

        if crate::socket::get_entry(handle).is_none() {
            self.answer(op, IoResult::Closed);
            return;
        }
        let was_registered = self.handle_to_token.contains_key(&handle)
            || self.active_handle_to_token.contains_key(&handle);
        // The descriptor's own token, not the wait's: a holder taking over
        // changes the interest the kernel reports, never the token or the
        // registration.
        if let Err(e) = self.kernel_set(handle, interest) {
            eprintln!("reactor: poll register error for handle {}: {}", handle, e);
            let result = crate::socket::report_local_close(
                handle,
                IoResult::Err(io::Error::new(e.kind(), format!("reactor register: {}", e))),
            );
            self.answer(op, result);
            return;
        }

        #[cfg(test)]
        ARMED.with(|armed| armed.borrow_mut().insert(handle, interest));

        // Close removes the handle before the reactor deregisters the still-live descriptor.
        // If close won this race, keep the old waiter for that deregistration command.
        if was_registered && crate::socket::get_entry(handle).is_none() {
            self.answer(op, IoResult::Closed);
            return;
        }
        let mut displaced_receive = false;
        let mut woken = None;
        let mut interrupted = None;
        let mut prefix_back = false;
        if let Some(old_token) = self.handle_to_token.insert(handle, token) {
            if old_token != token && keeps_receive {
                self.sends_behind.set_beside(handle, old_token);
            } else if old_token != token {
                if let Some(old) = self.pending.remove(&old_token) {
                    PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                    self.accept_waiters.remove(handle);
                    // The newer operation runs. A receive it replaced leaves
                    // with its prefix back on the socket, as at its deadline,
                    // and answers as interrupted.
                    match old {
                        // The replaced receive still holds the slot unless a
                        // newer receive displaced it already.
                        #[cfg(mio_supported)]
                        PendingOp::RecvNotify { pid, process, .. } => {
                            crate::socket::passive_read::displace(handle, pid);
                            displaced_receive = true;
                            woken = Some(process);
                        }
                        #[cfg(mio_supported)]
                        PendingOp::Recv { pid, buf, .. } => {
                            crate::socket::restore_recv_buffer(handle, &buf);
                            prefix_back = !buf.is_empty();
                            interrupted = Some(pid);
                        }
                        _ => {}
                    }
                }
            }
        }
        // A legacy read stays attached beside the operation that takes over,
        // as it attached beside any holder; a count waits for the operation.
        let legacy_read = crate::socket::with_entry_opts(handle, |opts| {
            matches!(opts.active, ActiveMode::Once | ActiveMode::Active)
        })
        .unwrap_or(false);
        if !counted_send && !legacy_read {
            if let Some(active_token) = self.active_handle_to_token.remove(&handle) {
                if self.active_regs.remove(&active_token).is_some() {
                    PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                }
            }
        }
        let notify = matches!(op, PendingOp::RecvNotify { .. });
        self.pending.insert(token, op);
        PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
        // A count the displaced receive held back now waits for this
        // operation, or joins it when it is a send. It must see the operation
        // parked, so this follows the insert.
        if displaced_receive {
            self.resume_active(handle);
        }
        // Its worker answers it; the descriptor's registration is this
        // operation's now.
        if let Some(process) = woken {
            self.wake_parked(process);
        }
        // The answer also drops the process's hold on the socket, which a
        // close then frees.
        if let Some(pid) = interrupted {
            self.complete(pid, IoResult::Interrupted);
        }

        // A readiness-only receive skips the eager read: an epoll or kqueue
        // add reports a socket that is already readable. A prefix put back
        // above waits in the socket's own buffer, which no add reports.
        if notify {
            if prefix_back {
                self.handle_recv_notify(token);
            }
            return;
        }
        // Eagerly attempt the I/O operation right after registration.
        // Data may have arrived between the worker's WouldBlock and this
        // registration, avoiding a full poll() round-trip.
        self.try_eager_dispatch(token);
    }

    /// Try to complete a pending operation immediately (non-blocking).
    /// If successful, removes the pending op and wakes the process.
    fn try_eager_dispatch(&mut self, token: Token) {
        self.dispatch_pending(token);
    }

    fn dispatch_pending(&mut self, token: Token) -> bool {
        match self.pending.get(&token) {
            Some(PendingOp::Accept { .. }) => self.handle_accept(token),
            #[cfg(mio_supported)]
            Some(PendingOp::Recv { .. }) => self.handle_recv(token),
            #[cfg(mio_supported)]
            Some(PendingOp::RecvNotify { .. }) => self.handle_recv_notify(token),
            #[cfg(mio_supported)]
            Some(PendingOp::Send { .. }) => self.handle_send(token),
            // Windows parks only accepts here; its receives and sends wait on
            // the readiness thread until they move to the reactor.
            #[cfg(not(mio_supported))]
            Some(
                PendingOp::Recv { .. } | PendingOp::RecvNotify { .. } | PendingOp::Send { .. },
            ) => {
                unreachable!("Windows parks only accepts on the reactor")
            }
            None => return false,
        }
        true
    }

    fn deregister_handle(
        &mut self,
        handle: crate::socket::SocketHandle,
        entry: Arc<crate::socket::SocketEntry>,
    ) {
        let _ = self.sources.deregister(self.poll.registry(), &entry);
        // Remove any pending ops for this handle, the sends behind its
        // registration among them.
        let to_remove: Vec<Token> = self
            .pending
            .iter()
            .filter(|(_, op)| op.socket_handle() == handle)
            .map(|(tok, _)| *tok)
            .collect();
        // A passive receive is answered here only if it still holds the
        // socket's slot; one a newer receive displaced first is woken instead.
        let ops: Vec<(PendingOp, bool)> = to_remove
            .into_iter()
            .map(|token| {
                let op = self
                    .pending
                    .remove(&token)
                    .expect("pending socket operation");
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                let answered = match &op {
                    #[cfg(mio_supported)]
                    PendingOp::RecvNotify { pid, entry, .. } => {
                        crate::socket::passive_read::settle(handle, entry, *pid)
                    }
                    _ => true,
                };
                (op, answered)
            })
            .collect();
        // Reading the pending error clears it. Only a receive answered here
        // reports it; a receive already signalled or displaced reads it on its
        // worker.
        #[cfg(mio_supported)]
        let receive_answered = ops.iter().any(|(op, answered)| {
            *answered && matches!(op, PendingOp::Recv { .. } | PendingOp::RecvNotify { .. })
        });
        #[cfg(mio_supported)]
        let peer_reset = if receive_answered {
            crate::socket::pending_peer_reset(&entry).map(|error| error.kind())
        } else {
            None
        };
        #[cfg(not(mio_supported))]
        let peer_reset = None;
        // A call waiting for the slot behind a read has no registration here.
        #[cfg(mio_supported)]
        let left = crate::socket::passive_read::close_wait(&entry);
        #[cfg(mio_supported)]
        self.turn_deadlines.set(handle, None);
        // Release the listener before waking any process that might rebind it.
        drop(entry);

        self.handle_to_token.remove(&handle);
        self.descriptors.forget(handle);
        let queued = self.sends_behind.take_handle(handle);
        #[cfg(mio_supported)]
        if left.is_some_and(crate::socket::passive_read::Left::wake) {
            self.note_queued();
        }

        for (op, answered) in ops {
            #[cfg(not(mio_supported))]
            let _ = answered;
            match op {
                #[cfg(mio_supported)]
                PendingOp::RecvNotify { process, .. } if !answered => self.wake_parked(process),
                op => self.complete(op.pid(), Self::close_result(&op, peer_reset)),
            }
        }
        for op in queued {
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            self.complete(op.pid(), Self::close_result(&op, None));
        }

        // Every queued acceptor must complete as well as the registered head.
        // Removing bookkeeping alone strands its process in IO_WAIT forever.
        while let Some(pid) = self.accept_waiters.pop(handle) {
            self.complete(pid, IoResult::Closed);
        }

        // Also clean up any active-mode registration for this handle.
        if let Some(token) = self.active_handle_to_token.remove(&handle) {
            if self.active_regs.remove(&token).is_some() {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    /// Only a parked receive can still observe a peer reset; any other waiter was closed locally.
    fn close_result(op: &PendingOp, peer_reset: Option<io::ErrorKind>) -> IoResult {
        match (op, peer_reset) {
            (PendingOp::Recv { .. } | PendingOp::RecvNotify { .. }, Some(kind)) => {
                IoResult::Err(io::Error::from(kind))
            }
            _ => IoResult::Closed,
        }
    }

    /// The operation holding `handle`'s registration left, after it was taken
    /// out of `self.pending`. Does NOT scan pending ops and leaves the kernel
    /// registration as it is: a wait that survives the holder (a send behind
    /// it, a receive beside it, an active read) keeps it and only changes what
    /// it listens for, and `drop_idle` removes it when none is left.
    fn release_holder(&mut self, handle: crate::socket::SocketHandle) {
        self.handle_to_token.remove(&handle);
        if crate::socket::get_entry(handle).is_none() {
            self.descriptors.forget(handle);
        }
    }

    /// Parking an operation replaced the socket's read registration. When the
    /// operation completes, times out or is cancelled, a counting socket gets it
    /// back, or it would never be read again. The legacy modes keep main's
    /// registration behavior.
    fn resume_active(&mut self, handle: crate::socket::SocketHandle) {
        let owner = crate::socket::with_entry_opts(handle, |opts| {
            opts.active_read_armed().then_some(opts.controlling_pid)
        })
        .flatten();
        match owner {
            Some(owner) => {
                // `once` and `true` answer the process that registered them,
                // which a change of owner since does not replace; only a count
                // follows the owner.
                let legacy = crate::socket::with_entry_opts(handle, |opts| {
                    matches!(opts.active, ActiveMode::Once | ActiveMode::Active)
                })
                .unwrap_or(false);
                let registered = legacy
                    .then(|| {
                        self.active_handle_to_token
                            .get(&handle)
                            .and_then(|token| self.active_regs.get(token))
                    })
                    .flatten()
                    .map(|reg| reg.controlling_pid);
                self.handle_register_active(handle, registered.unwrap_or(owner));
            }
            // The count ended while the operation was parked: its preserved
            // token would make the next parked operation reregister a
            // descriptor that is no longer registered.
            None => {
                let disarmed =
                    crate::socket::with_entry_opts(handle, |opts| !opts.active_read_armed())
                        .unwrap_or(false);
                let token = if disarmed {
                    self.active_handle_to_token.remove(&handle)
                } else {
                    None
                };
                if let Some(token) = token {
                    if self.active_regs.remove(&token).is_some() {
                        PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// Re-arm a count's read edge on the descriptor's one registration: with
    /// both interests while a send is parked, with the read interest alone
    /// otherwise. Another operation's read-only registration already listens,
    /// and `resume_active` re-arms the count when it leaves. A registration the
    /// poll refuses ends a reader nothing has armed; one already armed keeps
    /// its reads.
    fn rearm_read(&mut self, handle: crate::socket::SocketHandle) {
        if crate::socket::with_entry_opts(handle, |opts| opts.active_read_ended) == Some(true) {
            return;
        }
        if let Err(e) = self.arm(handle) {
            self.arm_refused(handle, &e);
        }
    }

    fn cancel_for_pid(&mut self, pid: ProcessId) {
        // A dead acceptor may be queued rather than the registered head.
        self.accept_waiters.cancel(pid);
        #[cfg(mio_supported)]
        self.connects.cancel(self.poll.registry(), pid);
        let to_remove: Vec<Token> = self
            .pending
            .iter()
            .filter(|(_, op)| op.pid() == pid)
            .map(|(tok, _)| *tok)
            .collect();
        // Queued sends leave through the writer index, never the global scan.
        for op in self.sends_behind.take_pid(pid) {
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            drop(op);
        }
        for tok in to_remove {
            if let Some(op) = self.pending.remove(&tok) {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                if let PendingOp::Accept {
                    listener_handle, ..
                } = op
                {
                    if self.advance_accept(tok, listener_handle) {
                        // The fd might already be readable. Do not depend on
                        // another readiness edge to serve the surviving head.
                        self.handle_accept(tok);
                    }
                } else {
                    let handle = op.socket_handle();
                    let holds = self.holds_registration(handle, tok);
                    if let PendingOp::Recv { kind, buf, .. } = op {
                        crate::socket::tcp::abandon_receive(handle, kind, &buf);
                    }
                    if holds {
                        self.release_holder(handle);
                        self.resume_active(handle);
                        self.register_next_send(handle);
                    } else {
                        if self.leave_beside(handle, tok) {
                            self.resume_active(handle);
                        }
                    }
                }
            }
        }

        // Also clean up active-mode registrations for this pid.
        let active_to_remove: Vec<(Token, crate::socket::SocketHandle)> = self
            .active_regs
            .iter()
            .filter(|(_, reg)| {
                // A count follows its live owner; the legacy modes keep the
                // process that registered them.
                let counted = crate::socket::with_entry_opts(reg.stream_handle, |opts| {
                    opts.active == ActiveMode::Counted
                })
                .unwrap_or(false);
                let owner = if counted {
                    crate::socket::live_owner(reg.stream_handle)
                } else {
                    None
                };
                owner.unwrap_or(reg.controlling_pid) == pid
            })
            .map(|(&tok, reg)| (tok, reg.stream_handle))
            .collect();
        for (tok, handle) in active_to_remove {
            let _ = tok;
            self.handle_deregister_active(handle);
        }
    }

    fn handle_event(&mut self, token: Token) {
        self.handle_event_dir(token, true, true);
    }

    /// Dispatch one readiness event. A descriptor's token leads to the wait
    /// that holds it, or to the active read alone. On a parked send's shared
    /// registration the direction decides the work: a writable edge retries
    /// the send, a readable edge goes to the receive beside it and to the
    /// active read, and neither does the other's work.
    fn handle_event_dir(&mut self, token: Token, readable: bool, writable: bool) {
        // A descriptor's event goes to the wait that holds it, which also
        // forwards reads to an active read beside it, or to the active read
        // alone. Tokens the waits own themselves are dispatched below.
        if let Some(handle) = self.descriptors.handle(token) {
            COUNTER_EVENTS.fetch_add(1, Ordering::Relaxed);
            let target = self
                .handle_to_token
                .get(&handle)
                .copied()
                .or_else(|| self.active_handle_to_token.get(&handle).copied());
            match target {
                Some(target) => self.dispatch_event(target, readable, writable),
                None => {
                    COUNTER_MISSING_TOKEN.fetch_add(1, Ordering::Relaxed);
                }
            }
            return;
        }
        COUNTER_EVENTS.fetch_add(1, Ordering::Relaxed);
        self.dispatch_event(token, readable, writable);
    }

    fn dispatch_event(&mut self, token: Token, readable: bool, writable: bool) {
        #[cfg(mio_supported)]
        if self.connects.holds(token) {
            if let Some((pid, result)) = self.connects.serve(self.poll.registry(), token) {
                self.complete(pid, result);
            }
            return;
        }

        // 1. Check persistent active registrations first.
        if let Some(reg) = self.active_regs.get(&token) {
            // Only the mode matters here; a full options copy would clone a
            // retained partial line on every edge.
            let mode = crate::socket::with_entry_opts(reg.stream_handle, |opts| {
                if opts.active_read_armed() {
                    opts.active
                } else {
                    ActiveMode::Passive
                }
            });

            // Socket removed — clean up the stale registration.
            if mode.is_none() {
                let handle = reg.stream_handle;
                self.deregister_active_by_token(token, handle);
                return;
            }

            let active_mode = mode.unwrap_or(ActiveMode::Passive);

            if active_mode == ActiveMode::Passive {
                // Socket went passive, or its reader met the end — lazy
                // deregister.  The registration stays in active_regs but won't
                // fire again until re-armed (EV_CLEAR consumed the edge).  After
                // a demotion, setopts either reads data directly or
                // RegisterActive re-registers the fd (EV_ADD re-checks the
                // buffer); an ended reader stays stopped and is never re-armed.
                return;
            }

            // ── {active, once}, {active, true} or {active, N}: dispatch to worker ──
            // The worker thread performs the actual socket read and delivers
            // the {tcp, Socket, Data} message.  For {active, once}, or a count
            // that ran out, the worker leaves the socket passive and does NOT
            // re-arm (RearmActive is skipped when it is passive).  For
            // {active, true} or a count still above zero it re-arms after each
            // read batch.
            //
            // Skip dispatch if the worker is still reading from a
            // previous notification.  Re-arm the edge so the event
            // isn't lost — the worker will re-peek after clearing
            // in_flight.
            if reg.in_flight.load(Ordering::Acquire) {
                let handle = reg.stream_handle;
                self.rearm_read(handle);
                return;
            }
            reg.in_flight.store(true, Ordering::Release);
            let fragment = crate::message::MessageFragment::ActiveReadReady {
                stream_handle: reg.stream_handle,
                in_flight: Arc::clone(&reg.in_flight),
            };
            // A count follows the live owner across controlling_process/2; the
            // legacy modes keep the process that registered the socket.
            let target = read_recipient(
                active_mode,
                crate::socket::live_owner(reg.stream_handle),
                reg.controlling_pid,
            );
            self.deliver_fragment(target, fragment);
            COUNTER_ACTIVE_READS_DONE.fetch_add(1, Ordering::Relaxed);
            return;
        }

        let holder_handle = self
            .pending
            .get(&token)
            .map(PendingOp::socket_handle)
            .filter(|handle| self.handle_to_token.get(handle) == Some(&token));
        let parked_send = match self.pending.get(&token) {
            Some(PendingOp::Send { stream_handle, .. }) => Some(*stream_handle),
            _ => None,
        };
        // A receive waiting beside the send is signalled first: the write
        // below may clear a peer reset the receive's read would report, and
        // `handle_send` leaves that reset to the receive.
        let mut receiver_signalled = false;
        if readable {
            if let Some(receive) = parked_send.and_then(|handle| self.sends_behind.beside(handle)) {
                self.dispatch_pending(receive);
                receiver_signalled = true;
            }
        }
        if parked_send.is_some() && writable {
            self.handle_send_after(token, receiver_signalled);
        } else if parked_send.is_none() && !self.dispatch_pending(token) {
            COUNTER_MISSING_TOKEN.fetch_add(1, Ordering::Relaxed);
        }
        // A readable edge on the holder's registration also belongs to an
        // active read attached beside it.
        if readable {
            if let Some(active_token) =
                holder_handle.and_then(|handle| self.active_handle_to_token.get(&handle).copied())
            {
                self.handle_event(active_token);
            }
        }
    }

    // -- Event handlers ---------------------------------------------------

    /// Promote the next acceptor without changing the listener's poll token.
    /// Returns false only when no waiter remains and the fd is deregistered.
    fn advance_accept(
        &mut self,
        token: Token,
        listener_handle: crate::socket::SocketHandle,
    ) -> bool {
        let next = self.accept_waiters.pop(listener_handle);
        if let Some(pid) = next {
            self.pending.insert(
                token,
                PendingOp::Accept {
                    pid,
                    listener_handle,
                },
            );
            PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            self.release_holder(listener_handle);
            self.drop_idle(listener_handle);
            false
        }
    }

    fn handle_accept(&mut self, token: Token) {
        // Drain ready connections for queued acceptors. On WouldBlock, leave
        // the head and its registration intact for the next readiness event.
        #[cfg(windows)]
        let mut served = 0;
        loop {
            let Some(PendingOp::Accept {
                pid,
                listener_handle,
            }) = self.pending.remove(&token)
            else {
                return;
            };
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            let Some(result) = crate::socket::accept_parked(listener_handle, pid) else {
                self.pending.insert(
                    token,
                    PendingOp::Accept {
                        pid,
                        listener_handle,
                    },
                );
                PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
                return;
            };
            self.complete(pid, result);
            if !self.advance_accept(token, listener_handle) {
                return;
            }
            // A backlog is served in turns: the wait is armed again after the
            // event, and a listener that still has connections reports at
            // once.
            #[cfg(windows)]
            {
                served += 1;
                if served == ACCEPTS_PER_TURN {
                    return;
                }
            }
        }
    }

    #[cfg(mio_supported)]
    fn handle_recv(&mut self, token: Token) {
        let Some(PendingOp::Recv {
            pid,
            stream_handle,
            kind,
            mut buf,
            deadline,
        }) = self.pending.remove(&token)
        else {
            return;
        };
        // A receive whose process exited reads nothing: the bytes would be
        // lost to the socket's next reader. Its exit's cancellation ends it.
        if crate::socket::has_exited(pid) {
            self.pending.insert(
                token,
                PendingOp::Recv {
                    pid,
                    stream_handle,
                    kind,
                    buf,
                    deadline,
                },
            );
            return;
        }
        if let Some(result) = crate::socket::try_receive(
            stream_handle,
            kind,
            &mut buf,
            deadline,
            false,
            ReadPath::Resumed,
        ) {
            // Beside a send, the send keeps the registration.
            if self.leave_beside(stream_handle, token) {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                self.resume_active(stream_handle);
                self.complete(
                    pid,
                    crate::socket::report_local_close(stream_handle, result),
                );
            } else {
                self.finish_stream_op(pid, stream_handle, result);
            }
        } else {
            self.pending.insert(
                token,
                PendingOp::Recv {
                    pid,
                    stream_handle,
                    kind,
                    buf,
                    deadline,
                },
            );
        }
    }

    /// End the readiness wait of `pid`'s receive, which a newer receive
    /// displaced from the socket's slot, and wake it to answer.
    fn interrupt(&mut self, handle: crate::socket::SocketHandle, pid: ProcessId) {
        // Not waiting here: it was signalled already, or a close or a newer
        // operation ended its wait first.
        let token = [self.handle_to_token.get(&handle).copied(), self.sends_behind.beside(handle)]
            .into_iter().flatten().find(|token| {
                matches!(self.pending.get(token), Some(PendingOp::RecvNotify { pid: waiting, .. }) if *waiting == pid)
            });
        if let Some(token) = token {
            self.handle_recv_notify(token);
        }
    }

    /// Readable or broken. The receive stops waiting here, then its process is
    /// signalled; the worker reads. No process lock, no read, no heap write here.
    #[cfg(mio_supported)]
    fn handle_recv_notify(&mut self, token: Token) {
        let Some(PendingOp::RecvNotify {
            stream_handle,
            process,
            ..
        }) = self.pending.remove(&token)
        else {
            return;
        };
        PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
        self.signal_parked(stream_handle, token, process);
    }

    /// The op is already out of `pending` and PENDING_COUNT. The receive still
    /// holds the socket's slot, so `resume_active` does only the passive
    /// cleanup here and a count waits until the receive ends.
    ///
    /// A signalled process counts as a finished receive for `note_queued`, so
    /// the in-pass wake flushes cover it as they cover a reactor read.
    ///
    /// The receive's wait ends but the descriptor's registration stays while
    /// another wait needs it: the first send parked behind it becomes the
    /// holder on that registration, or that send would wait for an event
    /// nothing listens for.
    #[cfg(mio_supported)]
    fn signal_parked(
        &mut self,
        handle: crate::socket::SocketHandle,
        token: Token,
        process: Arc<crate::process::ProcessEntry>,
    ) {
        // A receive beside a send leaves the registration with the send.
        if self.leave_beside(handle, token) {
            self.resume_active(handle);
            self.wake_parked(process);
            return;
        }
        self.release_holder(handle);
        self.resume_active(handle);
        self.wake_parked(process);
        self.register_next_send(handle);
    }

    /// Wake a process whose receive waits in a socket's slot, or waited
    /// there: its worker reads, or answers a displaced receive.
    #[cfg(mio_supported)]
    fn wake_parked(&mut self, process: Arc<crate::process::ProcessEntry>) {
        if crate::socket::passive_read::wake(&process) {
            self.note_queued();
        }
    }

    /// Answer an operation the reactor ends without its I/O, a close or a
    /// failed registration. A passive receive is answered only while it holds
    /// the socket's slot, and then a reset that reached the socket before a
    /// close is its answer, as at deregistration; one a newer receive
    /// displaced is woken, and its worker answers `{error, eintr}`.
    fn answer(&mut self, op: PendingOp, result: IoResult) {
        match op {
            #[cfg(mio_supported)]
            PendingOp::RecvNotify {
                pid,
                stream_handle,
                entry,
                process,
                ..
            } => {
                if crate::socket::passive_read::settle(stream_handle, &entry, pid) {
                    self.complete(
                        pid,
                        crate::socket::passive_read::closed_or_reset(stream_handle, &entry, result),
                    );
                } else {
                    self.wake_parked(process);
                }
            }
            op => self.complete(op.pid(), result),
        }
    }

    // Windows parks only accepts here, so no send or passive receive is ever
    // parked and the paths below have nothing to serve.
    #[cfg(not(mio_supported))]
    fn handle_send_after(&mut self, _token: Token, _receiver_signalled: bool) {
        unreachable!("Windows parks only accepts on the reactor")
    }

    #[cfg(not(mio_supported))]
    fn handle_recv_notify(&mut self, _token: Token) {
        unreachable!("Windows parks only accepts on the reactor")
    }

    #[cfg(not(mio_supported))]
    fn wake_parked(&mut self, _process: Arc<crate::process::ProcessEntry>) {
        unreachable!("Windows parks only accepts on the reactor")
    }

    #[cfg(mio_supported)]
    /// Writes the parked send at `token`, and then each send behind it in turn
    /// until one cannot finish yet. The next send takes the finished one's
    /// place as the holder, so the descriptor's registration stays as it is.
    fn handle_send(&mut self, token: Token) {
        self.handle_send_after(token, false);
    }

    #[cfg(mio_supported)]
    /// `receiver_signalled`: a receive beside the send was dispatched on this
    /// edge, so a reset the write consumes is still its answer if it has
    /// already left.
    fn handle_send_after(&mut self, token: Token, receiver_signalled: bool) {
        loop {
            let Some(PendingOp::Send {
                pid,
                stream_handle,
                buf,
                mut offset,
                deadline,
                place,
            }) = self.pending.remove(&token)
            else {
                return;
            };
            // The write may clear the kernel's pending reset, which a receive
            // holding the socket's slot would have read, whether it waits
            // beside this send or was signalled already; it answers the reset
            // once its queued bytes are read. A local close may remove the
            // handle meanwhile, but the held entry still takes the verdict,
            // and a worker that reaches the end of stream waits for it.
            let entry = crate::socket::get_entry(stream_handle);
            if let Some(entry) = &entry {
                entry.reset_writing();
            }
            let result = crate::socket::drive_send(stream_handle, &buf, &mut offset);
            if let Some(entry) = &entry {
                // A receive that waits beside the send without a slot is the
                // reactor-read fallback, which also answers the reset.
                let consumed = matches!(&result, Some(IoResult::Err(e)) if e.kind() == io::ErrorKind::ConnectionReset)
                    && (receiver_signalled
                        || entry.opts.lock().receive.is_some()
                        || self.sends_behind.beside(stream_handle).is_some());
                entry.reset_written(consumed);
            }
            let Some(result) = result else {
                self.pending.insert(
                    token,
                    PendingOp::Send {
                        pid,
                        stream_handle,
                        buf,
                        offset,
                        deadline,
                        place,
                    },
                );
                return;
            };
            // Its place goes before the answer, so the sender's next send is
            // not queued behind one that has finished.
            drop(place);
            let Some((_, next)) = self.sends_behind.pop(stream_handle) else {
                self.finish_stream_op(pid, stream_handle, result);
                return;
            };
            self.pending.insert(token, next);
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            self.complete(
                pid,
                crate::socket::report_local_close(stream_handle, result),
            );
        }
    }

    #[cfg(mio_supported)]
    fn finish_stream_op(
        &mut self,
        pid: ProcessId,
        handle: crate::socket::SocketHandle,
        result: IoResult,
    ) {
        PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
        self.release_holder(handle);
        self.resume_active(handle);
        self.complete(pid, crate::socket::report_local_close(handle, result));
        self.register_next_send(handle);
    }

    // -- Persistent active-mode registration/deregistration -----------------

    fn handle_register_active(
        &mut self,
        stream_handle: crate::socket::SocketHandle,
        controlling_pid: ProcessId,
    ) {
        // A parked operation owns the descriptor's registration, and arming a
        // read must not replace its token. A parked send listens for reads too,
        // so a count is attached beside it and its read edges are forwarded to
        // the count; a legacy mode attaches beside any holder. Any other
        // parked operation makes a count wait; `resume_active` arms it when
        // the operation leaves. The
        // mode is read now, not when the command was queued: a demotion that
        // landed since makes the command obsolete and it is dropped.
        let Some((legacy, receive, ended)) =
            crate::socket::with_entry_opts(stream_handle, |opts| {
                (
                    matches!(opts.active, ActiveMode::Once | ActiveMode::Active),
                    #[cfg(mio_supported)]
                    opts.receive.is_some(),
                    #[cfg(not(mio_supported))]
                    false,
                    opts.active_read_ended,
                )
            })
        else {
            return;
        };
        if ended {
            return;
        }
        // A legacy read joins its holder's registration, a parked send's or a
        // receive's, and is not deferred: its own read-only token would take
        // the registration from the holder.
        if legacy && self.handle_to_token.contains_key(&stream_handle) {
            self.attach_read_to_holder(stream_handle, controlling_pid);
            return;
        }
        if !legacy {
            // A worker-side passive receive holds the socket's slot from its
            // park until it ends, also while no operation is parked here.
            if receive {
                return;
            }
            if let Some(&parked) = self.handle_to_token.get(&stream_handle) {
                let counted = crate::socket::with_entry_opts(stream_handle, |opts| {
                    opts.active == ActiveMode::Counted
                })
                .unwrap_or(false);
                if counted && matches!(self.pending.get(&parked), Some(PendingOp::Send { .. })) {
                    self.attach_read_to_holder(stream_handle, controlling_pid);
                }
                return;
            }
        }
        // If already registered under the same handle, reuse the existing
        // token — just reregister to re-arm the kqueue/epoll edge trigger.
        if let Some(&existing_token) = self.active_handle_to_token.get(&stream_handle) {
            // Update controlling_pid in case it changed.
            if let Some(reg) = self.active_regs.get_mut(&existing_token) {
                reg.controlling_pid = controlling_pid;
            }
            // `arm` adds the descriptor if the poll does not hold it.
            if let Err(e) = self.arm(stream_handle) {
                self.arm_refused(stream_handle, &e);
                return;
            }
        } else {
            // New registration — allocate a unique token.
            let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
            let in_flight = Arc::new(AtomicBool::new(false));

            if crate::socket::get_entry(stream_handle).is_some() {
                if let Err(e) = self.kernel_set(stream_handle, Interest::READABLE) {
                    eprintln!(
                        "reactor: active register error for handle {}: {}",
                        stream_handle, e
                    );
                    return;
                }
            } else {
                return; // socket gone
            }

            self.active_regs.insert(
                token,
                ActiveReg {
                    controlling_pid,
                    stream_handle,
                    in_flight,
                    armed: true,
                },
            );
            self.active_handle_to_token.insert(stream_handle, token);
            PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // epoll/kqueue cannot signal bytes retained outside the kernel receive buffer.
        if crate::socket::has_recv_buffer(stream_handle) {
            if let Some(&token) = self.active_handle_to_token.get(&stream_handle) {
                self.handle_event(token);
            }
        }
    }

    /// Keep a read registration beside the operation that holds the
    /// descriptor: the maps get the reader's token, the descriptor stays under
    /// the holder's token (with both interests for a send), and bytes already
    /// waiting are read now. The poll accepts the interests before a new
    /// reader is recorded, so a refusal leaves no reader that nothing listens
    /// for, and a reader already armed keeps its registration.
    fn attach_read_to_holder(
        &mut self,
        handle: crate::socket::SocketHandle,
        controlling_pid: ProcessId,
    ) {
        if let Err(e) = self.arm_for(handle, true) {
            if let Some(reg) = self
                .active_handle_to_token
                .get(&handle)
                .and_then(|token| self.active_regs.get_mut(token))
            {
                reg.controlling_pid = controlling_pid;
            }
            self.arm_refused(handle, &e);
            return;
        }
        let token = match self.active_handle_to_token.get(&handle).copied() {
            Some(token) => {
                if let Some(reg) = self.active_regs.get_mut(&token) {
                    reg.controlling_pid = controlling_pid;
                    reg.armed = true;
                }
                token
            }
            None => {
                let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
                self.active_regs.insert(
                    token,
                    ActiveReg {
                        controlling_pid,
                        stream_handle: handle,
                        in_flight: Arc::new(AtomicBool::new(false)),
                        armed: true,
                    },
                );
                self.active_handle_to_token.insert(handle, token);
                PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
                token
            }
        };
        if crate::socket::has_recv_buffer(handle) {
            self.handle_event(token);
        }
    }

    fn handle_deregister_active(&mut self, handle: crate::socket::SocketHandle) {
        if let Some(token) = self.active_handle_to_token.remove(&handle) {
            if self.active_regs.remove(&token).is_some() {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            }
            // A parked operation's registration is the descriptor's only one;
            // removing it would strand the operation. A send keeps the reads
            // the reader asked for until it next changes what it listens for.
            self.drop_idle(handle);
        }
    }

    fn deregister_active_by_token(&mut self, token: Token, handle: crate::socket::SocketHandle) {
        if self.active_regs.remove(&token).is_some() {
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
        self.active_handle_to_token.remove(&handle);
        self.drop_idle(handle);
    }

    // -- Fragment delivery to process inbox ---------------------------------

    fn deliver_fragment(&self, dest_pid: ProcessId, fragment: crate::message::MessageFragment) {
        if let Some(sched) = crate::scheduler::global_scheduler() {
            let entry = sched.process_table.get(&dest_pid).map(|r| r.clone());
            let Some(entry) = entry else {
                abandon_read(&fragment);
                return;
            };
            {
                // Best-effort skip for dead processes (TOCTOU: process may
                // die between this check and the inbox push — the
                // authoritative guard in drain_inbox catches that case).
                if entry.published_status() == ASTATUS_EXITED {
                    abandon_read(&fragment);
                    return;
                }
                entry.inbox.push(fragment);
                // The process may have exited between the check and the push.
                if entry.published_status() == ASTATUS_EXITED {
                    #[cfg(mio_supported)]
                    entry.abandon_queued_reads();
                    return;
                }
                if entry.try_wake() {
                    sched
                        .runnable_count
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    sched.timer_wheel.cancel_for_pid(dest_pid);
                    // Phase 8: dispatch directly to the process's home
                    // worker's inbox and unpark that worker, instead of
                    // pushing to the global injector + broadcast notify.
                    sched.dispatch_to_worker(entry);
                }
                // If try_wake failed: the process is in READY/RUNNING and will
                // drain the lock-free inbox on its next scheduler pickup, or
                // the STATUS_RECEIVE_WAIT / STATUS_IO_WAIT / waiting-persist
                // race checks in the scheduler will catch the stranded
                // fragment.
            }
        }
    }
}

/// A readiness notification nobody will run: free the socket's read slot and,
/// when a count has since moved to a live owner, ask for the edge again, since
/// the bytes that raised it are still unread.
pub(crate) fn abandon_read(fragment: &crate::message::MessageFragment) {
    abandon_read_with(
        fragment,
        |pid| {
            crate::scheduler::global_scheduler()
                .and_then(|sched| {
                    sched
                        .process_table
                        .get(&pid)
                        .map(|entry| entry.published_status() != ASTATUS_EXITED)
                })
                .unwrap_or(false)
        },
        |handle| {
            if let Some(reactor) = global_reactor() {
                reactor.send_command(ReactorCommand::RearmActive {
                    stream_handle: handle,
                });
            }
        },
    );
}

fn abandon_read_with(
    fragment: &crate::message::MessageFragment,
    alive: impl Fn(ProcessId) -> bool,
    rearm: impl FnOnce(crate::socket::SocketHandle),
) {
    let crate::message::MessageFragment::ActiveReadReady {
        stream_handle,
        in_flight,
    } = fragment
    else {
        return;
    };
    in_flight.store(false, Ordering::Release);
    let owner = crate::socket::with_entry_opts(*stream_handle, |opts| {
        (opts.active == ActiveMode::Counted && opts.active_read_armed())
            .then_some(opts.controlling_pid)
    })
    .flatten();
    if owner.is_some_and(alive) {
        rearm(*stream_handle);
    }
}

// ---------------------------------------------------------------------------
// Reactor thread spawn / global accessor
// ---------------------------------------------------------------------------

/// Global reactor handle, set during scheduler startup.
static GLOBAL_REACTOR: std::sync::OnceLock<ReactorHandle> = std::sync::OnceLock::new();

/// Get the global reactor handle. Returns None if not yet initialized or
/// if the platform does not support mio.
pub fn global_reactor() -> Option<&'static ReactorHandle> {
    GLOBAL_REACTOR.get()
}

/// A handle with no reactor thread behind it, never published as the global
/// one, for tests that need a scheduler value and must not leave a stopped
/// reactor for later tests or a thread to join when they fail.
#[cfg(test)]
pub(crate) fn detached_reactor() -> ReactorHandle {
    let poll = Poll::new().expect("failed to create mio::Poll");
    let waker = Arc::new(Waker::new(poll.registry(), WAKER_TOKEN).expect("failed to create Waker"));
    let (cmd_tx, _cmd_rx) = crossbeam_channel::unbounded();
    ReactorHandle {
        cmd_tx,
        pending_registrations: Arc::new(AtomicUsize::new(0)),
        waker,
        wake_pending: Arc::new(AtomicBool::new(false)),
    }
}

/// Spawn the reactor thread. Returns (ReactorHandle, JoinHandle).
pub fn spawn_reactor() -> (ReactorHandle, JoinHandle<()>) {
    let poll = Poll::new().expect("failed to create mio::Poll");
    let waker = Arc::new(Waker::new(poll.registry(), WAKER_TOKEN).expect("failed to create Waker"));

    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    let wake_pending = Arc::new(AtomicBool::new(false));

    let handle = ReactorHandle {
        cmd_tx,
        pending_registrations: Arc::new(AtomicUsize::new(0)),
        waker: Arc::clone(&waker),
        wake_pending: Arc::clone(&wake_pending),
    };

    // Store the global reference.
    let _ = GLOBAL_REACTOR.set(handle.clone());

    let join_handle = thread::Builder::new()
        .name("nera-reactor".into())
        .spawn(move || {
            let mut reactor = IoReactor {
                poll,
                cmd_rx,
                shutdown: Arc::new(AtomicBool::new(false)),
                wake_pending,
                pending: HashMap::new(),
                handle_to_token: HashMap::new(),
                accept_waiters: AcceptWaiters::default(),
                sends_behind: SendsBehind::default(),
                descriptors: Descriptors::default(),
                active_regs: HashMap::new(),
                active_handle_to_token: HashMap::new(),
                #[cfg(mio_supported)]
                connects: Connects::default(),
                sources: Sources::default(),
                pending_wakes: 0,
                turn_deadlines: TurnDeadlines::default(),
            };
            reactor.run();
        })
        .expect("failed to spawn reactor thread");

    (handle, join_handle)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Loopback receive fixture for the scheduler's wake tests: a reactor with no
/// thread of its own, and an accepted socket with its client still open.
#[cfg(all(test, mio_supported))]
struct LoopbackReceive {
    reactor: IoReactor,
    commands: Sender<QueuedCommand>,
    listener: crate::socket::SocketHandle,
    stream: crate::socket::SocketHandle,
    client: std::net::TcpStream,
}

#[cfg(all(test, mio_supported))]
impl LoopbackReceive {
    fn new() -> Self {
        let (commands, cmd_rx) = crossbeam_channel::unbounded();
        let reactor = IoReactor {
            poll: Poll::new().unwrap(),
            cmd_rx,
            shutdown: Arc::new(AtomicBool::new(false)),
            wake_pending: Arc::new(AtomicBool::new(false)),
            pending: HashMap::new(),
            handle_to_token: HashMap::new(),
            accept_waiters: AcceptWaiters::default(),
            sends_behind: SendsBehind::default(),
            descriptors: Descriptors::default(),
            active_regs: HashMap::new(),
            active_handle_to_token: HashMap::new(),
            #[cfg(mio_supported)]
            connects: Connects::default(),
            sources: Sources::default(),
            pending_wakes: 0,
            turn_deadlines: TurnDeadlines::default(),
        };
        let listener = crate::socket::listen(
            std::net::Ipv4Addr::LOCALHOST,
            0,
            crate::socket::DEFAULT_LISTEN_BACKLOG,
        )
        .unwrap();
        let port = crate::socket::local_port(listener).unwrap();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let give_up = Instant::now() + Duration::from_secs(3);
        let stream = loop {
            match crate::socket::accept(listener) {
                Ok(stream) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < give_up => {
                    thread::yield_now()
                }
                Err(e) => panic!("accept: {e}"),
            }
        };
        LoopbackReceive {
            reactor,
            commands,
            listener,
            stream,
            client,
        }
    }

    fn receive(&self, pid: ProcessId) -> PendingOp {
        PendingOp::Recv {
            pid,
            stream_handle: self.stream,
            kind: crate::socket::tcp::ReceiveKind::Available,
            buf: Vec::new(),
            deadline: None,
        }
    }

    fn finish(self) {
        crate::socket::remove(self.stream);
        crate::socket::remove(self.listener);
    }
}

/// Test support for the scheduler's wake tests: one real reactor pass in which
/// a parked receive on a loopback socket finishes, then the pass's flush.
#[cfg(all(test, mio_supported))]
pub(crate) fn run_pass_finishing_receive(pid: ProcessId) {
    use std::io::Write;
    let mut fixture = LoopbackReceive::new();
    let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    let op = fixture.receive(pid);
    fixture.reactor.register_pending(token, op);
    assert!(
        fixture.reactor.pending.contains_key(&token),
        "the receive must park first"
    );
    fixture.client.write_all(b"ping").unwrap();
    // The first poll hears the peer; the pass that handles it flushes before
    // the second poll, which ends the loop.
    let stop = Arc::clone(&fixture.reactor.shutdown);
    let mut polls = 0;
    fixture.reactor.run_with_poll(|poll, events, timeout| {
        polls += 1;
        if polls == 1 {
            poll.poll(events, Some(timeout))
        } else {
            assert!(
                events.is_empty(),
                "the handled readiness batch must not stay for the next pass"
            );
            stop.store(true, Ordering::SeqCst);
            Ok(())
        }
    });
    assert!(
        !fixture.reactor.pending.contains_key(&token),
        "the pass must finish the receive"
    );
    fixture.finish();
}

/// Test support for the scheduler's wake tests: a receive parked for `pid`,
/// which `cancel_in_a_pass` cancels in one real reactor pass, as when the
/// process exits.
#[cfg(all(test, mio_supported))]
pub(crate) struct ParkedReceive {
    fixture: LoopbackReceive,
    token: Token,
    pid: ProcessId,
}

#[cfg(all(test, mio_supported))]
impl ParkedReceive {
    pub(crate) fn new(pid: ProcessId) -> Self {
        let mut fixture = LoopbackReceive::new();
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        let op = fixture.receive(pid);
        fixture.reactor.register_pending(token, op);
        assert!(
            fixture.reactor.pending.contains_key(&token),
            "the receive must park first"
        );
        ParkedReceive {
            fixture,
            token,
            pid,
        }
    }

    pub(crate) fn cancel_in_a_pass(mut self) {
        let command = ReactorCommand::CancelForPid { pid: self.pid };
        self.fixture
            .commands
            .send(QueuedCommand {
                command,
                _registration: None,
            })
            .unwrap();
        let stop = Arc::clone(&self.fixture.reactor.shutdown);
        self.fixture.reactor.run_with_poll(|_, _, _| {
            stop.store(true, Ordering::SeqCst);
            Ok(())
        });
        assert!(
            !self.fixture.reactor.pending.contains_key(&self.token),
            "the pass must cancel the receive"
        );
        self.fixture.finish();
    }
}

/// Test support for the scheduler's wake tests: a receive that finishes as the
/// first of a command backlog. `observe` runs before the command after the
/// first flush boundary, with the number of commands still queued.
#[cfg(all(test, mio_supported))]
pub(crate) fn drain_backlog_finishing_receive(pid: ProcessId, observe: impl FnOnce(usize)) {
    use std::io::Write;
    let mut fixture = LoopbackReceive::new();
    // Registering a receive finishes it at once only when its bytes have
    // arrived, so wait for them with a poll of the test's own.
    fixture.client.write_all(b"ping").unwrap();
    {
        let mut ready = Poll::new().unwrap();
        let entry = crate::socket::get_entry(fixture.stream).expect("accepted socket");
        let mut sources = Sources::default();
        sources
            .register(ready.registry(), &entry, Token(0), Interest::READABLE)
            .unwrap();
        let mut events = Events::with_capacity(4);
        ready
            .poll(&mut events, Some(Duration::from_secs(3)))
            .unwrap();
        assert!(!events.is_empty(), "the loopback bytes never arrived");
        sources.deregister(ready.registry(), &entry).unwrap();
    }
    let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    let send = |command| {
        fixture
            .commands
            .send(QueuedCommand {
                command,
                _registration: None,
            })
            .unwrap()
    };
    send(ReactorCommand::Register {
        token,
        op: fixture.receive(pid),
    });
    for n in 0..WAKE_FLUSH_INTERVAL + 40 {
        send(ReactorCommand::CancelForPid {
            pid: ProcessId::new(0x7000 + n as u64),
        });
    }
    let (mut handled, mut observe) = (0usize, Some(observe));
    fixture.reactor.drain_commands_with(|r| {
        handled += 1;
        if handled == WAKE_FLUSH_INTERVAL + 1 {
            observe.take().expect("observed once")(r.cmd_rx.len());
        }
    });
    assert!(
        !fixture.reactor.pending.contains_key(&token),
        "the backlog must finish the receive"
    );
    fixture.finish();
}

#[cfg(mio_supported)]
/// Park `process` as a passive receive on a fresh loopback socket and register
/// it for readiness only, as `gen_tcp:recv` does when its first read finds
/// nothing.
#[cfg(test)]
fn park_signalled_receive(
    fixture: &mut LoopbackReceive,
    pid: ProcessId,
    process: &Arc<crate::process::ProcessEntry>,
) -> Token {
    crate::socket::passive_read::hold(
        &mut process.lock_for_runtime().otp,
        fixture.stream,
        crate::socket::passive_read::Receive::new(pid, ReceiveKind::Available, Vec::new(), None),
    );
    let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    fixture.reactor.register_pending(
        token,
        PendingOp::RecvNotify {
            pid,
            stream_handle: fixture.stream,
            deadline: None,
            process: Arc::clone(process),
            entry: crate::socket::get_entry(fixture.stream).expect("accepted socket"),
        },
    );
    assert!(
        fixture.reactor.pending.contains_key(&token),
        "the receive must wait for readiness first"
    );
    token
}

#[cfg(mio_supported)]
/// Test support for the scheduler's wake tests: one real reactor pass in which
/// a worker-side passive receive is signalled, then the pass's flush.
/// `parked` runs once the receive waits for readiness, before the peer sends;
/// `ran` waits for the woken worker to read and run the process. The socket
/// stays open until it returns.
#[cfg(test)]
pub(crate) fn run_pass_signalling_receive(
    pid: ProcessId,
    process: &Arc<crate::process::ProcessEntry>,
    parked: impl FnOnce(),
    ran: impl FnOnce(),
) {
    use std::io::Write;
    let mut fixture = LoopbackReceive::new();
    let token = park_signalled_receive(&mut fixture, pid, process);
    parked();
    fixture.client.write_all(b"ping").unwrap();
    let stop = Arc::clone(&fixture.reactor.shutdown);
    let mut polls = 0;
    fixture.reactor.run_with_poll(|poll, events, timeout| {
        polls += 1;
        if polls == 1 {
            poll.poll(events, Some(timeout))
        } else {
            stop.store(true, Ordering::SeqCst);
            Ok(())
        }
    });
    assert!(
        !fixture.reactor.pending.contains_key(&token),
        "the pass must signal the receive"
    );
    ran();
    fixture.finish();
}

#[cfg(mio_supported)]
/// Test support for the scheduler's wake tests: one real reactor pass in which
/// a due passive receive with nothing waiting expires. The receive holds an
/// exact read's prefix, `ab`. `ran` waits for the woken worker to run the
/// process; the prefix is then back on the socket.
#[cfg(test)]
pub(crate) fn run_pass_expiring_receive(
    pid: ProcessId,
    process: &Arc<crate::process::ProcessEntry>,
    ran: impl FnOnce(),
) {
    let mut fixture = LoopbackReceive::new();
    let deadline = Some(Instant::now());
    crate::socket::passive_read::hold(
        &mut process.lock_for_runtime().otp,
        fixture.stream,
        crate::socket::passive_read::Receive::new(
            pid,
            ReceiveKind::Exact(4),
            b"ab".to_vec(),
            deadline,
        ),
    );
    let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    fixture.reactor.register_pending(
        token,
        PendingOp::RecvNotify {
            pid,
            stream_handle: fixture.stream,
            deadline,
            process: Arc::clone(process),
            entry: crate::socket::get_entry(fixture.stream).expect("accepted socket"),
        },
    );
    // The pass expires the receive and flushes its wake before its first poll.
    let stop = Arc::clone(&fixture.reactor.shutdown);
    fixture.reactor.run_with_poll(|_, _, _| {
        stop.store(true, Ordering::SeqCst);
        Ok(())
    });
    assert!(
        !fixture.reactor.pending.contains_key(&token),
        "the pass must expire the receive"
    );
    assert_eq!(PENDING_COUNT.load(Ordering::SeqCst), 0);
    assert_eq!(
        process.io_ready.load(Ordering::SeqCst),
        0,
        "the timeout is the answer, not a signal"
    );
    ran();
    assert!(
        crate::socket::with_entry_opts(fixture.stream, |opts| opts.receive.is_none()).unwrap(),
        "the expiry ended the receive"
    );
    let mut buf = Vec::new();
    assert!(
        matches!(crate::socket::try_receive(fixture.stream, ReceiveKind::Available, &mut buf, None, true, ReadPath::Inline),
        Some(IoResult::OkBytes(b)) if b == b"ab"),
        "the prefix is back on the socket"
    );
    fixture.finish();
}

#[cfg(mio_supported)]
/// Test support for the scheduler's wake tests: a signal counts as a finished
/// receive toward the in-pass wake flush. Needs a global scheduler.
#[cfg(test)]
pub(crate) fn signal_counts_toward_the_wake_flush(
    pid: ProcessId,
    process: &Arc<crate::process::ProcessEntry>,
) {
    use std::io::Write;
    let mut fixture = LoopbackReceive::new();
    let signal_one = |fixture: &mut LoopbackReceive, queued: usize| {
        process
            .lock_for_runtime()
            .transition(crate::process::ProcessState::Waiting(
                crate::process::WaitReason::IoWait,
            ));
        let token = park_signalled_receive(fixture, pid, process);
        fixture.client.write_all(b"x").unwrap();
        fixture.reactor.pending_wakes = queued;
        let mut events = Events::with_capacity(16);
        let give_up = Instant::now() + Duration::from_secs(3);
        while fixture.reactor.pending.contains_key(&token) {
            assert!(Instant::now() < give_up, "the readiness event never came");
            fixture
                .reactor
                .poll
                .poll(&mut events, Some(Duration::from_millis(100)))
                .unwrap();
            for event in events.iter() {
                fixture.reactor.handle_polled(event);
            }
        }
        assert_eq!(
            process.published_status(),
            crate::process::ASTATUS_READY,
            "the signal must queue the process"
        );
        let after = fixture.reactor.pending_wakes;
        // Consume the byte and the flag before the next park.
        process.io_ready.store(0, Ordering::SeqCst);
        let result =
            crate::socket::passive_read::resume(process, &mut process.lock_for_runtime().otp, pid);
        assert!(matches!(result, Some(IoResult::OkBytes(_))));
        after
    };
    assert_eq!(
        signal_one(&mut fixture, 0),
        1,
        "a signal is a queued process the next flush wakes for"
    );
    assert_eq!(
        signal_one(&mut fixture, WAKE_FLUSH_INTERVAL - 1),
        0,
        "the interval's last signal flushes"
    );
    fixture.finish();
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each scenario owns the socket registry and diagnostic counters. No
    // reactor thread is started: command handoffs are advanced explicitly.
    fn isolate_active_registration(name: &str) -> bool {
        const CHILD: &str = "NERA_TEST_ACTIVE_REGISTRATION";
        if std::env::var(CHILD).ok().as_deref() == Some(name) {
            return false;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("reactor::tests::{name}"), "--nocapture"])
            .env(CHILD, name)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        true
    }

    fn active_registration_fixture() -> (ReactorHandle, IoReactor) {
        let poll = Poll::new().unwrap();
        let waker = Arc::new(Waker::new(poll.registry(), WAKER_TOKEN).unwrap());
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let wake_pending = Arc::new(AtomicBool::new(false));
        let handle = ReactorHandle {
            cmd_tx,
            waker,
            wake_pending: Arc::clone(&wake_pending),
            pending_registrations: Arc::new(AtomicUsize::new(0)),
        };
        let reactor = IoReactor {
            poll,
            cmd_rx,
            shutdown: Arc::new(AtomicBool::new(false)),
            wake_pending,
            pending: HashMap::new(),
            handle_to_token: HashMap::new(),
            accept_waiters: AcceptWaiters::default(),
            sends_behind: SendsBehind::default(),
            descriptors: Descriptors::default(),
            active_regs: HashMap::new(),
            active_handle_to_token: HashMap::new(),
            #[cfg(mio_supported)]
            connects: Connects::default(),
            sources: Sources::default(),
            pending_wakes: 0,
            turn_deadlines: TurnDeadlines::default(),
        };
        assert!(!handle.has_pending());
        (handle, reactor)
    }

    /// Processes finished while a command backlog is taken are woken every
    /// slice, not once after the whole backlog.
    #[test]
    fn wakes_go_out_every_slice_of_a_command_backlog() {
        if isolate_active_registration("wakes_go_out_every_slice_of_a_command_backlog") {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let queued = 2 * WAKE_FLUSH_INTERVAL + 88;
        for n in 0..queued {
            handle.send_command(ReactorCommand::CancelForPid {
                pid: ProcessId::new(n as u64 + 1),
            });
        }
        // Each command finishes one process, as a completed receive would.
        let mut waiting_before: Vec<usize> = Vec::new();
        reactor.drain_commands_with(|r| {
            waiting_before.push(r.pending_wakes);
            r.pending_wakes += 1;
        });
        let expected: Vec<usize> = (0..queued).map(|n| n % WAKE_FLUSH_INTERVAL).collect();
        assert_eq!(waiting_before, expected);
    }

    #[test]
    fn a_run_of_completions_wakes_workers_every_interval() {
        if isolate_active_registration("a_run_of_completions_wakes_workers_every_interval") {
            return;
        }
        let (_handle, mut reactor) = active_registration_fixture();
        for _ in 0..WAKE_FLUSH_INTERVAL - 1 {
            reactor.note_queued();
        }
        assert_eq!(reactor.pending_wakes, WAKE_FLUSH_INTERVAL - 1);
        reactor.note_queued();
        assert_eq!(
            reactor.pending_wakes, 0,
            "the interval's last completion flushes"
        );
    }

    #[cfg(mio_supported)]
    #[test]
    fn competing_closes_keep_one_live_descriptor_until_deregistered() {
        if isolate_active_registration(
            "competing_closes_keep_one_live_descriptor_until_deregistered",
        ) {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let listener = crate::socket::listen(
            std::net::Ipv4Addr::LOCALHOST,
            0,
            crate::socket::DEFAULT_LISTEN_BACKLOG,
        )
        .unwrap();
        let in_flight = crate::socket::get_entry(listener).unwrap();
        let descriptor = in_flight.socket.raw_fd();
        let open = || unsafe { libc::fcntl(descriptor, libc::F_GETFD) } != -1;

        // The canary closes from both its server and its worker's cleanup.
        let start = std::sync::Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                start.wait();
                crate::socket::remove_on_reactor(listener, Some(&handle))
            });
            start.wait();
            let second = crate::socket::remove_on_reactor(listener, Some(&handle));
            (first.join().unwrap(), second)
        });
        assert_ne!(first, second);
        assert_eq!(reactor.cmd_rx.len(), 1);
        drop(in_flight);
        assert!(open(), "the descriptor closed before its deregistration");
        reactor.drain_commands();
        assert!(!open(), "the deregistration kept the descriptor");
    }

    // Goal: a connect to a listener's port after `gen_tcp:close/1` returned is
    // refused, as in OTP, though the reactor has yet to deregister the
    // descriptor. The listener used to stay open until then: a connect in
    // between completed in its queue and was reset when the reactor closed
    // it, so tcp_parked_send_connect's connect to a port it had just closed
    // answered econnreset on Linux CI.
    #[cfg(mio_supported)]
    #[test]
    fn a_connect_after_a_listener_closes_is_refused_before_the_reactor_deregisters_it() {
        if isolate_active_registration(
            "a_connect_after_a_listener_closes_is_refused_before_the_reactor_deregisters_it",
        ) {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let listener = crate::socket::listen(
            std::net::Ipv4Addr::LOCALHOST,
            0,
            crate::socket::DEFAULT_LISTEN_BACKLOG,
        )
        .unwrap();
        let address = crate::socket::listener_local_addr(listener).unwrap();

        assert!(crate::socket::remove_on_reactor(listener, Some(&handle)));
        assert_eq!(reactor.cmd_rx.len(), 1, "the deregistration is queued");
        let connect = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(5));

        assert_eq!(
            connect.map_err(|error| error.kind()).err(),
            Some(io::ErrorKind::ConnectionRefused),
            "a connect to {address} after its listener closed"
        );
        reactor.drain_commands();
    }

    // NERA-695: seeds 36, 773 and 1852 of the lifecycle fuzz stop the service right after a
    // client reset; the reset sits in the kernel when the close reaches the reactor.
    #[cfg(mio_supported)]
    #[test]
    fn close_after_peer_reset_wakes_a_parked_receive_with_the_reset() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::close_after_peer_reset_wakes_a_parked_receive_with_the_reset",
        ) {
            return;
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let receive = PendingOp::Recv {
            pid: ProcessId::new(1),
            stream_handle: socket,
            kind: ReceiveKind::Available,
            buf: Vec::new(),
            deadline: None,
        };
        let entry = crate::socket::get_entry(socket).unwrap();
        assert!(crate::socket::pending_peer_reset(&entry).is_none());
        assert!(matches!(
            IoReactor::close_result(&receive, None),
            IoResult::Closed
        ));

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
        let deadline = Instant::now() + Duration::from_secs(3);
        let kind = loop {
            if let Some(error) = crate::socket::pending_peer_reset(&entry) {
                break error.kind();
            }
            assert!(Instant::now() < deadline, "reset never reached the socket");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(kind, io::ErrorKind::ConnectionReset);
        assert!(matches!(
            IoReactor::close_result(&receive, Some(kind)),
            IoResult::Err(error) if error.kind() == io::ErrorKind::ConnectionReset
        ));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    #[test]
    fn closing_socket_keeps_its_waiter_when_replacement_cannot_register() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::closing_socket_keeps_its_waiter_when_replacement_cannot_register",
        ) {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let first = ProcessId::new(1);
        let receive = |pid| PendingOp::Recv {
            pid,
            stream_handle: socket,
            kind: ReceiveKind::Exact(b"STATUS\r\n".len()),
            buf: Vec::new(),
            deadline: None,
        };
        handle.register_op(receive(first));
        reactor.drain_commands();
        let original = reactor.handle_to_token[&socket];
        assert_eq!(
            reactor.pending.get(&original).map(PendingOp::pid),
            Some(first)
        );

        // NERA-644: the queued replacement runs after registry removal but before the
        // deregistration command. Close must still find the original waiter.
        handle.register_op(receive(ProcessId::new(2)));
        assert!(crate::socket::remove_on_reactor(socket, Some(&handle)));
        let mut observed_close = false;
        reactor.drain_commands_with(|r| {
            if r.cmd_rx.is_empty() {
                assert_eq!(r.pending.get(&original).map(PendingOp::pid), Some(first));
                observed_close = true;
            }
        });
        assert!(observed_close);
        assert!(!handle.has_pending());
    }

    // ---- Readiness-only receives ----

    #[cfg(mio_supported)]
    fn notify_pair(
        name: &str,
    ) -> Option<(
        IoReactor,
        crate::socket::SocketHandle,
        std::net::TcpStream,
        Arc<crate::process::ProcessEntry>,
    )> {
        if crate::socket::isolate_socket_test(&format!("reactor::tests::{name}")) {
            return None;
        }
        let (_handle, reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let process = Arc::new(crate::process::ProcessEntry::new(
            crate::process::Process::new(ProcessId::new(9)),
        ));
        process
            .lock_for_runtime()
            .transition(crate::process::ProcessState::Waiting(
                crate::process::WaitReason::IoWait,
            ));
        Some((reactor, socket, peer, process))
    }

    #[cfg(mio_supported)]
    /// Park pid 9's receive in the socket's slot and register it for
    /// readiness only, as `gen_tcp:recv` does.
    fn park_receive(
        reactor: &mut IoReactor,
        socket: crate::socket::SocketHandle,
        process: &Arc<crate::process::ProcessEntry>,
        kind: ReceiveKind,
        prefix: &[u8],
        deadline: Option<Instant>,
    ) -> Token {
        park_receive_as(
            reactor,
            ProcessId::new(9),
            socket,
            process,
            kind,
            prefix,
            deadline,
        )
    }

    #[cfg(mio_supported)]
    fn park_receive_as(
        reactor: &mut IoReactor,
        pid: ProcessId,
        socket: crate::socket::SocketHandle,
        process: &Arc<crate::process::ProcessEntry>,
        kind: ReceiveKind,
        prefix: &[u8],
        deadline: Option<Instant>,
    ) -> Token {
        crate::socket::passive_read::hold(
            &mut process.lock_for_runtime().otp,
            socket,
            crate::socket::passive_read::Receive::new(pid, kind, prefix.to_vec(), deadline),
        );
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            token,
            PendingOp::RecvNotify {
                pid,
                stream_handle: socket,
                deadline,
                process: Arc::clone(process),
                entry: crate::socket::get_entry(socket).unwrap(),
            },
        );
        token
    }

    #[cfg(mio_supported)]
    fn park_notify(
        reactor: &mut IoReactor,
        socket: crate::socket::SocketHandle,
        process: &Arc<crate::process::ProcessEntry>,
        deadline: Option<Instant>,
    ) -> Token {
        park_receive(
            reactor,
            socket,
            process,
            ReceiveKind::Available,
            b"",
            deadline,
        )
    }

    #[cfg(mio_supported)]
    /// The signalled worker's pickup of pid 9's receive.
    fn resume_receive(process: &Arc<crate::process::ProcessEntry>) -> Option<IoResult> {
        crate::socket::passive_read::resume(
            process,
            &mut process.lock_for_runtime().otp,
            ProcessId::new(9),
        )
    }

    #[cfg(mio_supported)]
    fn slot_held(socket: crate::socket::SocketHandle) -> bool {
        crate::socket::with_entry_opts(socket, |opts| opts.receive.is_some()).unwrap()
    }

    #[cfg(mio_supported)]
    /// One poll and dispatch, as one pass of the loop does.
    fn one_pass(reactor: &mut IoReactor) -> usize {
        let mut events = Events::with_capacity(16);
        reactor
            .poll
            .poll(&mut events, Some(Duration::from_millis(200)))
            .unwrap();
        let mut seen = 0;
        for event in events.iter() {
            if event.token() != WAKER_TOKEN {
                seen += 1;
                reactor.handle_polled(event);
            }
        }
        seen
    }

    #[cfg(mio_supported)]
    #[test]
    fn notify_signals_data_that_arrives_after_the_park() {
        let Some((mut reactor, socket, mut peer, process)) =
            notify_pair("notify_signals_data_that_arrives_after_the_park")
        else {
            return;
        };
        let token = park_notify(&mut reactor, socket, &process, None);
        assert!(
            reactor.pending.contains_key(&token),
            "no eager read: the receive stays parked"
        );
        assert_eq!(one_pass(&mut reactor), 0, "nothing to read signals nothing");
        assert_eq!(process.published_status(), crate::process::ASTATUS_IO_WAIT);
        use std::io::Write;
        peer.write_all(b"ping").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        assert!(!reactor.pending.contains_key(&token));
        assert!(
            !reactor.handle_to_token.contains_key(&socket),
            "the registration is released"
        );
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert_eq!(process.published_status(), crate::process::ASTATUS_READY);
        // The reactor did not read: the bytes wait for the worker.
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(b)) if b == b"ping"));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    #[test]
    fn notify_signals_data_already_waiting_without_a_second_edge() {
        let Some((mut reactor, socket, mut peer, process)) =
            notify_pair("notify_signals_data_already_waiting_without_a_second_edge")
        else {
            return;
        };
        use std::io::Write;
        peer.write_all(b"early").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let token = park_notify(&mut reactor, socket, &process, None);
        assert_eq!(
            one_pass(&mut reactor),
            1,
            "the add reports a socket that is already readable"
        );
        assert!(!reactor.pending.contains_key(&token));
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: bytes that reached the socket before a due receive's registration
    // was polled are its data at the deadline, as the eager read gave them.
    #[test]
    fn bytes_waiting_when_a_due_receive_registers_are_its_data() {
        let Some((mut reactor, socket, mut peer, process)) =
            notify_pair("bytes_waiting_when_a_due_receive_registers_are_its_data")
        else {
            return;
        };
        use std::io::Write;
        peer.write_all(b"late").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let token = park_notify(&mut reactor, socket, &process, Some(Instant::now()));
        reactor.expire_waits(Instant::now());
        assert!(!reactor.pending.contains_key(&token));
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert_eq!(process.published_status(), crate::process::ASTATUS_READY);
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(b)) if b == b"late"));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: a peer reset that reached a due receive before its registration
    // was polled is the receive's answer: the expiry's probe leaves the reset
    // for the worker's read.
    #[test]
    fn a_reset_waiting_when_a_due_receive_registers_is_its_answer() {
        let Some((mut reactor, socket, peer, process)) =
            notify_pair("a_reset_waiting_when_a_due_receive_registers_is_its_answer")
        else {
            return;
        };
        crate::socket::passive_read::reset_by_peer(peer);
        park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Exact(4),
            b"ab",
            Some(Instant::now()),
        );
        reactor.expire_waits(Instant::now());
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY,
            "the reset makes the receive ready"
        );
        assert!(matches!(resume_receive(&process),
            Some(IoResult::Err(e)) if e.kind() == io::ErrorKind::ConnectionReset));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    /// The bytes waiting in the socket's own buffer.
    fn buffered(socket: crate::socket::SocketHandle) -> Vec<u8> {
        crate::socket::with_entry_opts(socket, |opts| {
            opts.recv_buffer.lock().iter().copied().collect()
        })
        .unwrap()
    }

    #[cfg(mio_supported)]
    // Goal: a receive the reactor reads, as `gen_tcp:recv` makes one for a
    // call with no process entry, replaces the waiting receive's
    // registration; the replaced receive leaves the slot and its prefix to
    // the new one, its worker answers it, and a count it held back is armed
    // when the new receive ends.
    #[test]
    fn a_receive_replacing_a_waiting_one_frees_its_slot_and_count() {
        let Some((mut reactor, socket, mut peer, process)) =
            notify_pair("a_receive_replacing_a_waiting_one_frees_its_slot_and_count")
        else {
            return;
        };
        let first = park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Exact(4),
            b"ab",
            None,
        );
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket),
            "the count waits for the receive"
        );
        let second = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            second,
            PendingOp::Recv {
                pid: ProcessId::new(10),
                stream_handle: socket,
                kind: ReceiveKind::Exact(4),
                buf: Vec::new(),
                deadline: None,
            },
        );
        assert!(!reactor.pending.contains_key(&first));
        assert!(!slot_held(socket), "the replaced receive left the slot");
        assert!(
            matches!(resume_receive(&process), Some(IoResult::Interrupted)),
            "its worker answers it"
        );
        assert!(
            matches!(reactor.pending.get(&second), Some(PendingOp::Recv { buf, .. }) if buf == b"ab"),
            "the new receive took the prefix and waits for the rest"
        );
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket),
            "the count waits for the new receive"
        );
        use std::io::Write;
        peer.write_all(b"cd").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        assert!(!reactor.pending.contains_key(&second));
        assert!(
            reactor.active_handle_to_token.contains_key(&socket),
            "the ended receive gives the count its registration"
        );
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: a newer receive's claim on the slot ends the readiness wait of the
    // receive it displaced, whose worker then answers `{error, eintr}`; a
    // late interrupt leaves the newer receive's own wait alone.
    #[test]
    fn an_interrupt_wakes_the_displaced_receive_to_answer() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("an_interrupt_wakes_the_displaced_receive_to_answer")
        else {
            return;
        };
        let first = park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Exact(4),
            b"ab",
            None,
        );
        let newer = read_turn(socket, ProcessId::new(10));
        assert_eq!(
            buffered(socket),
            b"ab",
            "the displaced prefix waits for the newer receive"
        );
        reactor.interrupt(socket, ProcessId::new(9));
        assert!(!reactor.pending.contains_key(&first));
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert!(matches!(
            resume_receive(&process),
            Some(IoResult::Interrupted)
        ));
        assert!(process.lock_for_runtime().otp.parked_recv.is_none());
        assert!(slot_held(socket), "the newer receive keeps the slot");
        drop(newer);
        let other = Arc::new(crate::process::ProcessEntry::new(
            crate::process::Process::new(ProcessId::new(10)),
        ));
        let mut otp = crate::process::OtpProcessState::default();
        crate::socket::passive_read::hold(
            &mut otp,
            socket,
            crate::socket::passive_read::Receive::new(
                ProcessId::new(10),
                ReceiveKind::Available,
                Vec::new(),
                None,
            ),
        );
        let second = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            second,
            PendingOp::RecvNotify {
                pid: ProcessId::new(10),
                stream_handle: socket,
                deadline: None,
                process: Arc::clone(&other),
                entry: crate::socket::get_entry(socket).unwrap(),
            },
        );
        reactor.interrupt(socket, ProcessId::new(9));
        assert!(
            reactor.pending.contains_key(&second),
            "the newer receive still waits"
        );
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: the deadline of a receive a newer one displaced, reached before
    // the interrupt, wakes it to answer `{error, eintr}`, not the timeout.
    #[test]
    fn a_displaced_receive_at_its_deadline_answers_eintr() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_displaced_receive_at_its_deadline_answers_eintr")
        else {
            return;
        };
        let first = park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Exact(4),
            b"ab",
            Some(Instant::now()),
        );
        let newer = read_turn(socket, ProcessId::new(10));
        reactor.expire_waits(Instant::now());
        assert!(!reactor.pending.contains_key(&first));
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert!(matches!(
            resume_receive(&process),
            Some(IoResult::Interrupted)
        ));
        assert_eq!(
            buffered(socket),
            b"ab",
            "the prefix waits for the newer receive"
        );
        drop(newer);
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: a send that parks while a receive waits keeps the receive's wait
    // beside it, as OTP does: the receive keeps its slot and prefix, a count
    // waits for it, and the peer's bytes still reach the receive while the
    // send waits for the peer to read.
    #[test]
    fn a_send_parking_beside_a_waiting_receive_leaves_the_receive_waiting() {
        let Some((mut reactor, socket, mut peer, process)) =
            notify_pair("a_send_parking_beside_a_waiting_receive_leaves_the_receive_waiting")
        else {
            return;
        };
        use std::io::Write;
        let receive = park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Line,
            b"par",
            None,
        );
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket),
            "the count waits for the receive"
        );
        let send = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            send,
            PendingOp::Send {
                pid: ProcessId::new(10),
                stream_handle: socket,
                buf: vec![7u8; 32 << 20],
                offset: 0,
                deadline: None,
                place: crate::socket::SendPlace::reserve(socket),
            },
        );
        assert!(reactor.pending.contains_key(&send), "the send must park");
        assert!(
            reactor.pending.contains_key(&receive),
            "the receive keeps its wait"
        );
        assert_eq!(
            reactor.handle_to_token.get(&socket),
            Some(&send),
            "the send holds the registration"
        );
        assert_eq!(reactor.sends_behind.beside(socket), Some(receive));
        assert!(
            slot_held(socket) && buffered(socket).is_empty(),
            "the receive keeps the slot and its prefix"
        );
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket),
            "the count still waits for the receive"
        );
        peer.write_all(b"t\n").unwrap();
        serve_until(&mut reactor, "the receive's signal", |r| {
            !r.pending.contains_key(&receive)
        });
        assert!(
            reactor.pending.contains_key(&send),
            "the receive's signal left the send waiting"
        );
        assert!(reactor.sends_behind.beside(socket).is_none());
        assert!(
            matches!(resume_receive(&process), Some(IoResult::OkBytes(bytes)) if bytes == b"part\n")
        );
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: the receive that waited beside a send takes the registration once
    // no send is left, and the peer's bytes still reach it.
    #[test]
    fn a_receive_beside_a_send_takes_the_registration_when_the_send_ends() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_receive_beside_a_send_takes_the_registration_when_the_send_ends",
        ) {
            return;
        }
        use std::io::Write;
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, mut peer) = send_pair();
        let process = waiting_call(9);
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let receive = park_notify(&mut reactor, socket, &process, None);
        assert_eq!(reactor.sends_behind.beside(socket), Some(receive));
        let drained = read_to_end(peer.try_clone().unwrap());
        serve_until(&mut reactor, "the send's end", |_| {
            answer(ProcessId::new(10)).is_some()
        });
        assert_eq!(
            answer(ProcessId::new(10)),
            Some(std::mem::discriminant(&IoResult::Ok))
        );
        assert!(!reactor.pending.contains_key(&send));
        assert_eq!(
            reactor.handle_to_token.get(&socket),
            Some(&receive),
            "the receive holds the registration"
        );
        assert!(reactor.sends_behind.beside(socket).is_none());
        peer.write_all(b"ping").unwrap();
        serve_until(&mut reactor, "the receive's signal", |_| {
            process.io_ready.load(Ordering::SeqCst) == crate::socket::passive_read::READY
        });
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
        let _ = drained.join();
    }

    #[cfg(mio_supported)]
    // Goal: a receive beside a send ends at its deadline without touching the
    // send, and the send's registration listens for writes alone again.
    #[test]
    fn a_receive_beside_a_send_times_out_and_leaves_the_send_waiting() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_receive_beside_a_send_times_out_and_leaves_the_send_waiting",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let process = waiting_call(9);
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let due = Instant::now() + Duration::from_millis(30);
        let receive = park_notify(&mut reactor, socket, &process, Some(due));
        assert_eq!(reactor.sends_behind.beside(socket), Some(receive));
        reactor.expire_waits(due + Duration::from_millis(1));
        assert!(!reactor.pending.contains_key(&receive));
        assert!(
            reactor.pending.contains_key(&send),
            "the send keeps waiting"
        );
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&send));
        assert!(reactor.sends_behind.beside(socket).is_none());
        assert!(!slot_held(socket), "the timed-out receive left the slot");
        assert_eq!(
            answer(ProcessId::new(9)),
            Some(std::mem::discriminant(&IoResult::Timeout))
        );
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
    }

    #[cfg(mio_supported)]
    // Goal: an exiting receiver beside a send leaves the send and its
    // registration alone, and a newer receive displaces the one beside it.
    #[test]
    fn a_receive_beside_a_send_leaves_when_its_process_exits_or_a_newer_receive_comes() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_receive_beside_a_send_leaves_when_its_process_exits_or_a_newer_receive_comes",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let process = waiting_call(9);
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let receive = park_notify(&mut reactor, socket, &process, None);
        reactor.interrupt(socket, ProcessId::new(9));
        assert!(
            !reactor.pending.contains_key(&receive),
            "the interrupt ends the wait beside the send"
        );
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert!(reactor.sends_behind.beside(socket).is_none());
        assert!(reactor.pending.contains_key(&send));
        let process = waiting_call(9);
        let receive = park_notify(&mut reactor, socket, &process, None);
        reactor.cancel_for_pid(ProcessId::new(9));
        assert!(
            !reactor.pending.contains_key(&receive)
                && reactor.sends_behind.beside(socket).is_none()
        );
        assert!(
            reactor.pending.contains_key(&send)
                && reactor.handle_to_token.get(&socket) == Some(&send)
        );
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
    }

    #[cfg(mio_supported)]
    /// Claim the slot for pid's call, which reads now.
    fn read_turn(
        socket: crate::socket::SocketHandle,
        pid: ProcessId,
    ) -> crate::socket::passive_read::Claim {
        match crate::socket::passive_read::claim(socket, pid, None) {
            Some(crate::socket::passive_read::Turn::Read(claim)) => claim,
            _ => panic!("the slot was not free to read"),
        }
    }

    #[cfg(mio_supported)]
    /// Let the reactor's answers reach `process`, as the scheduler's process
    /// table does. The test runs in a process of its own.
    fn answers_reach(process: &Arc<crate::process::ProcessEntry>) {
        let table = Arc::new(crate::scheduler::ProcessRegistry::default());
        table.insert(ProcessId::new(9), Arc::clone(process));
        crate::scheduler::set_global_scheduler(Arc::new(crate::scheduler::SchedulerHandle {
            injector: Arc::new(crossbeam_deque::Injector::new()),
            process_table: table,
            next_pid: Arc::new(crate::process::ProcessIdAllocator::starting_at(11)),
            runnable_count: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            alive_count: Arc::new(std::sync::atomic::AtomicI64::new(1)),
            registered_names: Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            timer_wheel: Arc::new(crate::timer::TimerWheel::new()),
            worker_notify: Arc::new((parking_lot::Mutex::new(()), parking_lot::Condvar::new())),
            io_pool: Arc::new(crate::io_pool::IoPool::new(1)),
            reactor: detached_reactor(),
            worker_inboxes: Arc::new(Vec::new()),
            num_workers: 0,
            worker_threads: Arc::new(Vec::new()),
            dispatch_rr: std::sync::atomic::AtomicU32::new(0),
            parked: Arc::new(crate::scheduler::ParkedWorkers::new(1)),
        }));
    }

    #[cfg(mio_supported)]
    /// The reason of the `{error, Reason}` the reactor stored for the process,
    /// if it stored one.
    fn error_answer(process: &crate::process::ProcessEntry) -> Option<String> {
        let result = crate::term::ErlTerm(process.lock_for_runtime().context.result);
        let ptr = result.as_boxed_ptr()?;
        // SAFETY: a boxed result term on the process heap, read under its lock.
        let (arity, tag, reason) = unsafe {
            (
                crate::term::BoxedHeader(*ptr).arity(),
                crate::term::ErlTerm(*ptr.add(1)),
                crate::term::ErlTerm(*ptr.add(2)),
            )
        };
        assert_eq!(
            (arity, tag),
            (2, crate::term::ErlTerm::atom(crate::atom_table::ATOM_ERROR))
        );
        crate::atom_table::global_atom_table().resolve(reason.as_atom_id()?)
    }

    #[cfg(mio_supported)]
    fn slot_of(entry: &crate::socket::SocketEntry) -> bool {
        entry.opts.lock().receive.is_some()
    }

    #[cfg(mio_supported)]
    // Goal: a close that reaches a parked receive while it holds the slot is
    // its answer, `closed`, and empties the slot; a later call finds the
    // handle gone and claims nothing.
    #[test]
    fn a_close_answers_a_receive_that_holds_the_slot() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_close_answers_a_receive_that_holds_the_slot")
        else {
            return;
        };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Exact(4),
            b"ab",
            None,
        );
        assert!(crate::socket::remove_on_reactor(socket, None));
        assert!(crate::socket::passive_read::claim(socket, ProcessId::new(10), None).is_none());
        reactor.deregister_handle(socket, Arc::clone(&entry));
        assert_eq!(error_answer(&process).as_deref(), Some("closed"));
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            0,
            "answered, not woken to read"
        );
        assert!(!slot_of(&entry));
        assert!(process.lock_for_runtime().otp.parked_recv.is_none());
    }

    #[cfg(mio_supported)]
    // Goal: a peer reset that reached the socket before the close is the
    // answer of the receive that holds the slot when the close arrives.
    #[test]
    fn a_close_answers_the_waiting_reset_of_a_receive_that_holds_the_slot() {
        let Some((mut reactor, socket, peer, process)) =
            notify_pair("a_close_answers_the_waiting_reset_of_a_receive_that_holds_the_slot")
        else {
            return;
        };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Exact(4),
            b"ab",
            None,
        );
        crate::socket::passive_read::reset_by_peer(peer);
        assert!(crate::socket::remove_on_reactor(socket, None));
        reactor.deregister_handle(socket, Arc::clone(&entry));
        assert_eq!(error_answer(&process).as_deref(), Some("econnreset"));
        assert!(!slot_of(&entry));
    }

    #[cfg(mio_supported)]
    // Goal: a close that reaches the reactor after a newer receive displaced
    // the parked one does not answer it: the displaced receive is woken, its
    // worker answers `{error, eintr}`, and the peer's reset stays on the
    // socket for the receive that holds the slot.
    #[test]
    fn a_close_after_a_displacement_wakes_the_displaced_receive() {
        let Some((mut reactor, socket, peer, process)) =
            notify_pair("a_close_after_a_displacement_wakes_the_displaced_receive")
        else {
            return;
        };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Exact(4),
            b"ab",
            None,
        );
        let newer = read_turn(socket, ProcessId::new(10));
        crate::socket::passive_read::reset_by_peer(peer);
        assert!(crate::socket::remove_on_reactor(socket, None));
        reactor.deregister_handle(socket, Arc::clone(&entry));
        assert_eq!(error_answer(&process), None, "the close did not answer it");
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert!(matches!(
            resume_receive(&process),
            Some(IoResult::Interrupted)
        ));
        assert!(slot_of(&entry), "the newer receive keeps the slot");
        assert_eq!(
            crate::socket::pending_peer_reset(&entry).map(|error| error.kind()),
            Some(io::ErrorKind::ConnectionReset),
            "the reset was left for the newer receive"
        );
        drop(newer);
    }

    #[cfg(mio_supported)]
    // Goal: a registration that finds its handle closed answers the receive
    // only while it holds the slot; one a newer receive displaced first is
    // woken to answer `{error, eintr}`.
    #[test]
    fn a_registration_after_a_close_answers_only_a_receive_that_holds_the_slot() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_registration_after_a_close_answers_only_a_receive_that_holds_the_slot")
        else {
            return;
        };
        answers_reach(&process);
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let held =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let _held_peer = listener.accept().unwrap();
        let register = |reactor: &mut IoReactor, socket| {
            let entry = crate::socket::get_entry(socket).unwrap();
            crate::socket::passive_read::hold(
                &mut process.lock_for_runtime().otp,
                socket,
                crate::socket::passive_read::Receive::new(
                    ProcessId::new(9),
                    ReceiveKind::Exact(4),
                    b"ab".to_vec(),
                    None,
                ),
            );
            let newer = (socket != held).then(|| read_turn(socket, ProcessId::new(10)));
            assert!(crate::socket::remove_on_reactor(socket, None));
            reactor.register_pending(
                Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)),
                PendingOp::RecvNotify {
                    pid: ProcessId::new(9),
                    stream_handle: socket,
                    deadline: None,
                    process: Arc::clone(&process),
                    entry: Arc::clone(&entry),
                },
            );
            (entry, newer)
        };
        let (_, newer) = register(&mut reactor, socket);
        assert_eq!(error_answer(&process), None);
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert!(matches!(
            resume_receive(&process),
            Some(IoResult::Interrupted)
        ));
        drop(newer);
        process.io_ready.store(0, Ordering::SeqCst);
        let (entry, _) = register(&mut reactor, held);
        assert_eq!(error_answer(&process).as_deref(), Some("closed"));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), 0);
        assert!(!slot_of(&entry));
    }

    #[cfg(mio_supported)]
    // Goal: a peer reset that reached the socket before a close is the answer
    // of a receive whose registration reaches the reactor after the close,
    // while it holds the slot. A displaced receive whose registration comes
    // first is woken to answer `{error, eintr}` and leaves the reset there.
    #[test]
    fn a_registration_after_a_close_answers_the_waiting_reset_of_the_receive_that_holds_the_slot() {
        let Some((mut reactor, socket, peer, process)) = notify_pair(
            "a_registration_after_a_close_answers_the_waiting_reset_of_the_receive_that_holds_the_slot") else { return };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        crate::socket::passive_read::hold(
            &mut process.lock_for_runtime().otp,
            socket,
            crate::socket::passive_read::Receive::new(
                ProcessId::new(9),
                ReceiveKind::Exact(4),
                b"ab".to_vec(),
                None,
            ),
        );
        crate::socket::passive_read::reset_by_peer(peer);
        assert!(crate::socket::remove_on_reactor(socket, None));
        let displaced = Arc::new(crate::process::ProcessEntry::new(
            crate::process::Process::new(ProcessId::new(10)),
        ));
        displaced
            .lock_for_runtime()
            .transition(crate::process::ProcessState::Waiting(
                crate::process::WaitReason::IoWait,
            ));
        for (pid, waiting) in [
            (ProcessId::new(10), &displaced),
            (ProcessId::new(9), &process),
        ] {
            reactor.register_pending(
                Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)),
                PendingOp::RecvNotify {
                    pid,
                    stream_handle: socket,
                    deadline: None,
                    process: Arc::clone(waiting),
                    entry: Arc::clone(&entry),
                },
            );
            if pid == ProcessId::new(10) {
                assert_eq!(
                    displaced.io_ready.load(Ordering::SeqCst),
                    crate::socket::passive_read::READY
                );
                assert!(slot_of(&entry), "the receive that holds the slot keeps it");
            }
        }
        assert_eq!(error_answer(&process).as_deref(), Some("econnreset"));
        assert!(!slot_of(&entry));
    }

    #[cfg(mio_supported)]
    /// Queue pid's call behind the read holding the socket's slot, as a call
    /// that finds a receive reading does.
    fn queue_call(
        socket: crate::socket::SocketHandle,
        process: &Arc<crate::process::ProcessEntry>,
        deadline: Option<Instant>,
    ) {
        let pid = process.lock_for_runtime().id;
        let mut guard = process.lock_for_runtime();
        let waiter = crate::socket::passive_read::Waiter {
            process,
            otp: &mut guard.otp,
            kind: ReceiveKind::Available,
            deadline,
        };
        assert!(matches!(
            crate::socket::passive_read::claim(socket, pid, Some(waiter)),
            Some(crate::socket::passive_read::Turn::Queued)
        ));
    }

    #[cfg(mio_supported)]
    /// Queue the call as `queue_call` does, at `now` by the test's clock, so
    /// that a short deadline does not pass before it waits.
    fn queue_call_at(
        now: Instant,
        socket: crate::socket::SocketHandle,
        process: &Arc<crate::process::ProcessEntry>,
        deadline: Option<Instant>,
    ) {
        crate::socket::passive_read::set_clock(Some(now));
        queue_call(socket, process, deadline);
        crate::socket::passive_read::set_clock(None);
    }

    #[cfg(mio_supported)]
    fn waiting_call(pid: u64) -> Arc<crate::process::ProcessEntry> {
        let process = Arc::new(crate::process::ProcessEntry::new(
            crate::process::Process::new(ProcessId::new(pid)),
        ));
        process
            .lock_for_runtime()
            .transition(crate::process::ProcessState::Waiting(
                crate::process::WaitReason::IoWait,
            ));
        process
    }

    #[cfg(mio_supported)]
    fn reading_alone(entry: &crate::socket::SocketEntry, reader: ProcessId) -> bool {
        matches!(entry.opts.lock().receive,
            Some(crate::socket::passive_read::Slot::Reading { pid, next: None }) if pid == reader)
    }

    #[cfg(mio_supported)]
    // Goal: the timer of a call waiting for the slot answers it at its
    // deadline, not before: the call leaves the wait and is woken for the
    // timeout while the turn ahead keeps the slot. A timer whose socket is
    // gone, or whose call already left, does nothing. The call queues by the
    // test's clock, and the reactor's clock is given.
    #[test]
    fn a_turn_deadline_answers_the_call_still_waiting() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_turn_deadline_answers_the_call_still_waiting")
        else {
            return;
        };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        let reading = read_turn(socket, ProcessId::new(10));
        let start = Instant::now();
        let deadline = start + Duration::from_millis(20);
        queue_call_at(start, socket, &process, Some(deadline));
        reactor
            .turn_deadlines
            .set(socket, Some((deadline, Arc::downgrade(&entry))));
        let gone = crate::socket::SocketHandle::try_from_raw((1 << 32) | 123).unwrap();
        reactor
            .turn_deadlines
            .set(gone, Some((start, std::sync::Weak::new())));
        reactor.expire_waits(deadline - Duration::from_millis(1));
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            0,
            "before its deadline"
        );
        assert_eq!(reactor.turn_deadlines.due.len(), 1);
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        reactor.expire_waits(Instant::now());
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::TIMED_OUT
        );
        assert!(reactor.turn_deadlines.due.is_empty());
        let answer = crate::socket::passive_read::pick_up(
            &process,
            &mut process.lock_for_runtime().otp,
            ProcessId::new(9),
            crate::socket::passive_read::TIMED_OUT,
        );
        assert!(matches!(answer, Some(IoResult::Timeout)));
        assert!(reading_alone(&entry, ProcessId::new(10)));
        process.io_ready.store(0, Ordering::SeqCst);
        reactor
            .turn_deadlines
            .set(socket, Some((Instant::now(), Arc::downgrade(&entry))));
        reactor.expire_waits(Instant::now());
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            0,
            "the call already left"
        );
        drop(reading);
    }

    #[cfg(mio_supported)]
    // Goal: a close and the timer of a call waiting for the slot behind a
    // read are ordered as the reactor handles them, as for a parked receive.
    // A close queued before the deadline that the reactor drains only after
    // it, ahead of the timer, answers `{error, closed}` and leaves the peer's
    // reset for the read that holds the slot. A call whose timer answered it
    // first keeps the timeout through a later close.
    #[test]
    fn a_close_answers_a_call_waiting_for_the_slot_unless_its_timer_came_first() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_close_answers_a_call_waiting_for_the_slot_unless_its_timer_came_first") { return; }
        let (handle, mut reactor) = active_registration_fixture();
        assert!(
            GLOBAL_REACTOR.set(handle).is_ok(),
            "the calls' and the close's commands reach this reactor"
        );
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let entry = crate::socket::get_entry(socket).unwrap();
        let reading = read_turn(socket, ProcessId::new(10));
        crate::socket::passive_read::reset_by_peer(peer);
        let closed = waiting_call(9);
        let start = Instant::now();
        let deadline = start + Duration::from_millis(20);
        queue_call_at(start, socket, &closed, Some(deadline));
        reactor.drain_commands();
        assert_eq!(reactor.turn_deadlines.due.len(), 1, "the call's timer");
        assert!(crate::socket::remove_on_reactor(
            socket,
            GLOBAL_REACTOR.get()
        ));
        std::thread::sleep(
            deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(10),
        );
        // The reactor's late pass, in its order: commands, then timers.
        reactor.drain_commands();
        assert!(
            reactor.turn_deadlines.due.is_empty(),
            "the close took its timer"
        );
        reactor.expire_waits(Instant::now());
        assert_eq!(
            closed.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::CLOSED
        );
        assert!(
            reading_alone(&entry, ProcessId::new(10)),
            "the read keeps the slot"
        );
        let answer = crate::socket::passive_read::pick_up(
            &closed,
            &mut closed.lock_for_runtime().otp,
            ProcessId::new(9),
            closed.io_ready.swap(0, Ordering::SeqCst),
        );
        assert!(matches!(answer, Some(IoResult::Closed)));
        assert_eq!(
            crate::socket::pending_peer_reset(&entry).map(|error| error.kind()),
            Some(io::ErrorKind::ConnectionReset),
            "the reset was left for the read"
        );
        drop(reading);

        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let _peer = listener.accept().unwrap();
        let reading = read_turn(socket, ProcessId::new(10));
        let late = waiting_call(11);
        let start = Instant::now();
        let deadline = start + Duration::from_millis(5);
        queue_call_at(start, socket, &late, Some(deadline));
        reactor.drain_commands();
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        reactor.expire_waits(Instant::now());
        assert_eq!(
            late.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::TIMED_OUT
        );
        assert!(crate::socket::remove_on_reactor(
            socket,
            GLOBAL_REACTOR.get()
        ));
        reactor.drain_commands();
        assert_eq!(
            late.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::TIMED_OUT,
            "the close came after"
        );
        drop(reading);
    }

    #[cfg(mio_supported)]
    // Goal: the reactor keeps one timer per socket, for the call that waits
    // for its slot, from the commands of the calls themselves. Calls that
    // queue and are replaced, again and again, with deadlines far off, leave
    // the last one's timer only; an earlier, nearer deadline of a replaced
    // call does not bound the poll; and once the waiting call takes the turn,
    // or leaves by exit, no timer is left.
    #[test]
    fn turn_timers_follow_the_call_that_waits() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::turn_timers_follow_the_call_that_waits",
        ) {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        assert!(
            GLOBAL_REACTOR.set(handle).is_ok(),
            "the calls' commands reach this reactor"
        );
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let _peer = listener.accept().unwrap();
        let reading = read_turn(socket, ProcessId::new(10));
        let now = Instant::now();
        // Every call here queues and takes the turn before its deadline.
        crate::socket::passive_read::set_clock(Some(now));
        let far = now + Duration::from_secs(50 * 86_400);
        for round in 0..1_000 {
            queue_call(
                socket,
                &waiting_call(100 + round),
                Some(far + Duration::from_millis(round)),
            );
        }
        reactor.drain_commands();
        assert_eq!(reactor.turn_deadlines.due.len(), 1);
        assert_eq!(
            reactor.turn_deadlines.first(),
            Some(far + Duration::from_millis(999))
        );

        queue_call(
            socket,
            &waiting_call(20),
            Some(now + Duration::from_millis(20)),
        );
        let live = waiting_call(21);
        queue_call(socket, &live, Some(now + Duration::from_secs(60)));
        reactor.drain_commands();
        assert_eq!(
            reactor.poll_timeout(now),
            Duration::from_millis(100),
            "the replaced call's deadline is gone"
        );
        queue_call(
            socket,
            &waiting_call(22),
            Some(now + Duration::from_millis(60)),
        );
        reactor.drain_commands();
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(60));
        queue_call(socket, &waiting_call(23), None);
        reactor.drain_commands();
        assert!(
            reactor.turn_deadlines.due.is_empty(),
            "a call with no deadline has no timer"
        );

        let exiting = waiting_call(24);
        queue_call(socket, &exiting, Some(now + Duration::from_secs(60)));
        reactor.drain_commands();
        assert_eq!(reactor.turn_deadlines.due.len(), 1);
        crate::socket::passive_read::abandon(
            exiting.lock_for_runtime().otp.parked_recv.take(),
            ProcessId::new(24),
        );
        reactor.drain_commands();
        assert!(
            reactor.turn_deadlines.due.is_empty(),
            "the exit took its timer"
        );

        queue_call(
            socket,
            &waiting_call(25),
            Some(now + Duration::from_secs(60)),
        );
        reactor.drain_commands();
        drop(reading);
        reactor.drain_commands();
        crate::socket::passive_read::set_clock(None);
        assert!(
            matches!(crate::socket::get_entry(socket).unwrap().opts.lock().receive,
            Some(crate::socket::passive_read::Slot::Parked(ref receive)) if receive.pid == ProcessId::new(25))
        );
        assert!(
            reactor.turn_deadlines.due.is_empty(),
            "the call took the turn"
        );
        assert!(reactor.turn_deadlines.by_socket.is_empty());

        assert!(crate::socket::remove_on_reactor(socket, None));
        GLOBAL_REACTOR
            .get()
            .unwrap()
            .send_command(ReactorCommand::TurnDeadline {
                handle: socket,
                deadline: Some((
                    Instant::now() + Duration::from_secs(60),
                    std::sync::Weak::new(),
                )),
            });
        reactor.drain_commands();
        assert!(
            reactor.turn_deadlines.due.is_empty(),
            "a closed socket keeps no timer"
        );
    }

    #[cfg(mio_supported)]
    // Goal: the deadline of a receive a newer one displaced, reached after a
    // close removed the handle and before the close reached the reactor,
    // wakes it to answer `{error, eintr}`, not the timeout.
    #[test]
    fn a_displaced_receive_expiring_after_a_close_answers_eintr() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_displaced_receive_expiring_after_a_close_answers_eintr")
        else {
            return;
        };
        answers_reach(&process);
        park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Exact(4),
            b"ab",
            Some(Instant::now()),
        );
        let newer = read_turn(socket, ProcessId::new(10));
        assert!(crate::socket::remove_on_reactor(socket, None));
        reactor.expire_waits(Instant::now());
        assert_eq!(error_answer(&process), None, "the expiry did not answer it");
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert!(matches!(
            resume_receive(&process),
            Some(IoResult::Interrupted)
        ));
        drop(newer);
    }

    #[cfg(mio_supported)]
    /// Make the socket count `{active, 3}` for pid 9, as `setopts` does.
    fn count_three(socket: crate::socket::SocketHandle) {
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 3;
            opts.controlling_pid = ProcessId::new(9);
        });
    }

    #[cfg(mio_supported)]
    // Goal: a count armed by `setopts` between the signal and the worker's
    // read waits, so the passive receive gets the bytes first.
    #[test]
    fn a_count_armed_after_the_signal_waits_for_the_worker_read() {
        let Some((mut reactor, socket, mut peer, process)) =
            notify_pair("a_count_armed_after_the_signal_waits_for_the_worker_read")
        else {
            return;
        };
        park_notify(&mut reactor, socket, &process, None);
        use std::io::Write;
        peer.write_all(b"first").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket),
            "the count waits for the signalled receive"
        );
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(b)) if b == b"first"));
        assert!(
            !slot_held(socket),
            "the ended receive gives the count its registration"
        );
        reactor.resume_active(socket);
        assert!(reactor.active_handle_to_token.contains_key(&socket));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: the signal's own passive cleanup does not arm a count that
    // `setopts` made while the receive waited.
    #[test]
    fn a_count_made_while_the_receive_waits_is_not_armed_by_the_signal() {
        let Some((mut reactor, socket, mut peer, process)) =
            notify_pair("a_count_made_while_the_receive_waits_is_not_armed_by_the_signal")
        else {
            return;
        };
        let token = park_notify(&mut reactor, socket, &process, None);
        count_three(socket);
        use std::io::Write;
        peer.write_all(b"x").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        assert!(!reactor.pending.contains_key(&token));
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket),
            "the count is not armed at the signal"
        );
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(b)) if b == b"x"));
        reactor.resume_active(socket);
        assert!(
            reactor.active_handle_to_token.contains_key(&socket),
            "ResumeActive gives it back"
        );
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: a receive parked ready at once on bytes in the socket's own buffer
    // holds the slot too, though nothing is registered for it.
    #[test]
    fn a_receive_parked_on_buffered_bytes_keeps_the_count_waiting() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_receive_parked_on_buffered_bytes_keeps_the_count_waiting")
        else {
            return;
        };
        crate::socket::restore_recv_buffer(socket, b"kept");
        let mut otp = crate::process::OtpProcessState::default();
        let receive = crate::socket::passive_read::Receive::new(
            ProcessId::new(9),
            ReceiveKind::Available,
            Vec::new(),
            None,
        );
        crate::socket::passive_read::start(&process, &mut otp, socket, receive);
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket),
            "the count waits for the buffered receive"
        );
        let result = crate::socket::passive_read::resume(&process, &mut otp, ProcessId::new(9));
        assert!(matches!(result, Some(IoResult::OkBytes(b)) if b == b"kept"));
        assert!(!slot_held(socket), "the ended receive released it");
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(reactor.active_handle_to_token.contains_key(&socket));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: an exited receiver's registration goes back to the count once the
    // reactor's signal or cancel finds the process gone.
    #[test]
    fn notify_for_an_exited_process_gives_the_count_back_at_once() {
        let Some((mut reactor, socket, mut peer, process)) =
            notify_pair("notify_for_an_exited_process_gives_the_count_back_at_once")
        else {
            return;
        };
        count_three(socket);
        park_notify(&mut reactor, socket, &process, None);
        let parked = {
            let mut proc = process.lock_for_runtime();
            proc.transition_exited();
            proc.otp.parked_recv.take()
        };
        crate::socket::passive_read::abandon(parked, ProcessId::new(9));
        use std::io::Write;
        peer.write_all(b"x").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        assert!(reactor.active_handle_to_token.contains_key(&socket));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: a peer reset the reactor signalled is still the worker's answer
    // when a close reaches the reactor before the worker reads.
    #[test]
    fn a_reset_signalled_before_a_close_is_reported_by_the_worker() {
        let Some((mut reactor, socket, peer, process)) =
            notify_pair("a_reset_signalled_before_a_close_is_reported_by_the_worker")
        else {
            return;
        };
        let entry = crate::socket::get_entry(socket).unwrap();
        park_notify(&mut reactor, socket, &process, None);
        crate::socket::passive_read::reset_by_peer(peer);
        assert_eq!(one_pass(&mut reactor), 1, "the reset signals the receive");
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            crate::socket::passive_read::READY
        );
        assert!(crate::socket::remove_on_reactor(socket, None));
        reactor.deregister_handle(socket, entry);
        assert!(matches!(resume_receive(&process),
            Some(IoResult::Err(e)) if e.kind() == io::ErrorKind::ConnectionReset));
    }

    #[cfg(mio_supported)]
    // Goal: a queued `ResumeActive` keeps the runtime alive until the reactor
    // has handled it, as a queued `RegisterActive` does.
    #[test]
    fn a_queued_resume_active_is_pending_until_handled() {
        if isolate_active_registration("a_queued_resume_active_is_pending_until_handled") {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        count_three(socket);
        handle.send_command(ReactorCommand::ResumeActive { handle: socket });
        assert!(
            handle.has_pending(),
            "a queued re-arm must prevent termination"
        );
        let mut observed = false;
        reactor.drain_commands_with(|r| {
            assert!(r.active_regs.is_empty());
            assert!(
                handle.has_pending(),
                "a dequeued re-arm must stay pending during processing"
            );
            observed = true;
        });
        assert!(observed);
        assert_eq!(
            reactor.active_regs.len(),
            1,
            "the count got its registration"
        );
        assert!(handle.has_pending(), "the live registration takes over");
        crate::socket::remove(socket);
    }

    fn queue_active(handle: &ReactorHandle, socket: crate::socket::SocketHandle) {
        handle.send_command(ReactorCommand::RegisterActive {
            stream_handle: socket,
            controlling_pid: ProcessId::new(1),
        });
    }

    #[cfg(mio_supported)]
    /// A readiness notification stranded with an exited old owner is released,
    /// and the edge is asked for again only when a live process now owns the
    /// count: the bytes that raised it are still in the kernel.
    #[test]
    fn abandoned_readiness_is_rearmed_for_the_live_owner_only() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::abandoned_readiness_is_rearmed_for_the_live_owner_only",
        ) {
            return;
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let (old, new) = (ProcessId::new(1), ProcessId::new(2));
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 3;
            opts.controlling_pid = new;
        });
        let stranded =
            |in_flight: &Arc<AtomicBool>| crate::message::MessageFragment::ActiveReadReady {
                stream_handle: socket,
                in_flight: Arc::clone(in_flight),
            };
        let in_flight = Arc::new(AtomicBool::new(true));
        let mut rearmed = Vec::new();
        abandon_read_with(
            &stranded(&in_flight),
            |pid| pid == new,
            |handle| rearmed.push(handle),
        );
        assert!(!in_flight.load(Ordering::SeqCst));
        assert_eq!(rearmed, [socket]);

        // The count's owner is the exited process: nobody can read, so no re-arm.
        crate::socket::with_entry_opts(socket, |opts| opts.controlling_pid = old);
        in_flight.store(true, Ordering::SeqCst);
        abandon_read_with(
            &stranded(&in_flight),
            |pid| pid == new,
            |handle| rearmed.push(handle),
        );
        assert!(!in_flight.load(Ordering::SeqCst));
        assert_eq!(rearmed.len(), 1);
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    /// A notification stranded by an exiting owner is answered through the
    /// reactor's own command path: the count moved to a live owner, the bytes
    /// that raised the edge are still unread, and the re-armed registration
    /// reports them again.
    #[test]
    fn a_stranded_notification_reaches_the_reactor_as_a_rearm() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_stranded_notification_reaches_the_reactor_as_a_rearm",
        ) {
            return;
        }
        use std::io::Write;
        let (commands, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let owner = ProcessId::new(2);
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 2;
            opts.controlling_pid = owner;
        });
        reactor.handle_register_active(socket, owner);
        peer.write_all(b"x\n").unwrap();
        let mut events = Events::with_capacity(8);
        // The kernel reports under the descriptor's token, whatever waits on it.
        let descriptor = reactor.descriptors.token(socket);
        let mut wait_for_edge = |reactor: &mut IoReactor| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                reactor
                    .poll
                    .poll(&mut events, Some(Duration::from_millis(50)))
                    .unwrap();
                if events
                    .iter()
                    .any(|event| event.token() == descriptor && event.is_readable())
                {
                    return true;
                }
            }
            false
        };
        assert!(wait_for_edge(&mut reactor), "the first edge never arrived");
        assert!(
            !wait_for_edge(&mut reactor),
            "an edge-triggered registration repeats nothing"
        );

        let stranded = crate::message::MessageFragment::ActiveReadReady {
            stream_handle: socket,
            in_flight: Arc::new(AtomicBool::new(true)),
        };
        abandon_read_with(
            &stranded,
            |pid| pid == owner,
            |handle| {
                commands.send_command(ReactorCommand::RearmActive {
                    stream_handle: handle,
                });
            },
        );
        reactor.drain_commands();
        assert!(
            wait_for_edge(&mut reactor),
            "the live owner was never told about the unread bytes"
        );
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    /// A worker turn that stops at its read bound asks for the edge again; the
    /// reactor answers from the bytes it still holds, with no peer write, and the
    /// next turn delivers the whole line and one passive notice.
    #[test]
    fn a_worker_turn_that_ends_at_the_read_bound_is_continued_by_the_reactor() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_worker_turn_that_ends_at_the_read_bound_is_continued_by_the_reactor",
        ) {
            return;
        }
        use crate::socket::tcp::ActiveMessage;
        let (commands, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let owner = ProcessId::new(2);
        let mut line = vec![b'x'; 300_000];
        line.push(b'\n');
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 1;
            opts.packet = crate::socket::PacketMode::Line;
            opts.controlling_pid = owner;
            opts.recv_buffer.lock().extend(line.iter().copied());
        });
        reactor.handle_register_active(socket, owner);
        let token = reactor.active_handle_to_token[&socket];
        let in_flight = Arc::clone(&reactor.active_regs[&token].in_flight);
        let (mut sizes, mut notices) = (Vec::new(), 0);
        let mut publish = |_: &Arc<crate::socket::SocketEntry>,
                           _: crate::socket::active_read::Route,
                           message: ActiveMessage<'_>| match message {
            ActiveMessage::Data(bytes) => sizes.push(bytes.len()),
            ActiveMessage::Passive => notices += 1,
            _ => {}
        };

        in_flight.store(true, Ordering::SeqCst);
        crate::process::run_worker_read_turn(socket, &in_flight, false, &mut publish, || {
            commands.send_command(ReactorCommand::RearmActive {
                stream_handle: socket,
            });
        });
        assert!(
            !in_flight.load(Ordering::SeqCst),
            "the worker releases its slot"
        );
        reactor.drain_commands();
        assert!(
            in_flight.load(Ordering::SeqCst),
            "the reactor never dispatched the bytes it still holds"
        );

        crate::process::run_worker_read_turn(socket, &in_flight, false, &mut publish, || {});
        assert_eq!((sizes, notices), (vec![300_001], 1));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    /// A counting socket with a send parked behind a peer that is not reading:
    /// the count's registration is attached beside it.
    fn counted_socket_with_parked_send(
        reactor: &mut IoReactor,
    ) -> (crate::socket::SocketHandle, Token, std::net::TcpStream) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 1;
            opts.controlling_pid = ProcessId::new(1);
        });
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            token,
            PendingOp::Send {
                pid: ProcessId::new(3),
                stream_handle: socket,
                buf: vec![7u8; 32 << 20],
                offset: 0,
                deadline: None,
                place: crate::socket::SendPlace::reserve(socket),
            },
        );
        assert!(reactor.pending.contains_key(&token), "the send must park");
        reactor.handle_register_active(socket, ProcessId::new(1));
        assert!(reactor.active_handle_to_token.contains_key(&socket));
        (socket, token, peer)
    }

    #[cfg(mio_supported)]
    /// The count's last credit is spent while a send is still parked. The send
    /// then finishes through the reactor's normal completion; the count's
    /// preserved token is retired, and a passive receive parked afterwards
    /// hears the peer.
    #[test]
    fn a_send_completing_after_the_count_ends_leaves_the_socket_able_to_park_a_receive() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_send_completing_after_the_count_ends_leaves_the_socket_able_to_park_a_receive",
        ) {
            return;
        }
        use std::io::{Read, Write};
        let (_handle, mut reactor) = active_registration_fixture();
        let (socket, send_token, mut peer) = counted_socket_with_parked_send(&mut reactor);
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Passive;
            opts.active_count = 0;
        });
        let mut writer = peer.try_clone().unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let mut sink = vec![0u8; 1 << 20];
        let mut events = Events::with_capacity(8);
        let deadline = Instant::now() + Duration::from_secs(10);
        while reactor.pending.contains_key(&send_token) {
            assert!(Instant::now() < deadline, "the parked send never finished");
            while peer.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
            reactor
                .poll
                .poll(&mut events, Some(Duration::from_millis(20)))
                .unwrap();
            let descriptor = reactor.descriptors.token(socket);
            for event in events.iter().filter(|event| event.token() == descriptor) {
                reactor.handle_event_dir(descriptor, event.is_readable(), event.is_writable());
            }
        }
        assert!(
            reactor.active_handle_to_token.is_empty() && reactor.active_regs.is_empty(),
            "the finished send left the count's token behind"
        );

        let recv_token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            recv_token,
            PendingOp::Recv {
                pid: ProcessId::new(4),
                stream_handle: socket,
                kind: crate::socket::tcp::ReceiveKind::Available,
                buf: Vec::new(),
                deadline: None,
            },
        );
        assert!(
            reactor.pending.contains_key(&recv_token),
            "the receive must park"
        );
        writer.write_all(b"ping").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while reactor.pending.contains_key(&recv_token) {
            assert!(
                Instant::now() < deadline,
                "the parked receive never heard the peer"
            );
            reactor
                .poll
                .poll(&mut events, Some(Duration::from_millis(20)))
                .unwrap();
            let descriptor = reactor.descriptors.token(socket);
            for event in events.iter().filter(|event| event.token() == descriptor) {
                reactor.handle_event_dir(descriptor, event.is_readable(), event.is_writable());
            }
        }
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    /// The count's last credit makes the socket passive and its first owner
    /// exits while a third process is still sending: the send keeps its
    /// registration and still hears the peer drain.
    #[test]
    fn exit_of_the_count_owner_leaves_a_parked_send_registered() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::exit_of_the_count_owner_leaves_a_parked_send_registered",
        ) {
            return;
        }
        use std::io::Read;
        let (_handle, mut reactor) = active_registration_fixture();
        let (socket, token, mut peer) = counted_socket_with_parked_send(&mut reactor);
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Passive;
            opts.active_count = 0;
        });
        reactor.cancel_for_pid(ProcessId::new(1));
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&token));
        assert!(reactor.active_handle_to_token.is_empty());
        let drain = std::thread::spawn(move || {
            let mut sink = vec![0u8; 1 << 20];
            let _ = peer.set_read_timeout(Some(Duration::from_secs(3)));
            while peer.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
        });
        let mut events = Events::with_capacity(8);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut writable = false;
        while !writable && Instant::now() < deadline {
            reactor
                .poll
                .poll(&mut events, Some(Duration::from_millis(50)))
                .unwrap();
            let descriptor = reactor.descriptors.token(socket);
            writable = events
                .iter()
                .any(|event| event.token() == descriptor && event.is_writable());
        }
        assert!(writable, "the parked send lost its registration");
        crate::socket::remove(socket);
        drain.join().unwrap();
    }

    #[cfg(mio_supported)]
    /// Leaving the send with the count spent retires the count's preserved
    /// token, so the next parked operation registers the descriptor afresh.
    #[test]
    fn a_send_that_leaves_the_socket_passive_retires_the_count_token() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_send_that_leaves_the_socket_passive_retires_the_count_token",
        ) {
            return;
        }
        let (_handle, mut reactor) = active_registration_fixture();
        let (socket, _token, _peer) = counted_socket_with_parked_send(&mut reactor);
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Passive;
            opts.active_count = 0;
        });
        reactor.cancel_for_pid(ProcessId::new(3));
        assert!(!reactor.handle_to_token.contains_key(&socket));
        assert!(reactor.active_handle_to_token.is_empty() && reactor.active_regs.is_empty());
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    /// On the shared registration a writable-only edge does not start the
    /// count's read, and a readable edge does.
    #[test]
    fn a_parked_sends_writable_edge_does_not_start_a_read() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_parked_sends_writable_edge_does_not_start_a_read",
        ) {
            return;
        }
        let (_handle, mut reactor) = active_registration_fixture();
        let (socket, token, _peer) = counted_socket_with_parked_send(&mut reactor);
        let in_flight = |reactor: &IoReactor| {
            let active = reactor.active_handle_to_token[&socket];
            reactor.active_regs[&active]
                .in_flight
                .load(Ordering::Acquire)
        };
        reactor.handle_event_dir(token, false, true);
        assert!(
            !in_flight(&reactor),
            "a writable edge must not start a read"
        );
        reactor.handle_event_dir(token, true, false);
        assert!(in_flight(&reactor), "a readable edge belongs to the count");
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    // Goal: `{active, once}` and `{active, true}` set while a send is parked
    // join its registration like a count: a read-only token would take it
    // from the send, which then never hears the peer drain.
    #[test]
    fn a_legacy_active_mode_joins_a_parked_sends_registration() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_legacy_active_mode_joins_a_parked_sends_registration",
        ) {
            return;
        }
        let (_handle, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let send = start_send(&mut reactor, socket, ProcessId::new(3), big_send(), None)
            .expect("the send parks");
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Once;
            opts.controlling_pid = ProcessId::new(1);
        });
        reactor.handle_register_active(socket, ProcessId::new(1));
        assert_eq!(
            reactor.handle_to_token.get(&socket),
            Some(&send),
            "the send keeps the registration"
        );
        assert!(
            reactor.active_handle_to_token.contains_key(&socket),
            "the read joins it"
        );
        // The peer drains: only a registration that still listens for writes
        // tells the reactor, which then finishes the send.
        let drained = read_to_end(peer);
        serve_until(&mut reactor, "the send's end", |_| {
            answer(ProcessId::new(3)).is_some()
        });
        assert_eq!(
            answer(ProcessId::new(3)),
            Some(std::mem::discriminant(&IoResult::Ok))
        );
        crate::socket::remove(socket);
        let _ = drained.join();
    }

    #[cfg(mio_supported)]
    fn armed(socket: crate::socket::SocketHandle) -> Option<Interest> {
        ARMED.with(|armed| armed.borrow().get(&socket).copied())
    }

    #[cfg(mio_supported)]
    // Goal (review of the parked-send change): a newer receive beside a send
    // replaces the older one, whose process is woken to answer, and the
    // registration listens for reads exactly while a receive waits beside it.
    #[test]
    fn a_newer_receive_replaces_the_one_beside_a_send_and_the_interest_follows_it() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_newer_receive_replaces_the_one_beside_a_send_and_the_interest_follows_it",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let (older, newer) = (waiting_call(9), waiting_call(11));
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        assert_eq!(
            armed(socket),
            Some(Interest::WRITABLE),
            "a send alone waits for writes"
        );
        let first = park_receive_as(
            &mut reactor,
            ProcessId::new(9),
            socket,
            &older,
            ReceiveKind::Available,
            b"",
            None,
        );
        assert_eq!(
            armed(socket),
            Some(Interest::READABLE | Interest::WRITABLE),
            "a receive beside it adds reads"
        );
        let due = Instant::now() + Duration::from_millis(30);
        let second = park_receive_as(
            &mut reactor,
            ProcessId::new(11),
            socket,
            &newer,
            ReceiveKind::Available,
            b"",
            Some(due),
        );
        assert!(
            !reactor.pending.contains_key(&first),
            "the older receive left"
        );
        assert_eq!(
            process_ready(&older),
            crate::socket::passive_read::READY,
            "its process is woken to answer eintr"
        );
        assert_eq!(reactor.sends_behind.beside(socket), Some(second));
        assert!(reactor.pending.contains_key(&send));
        assert_eq!(armed(socket), Some(Interest::READABLE | Interest::WRITABLE));
        reactor.expire_waits(due + Duration::from_millis(1));
        assert!(reactor.sends_behind.beside(socket).is_none());
        assert_eq!(
            armed(socket),
            Some(Interest::WRITABLE),
            "the send listens for writes alone again"
        );
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
    }

    #[cfg(mio_supported)]
    fn process_ready(process: &Arc<crate::process::ProcessEntry>) -> u8 {
        process.io_ready.load(Ordering::SeqCst)
    }

    #[cfg(mio_supported)]
    // Goal (review of the parked-send change): a registration the poll
    // refuses ends the wait that needed it with the error, publishes no
    // reader, and leaves the send that is armed waiting.
    #[test]
    fn a_receive_or_count_the_poll_refuses_beside_a_send_ends_with_the_error() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_receive_or_count_the_poll_refuses_beside_a_send_ends_with_the_error",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let process = waiting_call(9);
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let count_before = PENDING_COUNT.load(Ordering::SeqCst);

        ARM_FAULT.with(|fault| fault.set(Some(io::ErrorKind::PermissionDenied)));
        let receive = park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Available,
            b"",
            None,
        );
        assert!(
            !reactor.pending.contains_key(&receive)
                && reactor.sends_behind.beside(socket).is_none(),
            "the refused receive is not published"
        );
        assert_eq!(
            answer(ProcessId::new(9)),
            Some(std::mem::discriminant(&IoResult::Err(io::Error::other(
                "x"
            ))))
        );
        assert!(!slot_held(socket), "its slot is free");
        assert!(
            reactor.pending.contains_key(&send)
                && reactor.handle_to_token.get(&socket) == Some(&send)
        );
        assert_eq!(
            armed(socket),
            Some(Interest::WRITABLE),
            "the send's own interest is untouched"
        );

        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Once;
            opts.controlling_pid = ProcessId::new(1);
        });
        ARM_FAULT.with(|fault| fault.set(Some(io::ErrorKind::PermissionDenied)));
        reactor.handle_register_active(socket, ProcessId::new(1));
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket) && reactor.active_regs.is_empty(),
            "no reader is counted that nothing listens for"
        );
        assert_eq!(PENDING_COUNT.load(Ordering::SeqCst), count_before);
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
    }

    #[cfg(mio_supported)]
    // Goal (review of the parked-send change): a reactor-read receive waits
    // beside a parked send as a readiness-only one does, and is read when the
    // peer's bytes arrive while the send keeps waiting.
    #[test]
    fn a_reactor_read_receive_waits_beside_a_parked_send_and_leaves_it_waiting() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_reactor_read_receive_waits_beside_a_parked_send_and_leaves_it_waiting",
        ) {
            return;
        }
        use std::io::Write;
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, mut peer) = send_pair();
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let receive = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            receive,
            PendingOp::Recv {
                pid: ProcessId::new(12),
                stream_handle: socket,
                kind: ReceiveKind::Available,
                buf: Vec::new(),
                deadline: None,
            },
        );
        assert!(
            reactor.pending.contains_key(&send),
            "the receive did not displace the send"
        );
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&send));
        assert_eq!(reactor.sends_behind.beside(socket), Some(receive));
        assert_eq!(armed(socket), Some(Interest::READABLE | Interest::WRITABLE));
        peer.write_all(b"ping").unwrap();
        serve_until(&mut reactor, "the receive's answer", |_| {
            answer(ProcessId::new(12)).is_some()
        });
        assert_eq!(
            answer(ProcessId::new(12)),
            Some(std::mem::discriminant(&IoResult::OkBytes(Vec::new())))
        );
        assert!(
            reactor.pending.contains_key(&send) && reactor.sends_behind.beside(socket).is_none()
        );
        assert_eq!(armed(socket), Some(Interest::WRITABLE));
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
    }

    #[cfg(mio_supported)]
    /// Resets the peer's end of the connection while data is queued, as a
    /// natural reset does: the socket then holds the bytes and a pending
    /// ECONNRESET.
    ///
    /// Returns once the kernel shows the reset on `socket`, so the reactor's
    /// first wake-up sees the bytes and the error together. Had the bytes woken
    /// it alone, a receive beside the send would answer and leave before the
    /// write consumed the reset, and no receive would be left to keep it.
    fn reset_peer_after(
        socket: crate::socket::SocketHandle,
        mut peer: std::net::TcpStream,
        queued: &[u8],
    ) {
        use std::io::Write;
        peer.write_all(queued).unwrap();
        let linger = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: a valid descriptor and a linger value of the size given.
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
        // Only Linux's write consumes the reset, and only there does poll
        // report it the way the wait needs.
        if cfg!(target_os = "linux") {
            let fd = crate::socket::get_raw_fd(socket).expect("the socket is open");
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                let mut watched = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid pollfd, and a count of one.
                unsafe { libc::poll(&mut watched, 1, 20) };
                if watched.revents & libc::POLLERR != 0 {
                    break;
                }
                assert!(Instant::now() < end, "the kernel never showed the reset");
            }
        }
    }

    #[cfg(mio_supported)]
    fn answered_with(pid: u64) -> Option<Answered> {
        ANSWERED_WITH.with(|answered| {
            answered
                .borrow()
                .iter()
                .find(|(who, _)| *who == ProcessId::new(pid))
                .map(|(_, with)| with.clone())
        })
    }

    // Goal (review of the reset fixtures): an error event that carries no
    // writable flag still reaches the send's retry as well as the receive.
    #[test]
    fn an_error_event_serves_both_directions_whatever_flags_it_carries() {
        assert_eq!(
            directions(true, false, true),
            (true, true),
            "bytes and an error without the writable flag"
        );
        assert_eq!(
            directions(false, false, true),
            (true, true),
            "an error alone"
        );
        assert_eq!(
            directions(true, false, false),
            (true, false),
            "plain bytes stay a read"
        );
        assert_eq!(
            directions(false, true, false),
            (false, true),
            "plain room stays a write"
        );
    }

    #[cfg(mio_supported)]
    /// Whether the send's write failed with the reset it consumed.
    fn reset_the_send(pid: u64) -> bool {
        answered_with(pid) == Some(Answered::Error(io::ErrorKind::ConnectionReset))
    }

    #[cfg(mio_supported)]
    /// The reads that follow a reset a send's write consumed, as a kernel
    /// reset would deliver them: the queued bytes, then the reset on the next
    /// real receive with the socket still open, then the end of the stream,
    /// which closes the socket under the default `exit_on_close`.
    fn after_a_consumed_reset(socket: crate::socket::SocketHandle, first: IoResult) {
        assert!(
            matches!(&first, IoResult::OkBytes(bytes) if bytes == b"ab"),
            "the queued bytes come first"
        );
        let mut buf = Vec::new();
        let reset = crate::socket::try_receive(
            socket,
            ReceiveKind::Available,
            &mut buf,
            None,
            false,
            ReadPath::Inline,
        );
        assert!(
            matches!(&reset, Some(IoResult::Err(e)) if e.kind() == io::ErrorKind::ConnectionReset),
            "the next receive answers the reset the write consumed, not an end of stream"
        );
        assert!(
            crate::socket::get_entry(socket).is_some(),
            "the reset does not close the socket, as a kernel reset does not"
        );
        // Where the write cleared the kernel's error (Linux) the stream then
        // ends plainly; elsewhere the kernel reports its own state after a
        // reset, which is not this check's to pin.
        if cfg!(target_os = "linux") {
            let end = crate::socket::try_receive(
                socket,
                ReceiveKind::Available,
                &mut buf,
                None,
                false,
                ReadPath::Inline,
            );
            assert!(
                matches!(end, Some(IoResult::Closed)),
                "the end of the stream follows the reset"
            );
            assert!(
                crate::socket::get_entry(socket).is_none(),
                "and closes the socket, once"
            );
        }
    }

    #[cfg(mio_supported)]
    // Goal (review of the parked-send change): a reset a parked send's write
    // consumes reaches the receive that waited beside it after its queued
    // bytes, and the next inline receive. The kernel decides whether a write
    // consumes a reset: Linux does, so there the send must fail with it; where
    // the write does not, nothing was consumed to check.
    #[test]
    fn a_reset_a_parked_sends_write_consumes_reaches_the_receive_after_its_queued_bytes() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_reset_a_parked_sends_write_consumes_reaches_the_receive_after_its_queued_bytes",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let process = waiting_call(9);
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let receive = park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Available,
            b"",
            None,
        );
        reset_peer_after(socket, peer, b"ab");
        serve_until(&mut reactor, "the send's answer", |r| {
            !r.pending.contains_key(&send) && !r.pending.contains_key(&receive)
        });
        assert_eq!(process_ready(&process), crate::socket::passive_read::READY);
        if cfg!(target_os = "linux") {
            assert!(
                reset_the_send(10),
                "the send's write consumed the reset and failed with it"
            );
        }
        if reset_the_send(10) {
            let entry = crate::socket::get_entry(socket).unwrap();
            let mut parked = crate::socket::passive_read::Receive::new(
                ProcessId::new(9),
                ReceiveKind::Available,
                Vec::new(),
                None,
            );
            let crate::socket::passive_read::Progress::Done(first) =
                crate::socket::passive_read::read(socket, &entry, &mut parked)
            else {
                panic!("the signalled receive reads at once");
            };
            after_a_consumed_reset(socket, first);
        }
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
    }

    #[cfg(mio_supported)]
    // Goal: the same for the reactor-read fallback, a receive with no slot,
    // which answers its bytes beside the send before the write consumes the reset.
    #[test]
    fn a_reset_a_parked_sends_write_consumes_reaches_the_next_receive_after_the_fallback_read() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_reset_a_parked_sends_write_consumes_reaches_the_next_receive_after_the_fallback_read",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let receive = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            receive,
            PendingOp::Recv {
                pid: ProcessId::new(12),
                stream_handle: socket,
                kind: ReceiveKind::Available,
                buf: Vec::new(),
                deadline: None,
            },
        );
        reset_peer_after(socket, peer, b"ab");
        serve_until(&mut reactor, "the send's answer", |r| {
            !r.pending.contains_key(&send)
        });
        let fallback = answered_with(12);
        assert_eq!(
            fallback,
            Some(Answered::Bytes(b"ab".to_vec())),
            "the fallback read answers the queued bytes"
        );
        if cfg!(target_os = "linux") {
            assert!(
                reset_the_send(10),
                "the send's write consumed the reset and failed with it"
            );
        }
        if reset_the_send(10) {
            let Some(Answered::Bytes(bytes)) = fallback else {
                unreachable!()
            };
            after_a_consumed_reset(socket, IoResult::OkBytes(bytes));
        }
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
    }

    #[cfg(mio_supported)]
    // Goal (approved design, one registration per socket): the descriptor keeps
    // one poll token while waits come and go on it, and a legacy active read
    // joins the holder rather than waiting behind it or taking its token.
    #[test]
    fn the_descriptor_keeps_one_poll_token_through_every_change_of_holder() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::the_descriptor_keeps_one_poll_token_through_every_change_of_holder",
        ) {
            return;
        }
        use std::io::Write;
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, mut peer) = send_pair();
        let process = waiting_call(9);
        start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let descriptor = reactor.descriptors.token(socket);
        let receive = park_notify(&mut reactor, socket, &process, None);
        let drained = read_to_end(peer.try_clone().unwrap());
        serve_until(&mut reactor, "the send's end", |_| {
            answer(ProcessId::new(10)).is_some()
        });
        assert_eq!(
            reactor.handle_to_token.get(&socket),
            Some(&receive),
            "the receive took over as holder"
        );
        assert_eq!(
            reactor.descriptors.token(socket),
            descriptor,
            "the descriptor's token did not change"
        );

        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Once;
            opts.controlling_pid = ProcessId::new(1);
        });
        reactor.handle_register_active(socket, ProcessId::new(1));
        assert_eq!(
            reactor.handle_to_token.get(&socket),
            Some(&receive),
            "the legacy read did not take the holder's place"
        );
        let active = reactor
            .active_handle_to_token
            .get(&socket)
            .copied()
            .expect("the legacy read is not deferred");

        peer.write_all(b"ping").unwrap();
        let mut events = Events::with_capacity(8);
        let end = Instant::now() + Duration::from_secs(10);
        while !events
            .iter()
            .any(|event| event.token() == descriptor && event.is_readable())
        {
            assert!(
                Instant::now() < end,
                "the kernel never reported under the descriptor's token"
            );
            reactor
                .poll
                .poll(&mut events, Some(Duration::from_millis(20)))
                .unwrap();
        }
        for event in events.iter() {
            reactor.handle_polled(event);
        }
        assert_eq!(
            process_ready(&process),
            crate::socket::passive_read::READY,
            "the receive heard the peer"
        );
        assert!(
            reactor.active_regs[&active]
                .in_flight
                .load(Ordering::SeqCst),
            "the active read was dispatched on the same edge"
        );
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
        let _ = drained.join();
    }

    #[cfg(mio_supported)]
    // Goal (review of the parked-send change): a registration the poll
    // refuses never drops an active reader that is already armed.
    #[test]
    fn a_refused_rearm_keeps_an_active_reader_that_is_already_armed() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_refused_rearm_keeps_an_active_reader_that_is_already_armed",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Once;
            opts.controlling_pid = ProcessId::new(1);
        });
        reactor.handle_register_active(socket, ProcessId::new(1));
        let reader = reactor
            .active_handle_to_token
            .get(&socket)
            .copied()
            .expect("the reader is armed beside the send");
        for refused in [
            ReactorCommand::RearmActive {
                stream_handle: socket,
            },
            ReactorCommand::RegisterActive {
                stream_handle: socket,
                controlling_pid: ProcessId::new(1),
            },
        ] {
            ARM_FAULT.with(|fault| fault.set(Some(io::ErrorKind::PermissionDenied)));
            match refused {
                ReactorCommand::RearmActive { .. } => reactor.rearm_read(socket),
                _ => reactor.handle_register_active(socket, ProcessId::new(1)),
            }
            assert_eq!(
                reactor.active_handle_to_token.get(&socket),
                Some(&reader),
                "the armed reader was dropped by a refusal"
            );
            assert!(reactor.active_regs.contains_key(&reader));
        }
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
    }

    #[cfg(mio_supported)]
    /// The kernel's adds and removes so far, to tell a registration that stayed
    /// from one removed and added again.
    fn kernel_ops(reactor: &IoReactor) -> (usize, usize) {
        (reactor.descriptors.adds, reactor.descriptors.removes)
    }

    #[cfg(mio_supported)]
    // Goal (approved design, one registration per socket): the registration
    // stays in the poll, never removed and added again, while the send that
    // held it finishes and a receive waits beside it with a count attached
    // first. epoll rejects a modify of a removed descriptor, so a removal
    // here fails the receive on Linux.
    #[test]
    fn a_send_ending_keeps_the_registration_for_the_receive_and_count_beside_it() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_send_ending_keeps_the_registration_for_the_receive_and_count_beside_it",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let process = waiting_call(9);
        start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(
            reactor.active_handle_to_token.contains_key(&socket),
            "the count attached beside the send"
        );
        let receive = park_notify(&mut reactor, socket, &process, None);
        let before = kernel_ops(&reactor);
        let drained = read_to_end(peer.try_clone().unwrap());
        serve_until(&mut reactor, "the send's end", |_| {
            answer(ProcessId::new(10)).is_some()
        });
        assert_eq!(
            answer(ProcessId::new(10)),
            Some(std::mem::discriminant(&IoResult::Ok))
        );
        assert_eq!(
            kernel_ops(&reactor),
            before,
            "the registration was neither removed nor added"
        );
        assert_eq!(
            reactor.handle_to_token.get(&socket),
            Some(&receive),
            "the receive took over without an error"
        );
        assert!(
            process_ready(&process) != crate::socket::passive_read::READY,
            "the receive was not answered"
        );
        assert_eq!(armed(socket), Some(Interest::READABLE));
        assert!(
            !reactor.active_handle_to_token.contains_key(&socket),
            "the count waits for the receive"
        );
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
        let _ = drained.join();
    }

    #[cfg(mio_supported)]
    // Goal: the same for the other ways a holder leaves, a deadline and the
    // exit of its process, with a receive and a legacy read beside it.
    #[test]
    fn a_send_expiring_or_cancelled_keeps_the_registration_for_the_waits_beside_it() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_send_expiring_or_cancelled_keeps_the_registration_for_the_waits_beside_it",
        ) {
            return;
        }
        for expires in [true, false] {
            let (commands, mut reactor) = active_registration_fixture();
            let (socket, peer) = send_pair();
            let process = waiting_call(9);
            let due = Instant::now() + Duration::from_millis(30);
            start_send(
                &mut reactor,
                socket,
                ProcessId::new(10),
                big_send(),
                expires.then_some(due),
            )
            .expect("the send parks");
            crate::socket::with_entry_opts(socket, |opts| {
                opts.active = ActiveMode::Once;
                opts.controlling_pid = ProcessId::new(1);
            });
            reactor.handle_register_active(socket, ProcessId::new(1));
            let receive = park_notify(&mut reactor, socket, &process, None);
            let before = kernel_ops(&reactor);
            if expires {
                reactor.expire_waits(due + Duration::from_millis(1));
            } else {
                reactor.cancel_for_pid(ProcessId::new(10));
            }
            assert_eq!(
                kernel_ops(&reactor),
                before,
                "the registration stayed (expires: {expires})"
            );
            assert_eq!(
                reactor.handle_to_token.get(&socket),
                Some(&receive),
                "(expires: {expires})"
            );
            assert!(
                reactor.active_handle_to_token.contains_key(&socket),
                "the legacy read stayed attached (expires: {expires})"
            );
            assert_eq!(armed(socket), Some(Interest::READABLE));
            crate::socket::remove_on_reactor(socket, Some(&commands));
            reactor.drain_commands();
            drop(peer);
        }
    }

    #[cfg(mio_supported)]
    // Goal: a legacy read attached beside a send keeps receiving once the
    // send ends and a receive takes over, without waiting for it to leave.
    #[test]
    fn a_legacy_read_beside_a_send_still_gets_data_after_a_receive_takes_over() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_legacy_read_beside_a_send_still_gets_data_after_a_receive_takes_over",
        ) {
            return;
        }
        use std::io::Write;
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, mut peer) = send_pair();
        let process = waiting_call(9);
        start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Once;
            opts.controlling_pid = ProcessId::new(1);
        });
        reactor.handle_register_active(socket, ProcessId::new(1));
        let reader = reactor
            .active_handle_to_token
            .get(&socket)
            .copied()
            .expect("the legacy read attached");
        // The socket's owner changes after the read registered, as
        // `controlling_process/2` does; the read keeps its recipient.
        crate::socket::with_entry_opts(socket, |opts| opts.controlling_pid = ProcessId::new(7));
        park_notify(&mut reactor, socket, &process, None);
        let drained = read_to_end(peer.try_clone().unwrap());
        serve_until(&mut reactor, "the send's end", |_| {
            answer(ProcessId::new(10)).is_some()
        });
        assert_eq!(
            reactor.active_handle_to_token.get(&socket),
            Some(&reader),
            "the receive's promotion kept the legacy read"
        );
        let registered = reactor.active_regs[&reader].controlling_pid;
        assert_eq!(
            registered,
            ProcessId::new(1),
            "the promotion did not retarget the read to the new owner"
        );
        assert_eq!(
            read_recipient(ActiveMode::Once, Some(ProcessId::new(7)), registered),
            ProcessId::new(1)
        );
        peer.write_all(b"ping").unwrap();
        serve_until(&mut reactor, "the legacy read's delivery", |r| {
            r.active_regs[&reader].in_flight.load(Ordering::SeqCst)
        });
        assert_eq!(
            process_ready(&process),
            crate::socket::passive_read::READY,
            "the receive heard it as well"
        );
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        drop(peer);
        let _ = drained.join();
    }

    #[cfg(mio_supported)]
    // Goal (approved writer index): a burst of cancelled queued sends on one
    // stalled socket leaves the send behind it queued, and a send on a second
    // real socket completes while the burst runs. Lookups go through the
    // process index; the test does not count them.
    #[test]
    fn cancelling_a_burst_of_queued_sends_leaves_another_socket_making_progress() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::cancelling_a_burst_of_queued_sends_leaves_another_socket_making_progress",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (stalled, stalled_peer) = send_pair();
        let (other, other_peer) = send_pair();
        start_send(&mut reactor, stalled, ProcessId::new(10), big_send(), None)
            .expect("the head parks");
        for pid in 100..400 {
            start_send(
                &mut reactor,
                stalled,
                ProcessId::new(pid),
                b"queued".to_vec(),
                None,
            );
        }
        let survivor = ProcessId::new(500);
        start_send(&mut reactor, stalled, survivor, b"last".to_vec(), None);
        start_send(&mut reactor, other, ProcessId::new(20), big_send(), None)
            .expect("the other send parks");
        let drained = read_to_end(other_peer.try_clone().unwrap());
        let mut finished_during = None;
        for (cancelled, pid) in (100..400).enumerate() {
            reactor.cancel_for_pid(ProcessId::new(pid));
            // The reactor keeps serving events between cancellations.
            let mut events = Events::with_capacity(16);
            reactor
                .poll
                .poll(&mut events, Some(Duration::from_millis(5)))
                .unwrap();
            for event in events.iter() {
                reactor.handle_polled(event);
            }
            if finished_during.is_none() && answer(ProcessId::new(20)).is_some() {
                finished_during = Some(cancelled);
            }
        }
        assert!(
            finished_during.is_some_and(|at| at < 299),
            "the other socket's send finished only after the burst: {finished_during:?}"
        );
        assert_eq!(
            answer(ProcessId::new(20)),
            Some(std::mem::discriminant(&IoResult::Ok))
        );
        let (_, queued) = reactor
            .sends_behind
            .pop(stalled)
            .expect("the send behind the burst is still queued");
        assert_eq!(queued.pid(), survivor, "and it is the only one left");
        assert!(!reactor.sends_behind.any(stalled));
        PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
        drop(queued);
        crate::socket::remove_on_reactor(stalled, Some(&commands));
        crate::socket::remove_on_reactor(other, Some(&commands));
        reactor.drain_commands();
        drop((stalled_peer, other_peer));
        let _ = drained.join();
    }

    #[cfg(mio_supported)]
    // Goal (review of the parked-send change): a receive signalled beside a
    // send whose write consumed the peer's reset still answers it when a local
    // close removes the socket before the signalled process's worker resumes
    // it; the queued-bytes order is the open-socket test's. The send's own
    // failure shows the write consumed it.
    #[test]
    fn a_signalled_receive_answers_the_consumed_reset_after_a_local_close() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_signalled_receive_answers_the_consumed_reset_after_a_local_close",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let process = waiting_call(9);
        let send = start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        let receive = park_receive(
            &mut reactor,
            socket,
            &process,
            ReceiveKind::Available,
            b"",
            None,
        );
        reset_peer_after(socket, peer, b"ab");
        serve_until(&mut reactor, "the send's answer", |r| {
            !r.pending.contains_key(&send) && !r.pending.contains_key(&receive)
        });
        assert_eq!(process_ready(&process), crate::socket::passive_read::READY);
        if !reset_the_send(10) {
            // The kernel did not clear the reset with the write, so there is
            // no consumed reset to keep.
            if cfg!(target_os = "linux") {
                panic!("the write consumed the reset on Linux, so the send fails with it");
            }
            crate::socket::remove_on_reactor(socket, Some(&commands));
            reactor.drain_commands();
            return;
        }
        // The local close lands after the signal and before the worker resumes
        // the process that was signalled.
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        assert!(crate::socket::get_entry(socket).is_none());
        let answer = resume_receive(&process);
        assert!(
            matches!(&answer, Some(IoResult::Err(e)) if e.kind() == io::ErrorKind::ConnectionReset),
            "the signalled receive answers the consumed reset after the close: {:?}",
            answer.as_ref().map(std::mem::discriminant)
        );
    }

    #[cfg(mio_supported)]
    // Goal: the same ordering where the reset is saved without a real write
    // (macOS writes do not consume it): a receive signalled by readiness, a
    // local close, then the signalled process's own pickup.
    #[test]
    fn a_signalled_receive_answers_a_saved_reset_after_a_local_close() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_signalled_receive_answers_a_saved_reset_after_a_local_close",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let process = waiting_call(9);
        let receive = park_notify(&mut reactor, socket, &process, None);
        crate::socket::get_entry(socket)
            .unwrap()
            .reset_written(true);
        drop(peer);
        serve_until(&mut reactor, "the receive's signal", |r| {
            !r.pending.contains_key(&receive)
        });
        assert_eq!(process_ready(&process), crate::socket::passive_read::READY);
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        assert!(crate::socket::get_entry(socket).is_none());
        assert!(
            matches!(resume_receive(&process), Some(IoResult::Err(ref e)) if e.kind() == io::ErrorKind::ConnectionReset),
            "the saved reset survives the close"
        );
    }

    #[cfg(mio_supported)]
    // Goal: closing a socket with a send and a receive waiting answers both and
    // leaves nothing of them in the reactor, so repeated closes do not grow it.
    #[test]
    fn closing_a_socket_with_a_send_and_a_receive_waiting_leaves_no_state_behind() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::closing_a_socket_with_a_send_and_a_receive_waiting_leaves_no_state_behind",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let process = waiting_call(9);
        start_send(&mut reactor, socket, ProcessId::new(10), big_send(), None)
            .expect("the send parks");
        start_send(&mut reactor, socket, ProcessId::new(11), big_send(), None);
        park_notify(&mut reactor, socket, &process, None);
        assert!(reactor.sends_behind.beside(socket).is_some() && reactor.sends_behind.any(socket));
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        assert!(
            answer(ProcessId::new(10)).is_some() && answer(ProcessId::new(11)).is_some(),
            "both sends were answered"
        );
        assert!(
            answer(ProcessId::new(9)).is_some(),
            "the receive was answered"
        );
        assert!(
            reactor.sends_behind.beside(socket).is_none() && !reactor.sends_behind.any(socket),
            "no index entry is left"
        );
        assert!(reactor.pending.is_empty() && reactor.handle_to_token.is_empty());
        drop(peer);
    }

    #[cfg(mio_supported)]
    /// A registered stream and its peer, which reads only when a test says.
    fn send_pair() -> (crate::socket::SocketHandle, std::net::TcpStream) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        (socket, peer)
    }

    #[cfg(mio_supported)]
    /// Starts a send as `gen_tcp:send/2` does and parks what it could not
    /// write on `reactor`: its token, or `None` when it wrote at once.
    fn start_send(
        reactor: &mut IoReactor,
        socket: crate::socket::SocketHandle,
        pid: ProcessId,
        bytes: Vec<u8>,
        deadline: Option<Instant>,
    ) -> Option<Token> {
        let started =
            crate::socket::start_send(socket, bytes, |_, buf, offset, place| PendingOp::Send {
                pid,
                stream_handle: socket,
                buf,
                offset,
                deadline,
                place,
            });
        match started {
            crate::socket::SendStart::Done(_) => None,
            crate::socket::SendStart::Parked(op) => {
                let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
                reactor.register_pending(token, op);
                Some(token)
            }
        }
    }

    #[cfg(mio_supported)]
    /// Runs the reactor's events and deadlines until `done`.
    fn serve_until(reactor: &mut IoReactor, what: &str, done: impl Fn(&IoReactor) -> bool) {
        let mut events = Events::with_capacity(16);
        let end = Instant::now() + Duration::from_secs(10);
        while !done(reactor) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            reactor
                .poll
                .poll(&mut events, Some(Duration::from_millis(10)))
                .unwrap();
            for event in events.iter() {
                reactor.handle_polled(event);
            }
            reactor.expire_waits(Instant::now());
        }
    }

    #[cfg(mio_supported)]
    fn answer(pid: ProcessId) -> Option<std::mem::Discriminant<IoResult>> {
        ANSWERED.with(|answered| {
            answered
                .borrow()
                .iter()
                .find(|(who, _)| *who == pid)
                .map(|(_, result)| *result)
        })
    }

    #[cfg(mio_supported)]
    /// Reads the peer until the stream ends, as a reader the senders wait for.
    fn read_to_end(mut peer: std::net::TcpStream) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            use std::io::Read;
            peer.set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut received = Vec::new();
            peer.read_to_end(&mut received).unwrap();
            received
        })
    }

    /// Several times what one loopback write takes on a new connection, so a
    /// send of it parks: about 170 KiB on macOS, but about 2.5 MiB on Linux,
    /// whose send buffer may grow to 4 MiB.
    #[cfg(mio_supported)]
    fn big_send() -> Vec<u8> {
        (0..32 << 20).map(|i| (i % 251) as u8).collect()
    }

    // NERA-854: a socket can have room again before the reactor writes a
    // parked send's rest. A send started then must not write at once, or its
    // bytes land inside the parked send's; it waits behind it, and the peer
    // gets each send whole, in the order they were called.
    #[cfg(mio_supported)]
    #[test]
    fn a_send_started_while_another_is_parked_goes_out_after_it() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_send_started_while_another_is_parked_goes_out_after_it",
        ) {
            return;
        }
        use std::io::Read;
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, mut peer) = send_pair();
        let (first, later) = (ProcessId::new(11), ProcessId::new(12));
        let (parked, tail) = (big_send(), b"the later send ".repeat(64));
        let first_token = start_send(&mut reactor, socket, first, parked.clone(), None)
            .expect("the first send parks");
        let Some(PendingOp::Send {
            offset: written, ..
        }) = reactor.pending.get(&first_token)
        else {
            panic!("the first send left")
        };
        let written = *written;
        // The peer reads the first send's bytes, never more than were written,
        // until the socket has room again; the reactor has not written since.
        let fd = crate::socket::get_raw_fd(socket).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut head = Vec::new();
        loop {
            let mut writable = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            if unsafe { libc::poll(&mut writable, 1, 20) } == 1 {
                break;
            }
            assert!(head.len() < written, "the socket never had room again");
            let mut chunk = vec![0; (16 << 10).min(written - head.len())];
            peer.read_exact(&mut chunk).unwrap();
            head.extend(chunk);
        }

        let later_token = start_send(&mut reactor, socket, later, tail.clone(), None);
        let drained = read_to_end(peer);
        serve_until(&mut reactor, "both sends", |r| r.pending.is_empty());
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        let mut received = head;
        received.extend(drained.join().unwrap());

        assert!(
            later_token.is_some(),
            "the later send wrote ahead of the parked one"
        );
        let expected: Vec<u8> = parked.iter().chain(&tail).copied().collect();
        assert!(
            received.len() == expected.len() && received == expected,
            "the peer got {} bytes out of order, not the {} of both sends in turn",
            received.len(),
            expected.len()
        );
        let ok = std::mem::discriminant(&IoResult::Ok);
        assert_eq!((answer(first), answer(later)), (Some(ok), Some(ok)));
    }

    #[cfg(mio_supported)]
    // NERA-854: a send behind a parked one keeps send_timeout and exit as a
    // parked send does, and leaving does not take the registration of the send
    // ahead of it. A close answers every send still waiting with closed.
    #[test]
    fn a_send_behind_a_parked_one_ends_at_its_deadline_its_exit_or_the_close() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_send_behind_a_parked_one_ends_at_its_deadline_its_exit_or_the_close",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, _peer) = send_pair();
        let (first, timed, exiting, last) = (
            ProcessId::new(21),
            ProcessId::new(22),
            ProcessId::new(23),
            ProcessId::new(24),
        );
        let first_token = start_send(&mut reactor, socket, first, big_send(), None)
            .expect("the first send parks");
        let deadline = Instant::now() + Duration::from_millis(30);
        let behind = [
            start_send(
                &mut reactor,
                socket,
                timed,
                b"timed".to_vec(),
                Some(deadline),
            ),
            start_send(&mut reactor, socket, exiting, b"exiting".to_vec(), None),
            start_send(&mut reactor, socket, last, b"last".to_vec(), None),
        ];
        serve_until(&mut reactor, "the timed send's deadline", |_| {
            answer(timed).is_some()
        });
        let timed_at = Instant::now();
        reactor.cancel_for_pid(exiting);
        let holder = reactor.handle_to_token.get(&socket).copied();
        let still_parked = (reactor.pending.len(), reactor.sends_behind.any(socket));
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();

        assert!(
            behind.iter().all(Option::is_some),
            "a send behind the parked one wrote at once"
        );
        assert!(
            timed_at >= deadline,
            "the timed send ended before its deadline"
        );
        assert_eq!(
            holder,
            Some(first_token),
            "a send leaving from behind took the first send's registration"
        );
        assert_eq!(
            still_parked,
            (1, true),
            "the first send holds the registration and the last one still waits behind it"
        );
        let (timeout, closed) = (
            std::mem::discriminant(&IoResult::Timeout),
            std::mem::discriminant(&IoResult::Closed),
        );
        assert_eq!((answer(timed), answer(exiting)), (Some(timeout), None));
        assert_eq!((answer(first), answer(last)), (Some(closed), Some(closed)));
        assert!(reactor.pending.is_empty() && !reactor.sends_behind.any(socket));
    }

    #[cfg(mio_supported)]
    // NERA-854: when the parked send ends at its deadline, the send behind it
    // takes the socket and goes out whole after the bytes the first one wrote.
    #[test]
    fn a_send_behind_one_that_times_out_goes_out_whole_after_it() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::a_send_behind_one_that_times_out_goes_out_whole_after_it",
        ) {
            return;
        }
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, peer) = send_pair();
        let (first, later) = (ProcessId::new(31), ProcessId::new(32));
        let (parked, tail) = (big_send(), b"after the timeout ".repeat(64));
        let deadline = Some(Instant::now() + Duration::from_millis(30));
        start_send(&mut reactor, socket, first, parked.clone(), deadline)
            .expect("the first send parks");
        start_send(&mut reactor, socket, later, tail.clone(), None)
            .expect("the later send waits behind it");
        serve_until(&mut reactor, "the first send's deadline", |_| {
            answer(first).is_some()
        });
        let drained = read_to_end(peer);
        serve_until(&mut reactor, "the later send", |r| r.pending.is_empty());
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        let received = drained.join().unwrap();

        let (timeout, ok) = (
            std::mem::discriminant(&IoResult::Timeout),
            std::mem::discriminant(&IoResult::Ok),
        );
        assert_eq!((answer(first), answer(later)), (Some(timeout), Some(ok)));
        let written = received.len().saturating_sub(tail.len());
        assert!(
            received.ends_with(&tail),
            "the later send's bytes are not last and whole"
        );
        assert!(
            received[..written] == parked[..written],
            "the first send's bytes are not a prefix of it"
        );
    }

    #[cfg(mio_supported)]
    // NERA-854: a receive that takes a parked send's registration leaves the
    // sends behind it waiting their turn; they go out once the receive ends.
    #[test]
    fn sends_behind_a_parked_one_go_out_after_a_receive_takes_the_socket() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::sends_behind_a_parked_one_go_out_after_a_receive_takes_the_socket",
        ) {
            return;
        }
        use std::io::Write;
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, mut peer) = send_pair();
        let (first, later, receiver) = (ProcessId::new(41), ProcessId::new(42), ProcessId::new(43));
        let tail = b"behind the receive ".repeat(64);
        start_send(&mut reactor, socket, first, big_send(), None).expect("the first send parks");
        start_send(&mut reactor, socket, later, tail.clone(), None)
            .expect("the later send waits behind it");
        reactor.register_pending(
            Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)),
            PendingOp::Recv {
                pid: receiver,
                stream_handle: socket,
                kind: ReceiveKind::Available,
                buf: Vec::new(),
                deadline: None,
            },
        );
        peer.write_all(b"ping").unwrap();
        serve_until(&mut reactor, "the receive", |_| answer(receiver).is_some());
        let drained = read_to_end(peer);
        serve_until(&mut reactor, "the later send", |_| answer(later).is_some());
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        let received = drained.join().unwrap();

        let bytes = std::mem::discriminant(&IoResult::OkBytes(Vec::new()));
        assert_eq!(
            (answer(receiver), answer(later)),
            (Some(bytes), Some(std::mem::discriminant(&IoResult::Ok)))
        );
        assert!(
            received.ends_with(&tail),
            "the later send's bytes are not last and whole"
        );
    }

    #[cfg(mio_supported)]
    // The same for a passive receive, which the reactor only signals: the
    // sends behind go out once the signal releases the registration.
    #[test]
    fn sends_behind_a_parked_one_go_out_after_a_passive_receive_is_signalled() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::sends_behind_a_parked_one_go_out_after_a_passive_receive_is_signalled",
        ) {
            return;
        }
        use std::io::Write;
        let (commands, mut reactor) = active_registration_fixture();
        let (socket, mut peer) = send_pair();
        let (first, later) = (ProcessId::new(41), ProcessId::new(42));
        let tail = b"behind the receive ".repeat(64);
        start_send(&mut reactor, socket, first, big_send(), None).expect("the first send parks");
        start_send(&mut reactor, socket, later, tail.clone(), None)
            .expect("the later send waits behind it");
        let receiver = waiting_call(9);
        park_notify(&mut reactor, socket, &receiver, None);
        peer.write_all(b"ping").unwrap();
        serve_until(&mut reactor, "the receive's signal", |_| {
            receiver.io_ready.load(Ordering::SeqCst) == crate::socket::passive_read::READY
        });
        let drained = read_to_end(peer);
        serve_until(&mut reactor, "the later send", |_| answer(later).is_some());
        crate::socket::remove_on_reactor(socket, Some(&commands));
        reactor.drain_commands();
        let received = drained.join().unwrap();

        assert_eq!(answer(later), Some(std::mem::discriminant(&IoResult::Ok)));
        assert!(
            received.ends_with(&tail),
            "the later send's bytes are not last and whole"
        );
    }

    #[cfg(mio_supported)]
    /// A top-up queues `RegisterActive`, a demotion lands before the reactor
    /// runs it, and a `DeregisterActive` follows: neither may touch the
    /// registration of the receive parked on the same descriptor.
    #[test]
    fn stale_read_arming_commands_leave_a_parked_registration_alone() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::stale_read_arming_commands_leave_a_parked_registration_alone",
        ) {
            return;
        }
        let (_handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            token,
            PendingOp::Recv {
                pid: ProcessId::new(1),
                stream_handle: socket,
                kind: ReceiveKind::Exact(4),
                buf: Vec::new(),
                deadline: None,
            },
        );
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Passive;
            opts.active_count = 0;
        });
        reactor.handle_register_active(socket, ProcessId::new(1));
        assert!(
            reactor.active_handle_to_token.is_empty(),
            "the stale arming must be dropped"
        );
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&token));

        // A read token that predates the parked receive: removing it must not
        // remove the descriptor's registration the receive depends on.
        reactor
            .active_handle_to_token
            .insert(socket, Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)));
        reactor.handle_deregister_active(socket);
        // The receive still hears the peer: its registration was not removed.
        use std::io::Write;
        peer.write_all(b"data").unwrap();
        let mut events = Events::with_capacity(8);
        reactor
            .poll
            .poll(&mut events, Some(Duration::from_secs(3)))
            .unwrap();
        assert!(events
            .iter()
            .any(|event| event.token() == reactor.descriptors.token(socket)));
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    #[test]
    fn expired_receive_releases_registration_and_preserves_prefix() {
        if isolate_active_registration("expired_receive_releases_registration_and_preserves_prefix")
        {
            return;
        }
        let (_handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        use std::io::Write;
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            token,
            PendingOp::Recv {
                pid: ProcessId::new(1),
                stream_handle: socket,
                kind: ReceiveKind::Available,
                buf: Vec::new(),
                deadline: Some(Instant::now()),
            },
        );
        assert!(reactor.pending.contains_key(&token));
        reactor.expire_waits(Instant::now());
        assert!(reactor.pending.is_empty());
        assert!(!reactor.handle_to_token.contains_key(&socket));
        reactor.register_pending(
            token,
            PendingOp::Recv {
                pid: ProcessId::new(1),
                stream_handle: socket,
                kind: ReceiveKind::Exact(4),
                buf: Vec::new(),
                deadline: None,
            },
        );
        peer.write_all(b"ab").unwrap();
        let mut events = Events::with_capacity(8);
        reactor
            .poll
            .poll(&mut events, Some(Duration::from_secs(3)))
            .unwrap();
        assert!(events
            .iter()
            .any(|event| event.token() == reactor.descriptors.token(socket)));
        reactor.handle_event(token);
        let Some(PendingOp::Recv {
            kind: ReceiveKind::Exact(4),
            buf,
            deadline,
            ..
        }) = reactor.pending.get_mut(&token)
        else {
            panic!("incomplete read must remain pending");
        };
        assert_eq!(buf, b"ab");
        *deadline = Some(Instant::now());
        reactor.expire_waits(Instant::now());
        assert!(reactor.pending.is_empty());
        assert!(!reactor.handle_to_token.contains_key(&socket));
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);
        let mut bytes = [0; 2];
        assert_eq!(crate::socket::recv_into(socket, &mut bytes).unwrap(), 2);
        assert_eq!(&bytes, b"ab");
        reactor.register_pending(
            token,
            PendingOp::Recv {
                pid: ProcessId::new(1),
                stream_handle: socket,
                kind: ReceiveKind::Available,
                buf: Vec::new(),
                deadline: None,
            },
        );
        assert!(reactor.pending.contains_key(&token));
        peer.write_all(b"cd").unwrap();
        reactor
            .poll
            .poll(&mut events, Some(Duration::from_secs(3)))
            .unwrap();
        assert!(events
            .iter()
            .any(|event| event.token() == reactor.descriptors.token(socket)));
        reactor.handle_event(token);
        assert!(reactor.pending.is_empty());
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    #[test]
    fn canceled_passive_line_read_preserves_prefix() {
        if crate::socket::isolate_socket_test(
            "reactor::tests::canceled_passive_line_read_preserves_prefix",
        ) {
            return;
        }
        use std::io::Write;
        let (_handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let reader = ProcessId::new(1);
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            token,
            PendingOp::Recv {
                pid: reader,
                kind: ReceiveKind::Line,
                stream_handle: socket,
                buf: Vec::new(),
                deadline: None,
            },
        );
        peer.write_all(b"STATUS\r").unwrap();
        drive_until(
            &mut reactor,
            |r| matches!(r.pending.get(&token), Some(PendingOp::Recv { kind: ReceiveKind::Line, buf, .. }) if buf == b"STATUS\r"),
        );

        // The socket stays open when a reader other than the owner exits.
        reactor.cancel_for_pid(reader);
        let mut bytes = [0; 7];
        let received = crate::socket::recv_into(socket, &mut bytes);
        assert!(crate::socket::remove(socket));
        assert_eq!(received.unwrap(), 7);
        assert_eq!(&bytes, b"STATUS\r");
    }

    #[cfg(mio_supported)]
    #[test]
    fn active_registration_is_pending_until_published() {
        if isolate_active_registration("active_registration_is_pending_until_published") {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        queue_active(&handle, socket);
        assert!(
            handle.has_pending(),
            "queued active registration must prevent termination"
        );
        let mut observed = false;
        reactor.drain_commands_with(|r| {
            assert!(r.cmd_rx.is_empty());
            assert!(r.active_regs.is_empty());
            assert_eq!(PENDING_COUNT.load(Ordering::Acquire), 0);
            assert!(
                handle.has_pending(),
                "dequeued registration must stay pending during processing"
            );
            observed = true;
        });
        assert!(
            observed,
            "observe the actual drain loop before handler publication"
        );
        assert_eq!(reactor.active_regs.len(), 1);
        assert!(
            handle.has_pending(),
            "live registration must take over pending ownership"
        );
        // Re-registering the same socket must not leave a second live entry.
        queue_active(&handle, socket);
        reactor.drain_commands();
        assert_eq!(reactor.active_regs.len(), 1);
        reactor.handle_deregister_active(socket);
        assert!(
            !handle.has_pending(),
            "deregistration must release all registration work"
        );
        crate::socket::remove(socket);
    }

    #[cfg(mio_supported)]
    #[test]
    fn active_registration_failures_release_pending_work() {
        if isolate_active_registration("active_registration_failures_release_pending_work") {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let gone = crate::socket::SocketHandle::try_from_raw((1 << 32) | 123).unwrap();
        queue_active(&handle, gone);
        assert!(
            handle.has_pending(),
            "failed registration is pending until handled"
        );
        reactor.drain_commands();
        assert!(reactor.active_regs.is_empty());
        assert!(
            !handle.has_pending(),
            "missing socket must not retain pending work"
        );
        handle.register_op(PendingOp::Recv {
            pid: ProcessId::new(1),
            stream_handle: gone,
            kind: ReceiveKind::Available,
            buf: Vec::new(),
            deadline: None,
        });
        assert!(
            handle.has_pending(),
            "ordinary registrations share the same queue handoff"
        );
        drop(reactor.cmd_rx.try_recv().unwrap());
        assert!(!handle.has_pending());
        handle.cancel_for_pid(ProcessId::new(1));
        assert!(
            !handle.has_pending(),
            "cleanup alone does not create a wake source"
        );
        reactor.drain_commands();
        queue_active(&handle, gone);
        let command = reactor.cmd_rx.try_recv().unwrap();
        assert!(handle.has_pending());
        drop(command); // discarded before processing
        assert!(!handle.has_pending());
        drop(reactor); // failed channel send must also release ownership
        for _ in 0..100 {
            queue_active(&handle, gone);
            assert!(
                !handle.has_pending(),
                "disconnected receiver must not leak pending work"
            );
        }
    }

    #[test]
    fn active_registration_clones_keep_each_command_alive() {
        if isolate_active_registration("active_registration_clones_keep_each_command_alive") {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let other = handle.clone();
        let gone = crate::socket::SocketHandle::try_from_raw((1 << 32) | 123).unwrap();
        queue_active(&handle, gone);
        queue_active(&other, gone);
        let first = reactor.cmd_rx.try_recv().unwrap();
        let second = reactor.cmd_rx.try_recv().unwrap();
        assert!(
            handle.has_pending(),
            "clones must share queued registration ownership"
        );
        drop(first);
        assert!(
            other.has_pending(),
            "dropping one command must not release another"
        );
        drop(second);
        assert!(!handle.has_pending());
        handle.shutdown();
        queue_active(&other, gone);
        reactor.drain_commands(); // returns on Shutdown, leaving registration queued
        assert!(handle.has_pending());
        drop(reactor);
        assert!(
            !other.has_pending(),
            "receiver shutdown must release undrained commands"
        );
    }

    #[cfg(mio_supported)]
    // Goal: the poll waits no longer than the first deadline of a call
    // waiting for a socket's slot, counted from when the bound is taken, so
    // the timer runs at that deadline and not at the loop's longest wait,
    // which applies while no deadline comes sooner.
    #[test]
    fn a_turn_deadline_bounds_the_poll() {
        let (_handle, mut reactor) = active_registration_fixture();
        let now = Instant::now();
        let socket = crate::socket::SocketHandle::try_from_raw((1 << 32) | 7).unwrap();
        reactor.turn_deadlines.set(
            socket,
            Some((now + Duration::from_millis(30), std::sync::Weak::new())),
        );
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(30));
        assert_eq!(
            reactor.poll_timeout(now + Duration::from_millis(40)),
            Duration::ZERO
        );
        reactor.turn_deadlines.set(
            socket,
            Some((now + Duration::from_secs(1), std::sync::Weak::new())),
        );
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(100));
        reactor.turn_deadlines.set(socket, None);
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(100));
    }

    // NERA-42: neither a queued nor a wake-delivered Shutdown may poll again.
    #[test]
    fn shutdown_never_repolls() {
        for queued in [true, false] {
            let (handle, mut reactor) = active_registration_fixture();
            if queued {
                handle.shutdown();
            }
            let mut polls = 0;
            reactor.run_with_poll(|_, _, _| {
                polls += 1;
                assert!(!queued && polls == 1, "poll after Shutdown");
                handle.shutdown();
                Ok(())
            });
            assert_eq!(polls, usize::from(!queued));
        }
    }

    #[test]
    fn reactor_start_and_shutdown() {
        let (handle, join) = spawn_reactor();
        assert!(!handle.has_pending());
        handle.shutdown();
        join.join().expect("reactor thread panicked");
    }

    // Scheduler tests shut down the global socket registry. Run this real-I/O
    // scenario in its own process so their cleanup cannot close our listener.
    #[test]
    fn concurrent_accepts_preserve_waiters() {
        const CHILD: &str = "NERA_TEST_CONCURRENT_ACCEPTS";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "reactor::tests::concurrent_accepts_preserve_waiters",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (_tx, cmd_rx) = crossbeam_channel::unbounded();
        let mut reactor = IoReactor {
            poll: Poll::new().unwrap(),
            cmd_rx,
            shutdown: Arc::new(AtomicBool::new(false)),
            wake_pending: Arc::new(AtomicBool::new(false)),
            pending: HashMap::new(),
            handle_to_token: HashMap::new(),
            accept_waiters: AcceptWaiters::default(),
            sends_behind: SendsBehind::default(),
            descriptors: Descriptors::default(),
            active_regs: HashMap::new(),
            active_handle_to_token: HashMap::new(),
            #[cfg(mio_supported)]
            connects: Connects::default(),
            sources: Sources::default(),
            pending_wakes: 0,
            turn_deadlines: TurnDeadlines::default(),
        };
        let listener = crate::socket::listen(
            std::net::Ipv4Addr::LOCALHOST,
            0,
            crate::socket::DEFAULT_LISTEN_BACKLOG,
        )
        .unwrap();
        let port = crate::socket::local_port(listener).unwrap();
        let first = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        let second = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(
            first,
            PendingOp::Accept {
                pid: crate::process::ProcessId::new(41),
                listener_handle: listener,
            },
        );
        reactor.register_pending(
            second,
            PendingOp::Accept {
                pid: crate::process::ProcessId::new(42),
                listener_handle: listener,
            },
        );
        // No client exists yet: both requests must remain pending, in order.
        assert!(
            matches!(reactor.pending.get(&first), Some(PendingOp::Accept { pid, .. }) if *pid == ProcessId::new(41)),
            "a second accept must not discard the first suspended process"
        );

        let _client1 = resetting_peer(port);
        drive_until(
            &mut reactor,
            |r| !matches!(r.pending.get(&first), Some(PendingOp::Accept { pid, .. }) if *pid == ProcessId::new(41)),
        );
        assert!(
            matches!(reactor.pending.get(&first), Some(PendingOp::Accept { pid, .. }) if *pid == ProcessId::new(42)),
            "accepting one connection must leave the next waiter registered"
        );
        let _client2 = resetting_peer(port);
        drive_until(&mut reactor, |r| r.pending.is_empty());
        assert!(!reactor.handle_to_token.contains_key(&listener));
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);

        // Exercise a large accept queue without keeping thousands of OS fds
        // open: connect and release one peer at a time, checking FIFO service.
        let pids: Vec<ProcessId> = (10_000..12_048).map(ProcessId::new).collect();
        let token = enqueue_acceptors(&mut reactor, listener, &pids);
        reactor.cancel_for_pid(pids[1024]); // queued waiter
        reactor.cancel_for_pid(pids[0]); // registered head
        for &pid in &pids[1..] {
            if pid == pids[1024] {
                continue;
            }
            assert_eq!(reactor.pending.get(&token).map(PendingOp::pid), Some(pid));
            let client = resetting_peer(port);
            drive_until(&mut reactor, |r| {
                r.pending.get(&token).is_none_or(|op| op.pid() != pid)
            });
            drop(client);
            crate::socket::remove_all_for_pid(pid);
        }
        assert!(reactor.pending.is_empty());
        assert!(reactor.accept_waiters.is_empty());
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);

        // Cancelling a head must also serve a connection already ready for
        // the next waiter, without needing a new edge on the listener.
        enqueue_acceptors(
            &mut reactor,
            listener,
            &[
                crate::process::ProcessId::new(51),
                crate::process::ProcessId::new(52),
            ],
        );
        let _client = resetting_peer(port);
        reactor.cancel_for_pid(crate::process::ProcessId::new(51));
        drive_until(&mut reactor, |r| r.pending.is_empty());
        assert!(reactor.accept_waiters.is_empty());
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);

        // Closing the listener must discard the entire queue, not retain
        // stale waiters to be revived by a future registration.
        enqueue_acceptors(
            &mut reactor,
            listener,
            &[
                crate::process::ProcessId::new(61),
                crate::process::ProcessId::new(62),
                crate::process::ProcessId::new(63),
            ],
        );
        reactor.deregister_handle(listener, crate::socket::get_entry(listener).unwrap());
        assert!(reactor.pending.is_empty());
        assert!(reactor.accept_waiters.is_empty());
        assert!(!reactor.handle_to_token.contains_key(&listener));
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);
        crate::socket::shutdown_all();
    }

    /// Opt-in release measurement, without timing assertions in normal CI:
    /// cargo test -p nera-runtime --release accept_cancellation_scaling -- --ignored --nocapture
    /// Synthetic pending state avoids OS fd limits and measures the real
    /// cancellation method, excluding setup, scheduling and socket syscalls.
    #[test]
    #[ignore = "release-only cancellation scaling measurement"]
    fn accept_cancellation_scaling() {
        use std::time::Instant;

        fn fixture(waiters: usize, listeners: usize) -> IoReactor {
            let (_tx, cmd_rx) = crossbeam_channel::unbounded();
            let mut reactor = IoReactor {
                poll: Poll::new().unwrap(),
                cmd_rx,
                shutdown: Arc::new(AtomicBool::new(false)),
                wake_pending: Arc::new(AtomicBool::new(false)),
                pending: HashMap::new(),
                handle_to_token: HashMap::new(),
                accept_waiters: AcceptWaiters::default(),
                sends_behind: SendsBehind::default(),
                descriptors: Descriptors::default(),
                active_regs: HashMap::new(),
                active_handle_to_token: HashMap::new(),
                #[cfg(mio_supported)]
                connects: Connects::default(),
                sources: Sources::default(),
                pending_wakes: 0,
                turn_deadlines: TurnDeadlines::default(),
            };
            for listener in 0..listeners {
                let handle =
                    crate::socket::SocketHandle::try_from_raw((1 << 32) | listener as u64).unwrap();
                let token = Token(listener + 1);
                // Heads are never cancelled: no socket access or changes to
                // the global PENDING_COUNT are needed by this measurement.
                reactor.pending.insert(
                    token,
                    PendingOp::Accept {
                        pid: ProcessId::new(ProcessId::MAX - handle.as_raw()),
                        listener_handle: handle,
                    },
                );
                reactor.handle_to_token.insert(handle, token);
            }
            for pid in 1..=waiters {
                reactor.accept_waiters.push(
                    crate::socket::SocketHandle::try_from_raw((1 << 32) | (pid % listeners) as u64)
                        .unwrap(),
                    crate::process::ProcessId::new(pid as u64),
                );
            }
            reactor
        }

        println!("waiters,listeners,scenario,cancellations,median_us,p95_us");
        for waiters in [128, 2048, 8192, 32768] {
            for listeners in [1, 64] {
                for scenario in ["absent", "middle", "burst"] {
                    let samples = if scenario == "burst" { 7 } else { 31 };
                    let mut elapsed = Vec::new();
                    for sample in 0..=samples {
                        let mut reactor = fixture(waiters, listeners);
                        let started = Instant::now();
                        match scenario {
                            "absent" => reactor.cancel_for_pid(crate::process::ProcessId::new(0)),
                            "middle" => reactor.cancel_for_pid(crate::process::ProcessId::new(
                                (waiters / 2) as u64,
                            )),
                            _ => {
                                // Odd stride permutes every PID exactly once
                                // for these power-of-two queue sizes.
                                for i in 0..waiters {
                                    let pid = (i * (waiters / 2 + 1)) % waiters + 1;
                                    reactor.cancel_for_pid(std::hint::black_box(
                                        crate::process::ProcessId::new(pid as u64),
                                    ));
                                }
                            }
                        }
                        let duration = started.elapsed();
                        std::hint::black_box(&reactor);
                        let remaining: usize = reactor.accept_waiters.len();
                        let expected = match scenario {
                            "absent" => waiters,
                            "middle" => waiters - 1,
                            _ => 0,
                        };
                        assert_eq!(remaining, expected);
                        assert_eq!(reactor.pending.len(), listeners);
                        if scenario == "middle" {
                            assert!(!reactor
                                .accept_waiters
                                .contains(crate::process::ProcessId::new((waiters / 2) as u64)));
                        }
                        if sample != 0 {
                            elapsed.push(duration);
                        }
                    }
                    elapsed.sort_unstable();
                    let median = elapsed[elapsed.len() / 2].as_secs_f64() * 1e6;
                    let p95 = elapsed[(elapsed.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1e6;
                    let cancellations = if scenario == "burst" { waiters } else { 1 };
                    println!(
                        "{waiters},{listeners},{scenario},{cancellations},{median:.3},{p95:.3}"
                    );
                }
            }
        }
    }

    fn enqueue_acceptors(
        reactor: &mut IoReactor,
        listener: crate::socket::SocketHandle,
        pids: &[ProcessId],
    ) -> Token {
        let first = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        for (i, &pid) in pids.iter().enumerate() {
            let token = if i == 0 {
                first
            } else {
                Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed))
            };
            reactor.register_pending(
                token,
                PendingOp::Accept {
                    pid,
                    listener_handle: listener,
                },
            );
        }
        first
    }

    /// A loopback client whose drop resets the connection, so neither end
    /// waits in TIME_WAIT (30 s on macOS). Closed gracefully, the 2,048 peers
    /// of `concurrent_accepts_preserve_waiters` left about 4,000 such sockets
    /// per run, so a few runs in a row used up macOS's 16,384 ephemeral ports
    /// and every local connect failed with EADDRNOTAVAIL until they expired.
    fn resetting_peer(port: u16) -> std::net::TcpStream {
        let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket2::SockRef::from(&stream)
            .set_linger(Some(std::time::Duration::ZERO))
            .unwrap();
        stream
    }

    fn drive_until(reactor: &mut IoReactor, done: impl Fn(&IoReactor) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut events = Events::with_capacity(16);
        while !done(reactor) {
            assert!(
                std::time::Instant::now() < deadline,
                "socket did not reach the expected reactor state"
            );
            reactor
                .poll
                .poll(&mut events, Some(std::time::Duration::from_millis(10)))
                .unwrap();
            for event in events.iter() {
                reactor.handle_polled(event);
            }
        }
    }

    #[cfg(mio_supported)]
    // NERA-873: a connect parked on the reactor ends with its process's exit,
    // as gen_tcp:connect/4 kills its helper at the deadline. It must not keep
    // the program waiting for it, nor its stream connecting for nobody.
    #[test]
    fn an_exit_ends_its_parked_connect_and_closes_its_stream() {
        if isolate_active_registration("an_exit_ends_its_parked_connect_and_closes_its_stream") {
            return;
        }
        use crate::socket::connect::{
            connect,
            tests::{reported, stalled},
            Connecting,
        };
        let (handle, mut reactor) = active_registration_fixture();
        let stalled = stalled();
        let (opened, made) = reported();
        let pid = ProcessId::new(73);
        let Connecting::Pending(parked) = connect(pid, vec![stalled.addr], None, opened) else {
            panic!("the connect did not park");
        };
        let stream = Arc::downgrade(parked.stream().expect("a connecting stream"));
        handle.park_connect(pid, parked, None);
        reactor.drain_commands();
        assert!(
            handle.has_pending(),
            "a parked connect does not keep the program waiting for it"
        );
        handle.cancel_for_pid(pid);
        reactor.drain_commands();

        assert!(
            !handle.has_pending(),
            "the exited process's connect is still counted"
        );
        assert!(
            stream.upgrade().is_none(),
            "the exited process's connect kept its stream open"
        );
        assert!(
            made.try_recv().is_err(),
            "the exited process's connect was answered"
        );
    }

    // Review of NERA-865: a process goes to IO_WAIT only once the reactor
    // holds its request, so a reactor that has stopped must say so.
    #[test]
    fn a_stopped_reactor_does_not_take_a_wait() {
        let stopped = detached_reactor();
        let accept = PendingOp::Accept {
            pid: ProcessId::new(1),
            listener_handle: crate::socket::SocketHandle::try_from_raw(1 << 32).unwrap(),
        };
        assert!(!stopped.register_op(accept));
        assert!(!stopped.send_command(ReactorCommand::Shutdown));

        // A handle whose reactor still holds the receiving end takes commands.
        let (running, _reactor) = active_registration_fixture();
        assert!(running.send_command(ReactorCommand::Shutdown));
    }

    // Goal: a Windows listener that never parked an accept closes when
    // `gen_tcp:close/1` returns, with no deregistration queued behind it, so a
    // connect to its port is refused before the reactor runs.
    #[cfg(windows)]
    #[test]
    fn a_connect_to_an_idle_windows_listener_is_refused_after_its_close() {
        if isolate_active_registration(
            "a_connect_to_an_idle_windows_listener_is_refused_after_its_close",
        ) {
            return;
        }
        let (handle, reactor) = active_registration_fixture();
        let listener = crate::socket::listen(
            std::net::Ipv4Addr::LOCALHOST,
            0,
            crate::socket::DEFAULT_LISTEN_BACKLOG,
        )
        .unwrap();
        let address = crate::socket::listener_local_addr(listener).unwrap();

        assert!(crate::socket::remove_on_reactor(listener, Some(&handle)));

        assert_eq!(
            reactor.cmd_rx.len(),
            0,
            "an idle listener queued a deregistration"
        );
        let refused = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(10));
        assert_eq!(
            refused.unwrap_err().kind(),
            std::io::ErrorKind::ConnectionRefused
        );
    }

    // NERA-864's plan: the Windows reactor serves a listener's backlog in turns
    // of sixteen accepts, as the readiness thread it replaces did, and the
    // wait armed again after the event serves the rest.
    #[cfg(windows)]
    #[test]
    fn a_backlog_is_served_in_turns_of_sixteen_accepts() {
        if isolate_active_registration("a_backlog_is_served_in_turns_of_sixteen_accepts") {
            return;
        }
        let (_handle, mut reactor) = active_registration_fixture();
        let listener = crate::socket::listen(
            std::net::Ipv4Addr::LOCALHOST,
            0,
            crate::socket::DEFAULT_LISTEN_BACKLOG,
        )
        .unwrap();
        let port = crate::socket::local_port(listener).unwrap();
        let pids: Vec<ProcessId> = (1..=20).map(ProcessId::new).collect();
        enqueue_acceptors(&mut reactor, listener, &pids);
        let _peers: Vec<_> = pids.iter().map(|_| resetting_peer(port)).collect();

        let answered = || ANSWERED.with(|answered| answered.borrow().len());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut events = Events::with_capacity(16);
        while answered() == 0 {
            assert!(Instant::now() < deadline, "the listener never reported");
            reactor
                .poll
                .poll(&mut events, Some(Duration::from_millis(10)))
                .unwrap();
            if let Some(event) = events.iter().next() {
                reactor.handle_polled(event);
            }
        }
        assert_eq!(answered(), 16, "one event is one turn of sixteen accepts");

        drive_until(&mut reactor, |r| r.pending.is_empty());
        let answers: Vec<(ProcessId, Answered)> =
            ANSWERED_WITH.with(|answered| answered.borrow().clone());
        let expected: Vec<(ProcessId, Answered)> =
            pids.iter().map(|pid| (*pid, Answered::Handle)).collect();
        assert_eq!(
            answers, expected,
            "every acceptor is served once, in order, with an accepted handle"
        );
    }

    // Review of NERA-865: a listener that cannot be armed again must not
    // leave its acceptors parked for an event that never comes.
    #[cfg(windows)]
    #[test]
    fn a_listener_that_cannot_be_armed_again_answers_every_acceptor() {
        if isolate_active_registration(
            "a_listener_that_cannot_be_armed_again_answers_every_acceptor",
        ) {
            return;
        }
        let (_handle, mut reactor) = active_registration_fixture();
        let listener = crate::socket::listen(
            std::net::Ipv4Addr::LOCALHOST,
            0,
            crate::socket::DEFAULT_LISTEN_BACKLOG,
        )
        .unwrap();
        let pids: Vec<ProcessId> = (1..=3).map(ProcessId::new).collect();
        enqueue_acceptors(&mut reactor, listener, &pids);

        // An event that finds no connection leaves the accept pending.
        let token = reactor.descriptors.token(listener);
        reactor.handle_event_dir(token, true, false);
        ARM_FAULT.with(|fault| fault.set(Some(io::ErrorKind::PermissionDenied)));
        reactor.rearm_pending(token);

        assert!(reactor.pending.is_empty(), "no acceptor is left parked");
        assert!(!reactor.handle_to_token.contains_key(&listener));
        let answers: Vec<(ProcessId, Answered)> =
            ANSWERED_WITH.with(|answered| answered.borrow().clone());
        let expected: Vec<(ProcessId, Answered)> = pids
            .iter()
            .map(|pid| (*pid, Answered::Error(io::ErrorKind::PermissionDenied)))
            .collect();
        assert_eq!(answers, expected);
    }

    #[test]
    fn token_allocation_is_monotonic() {
        let a = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        let b = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        assert!(b > a);
    }
}
