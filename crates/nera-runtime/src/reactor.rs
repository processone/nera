//! Event-driven I/O reactor using mio (epoll/kqueue).
//!
//! Replaces the blocking I/O thread pool for TCP operations. A single
//! reactor thread runs `mio::Poll`, dispatching readiness events to perform
//! non-blocking I/O and wake suspended Erlang processes. It accepts and sends
//! for a parked process itself; a parked passive receive it only signals, and
//! the worker it wakes reads (`socket::passive_read`).
//!
//! Live sockets are owned by the global registry (`socket.rs`). A removed
//! socket stays alive until it is deregistered. Poll uses `SourceFd` to register
//! raw file descriptors obtained from the registry. This allows FFI threads
//! to attempt non-blocking I/O directly (fast path) while the reactor
//! handles the WouldBlock fallback.
//!
//! File I/O still uses the blocking thread pool (`io_pool.rs`) since regular
//! files do not support readiness polling on any OS.

use crate::socket::ActiveMode;
use std::collections::{BTreeMap, HashMap};

mod accept_waiters;
use accept_waiters::AcceptWaiters;
use std::io;
use crate::socket::tcp::{ReadPath, ReceiveKind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};

#[cfg(test)]
thread_local! {
    /// Makes `Reactor::arm` fail on this thread, as a poller that refuses a
    /// registration does.
    static REJECT_ARM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
use mio::unix::SourceFd;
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
    /// Waiting to write remaining bytes.
    Send {
        pid: ProcessId,
        stream_handle: crate::socket::SocketHandle,
        buf: Vec<u8>,
        offset: usize,
        deadline: Option<Instant>,
    },
}

impl PendingOp {
    fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Recv { deadline, .. } | Self::Send { deadline, .. } | Self::RecvNotify { deadline, .. } => *deadline,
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
            PendingOp::Accept { listener_handle, .. } => *listener_handle,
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
    Register {
        token: Token,
        op: PendingOp,
    },
    /// Deregister a socket from the poll (on close).
    Deregister {
        handle: crate::socket::SocketHandle,
        entry: Arc<crate::socket::SocketEntry>,
    },
    /// Cancel all pending operations for a process (on exit).
    CancelForPid {
        pid: ProcessId,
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
    DeregisterActive {
        handle: crate::socket::SocketHandle,
    },
    /// Re-arm edge trigger for an active-mode socket after worker finishes
    /// reading, unless an `{active, N}` count or `once` just left it passive. Sent by worker threads instead of using shared_registry
    /// to ensure reliable re-arm on the reactor's own poll.
    RearmActive {
        stream_handle: crate::socket::SocketHandle,
    },
    /// A worker-side passive receive on a counted socket ended; give the
    /// count back the read registration the receive took over.
    ResumeActive {
        handle: crate::socket::SocketHandle,
    },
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

/// Persistent active-mode registration. Kept across events — NOT removed
/// per readiness notification like `PendingOp`.
struct ActiveReg {
    controlling_pid: ProcessId,
    stream_handle: crate::socket::SocketHandle,
    /// Shared flag: reactor sets `true` before dispatch, worker clears after
    /// draining reads. Reactor skips dispatch when still `true`.
    in_flight: Arc<AtomicBool>,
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
    pub fn send_command(&self, cmd: ReactorCommand) {
        // A queued `ResumeActive` may carry a socket's only read registration;
        // the runtime must not see no I/O and stop before it is handled.
        let registration = if matches!(&cmd,
            ReactorCommand::Register { .. } | ReactorCommand::RegisterActive { .. }
                | ReactorCommand::ResumeActive { .. }) {
            self.pending_registrations.fetch_add(1, Ordering::AcqRel);
            Some(PendingRegistration(Arc::clone(&self.pending_registrations)))
        } else {
            None
        };
        if self.cmd_tx.send(QueuedCommand { command: cmd, _registration: registration }).is_err() {
            // SendError drops the envelope and releases its guard as well.
            return;
        }
        // swap(true, Release) publishes the cmd_tx.send above before any
        // concurrent drain_commands observes wake_pending=true. Only the
        // worker that flipped the flag from false to true issues the
        // actual wake syscall; the rest ride for free.
        if !self.wake_pending.swap(true, Ordering::Release) {
            let _ = self.waker.wake();
        }
    }

    /// Allocate a unique Token and register a pending I/O operation.
    pub fn register_op(&self, op: PendingOp) {
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        self.send_command(ReactorCommand::Register { token, op });
    }

    /// Cancel all pending operations for a process.
    pub fn cancel_for_pid(&self, pid: ProcessId) {
        self.send_command(ReactorCommand::CancelForPid { pid });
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

    /// Persistent active-mode registrations (NOT removed per event).
    /// Reactor dispatches readiness notifications; workers do actual reads.
    active_regs: HashMap<Token, ActiveReg>,

    /// Socket handle → Token for active registrations (lookup + dedup).
    active_handle_to_token: HashMap<crate::socket::SocketHandle, Token>,

    /// Processes this loop pass queued on the injector and has not yet woken
    /// workers for; see `flush_wakes`.
    pending_wakes: usize,

    /// The deadline of the call waiting for each socket's slot.
    turn_deadlines: TurnDeadlines,

    /// The sends parked on each descriptor, and a receive waiting beside them.
    sends: HashMap<crate::socket::SocketHandle, Sends>,

    /// Where each parked send waits, by its process, so a process that exits
    /// finds its send directly instead of scanning every parked operation: a
    /// burst of exits on one backpressured socket would otherwise cost the
    /// reactor a scan of the whole queue for each. Dropped when the send is
    /// answered or cancelled.
    send_sockets: HashMap<ProcessId, (crate::socket::SocketHandle, Token)>,
}

/// The operations waiting on a descriptor while a send is parked there. The
/// descriptor keeps one registration, the first send's, which `handle_to_token`
/// names; it listens for reads too while a receive waits beside the sends or
/// the socket's reads are armed. A write edge goes to the first send and a
/// read edge to the receive, so neither takes the other's wait. A newer send
/// waits behind the first, unregistered, and the sends still queued are
/// served in the order they parked: this orders the remainders the reactor
/// writes, not the inline write each call makes before it parks.
struct Sends {
    /// Parked sends by arrival; `order` finds one directly, so a timeout or a
    /// cancellation in a burst costs a lookup, not a scan of the queue.
    queue: BTreeMap<u64, Token>,
    order: HashMap<Token, u64>,
    next: u64,
    receive: Option<Token>,
}

impl Sends {
    fn new(first: Token, receive: Option<Token>) -> Self {
        let mut sends = Sends { queue: BTreeMap::new(), order: HashMap::new(), next: 0, receive };
        sends.push(first);
        sends
    }

    fn push(&mut self, token: Token) {
        self.queue.insert(self.next, token);
        self.order.insert(token, self.next);
        self.next += 1;
    }

    fn first(&self) -> Option<Token> {
        self.queue.values().next().copied()
    }

    fn remove(&mut self, token: Token) {
        if let Some(sequence) = self.order.remove(&token) {
            self.queue.remove(&sequence);
        }
    }
}

/// What a receive leaves when a newer operation takes its wait on the
/// descriptor. The newer operation runs, and the receive answers
/// `{error, eintr}` with its prefix back on the socket, as at its deadline.
#[derive(Default)]
struct Replaced {
    /// A readiness-only receive, out of the slot now; its worker answers.
    woken: Option<Arc<crate::process::ProcessEntry>>,
    /// A receive the reactor read itself, answered here.
    interrupted: Option<ProcessId>,
    /// That receive's prefix went back to the socket's own buffer.
    prefix_back: bool,
}

impl Replaced {
    fn by_newer(handle: crate::socket::SocketHandle, old: PendingOp) -> Self {
        match old {
            // The receive leaves the slot, unless a newer receive took it out
            // first.
            PendingOp::RecvNotify { pid, process, .. } => {
                crate::socket::passive_read::displace(handle, pid);
                Replaced { woken: Some(process), ..Replaced::default() }
            }
            PendingOp::Recv { pid, buf, .. } => {
                crate::socket::restore_recv_buffer(handle, &buf);
                Replaced { interrupted: Some(pid), prefix_back: !buf.is_empty(), ..Replaced::default() }
            }
            // Sends are never replaced: a newer one waits behind them.
            PendingOp::Send { .. } | PendingOp::Accept { .. } => Replaced::default(),
        }
    }
}

/// Whether the socket's active reads, the count's or the `once` and `true`
/// modes', must be heard on the registration a parked send holds.
fn reads_wanted(handle: crate::socket::SocketHandle) -> bool {
    crate::socket::with_entry_opts(handle, |opts| opts.active != ActiveMode::Passive).unwrap_or(false)
}

/// One timer per socket, for the call waiting for its slot, as
/// `ReactorCommand::TurnDeadline` reports it: a call that left the wait has
/// none. Kept in deadline order for the poll bound and the expiry.
#[derive(Default)]
struct TurnDeadlines {
    by_socket: HashMap<crate::socket::SocketHandle, Instant>,
    due: std::collections::BTreeMap<(Instant, crate::socket::SocketHandle), std::sync::Weak<crate::socket::SocketEntry>>,
}

impl TurnDeadlines {
    fn set(&mut self, handle: crate::socket::SocketHandle, deadline: Option<(Instant, std::sync::Weak<crate::socket::SocketEntry>)>) {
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
    fn pop_due(&mut self, now: Instant) -> Option<std::sync::Weak<crate::socket::SocketEntry>> {
        let first = self.due.first_entry().filter(|first| first.key().0 <= now)?;
        let ((_, handle), entry) = first.remove_entry();
        self.by_socket.remove(&handle);
        Some(entry)
    }
}

/// Commands handled, and processes completed, between two wake flushes inside
/// a pass. It is a flush interval, not a limit on a pass's work; the pass keeps
/// its order, so a close queued ahead of a readiness event or a deadline still
/// decides the result.
const WAKE_FLUSH_INTERVAL: usize = 256;

impl IoReactor {
    /// Finish a process's I/O. The wake for it waits for the next
    /// `flush_wakes`, which unparks at most one worker per queued process and
    /// never more than are parked. Waking inside each completion, one
    /// `dispatch_to_worker` per receive, saturated the reactor core in
    /// measurement.
    fn complete(&mut self, pid: ProcessId, result: IoResult) {
        self.send_sockets.remove(&pid);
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
    /// flush. Flushes happen before the first command of a drain and before
    /// every `WAKE_FLUSH_INTERVAL` commands after it, every
    /// `WAKE_FLUSH_INTERVAL` completions, and once at the end of each pass.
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
        self.run_with_poll(|poll, events, timeout| {
            poll.poll(events, Some(timeout))
        });
    }

    // Keep the real command loop observable without a wall-clock assertion.
    fn run_with_poll(&mut self, mut poll: impl FnMut(&mut Poll, &mut Events, Duration) -> std::io::Result<()>) {
        let mut events = Events::with_capacity(256);
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }

            // Drain queued commands and dispatch any I/O events from the
            // previous poll. Both phases may enqueue more commands as a
            // side effect (e.g. RearmActive after an active-read dispatch);
            // a second drain pass below catches those.
            self.drain_commands();
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            for event in events.iter() {
                if event.token() == WAKER_TOKEN {
                    // Already handled by drain_commands above; no-op.
                    continue;
                }
                let broken = event.is_error() || event.is_write_closed() || event.is_read_closed();
                self.handle_event_dir(event.token(), event.is_readable() || broken, event.is_writable() || broken);
            }
            // Edge-triggered readiness is consumed once: a pass that restarts
            // without polling must not handle this batch again.
            events.clear();
            self.drain_commands();
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }

            self.expire_waits(Instant::now());
            // Final flush of the pass, for what the last drain, events and
            // expiry queued; earlier flushes are listed on `flush_wakes`.
            self.flush_wakes();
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

    /// How long the poll may wait at `now`: until the first deadline.
    fn poll_timeout(&self, now: Instant) -> Duration {
        self.pending.values().filter_map(PendingOp::deadline)
            .chain(self.turn_deadlines.first())
            .map(|deadline| deadline.saturating_duration_since(now))
            .fold(Duration::from_millis(100), Duration::min)
    }

    /// Answer the waits due by `now`. A receive that expires keeps its prefix
    /// for the next read. A send that expires stops writing; the peer may
    /// already have part of it.
    fn expire_waits(&mut self, now: Instant) {
        let expired: Vec<Token> = self.pending.iter()
            .filter(|(_, op)| op.deadline().is_some_and(|deadline| deadline <= now))
            .map(|(token, _)| *token).collect();
        for token in expired {
            // An earlier expiry in this pass may have answered it with a
            // failed handoff.
            let Some(op) = self.pending.remove(&token) else { continue };
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            let pid = op.pid();
            let handle = op.socket_handle();
            let result = match op {
                PendingOp::Recv { buf, .. } => crate::socket::tcp::timed_out(handle, &buf),
                // The receive's slot decides: bytes already waiting are read
                // as data at the deadline, else the answer is the timeout. A
                // receive a newer one displaced is answered by its worker.
                PendingOp::RecvNotify { process, entry, .. } => match crate::socket::passive_read::expire(handle, &entry, pid) {
                    crate::socket::passive_read::Expiry::Ready | crate::socket::passive_read::Expiry::Gone => {
                        self.signal_parked(handle, token, process);
                        continue;
                    }
                    crate::socket::passive_read::Expiry::TimedOut => IoResult::Timeout,
                },
                PendingOp::Send { .. } => IoResult::Timeout,
                PendingOp::Accept { .. } => unreachable!("accepts have no deadline"),
            };
            self.leave(handle, token);
            self.resume_active(handle);
            self.complete(pid, result);
        }
        while let Some(entry) = self.turn_deadlines.pop_due(now) {
            let left = entry.upgrade().and_then(|entry| crate::socket::passive_read::expire_wait(&entry));
            if left.is_some_and(crate::socket::passive_read::Left::wake) {
                self.note_queued();
            }
        }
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
    /// work a drain does is not limited.
    fn drain_commands(&mut self) {
        self.drain_commands_with(|_| {});
    }

    // The observation point lets tests freeze the actual processing handoff.
    // Production supplies a zero-capture no-op observer.
    fn drain_commands_with(&mut self, mut before_handle: impl FnMut(&mut Self)) {
        let mut handled = 0usize;
        while let Ok(QueuedCommand { command: cmd, _registration }) = self.cmd_rx.try_recv() {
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
                ReactorCommand::RegisterActive { stream_handle, controlling_pid } => {
                    self.handle_register_active(stream_handle, controlling_pid);
                }
                ReactorCommand::DeregisterActive { handle } => {
                    self.handle_deregister_active(handle);
                }
                ReactorCommand::RearmActive { stream_handle } => {
                    if let Some(&token) = self.active_handle_to_token.get(&stream_handle) {
                        if self.rearm_read(stream_handle, token) && crate::socket::has_recv_buffer(stream_handle) {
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
                // answers the call waiting, and one that waits after it gets
                // the slot when the read ahead finds the close.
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
                            c.events, c.missing_token,
                            c.active_reads_done,
                            c.setopts_fastpath, c.pending,
                            self.active_regs.len(),
                        );
                    }
                    self.shutdown.store(true, Ordering::SeqCst);
                    return;
                }
            }
        }
    }

    fn register_pending(&mut self, token: Token, op: PendingOp) {
        let handle = op.socket_handle();
        if self.sends.contains_key(&handle) && !matches!(op, PendingOp::Accept { .. }) {
            self.register_beside_sends(token, op);
            return;
        }
        // A send parked on a socket whose reads are armed keeps them, the
        // count's or the `once` and `true` modes': the one registration the
        // descriptor has listens for both, and a read event is passed on to
        // the active registration.
        let counted_send = matches!(op, PendingOp::Send { .. }) && reads_wanted(handle);
        // A send that parks while a receive waits leaves the receive its wait,
        // as on OTP: the receive waits beside it, on its registration.
        let receive_beside = matches!(op, PendingOp::Send { .. })
            && self
                .handle_to_token
                .get(&handle)
                .and_then(|token| self.pending.get(token))
                .is_some_and(|op| matches!(op, PendingOp::Recv { .. } | PendingOp::RecvNotify { .. }));
        let interest = if counted_send || receive_beside { Interest::READABLE | Interest::WRITABLE } else { op.interest() };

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

        let Some(fd) = crate::socket::get_raw_fd(handle) else {
            self.answer(op, IoResult::Closed);
            return;
        };
        let was_registered = self.handle_to_token.contains_key(&handle)
            || self.active_handle_to_token.contains_key(&handle);
        let registry = self.poll.registry();
        let result = if was_registered {
            registry.reregister(&mut SourceFd(&fd), token, interest)
        } else {
            registry.register(&mut SourceFd(&fd), token, interest)
        };
        if let Err(e) = result {
            self.answer_register_error(op, e);
            return;
        }

        // Close removes the handle before the reactor deregisters the still-live descriptor.
        // If close won this race, keep the old waiter for that deregistration command.
        if was_registered && crate::socket::get_entry(handle).is_none() {
            self.answer(op, IoResult::Closed);
            return;
        }
        let mut replaced = Replaced::default();
        let mut receive = None;
        if let Some(old_token) = self.handle_to_token.insert(handle, token) {
            if receive_beside {
                receive = Some(old_token);
            } else if old_token != token {
                if let Some(old) = self.pending.remove(&old_token) {
                    PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                    self.accept_waiters.remove(handle);
                    replaced = Replaced::by_newer(handle, old);
                }
            }
        }
        if !counted_send {
            if let Some(active_token) = self.active_handle_to_token.remove(&handle) {
                if self.active_regs.remove(&active_token).is_some() {
                    PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                }
            }
        }
        let notify = matches!(op, PendingOp::RecvNotify { .. });
        if let PendingOp::Send { pid, .. } = &op {
            self.send_sockets.insert(*pid, (handle, token));
            self.sends.insert(handle, Sends::new(token, receive));
        }
        self.pending.insert(token, op);
        PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
        let prefix_back = replaced.prefix_back;
        self.finish_replacement(handle, replaced);
        self.first_look(token, notify, prefix_back);
    }

    /// Register `op` on a descriptor where a send is parked. A newer send
    /// waits behind the sends there, and the remainders still waiting are
    /// written in the order the sends parked. A receive waits beside them:
    /// the first send's registration listens for reads too, and the receive
    /// takes the place of a receive waiting there as it would without a send.
    fn register_beside_sends(&mut self, token: Token, op: PendingOp) {
        let handle = op.socket_handle();
        // A close that removed the handle answers the waits already here at
        // its deregistration.
        let Some(fd) = crate::socket::get_raw_fd(handle) else {
            self.answer(op, IoResult::Closed);
            return;
        };
        let sends = self.sends.get_mut(&handle).expect("a send parked on the descriptor");
        if let PendingOp::Send { pid, .. } = &op {
            self.send_sockets.insert(*pid, (handle, token));
            sends.push(token);
            self.pending.insert(token, op);
            PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let first = sends.first().expect("a send parked on the descriptor");
        let older = sends.receive.replace(token);
        let interest = Interest::READABLE | Interest::WRITABLE;
        if let Err(e) = self.poll.registry().reregister(&mut SourceFd(&fd), first, interest) {
            self.sends.get_mut(&handle).expect("a send parked on the descriptor").receive = older;
            self.answer_register_error(op, e);
            return;
        }
        let mut replaced = Replaced::default();
        if let Some(old) = older.and_then(|older| self.pending.remove(&older)) {
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            replaced = Replaced::by_newer(handle, old);
        }
        let notify = matches!(op, PendingOp::RecvNotify { .. });
        self.pending.insert(token, op);
        PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
        let prefix_back = replaced.prefix_back;
        self.finish_replacement(handle, replaced);
        self.first_look(token, notify, prefix_back);
    }

    fn answer_register_error(&mut self, op: PendingOp, e: io::Error) {
        let handle = op.socket_handle();
        eprintln!("reactor: poll register error for handle {}: {}", handle, e);
        let result = crate::socket::report_local_close(
            handle,
            IoResult::Err(io::Error::new(e.kind(), format!("reactor register: {}", e))),
        );
        self.answer(op, result);
    }

    /// Answer what a replaced receive left, once the newer operation is in
    /// `pending`.
    fn finish_replacement(&mut self, handle: crate::socket::SocketHandle, replaced: Replaced) {
        if let Some(process) = replaced.woken {
            // A count the displaced receive held back now waits for the newer
            // operation. It must see the operation parked, so this follows
            // the insert.
            self.resume_active(handle);
            // Its worker answers it. A newer receive took its wait on the
            // registration; a parked send never ends a receive's wait.
            self.wake_parked(process);
        }
        // The answer also drops the process's hold on the socket, which a
        // close then frees.
        if let Some(pid) = replaced.interrupted {
            self.complete(pid, IoResult::Interrupted);
        }
    }

    /// The first try of an operation just registered. A readiness-only
    /// receive skips the eager read: an epoll or kqueue add reports a socket
    /// that is already readable. A prefix put back by the receive it replaced
    /// waits in the socket's own buffer, which no add reports.
    fn first_look(&mut self, token: Token, notify: bool, prefix_back: bool) {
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

    /// `token`'s operation on `handle` left `pending`. The descriptor's
    /// registration goes with it, unless operations still wait there: then
    /// the first send left holds it, or the receive once no send is left. A
    /// send behind the first never held it. The holder is published only once
    /// its registration is in the kernel; if that fails, the waits that
    /// survive are answered with the error, as at their own registration.
    fn leave(&mut self, handle: crate::socket::SocketHandle, token: Token) {
        let Some(sends) = self.sends.get_mut(&handle) else {
            self.deregister_fd(handle);
            return;
        };
        let holder = if sends.receive == Some(token) {
            sends.receive = None;
            sends.first().expect("a send parked on the descriptor")
        } else if sends.first() == Some(token) {
            sends.remove(token);
            match sends.first() {
                Some(next) => next,
                None => {
                    let receive = sends.receive;
                    self.sends.remove(&handle);
                    let Some(receive) = receive else {
                        self.deregister_fd(handle);
                        return;
                    };
                    receive
                }
            }
        } else {
            sends.remove(token);
            return;
        };
        let Some(fd) = crate::socket::get_raw_fd(handle) else {
            self.handle_to_token.insert(handle, holder);
            return;
        };
        let interest = match self.sends.get(&handle) {
            Some(sends) if sends.receive.is_some() || reads_wanted(handle) => Interest::READABLE | Interest::WRITABLE,
            Some(_) => Interest::WRITABLE,
            None => Interest::READABLE,
        };
        // A new token, or a new interest, is a fresh add for epoll and kqueue
        // alike, so readiness that is already there is reported to the holder.
        match self.arm(fd, holder, interest) {
            Ok(()) => {
                self.handle_to_token.insert(handle, holder);
            }
            Err(e) => self.answer_surviving_waits(handle, holder, &e),
        }
    }

    /// Put the descriptor under `token` with `interest`: a reregister, or a
    /// fresh add where the descriptor is not registered. Every site that
    /// changes who listens for a descriptor goes through here and publishes
    /// the change only when it returns Ok.
    fn arm(&self, fd: std::os::unix::io::RawFd, token: Token, interest: Interest) -> io::Result<()> {
        #[cfg(test)]
        if REJECT_ARM.with(std::cell::Cell::get) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let registry = self.poll.registry();
        registry
            .reregister(&mut SourceFd(&fd), token, interest)
            .or_else(|_| registry.register(&mut SourceFd(&fd), token, interest))
    }

    /// An active reader whose read interest could not be armed is dropped
    /// from the maps, so nothing counts it as waiting for a wake that cannot
    /// come. The descriptor's holder, if any, keeps its own registration.
    fn forget_active(&mut self, handle: crate::socket::SocketHandle, token: Token, e: &io::Error) {
        eprintln!("reactor: active read arm error for handle {}: {}", handle, e);
        if self.active_regs.remove(&token).is_some() {
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
        self.active_handle_to_token.remove(&handle);
    }

    /// The descriptor could not be handed to `holder`: it and every other wait
    /// still parked on it get the registration error, so none waits for a
    /// wake that cannot come.
    fn answer_surviving_waits(&mut self, handle: crate::socket::SocketHandle, holder: Token, e: &io::Error) {
        let mut tokens = vec![holder];
        if let Some(sends) = self.sends.remove(&handle) {
            tokens.extend(sends.queue.into_values());
            tokens.extend(sends.receive);
        }
        self.deregister_fd(handle);
        for token in tokens {
            if let Some(op) = self.pending.remove(&token) {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                self.answer_register_error(op, io::Error::new(e.kind(), e.to_string()));
            }
        }
    }

    /// Try to complete a pending operation immediately (non-blocking).
    /// If successful, removes the pending op and wakes the process.
    fn try_eager_dispatch(&mut self, token: Token) {
        self.dispatch_pending(token);
    }

    fn dispatch_pending(&mut self, token: Token) -> bool {
        match self.pending.get(&token) {
            Some(PendingOp::Accept { .. }) => self.handle_accept(token),
            Some(PendingOp::Recv { .. }) => self.handle_recv(token),
            Some(PendingOp::RecvNotify { .. }) => self.handle_recv_notify(token),
            Some(PendingOp::Send { .. }) => self.handle_send(token),
            None => return false,
        }
        true
    }

    fn deregister_handle(&mut self, handle: crate::socket::SocketHandle, entry: Arc<crate::socket::SocketEntry>) {
        let _ = self.poll.registry().deregister(&mut SourceFd(&entry.socket.raw_fd()));
        // Remove any pending ops for this handle.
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
                let op = self.pending.remove(&token).expect("pending socket operation");
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                let answered = match &op {
                    PendingOp::RecvNotify { pid, entry, .. } => crate::socket::passive_read::settle(handle, entry, *pid),
                    _ => true,
                };
                (op, answered)
            })
            .collect();
        // Reading the pending error clears it. Only a receive answered here
        // reports it; a receive already signalled or displaced reads it on its
        // worker.
        let receive_answered = ops.iter().any(|(op, answered)| {
            *answered && matches!(op, PendingOp::Recv { .. } | PendingOp::RecvNotify { .. })
        });
        let peer_reset = if receive_answered {
            crate::socket::pending_peer_reset(&entry).map(|error| error.kind())
        } else {
            None
        };
        // A call waiting for the slot behind a read has no registration here.
        let left = crate::socket::passive_read::close_wait(&entry);
        self.turn_deadlines.set(handle, None);
        // Release the listener before waking any process that might rebind it.
        drop(entry);

        self.handle_to_token.remove(&handle);
        self.sends.remove(&handle);
        if left.is_some_and(crate::socket::passive_read::Left::wake) {
            self.note_queued();
        }

        for (op, answered) in ops {
            match op {
                PendingOp::RecvNotify { process, .. } if !answered => self.wake_parked(process),
                op => self.complete(op.pid(), Self::close_result(&op, peer_reset)),
            }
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
            (PendingOp::Recv { .. } | PendingOp::RecvNotify { .. }, Some(kind)) => IoResult::Err(io::Error::from(kind)),
            _ => IoResult::Closed,
        }
    }

    /// Lightweight deregister: remove from kqueue/epoll + clear handle_to_token.
    /// Does NOT scan pending ops.  Use after an op has already been removed
    /// from `self.pending` — this just stops spurious kqueue wakeups.
    fn deregister_fd(&mut self, handle: crate::socket::SocketHandle) {
        if let Some(fd) = crate::socket::get_raw_fd(handle) {
            let _ = self.poll.registry().deregister(&mut SourceFd(&fd));
        }
        self.handle_to_token.remove(&handle);
    }

    /// Parking an operation replaced the socket's read registration. When the
    /// operation completes, times out or is cancelled, a counting socket gets it
    /// back, or it would never be read again. The `once` and `true` modes get
    /// theirs back only where nothing else holds the descriptor.
    fn resume_active(&mut self, handle: crate::socket::SocketHandle) {
        let owner = crate::socket::with_entry_opts(handle, |opts| {
            (opts.active == ActiveMode::Counted).then_some(opts.controlling_pid)
        })
        .flatten();
        match owner {
            Some(owner) => self.handle_register_active(handle, owner),
            // The count ended while the operation was parked: its preserved
            // token would make the next parked operation reregister a
            // descriptor that is no longer registered.
            None => {
                // The `once` and `true` reads that listened beside a parked
                // send get their own registration back when nothing else
                // holds the descriptor.
                if reads_wanted(handle) && !self.handle_to_token.contains_key(&handle) {
                    if let Some(token) = self.active_handle_to_token.get(&handle).copied() {
                        let _ = self.rearm_read(handle, token);
                    }
                }
                let passive = crate::socket::with_entry_opts(handle, |opts| opts.active == ActiveMode::Passive).unwrap_or(false);
                let token = if passive { self.active_handle_to_token.remove(&handle) } else { None };
                if let Some(token) = token {
                    if self.active_regs.remove(&token).is_some() {
                        PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// The descriptor's holder: the token of the operation parked on it, if
    /// one is, with the interest it needs. A send also listens for writes.
    fn holder(&self, handle: crate::socket::SocketHandle) -> Option<(Token, Interest)> {
        let token = self.handle_to_token.get(&handle).copied()?;
        match self.pending.get(&token)? {
            PendingOp::Send { .. } => Some((token, Interest::READABLE | Interest::WRITABLE)),
            PendingOp::Recv { .. } | PendingOp::RecvNotify { .. } => Some((token, Interest::READABLE)),
            PendingOp::Accept { .. } => None,
        }
    }

    /// Re-arm an active read edge. While an operation is parked the descriptor
    /// has one registration, that operation's, so the edge is re-armed there
    /// with the interest the operation needs, and its token stays the holder;
    /// otherwise under the active registration's own token. A reader that
    /// cannot be armed is dropped, and the answer says whether it was.
    fn rearm_read(&mut self, handle: crate::socket::SocketHandle, active_token: Token) -> bool {
        let Some(fd) = crate::socket::get_raw_fd(handle) else { return false };
        let (token, interest) = self.holder(handle).unwrap_or((active_token, Interest::READABLE));
        match self.arm(fd, token, interest) {
            Ok(()) => true,
            Err(e) => {
                self.forget_active(handle, active_token, &e);
                false
            }
        }
    }

    fn cancel_for_pid(&mut self, pid: ProcessId) {
        // A dead acceptor may be queued rather than the registered head.
        self.accept_waiters.cancel(pid);
        // A process waits on one operation at a time, so a parked send found
        // by its index is all there is to cancel.
        let parked_send = self.send_sockets.remove(&pid).map(|(_, token)| token).filter(|token| {
            matches!(self.pending.get(token), Some(PendingOp::Send { pid: sender, .. }) if *sender == pid)
        });
        let to_remove: Vec<Token> = match parked_send {
            Some(token) => vec![token],
            None => self
                .pending
                .iter()
                .filter(|(_, op)| op.pid() == pid)
                .map(|(tok, _)| *tok)
                .collect(),
        };
        for tok in to_remove {
            if let Some(op) = self.pending.remove(&tok) {
                PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
                if let PendingOp::Accept { listener_handle, .. } = op {
                    if self.advance_accept(tok, listener_handle) {
                        // The fd might already be readable. Do not depend on
                        // another readiness edge to serve the surviving head.
                        self.handle_accept(tok);
                    }
                } else {
                    let handle = op.socket_handle();
                    if let PendingOp::Recv { kind: ReceiveKind::Line, buf, .. } = op {
                        crate::socket::restore_recv_buffer(handle, &buf);
                    }
                    self.leave(handle, tok);
                    self.resume_active(handle);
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
                let counted = crate::socket::with_entry_opts(reg.stream_handle, |opts| opts.active == ActiveMode::Counted).unwrap_or(false);
                let owner = if counted { crate::socket::live_owner(reg.stream_handle) } else { None };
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

    /// Dispatch one readiness event. On a parked send's shared registration the
    /// direction decides the work: a writable edge retries the send, a readable
    /// edge goes to the receive waiting beside it and to the active reads, and
    /// neither does the other's work.
    fn handle_event_dir(&mut self, token: Token, readable: bool, writable: bool) {
        COUNTER_EVENTS.fetch_add(1, Ordering::Relaxed);

        // 1. Check persistent active registrations first.
        if let Some(reg) = self.active_regs.get(&token) {
            // Only the mode matters here; a full options copy would clone a
            // retained partial line on every edge.
            let mode = crate::socket::with_entry_opts(reg.stream_handle, |opts| opts.active);

            // Socket removed — clean up the stale registration.
            if mode.is_none() {
                let handle = reg.stream_handle;
                self.deregister_active_by_token(token, handle);
                return;
            }

            let active_mode = mode.unwrap_or(ActiveMode::Passive);

            if active_mode == ActiveMode::Passive {
                // Socket went passive — lazy deregister.  The registration
                // stays in active_regs but won't fire again until re-armed
                // (EV_CLEAR consumed the edge).  When the process calls
                // setopts, either the fastpath reads data directly or
                // RegisterActive re-registers the fd (EV_ADD re-checks
                // the buffer).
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
                let _ = self.rearm_read(handle, token);
                return;
            }
            reg.in_flight.store(true, Ordering::Release);
            let fragment = crate::message::MessageFragment::ActiveReadReady {
                stream_handle: reg.stream_handle,
                in_flight: Arc::clone(&reg.in_flight),
            };
            // A count follows the live owner across controlling_process/2; the
            // legacy modes keep the process that registered the socket.
            let target = match (active_mode, crate::socket::live_owner(reg.stream_handle)) {
                (ActiveMode::Counted, Some(owner)) if owner.get() != 0 => owner,
                _ => reg.controlling_pid,
            };
            self.deliver_fragment(target, fragment);
            COUNTER_ACTIVE_READS_DONE.fetch_add(1, Ordering::Relaxed);
            return;
        }

        // The operation parked on this registration, and the socket it waits on.
        let (parked_send, held) = match self.pending.get(&token) {
            Some(PendingOp::Send { stream_handle, .. }) => (Some(*stream_handle), Some(*stream_handle)),
            Some(PendingOp::Recv { stream_handle, .. } | PendingOp::RecvNotify { stream_handle, .. }) => {
                (None, Some(*stream_handle))
            }
            _ => (None, None),
        };
        // Taken before the send runs: a send that finishes passes the
        // registration on, and the edge is still the receive's.
        let receive = parked_send.and_then(|handle| self.sends.get(&handle)).and_then(|sends| sends.receive);
        if (parked_send.is_none() || writable) && !self.dispatch_pending(token) {
            COUNTER_MISSING_TOKEN.fetch_add(1, Ordering::Relaxed);
        }
        // A readable edge on the registration of a parked operation belongs
        // to the receive waiting beside a send, and to the active reads
        // attached to the descriptor, whichever operation holds it.
        if readable {
            if let Some(receive) = receive {
                self.dispatch_pending(receive);
            }
            if let Some(active_token) = held.and_then(|handle| self.active_handle_to_token.get(&handle).copied()) {
                self.handle_event(active_token);
            }
        }
    }

    // -- Event handlers ---------------------------------------------------

    /// Promote the next acceptor without changing the listener's poll token.
    /// Returns false only when no waiter remains and the fd is deregistered.
    fn advance_accept(&mut self, token: Token, listener_handle: crate::socket::SocketHandle) -> bool {
        let next = self.accept_waiters.pop(listener_handle);
        if let Some(pid) = next {
            self.pending.insert(token, PendingOp::Accept { pid, listener_handle });
            PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            self.deregister_fd(listener_handle);
            false
        }
    }

    fn handle_accept(&mut self, token: Token) {
        // Drain ready connections for queued acceptors. On WouldBlock, leave
        // the head and its registration intact for the next readiness event.
        loop {
            let Some(PendingOp::Accept { pid, listener_handle }) = self.pending.remove(&token) else {
                return;
            };
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
            let result = crate::socket::accept(listener_handle);
            match result {
                Ok(stream_handle) => {
                    let result = crate::socket::accepted_outcome(Ok(Some(stream_handle)), pid);
                    self.complete(pid, result);
                }
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                    self.pending.insert(token, PendingOp::Accept { pid, listener_handle });
                    PENDING_COUNT.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                Err(e) => self.complete(pid, crate::socket::accept_error(e)),
            }
            if !self.advance_accept(token, listener_handle) {
                return;
            }
        }
    }

    fn handle_recv(&mut self, token: Token) {
        let Some(PendingOp::Recv { pid, stream_handle, kind, mut buf, deadline }) = self.pending.remove(&token) else { return };
        if let Some(mut result) = crate::socket::try_receive(stream_handle, kind, &mut buf, deadline, false, ReadPath::Resumed) {
            if let Some(entry) = crate::socket::get_entry(stream_handle) {
                if crate::socket::consumed_reset(&entry, &result) {
                    result = IoResult::Err(io::ErrorKind::ConnectionReset.into());
                }
            }
            self.finish_stream_op(pid, stream_handle, token, result);
        } else {
            self.pending.insert(token, PendingOp::Recv { pid, stream_handle, kind, buf, deadline });
        }
    }

    /// End the readiness wait of `pid`'s receive, which a newer receive
    /// displaced from the socket's slot, and wake it to answer.
    fn interrupt(&mut self, handle: crate::socket::SocketHandle, pid: ProcessId) {
        // Not waiting here: it was signalled already, or a close or a newer
        // operation ended its wait first.
        let waiting = match self.sends.get(&handle) {
            Some(sends) => sends.receive,
            None => self.handle_to_token.get(&handle).copied(),
        };
        let token = waiting.filter(|token| {
            matches!(self.pending.get(token), Some(PendingOp::RecvNotify { pid: waiting, .. }) if *waiting == pid)
        });
        if let Some(token) = token {
            self.handle_recv_notify(token);
        }
    }

    /// Readable or broken. Leave the wait, handing the registration to a send
    /// still parked on the descriptor, or releasing it, then signal; the worker
    /// reads. No process lock, no read, no heap write here.
    fn handle_recv_notify(&mut self, token: Token) {
        let Some(PendingOp::RecvNotify { stream_handle, process, .. }) = self.pending.remove(&token) else { return };
        PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
        self.signal_parked(stream_handle, token, process);
    }

    /// The op is already out of `pending` and PENDING_COUNT. The receive still
    /// holds the socket's slot, so `resume_active` does only the passive
    /// cleanup here and a count waits until the receive ends.
    ///
    /// A signalled process counts as a finished receive for `note_queued`, so
    /// the in-pass wake flushes cover it as they cover a reactor read.
    fn signal_parked(&mut self, handle: crate::socket::SocketHandle, token: Token, process: Arc<crate::process::ProcessEntry>) {
        self.leave(handle, token);
        self.resume_active(handle);
        self.wake_parked(process);
    }

    /// Wake a process whose receive waits in a socket's slot, or waited
    /// there: its worker reads, or answers a displaced receive.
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
            PendingOp::RecvNotify { pid, stream_handle, entry, process, .. } => {
                if crate::socket::passive_read::settle(stream_handle, &entry, pid) {
                    self.complete(pid, crate::socket::passive_read::closed_or_reset(stream_handle, &entry, result));
                } else {
                    self.wake_parked(process);
                }
            }
            op => self.complete(op.pid(), result),
        }
    }

    fn handle_send(&mut self, token: Token) {
        let Some(PendingOp::Send { pid, stream_handle, buf, mut offset, deadline }) = self.pending.remove(&token) else { return };
        if let Some(result) = crate::socket::drive_send(stream_handle, &buf, &mut offset, crate::socket::tcp::WritePath::Reactor) {
            // The write cleared the kernel's pending reset, which a receive
            // holding the socket's slot would have read, whether it waits
            // here or was signalled already; it answers the reset once its
            // queued bytes are read. A readiness event and the eager retry of
            // a newly parked send both run here.
            if matches!(&result, IoResult::Err(e) if e.kind() == io::ErrorKind::ConnectionReset) {
                if let Some(entry) = crate::socket::get_entry(stream_handle) {
                    if entry.opts.lock().receive.is_some() {
                        entry.reset_taken.store(true, Ordering::Release);
                    }
                }
            }
            self.finish_stream_op(pid, stream_handle, token, result);
        } else {
            self.pending.insert(token, PendingOp::Send { pid, stream_handle, buf, offset, deadline });
        }
    }

    fn finish_stream_op(
        &mut self,
        pid: ProcessId,
        handle: crate::socket::SocketHandle,
        token: Token,
        result: IoResult,
    ) {
        PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
        self.leave(handle, token);
        self.resume_active(handle);
        self.complete(pid, crate::socket::report_local_close(handle, result));
    }

    // -- Persistent active-mode registration/deregistration -----------------

    fn handle_register_active(&mut self, stream_handle: crate::socket::SocketHandle, controlling_pid: ProcessId) {
        // A parked operation owns the descriptor's registration, and arming a
        // count must not replace its token. A parked send is the exception: it
        // listens for reads too, so the count is attached beside it and its read
        // edges are handed to the count. Any other parked operation makes the
        // count wait; `resume_active` arms it when the operation leaves. The
        // mode is read now, not when the command was queued: a demotion that
        // landed since makes the command obsolete and it is dropped.
        let (mode, receive) = crate::socket::with_entry_opts(stream_handle, |opts| (opts.active, opts.receive.is_some()))
            .unwrap_or((ActiveMode::Passive, false));
        let legacy = matches!(mode, ActiveMode::Once | ActiveMode::Active);
        // A worker-side passive receive holds the socket's slot from its
        // park until it ends, also while no operation is parked here. The
        // `once` and `true` reads are not deferred.
        if !legacy && receive {
            return;
        }
        if let Some((parked, _)) = self.holder(stream_handle) {
            // A parked send listens for reads too, so any active mode is
            // attached beside it. A `once` or `true` read is attached beside
            // a waiting receive as well, which gives it the same edges. A
            // count waits for any other operation.
            let is_send = matches!(self.pending.get(&parked), Some(PendingOp::Send { .. }));
            if mode != ActiveMode::Passive && (is_send || legacy) {
                self.attach_read_to_holder(stream_handle, controlling_pid, parked);
                return;
            }
            if !legacy {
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
            if let Some(fd) = crate::socket::get_raw_fd(stream_handle) {
                // A parked send's completion deregistered the descriptor, so
                // epoll needs a fresh add where kqueue accepts a reregister.
                let registry = self.poll.registry();
                if registry.reregister(&mut SourceFd(&fd), existing_token, Interest::READABLE).is_err() {
                    let _ = registry.register(&mut SourceFd(&fd), existing_token, Interest::READABLE);
                }
            }
        } else {
            // New registration — allocate a unique token.
            let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
            let in_flight = Arc::new(AtomicBool::new(false));

            if let Some(fd) = crate::socket::get_raw_fd(stream_handle) {
                // Check if this handle already has a pending-op registration.
                let was_registered = self.handle_to_token.contains_key(&stream_handle);
                let result = if was_registered {
                    self.poll.registry().reregister(
                        &mut SourceFd(&fd), token, Interest::READABLE,
                    )
                } else {
                    self.poll.registry().register(
                        &mut SourceFd(&fd), token, Interest::READABLE,
                    )
                };
                if let Err(e) = result {
                    eprintln!("reactor: active register error for handle {}: {}", stream_handle, e);
                    return;
                }
            } else {
                return; // socket gone
            }

            self.active_regs.insert(token, ActiveReg {
                controlling_pid,
                stream_handle,
                in_flight,
            });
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

    /// Keep an active read registration beside the operation parked on the
    /// descriptor: the maps get its token, the descriptor stays under the
    /// holder's token with the interest the holder needs, and bytes already
    /// waiting are read now. A registration the poller refuses is not kept.
    fn attach_read_to_holder(&mut self, handle: crate::socket::SocketHandle, controlling_pid: ProcessId, parked: Token) {
        let Some((_, interest)) = self.holder(handle).filter(|(token, _)| *token == parked) else { return };
        let Some(fd) = crate::socket::get_raw_fd(handle) else { return };
        if let Err(e) = self.arm(fd, parked, interest) {
            eprintln!("reactor: active read arm error for handle {}: {}", handle, e);
            return;
        }
        let token = match self.active_handle_to_token.get(&handle).copied() {
            Some(token) => {
                if let Some(reg) = self.active_regs.get_mut(&token) {
                    reg.controlling_pid = controlling_pid;
                }
                token
            }
            None => {
                let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
                self.active_regs.insert(token, ActiveReg {
                    controlling_pid,
                    stream_handle: handle,
                    in_flight: Arc::new(AtomicBool::new(false)),
                });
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
            // A parked operation's writable registration is the descriptor's
            // only one; removing it would strand the operation.
            if !self.handle_to_token.contains_key(&handle) {
                if let Some(fd) = crate::socket::get_raw_fd(handle) {
                    let _ = self.poll.registry().deregister(&mut SourceFd(&fd));
                }
            }
        }
    }

    fn deregister_active_by_token(&mut self, token: Token, handle: crate::socket::SocketHandle) {
        if self.active_regs.remove(&token).is_some() {
            PENDING_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
        self.active_handle_to_token.remove(&handle);
        if let Some(fd) = crate::socket::get_raw_fd(handle) {
            let _ = self.poll.registry().deregister(&mut SourceFd(&fd));
        }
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
                    entry.abandon_queued_reads();
                    return;
                }
                if entry.try_wake() {
                    sched.runnable_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
                .and_then(|sched| sched.process_table.get(&pid).map(|entry| entry.published_status() != ASTATUS_EXITED))
                .unwrap_or(false)
        },
        |handle| {
            if let Some(reactor) = global_reactor() {
                reactor.send_command(ReactorCommand::RearmActive { stream_handle: handle });
            }
        },
    );
}

fn abandon_read_with(
    fragment: &crate::message::MessageFragment,
    alive: impl Fn(ProcessId) -> bool,
    rearm: impl FnOnce(crate::socket::SocketHandle),
) {
    let crate::message::MessageFragment::ActiveReadReady { stream_handle, in_flight } = fragment else { return };
    in_flight.store(false, Ordering::Release);
    let owner = crate::socket::with_entry_opts(*stream_handle, |opts| {
        (opts.active == ActiveMode::Counted).then_some(opts.controlling_pid)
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
                active_regs: HashMap::new(),
                active_handle_to_token: HashMap::new(),
                pending_wakes: 0,
                turn_deadlines: TurnDeadlines::default(),
                sends: HashMap::new(),
            send_sockets: HashMap::new(),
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
#[cfg(test)]
struct LoopbackReceive {
    reactor: IoReactor,
    commands: Sender<QueuedCommand>,
    listener: crate::socket::SocketHandle,
    stream: crate::socket::SocketHandle,
    client: std::net::TcpStream,
}

#[cfg(test)]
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
            active_regs: HashMap::new(),
            active_handle_to_token: HashMap::new(),
            pending_wakes: 0,
            turn_deadlines: TurnDeadlines::default(),
            sends: HashMap::new(),
            send_sockets: HashMap::new(),
        };
        let listener = crate::socket::listen(std::net::Ipv4Addr::LOCALHOST, 0, crate::socket::DEFAULT_LISTEN_BACKLOG).unwrap();
        let port = crate::socket::local_port(listener).unwrap();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let give_up = Instant::now() + Duration::from_secs(3);
        let stream = loop {
            match crate::socket::accept(listener) {
                Ok(stream) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < give_up => thread::yield_now(),
                Err(e) => panic!("accept: {e}"),
            }
        };
        LoopbackReceive { reactor, commands, listener, stream, client }
    }

    fn receive(&self, pid: ProcessId) -> PendingOp {
        PendingOp::Recv {
            pid, stream_handle: self.stream, kind: crate::socket::tcp::ReceiveKind::Available,
            buf: Vec::new(), deadline: None,
        }
    }

    fn finish(self) {
        crate::socket::remove(self.stream);
        crate::socket::remove(self.listener);
    }
}

/// Test support for the scheduler's wake tests: one real reactor pass in which
/// a parked receive on a loopback socket finishes, then the pass's flush.
#[cfg(test)]
pub(crate) fn run_pass_finishing_receive(pid: ProcessId) {
    use std::io::Write;
    let mut fixture = LoopbackReceive::new();
    let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    let op = fixture.receive(pid);
    fixture.reactor.register_pending(token, op);
    assert!(fixture.reactor.pending.contains_key(&token), "the receive must park first");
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
            assert!(events.is_empty(), "the handled readiness batch must not stay for the next pass");
            stop.store(true, Ordering::SeqCst);
            Ok(())
        }
    });
    assert!(!fixture.reactor.pending.contains_key(&token), "the pass must finish the receive");
    fixture.finish();
}

/// Test support for the scheduler's wake tests: a receive that finishes as the
/// first of a command backlog. `observe` runs before the command after the
/// first flush boundary, with the number of commands still queued.
#[cfg(test)]
pub(crate) fn drain_backlog_finishing_receive(pid: ProcessId, observe: impl FnOnce(usize)) {
    use std::io::Write;
    let mut fixture = LoopbackReceive::new();
    // Registering a receive finishes it at once only when its bytes have
    // arrived, so wait for them with a poll of the test's own.
    fixture.client.write_all(b"ping").unwrap();
    {
        let mut ready = Poll::new().unwrap();
        let fd = crate::socket::get_raw_fd(fixture.stream).expect("accepted socket");
        ready.registry().register(&mut SourceFd(&fd), Token(0), Interest::READABLE).unwrap();
        let mut events = Events::with_capacity(4);
        ready.poll(&mut events, Some(Duration::from_secs(3))).unwrap();
        assert!(!events.is_empty(), "the loopback bytes never arrived");
        ready.registry().deregister(&mut SourceFd(&fd)).unwrap();
    }
    let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    let send = |command| fixture.commands.send(QueuedCommand { command, _registration: None }).unwrap();
    send(ReactorCommand::Register { token, op: fixture.receive(pid) });
    for n in 0..WAKE_FLUSH_INTERVAL + 40 {
        send(ReactorCommand::CancelForPid { pid: ProcessId::new(0x7000 + n as u64) });
    }
    let (mut handled, mut observe) = (0usize, Some(observe));
    fixture.reactor.drain_commands_with(|r| {
        handled += 1;
        if handled == WAKE_FLUSH_INTERVAL + 1 {
            observe.take().expect("observed once")(r.cmd_rx.len());
        }
    });
    assert!(!fixture.reactor.pending.contains_key(&token), "the backlog must finish the receive");
    fixture.finish();
}

/// Park `process` as a passive receive on a fresh loopback socket and register
/// it for readiness only, as `gen_tcp:recv` does when its first read finds
/// nothing.
#[cfg(test)]
fn park_signalled_receive(fixture: &mut LoopbackReceive, pid: ProcessId, process: &Arc<crate::process::ProcessEntry>) -> Token {
    crate::socket::passive_read::hold(&mut process.lock_for_runtime().otp, fixture.stream, crate::socket::passive_read::Receive::new(
        pid, ReceiveKind::Available, Vec::new(), None,
    ));
    let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    fixture.reactor.register_pending(token, PendingOp::RecvNotify {
        pid, stream_handle: fixture.stream, deadline: None, process: Arc::clone(process),
        entry: crate::socket::get_entry(fixture.stream).expect("accepted socket"),
    });
    assert!(fixture.reactor.pending.contains_key(&token), "the receive must wait for readiness first");
    token
}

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
    assert!(!fixture.reactor.pending.contains_key(&token), "the pass must signal the receive");
    ran();
    fixture.finish();
}

/// Test support for the scheduler's wake tests: one real reactor pass in which
/// a due passive receive with nothing waiting expires. The receive holds an
/// exact read's prefix, `ab`. `ran` waits for the woken worker to run the
/// process; the prefix is then back on the socket.
#[cfg(test)]
pub(crate) fn run_pass_expiring_receive(pid: ProcessId, process: &Arc<crate::process::ProcessEntry>, ran: impl FnOnce()) {
    let mut fixture = LoopbackReceive::new();
    let deadline = Some(Instant::now());
    crate::socket::passive_read::hold(&mut process.lock_for_runtime().otp, fixture.stream, crate::socket::passive_read::Receive::new(
        pid, ReceiveKind::Exact(4), b"ab".to_vec(), deadline,
    ));
    let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    fixture.reactor.register_pending(token, PendingOp::RecvNotify {
        pid, stream_handle: fixture.stream, deadline, process: Arc::clone(process),
        entry: crate::socket::get_entry(fixture.stream).expect("accepted socket"),
    });
    // The pass expires the receive and flushes its wake before its first poll.
    let stop = Arc::clone(&fixture.reactor.shutdown);
    fixture.reactor.run_with_poll(|_, _, _| {
        stop.store(true, Ordering::SeqCst);
        Ok(())
    });
    assert!(!fixture.reactor.pending.contains_key(&token), "the pass must expire the receive");
    assert_eq!(PENDING_COUNT.load(Ordering::SeqCst), 0);
    assert_eq!(process.io_ready.load(Ordering::SeqCst), 0, "the timeout is the answer, not a signal");
    ran();
    assert!(crate::socket::with_entry_opts(fixture.stream, |opts| opts.receive.is_none()).unwrap(), "the expiry ended the receive");
    let mut buf = Vec::new();
    assert!(matches!(crate::socket::try_receive(fixture.stream, ReceiveKind::Available, &mut buf, None, true, ReadPath::Inline),
        Some(IoResult::OkBytes(b)) if b == b"ab"), "the prefix is back on the socket");
    fixture.finish();
}

/// Test support for the scheduler's wake tests: a signal counts as a finished
/// receive toward the in-pass wake flush. Needs a global scheduler.
#[cfg(test)]
pub(crate) fn signal_counts_toward_the_wake_flush(pid: ProcessId, process: &Arc<crate::process::ProcessEntry>) {
    use std::io::Write;
    let mut fixture = LoopbackReceive::new();
    let signal_one = |fixture: &mut LoopbackReceive, queued: usize| {
        process.lock_for_runtime().transition(crate::process::ProcessState::Waiting(crate::process::WaitReason::IoWait));
        let token = park_signalled_receive(fixture, pid, process);
        fixture.client.write_all(b"x").unwrap();
        fixture.reactor.pending_wakes = queued;
        let mut events = Events::with_capacity(16);
        let give_up = Instant::now() + Duration::from_secs(3);
        while fixture.reactor.pending.contains_key(&token) {
            assert!(Instant::now() < give_up, "the readiness event never came");
            fixture.reactor.poll.poll(&mut events, Some(Duration::from_millis(100))).unwrap();
            for event in events.iter() {
                fixture.reactor.handle_event_dir(event.token(), event.is_readable(), event.is_writable());
            }
        }
        assert_eq!(process.published_status(), crate::process::ASTATUS_READY, "the signal must queue the process");
        let after = fixture.reactor.pending_wakes;
        // Consume the byte and the flag before the next park.
        process.io_ready.store(0, Ordering::SeqCst);
        let result = crate::socket::passive_read::resume(process, &mut process.lock_for_runtime().otp, pid);
        assert!(matches!(result, Some(IoResult::OkBytes(_))));
        after
    };
    assert_eq!(signal_one(&mut fixture, 0), 1, "a signal is a queued process the next flush wakes for");
    assert_eq!(signal_one(&mut fixture, WAKE_FLUSH_INTERVAL - 1), 0, "the interval's last signal flushes");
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
            .env(CHILD, name).output().unwrap();
        assert!(output.status.success(), "{}\n{}",
            String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        true
    }

    fn active_registration_fixture() -> (ReactorHandle, IoReactor) {
        let poll = Poll::new().unwrap();
        let waker = Arc::new(Waker::new(poll.registry(), WAKER_TOKEN).unwrap());
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let wake_pending = Arc::new(AtomicBool::new(false));
        let handle = ReactorHandle {
            cmd_tx, waker, wake_pending: Arc::clone(&wake_pending),
            pending_registrations: Arc::new(AtomicUsize::new(0)),
        };
        let reactor = IoReactor {
            poll, cmd_rx, shutdown: Arc::new(AtomicBool::new(false)), wake_pending,
            pending: HashMap::new(), handle_to_token: HashMap::new(),
            accept_waiters: AcceptWaiters::default(), active_regs: HashMap::new(),
            active_handle_to_token: HashMap::new(),
            pending_wakes: 0,
            turn_deadlines: TurnDeadlines::default(),
            sends: HashMap::new(),
            send_sockets: HashMap::new(),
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
            handle.send_command(ReactorCommand::CancelForPid { pid: ProcessId::new(n as u64 + 1) });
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
        for _ in 0..WAKE_FLUSH_INTERVAL - 1 { reactor.note_queued(); }
        assert_eq!(reactor.pending_wakes, WAKE_FLUSH_INTERVAL - 1);
        reactor.note_queued();
        assert_eq!(reactor.pending_wakes, 0, "the interval's last completion flushes");
    }

    #[test]
    fn competing_closes_keep_one_live_descriptor_until_deregistered() {
        if isolate_active_registration("competing_closes_keep_one_live_descriptor_until_deregistered") {
            return;
        }
        let (handle, mut reactor) = active_registration_fixture();
        let listener = crate::socket::listen(std::net::Ipv4Addr::LOCALHOST, 0, crate::socket::DEFAULT_LISTEN_BACKLOG).unwrap();
        let address = crate::socket::listener_local_addr(listener).unwrap();
        let in_flight = crate::socket::get_entry(listener).unwrap();

        // The canary closes from both its server and its worker's cleanup.
        let start = std::sync::Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                start.wait();
                crate::socket::remove_mio(listener, Some(&handle))
            });
            start.wait();
            let second = crate::socket::remove_mio(listener, Some(&handle));
            (first.join().unwrap(), second)
        });
        assert_ne!(first, second);
        assert_eq!(reactor.cmd_rx.len(), 1);
        drop(in_flight);
        assert_eq!(std::net::TcpListener::bind(address).unwrap_err().kind(), io::ErrorKind::AddrInUse);
        reactor.drain_commands();
        assert!(std::net::TcpListener::bind(address).is_ok());
    }

    // NERA-695: seeds 36, 773 and 1852 of the lifecycle fuzz stop the service right after a
    // client reset; the reset sits in the kernel when the close reaches the reactor.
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
        assert!(matches!(IoReactor::close_result(&receive, None), IoResult::Closed));

        let linger = libc::linger { l_onoff: 1, l_linger: 0 };
        let set = unsafe {
            use std::os::unix::io::AsRawFd;
            libc::setsockopt(
                peer.as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER,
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
        assert!(crate::socket::remove_mio(socket, Some(&handle)));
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

    fn notify_pair(name: &str) -> Option<(IoReactor, crate::socket::SocketHandle, std::net::TcpStream, Arc<crate::process::ProcessEntry>)> {
        if crate::socket::isolate_socket_test(&format!("reactor::tests::{name}")) {
            return None;
        }
        let (_handle, reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let process = Arc::new(crate::process::ProcessEntry::new(crate::process::Process::new(ProcessId::new(9))));
        process.lock_for_runtime().transition(crate::process::ProcessState::Waiting(crate::process::WaitReason::IoWait));
        Some((reactor, socket, peer, process))
    }

    /// Park pid 9's receive in the socket's slot and register it for
    /// readiness only, as `gen_tcp:recv` does.
    fn park_receive(reactor: &mut IoReactor, socket: crate::socket::SocketHandle, process: &Arc<crate::process::ProcessEntry>,
        kind: ReceiveKind, prefix: &[u8], deadline: Option<Instant>) -> Token {
        crate::socket::passive_read::hold(&mut process.lock_for_runtime().otp, socket, crate::socket::passive_read::Receive::new(
            ProcessId::new(9), kind, prefix.to_vec(), deadline,
        ));
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(token, PendingOp::RecvNotify {
            pid: ProcessId::new(9), stream_handle: socket, deadline, process: Arc::clone(process),
            entry: crate::socket::get_entry(socket).unwrap(),
        });
        token
    }

    fn park_notify(reactor: &mut IoReactor, socket: crate::socket::SocketHandle, process: &Arc<crate::process::ProcessEntry>, deadline: Option<Instant>) -> Token {
        park_receive(reactor, socket, process, ReceiveKind::Available, b"", deadline)
    }

    /// The signalled worker's pickup of pid 9's receive.
    fn resume_receive(process: &Arc<crate::process::ProcessEntry>) -> Option<IoResult> {
        crate::socket::passive_read::resume(process, &mut process.lock_for_runtime().otp, ProcessId::new(9))
    }

    fn slot_held(socket: crate::socket::SocketHandle) -> bool {
        crate::socket::with_entry_opts(socket, |opts| opts.receive.is_some()).unwrap()
    }

    /// One poll and dispatch, as one pass of the loop does.
    fn one_pass(reactor: &mut IoReactor) -> usize {
        let mut events = Events::with_capacity(16);
        reactor.poll.poll(&mut events, Some(Duration::from_millis(200))).unwrap();
        let mut seen = 0;
        for event in events.iter() {
            if event.token() != WAKER_TOKEN {
                seen += 1;
                reactor.handle_event_dir(event.token(), event.is_readable(), event.is_writable());
            }
        }
        seen
    }

    #[test]
    fn notify_signals_data_that_arrives_after_the_park() {
        let Some((mut reactor, socket, mut peer, process)) = notify_pair("notify_signals_data_that_arrives_after_the_park") else { return };
        let token = park_notify(&mut reactor, socket, &process, None);
        assert!(reactor.pending.contains_key(&token), "no eager read: the receive stays parked");
        assert_eq!(one_pass(&mut reactor), 0, "nothing to read signals nothing");
        assert_eq!(process.published_status(), crate::process::ASTATUS_IO_WAIT);
        use std::io::Write;
        peer.write_all(b"ping").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        assert!(!reactor.pending.contains_key(&token));
        assert!(!reactor.handle_to_token.contains_key(&socket), "the registration is released");
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert_eq!(process.published_status(), crate::process::ASTATUS_READY);
        // The reactor did not read: the bytes wait for the worker.
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(b)) if b == b"ping"));
        crate::socket::remove(socket);
    }

    #[test]
    fn notify_signals_data_already_waiting_without_a_second_edge() {
        let Some((mut reactor, socket, mut peer, process)) = notify_pair("notify_signals_data_already_waiting_without_a_second_edge") else { return };
        use std::io::Write;
        peer.write_all(b"early").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let token = park_notify(&mut reactor, socket, &process, None);
        assert_eq!(one_pass(&mut reactor), 1, "the add reports a socket that is already readable");
        assert!(!reactor.pending.contains_key(&token));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        crate::socket::remove(socket);
    }

    // Goal: bytes that reached the socket before a due receive's registration
    // was polled are its data at the deadline, as the eager read gave them.
    #[test]
    fn bytes_waiting_when_a_due_receive_registers_are_its_data() {
        let Some((mut reactor, socket, mut peer, process)) = notify_pair("bytes_waiting_when_a_due_receive_registers_are_its_data") else { return };
        use std::io::Write;
        peer.write_all(b"late").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let token = park_notify(&mut reactor, socket, &process, Some(Instant::now()));
        reactor.expire_waits(Instant::now());
        assert!(!reactor.pending.contains_key(&token));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert_eq!(process.published_status(), crate::process::ASTATUS_READY);
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(b)) if b == b"late"));
        crate::socket::remove(socket);
    }

    // Goal: a peer reset that reached a due receive before its registration
    // was polled is the receive's answer: the expiry's probe leaves the reset
    // for the worker's read.
    #[test]
    fn a_reset_waiting_when_a_due_receive_registers_is_its_answer() {
        let Some((mut reactor, socket, peer, process)) = notify_pair("a_reset_waiting_when_a_due_receive_registers_is_its_answer") else { return };
        crate::socket::passive_read::reset_by_peer(peer);
        park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", Some(Instant::now()));
        reactor.expire_waits(Instant::now());
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY, "the reset makes the receive ready");
        assert!(matches!(resume_receive(&process),
            Some(IoResult::Err(e)) if e.kind() == io::ErrorKind::ConnectionReset));
        crate::socket::remove(socket);
    }

    /// The bytes waiting in the socket's own buffer.
    fn buffered(socket: crate::socket::SocketHandle) -> Vec<u8> {
        crate::socket::with_entry_opts(socket, |opts| opts.recv_buffer.lock().iter().copied().collect()).unwrap()
    }

    // Goal: a receive the reactor reads, as `gen_tcp:recv` makes one for a
    // call with no process entry, replaces the waiting receive's
    // registration; the replaced receive leaves the slot and its prefix to
    // the new one, its worker answers it, and a count it held back is armed
    // when the new receive ends.
    #[test]
    fn a_receive_replacing_a_waiting_one_frees_its_slot_and_count() {
        let Some((mut reactor, socket, mut peer, process)) = notify_pair("a_receive_replacing_a_waiting_one_frees_its_slot_and_count") else { return };
        let first = park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", None);
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(!reactor.active_handle_to_token.contains_key(&socket), "the count waits for the receive");
        let second = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(second, PendingOp::Recv {
            pid: ProcessId::new(10), stream_handle: socket, kind: ReceiveKind::Exact(4), buf: Vec::new(), deadline: None,
        });
        assert!(!reactor.pending.contains_key(&first));
        assert!(!slot_held(socket), "the replaced receive left the slot");
        assert!(matches!(resume_receive(&process), Some(IoResult::Interrupted)), "its worker answers it");
        assert!(matches!(reactor.pending.get(&second), Some(PendingOp::Recv { buf, .. }) if buf == b"ab"),
            "the new receive took the prefix and waits for the rest");
        assert!(!reactor.active_handle_to_token.contains_key(&socket), "the count waits for the new receive");
        use std::io::Write;
        peer.write_all(b"cd").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        assert!(!reactor.pending.contains_key(&second));
        assert!(reactor.active_handle_to_token.contains_key(&socket), "the ended receive gives the count its registration");
        crate::socket::remove(socket);
    }

    // Goal: a newer receive's claim on the slot ends the readiness wait of the
    // receive it displaced, whose worker then answers `{error, eintr}`; a
    // late interrupt leaves the newer receive's own wait alone.
    #[test]
    fn an_interrupt_wakes_the_displaced_receive_to_answer() {
        let Some((mut reactor, socket, _peer, process)) = notify_pair("an_interrupt_wakes_the_displaced_receive_to_answer") else { return };
        let first = park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", None);
        let newer = read_turn(socket, ProcessId::new(10));
        assert_eq!(buffered(socket), b"ab", "the displaced prefix waits for the newer receive");
        reactor.interrupt(socket, ProcessId::new(9));
        assert!(!reactor.pending.contains_key(&first));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(matches!(resume_receive(&process), Some(IoResult::Interrupted)));
        assert!(process.lock_for_runtime().otp.parked_recv.is_none());
        assert!(slot_held(socket), "the newer receive keeps the slot");
        drop(newer);
        let other = Arc::new(crate::process::ProcessEntry::new(crate::process::Process::new(ProcessId::new(10))));
        let mut otp = crate::process::OtpProcessState::default();
        crate::socket::passive_read::hold(&mut otp, socket, crate::socket::passive_read::Receive::new(
            ProcessId::new(10), ReceiveKind::Available, Vec::new(), None,
        ));
        let second = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(second, PendingOp::RecvNotify {
            pid: ProcessId::new(10), stream_handle: socket, deadline: None, process: Arc::clone(&other),
            entry: crate::socket::get_entry(socket).unwrap(),
        });
        reactor.interrupt(socket, ProcessId::new(9));
        assert!(reactor.pending.contains_key(&second), "the newer receive still waits");
        crate::socket::remove(socket);
    }

    // Goal: the deadline of a receive a newer one displaced, reached before
    // the interrupt, wakes it to answer `{error, eintr}`, not the timeout.
    #[test]
    fn a_displaced_receive_at_its_deadline_answers_eintr() {
        let Some((mut reactor, socket, _peer, process)) = notify_pair("a_displaced_receive_at_its_deadline_answers_eintr") else { return };
        let first = park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", Some(Instant::now()));
        let newer = read_turn(socket, ProcessId::new(10));
        reactor.expire_waits(Instant::now());
        assert!(!reactor.pending.contains_key(&first));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(matches!(resume_receive(&process), Some(IoResult::Interrupted)));
        assert_eq!(buffered(socket), b"ab", "the prefix waits for the newer receive");
        drop(newer);
        crate::socket::remove(socket);
    }

    // Goal: a send that parks while a receive waits for readiness leaves the
    // receive its wait, as on OTP: the receive keeps the slot and its prefix,
    // a count it holds back keeps waiting, and the peer's bytes reach it on
    // the send's registration while the send still waits.
    #[test]
    fn a_send_parking_beside_a_waiting_receive_leaves_it_the_slot_and_count() {
        use std::io::Write;
        let Some((mut reactor, socket, mut peer, process)) = notify_pair("a_send_parking_beside_a_waiting_receive_leaves_it_the_slot_and_count") else { return };
        let receive = park_receive(&mut reactor, socket, &process, ReceiveKind::Line, b"par", None);
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(!reactor.active_handle_to_token.contains_key(&socket), "the count waits for the receive");
        let send = park_send(&mut reactor, socket, 10, 7, 32 << 20, None);
        assert!(reactor.pending.contains_key(&receive), "the receive keeps its wait");
        assert!(slot_held(socket) && buffered(socket).is_empty(), "the receive keeps the slot and its prefix");
        assert!(!reactor.active_handle_to_token.contains_key(&socket), "the count still waits for the receive");
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&send), "the send holds the registration");
        peer.write_all(b"t\n").unwrap();
        run_until(&mut reactor, |r| !r.pending.contains_key(&receive), "the receive never heard the peer");
        assert!(reactor.pending.contains_key(&send), "the receive's signal left the send waiting");
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(bytes)) if bytes == b"part\n"));
        crate::socket::remove(socket);
    }

    /// Claim the slot for pid's call, which reads now.
    fn read_turn(socket: crate::socket::SocketHandle, pid: ProcessId) -> crate::socket::passive_read::Claim {
        match crate::socket::passive_read::claim(socket, pid, None) {
            Some(crate::socket::passive_read::Turn::Read(claim)) => claim,
            _ => panic!("the slot was not free to read"),
        }
    }

    /// Let the reactor's answers reach `process`, as the scheduler's process
    /// table does. The test runs in a process of its own.
    fn answers_reach(process: &Arc<crate::process::ProcessEntry>) {
        answers_reach_each(&[(9, process)]);
    }

    /// `answers_reach` for each `(pid, process)`.
    fn answers_reach_each(processes: &[(u64, &Arc<crate::process::ProcessEntry>)]) {
        let table = Arc::new(crate::scheduler::ProcessRegistry::default());
        for (pid, process) in processes {
            table.insert(ProcessId::new(*pid), Arc::clone(process));
        }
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

    /// The reason of the `{error, Reason}` the reactor stored for the process,
    /// if it stored one.
    fn error_answer(process: &crate::process::ProcessEntry) -> Option<String> {
        let result = crate::term::ErlTerm(process.lock_for_runtime().context.result);
        let ptr = result.as_boxed_ptr()?;
        // SAFETY: a boxed result term on the process heap, read under its lock.
        let (arity, tag, reason) = unsafe {
            (crate::term::BoxedHeader(*ptr).arity(), crate::term::ErlTerm(*ptr.add(1)), crate::term::ErlTerm(*ptr.add(2)))
        };
        assert_eq!((arity, tag), (2, crate::term::ErlTerm::atom(crate::atom_table::ATOM_ERROR)));
        crate::atom_table::global_atom_table().resolve(reason.as_atom_id()?)
    }

    fn slot_of(entry: &crate::socket::SocketEntry) -> bool {
        entry.opts.lock().receive.is_some()
    }

    // Goal: a close that reaches a parked receive while it holds the slot is
    // its answer, `closed`, and empties the slot; a later call finds the
    // handle gone and claims nothing.
    #[test]
    fn a_close_answers_a_receive_that_holds_the_slot() {
        let Some((mut reactor, socket, _peer, process)) = notify_pair("a_close_answers_a_receive_that_holds_the_slot") else { return };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", None);
        assert!(crate::socket::remove_mio(socket, None));
        assert!(crate::socket::passive_read::claim(socket, ProcessId::new(10), None).is_none());
        reactor.deregister_handle(socket, Arc::clone(&entry));
        assert_eq!(error_answer(&process).as_deref(), Some("closed"));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), 0, "answered, not woken to read");
        assert!(!slot_of(&entry));
        assert!(process.lock_for_runtime().otp.parked_recv.is_none());
    }

    // Goal: a peer reset that reached the socket before the close is the
    // answer of the receive that holds the slot when the close arrives.
    #[test]
    fn a_close_answers_the_waiting_reset_of_a_receive_that_holds_the_slot() {
        let Some((mut reactor, socket, peer, process)) =
            notify_pair("a_close_answers_the_waiting_reset_of_a_receive_that_holds_the_slot") else { return };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", None);
        crate::socket::passive_read::reset_by_peer(peer);
        assert!(crate::socket::remove_mio(socket, None));
        reactor.deregister_handle(socket, Arc::clone(&entry));
        assert_eq!(error_answer(&process).as_deref(), Some("econnreset"));
        assert!(!slot_of(&entry));
    }

    // Goal: a reset a send consumed is still the answer of a receive a close
    // reaches while it waits: the kernel's pending error is gone, so the
    // receive answers it from the entry's record, once.
    #[test]
    fn a_close_answers_the_reset_a_send_consumed() {
        let Some((mut reactor, socket, _peer, process)) = notify_pair("a_close_answers_the_reset_a_send_consumed") else { return };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", None);
        entry.reset_taken.store(true, Ordering::SeqCst);
        assert!(crate::socket::remove_mio(socket, None));
        reactor.deregister_handle(socket, Arc::clone(&entry));
        assert_eq!(error_answer(&process).as_deref(), Some("econnreset"));
        assert!(!entry.reset_taken.load(Ordering::SeqCst), "the reset is taken once");
    }

    // Goal: a close that reaches the reactor after a newer receive displaced
    // the parked one does not answer it: the displaced receive is woken, its
    // worker answers `{error, eintr}`, and the peer's reset stays on the
    // socket for the receive that holds the slot.
    #[test]
    fn a_close_after_a_displacement_wakes_the_displaced_receive() {
        let Some((mut reactor, socket, peer, process)) =
            notify_pair("a_close_after_a_displacement_wakes_the_displaced_receive") else { return };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", None);
        let newer = read_turn(socket, ProcessId::new(10));
        crate::socket::passive_read::reset_by_peer(peer);
        assert!(crate::socket::remove_mio(socket, None));
        reactor.deregister_handle(socket, Arc::clone(&entry));
        assert_eq!(error_answer(&process), None, "the close did not answer it");
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(matches!(resume_receive(&process), Some(IoResult::Interrupted)));
        assert!(slot_of(&entry), "the newer receive keeps the slot");
        assert_eq!(crate::socket::pending_peer_reset(&entry).map(|error| error.kind()),
            Some(io::ErrorKind::ConnectionReset), "the reset was left for the newer receive");
        drop(newer);
    }

    // Goal: a registration that finds its handle closed answers the receive
    // only while it holds the slot; one a newer receive displaced first is
    // woken to answer `{error, eintr}`.
    #[test]
    fn a_registration_after_a_close_answers_only_a_receive_that_holds_the_slot() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_registration_after_a_close_answers_only_a_receive_that_holds_the_slot") else { return };
        answers_reach(&process);
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let held = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let _held_peer = listener.accept().unwrap();
        let register = |reactor: &mut IoReactor, socket| {
            let entry = crate::socket::get_entry(socket).unwrap();
            crate::socket::passive_read::hold(&mut process.lock_for_runtime().otp, socket,
                crate::socket::passive_read::Receive::new(ProcessId::new(9), ReceiveKind::Exact(4), b"ab".to_vec(), None));
            let newer = (socket != held).then(|| read_turn(socket, ProcessId::new(10)));
            assert!(crate::socket::remove_mio(socket, None));
            reactor.register_pending(Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)), PendingOp::RecvNotify {
                pid: ProcessId::new(9), stream_handle: socket, deadline: None, process: Arc::clone(&process),
                entry: Arc::clone(&entry),
            });
            (entry, newer)
        };
        let (_, newer) = register(&mut reactor, socket);
        assert_eq!(error_answer(&process), None);
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(matches!(resume_receive(&process), Some(IoResult::Interrupted)));
        drop(newer);
        process.io_ready.store(0, Ordering::SeqCst);
        let (entry, _) = register(&mut reactor, held);
        assert_eq!(error_answer(&process).as_deref(), Some("closed"));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), 0);
        assert!(!slot_of(&entry));
    }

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
        crate::socket::passive_read::hold(&mut process.lock_for_runtime().otp, socket,
            crate::socket::passive_read::Receive::new(ProcessId::new(9), ReceiveKind::Exact(4), b"ab".to_vec(), None));
        crate::socket::passive_read::reset_by_peer(peer);
        assert!(crate::socket::remove_mio(socket, None));
        let displaced = Arc::new(crate::process::ProcessEntry::new(crate::process::Process::new(ProcessId::new(10))));
        displaced.lock_for_runtime().transition(crate::process::ProcessState::Waiting(crate::process::WaitReason::IoWait));
        for (pid, waiting) in [(ProcessId::new(10), &displaced), (ProcessId::new(9), &process)] {
            reactor.register_pending(Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)), PendingOp::RecvNotify {
                pid, stream_handle: socket, deadline: None, process: Arc::clone(waiting), entry: Arc::clone(&entry),
            });
            if pid == ProcessId::new(10) {
                assert_eq!(displaced.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
                assert!(slot_of(&entry), "the receive that holds the slot keeps it");
            }
        }
        assert_eq!(error_answer(&process).as_deref(), Some("econnreset"));
        assert!(!slot_of(&entry));
    }

    /// Queue pid's call behind the read holding the socket's slot, as a call
    /// that finds a receive reading does.
    fn queue_call(socket: crate::socket::SocketHandle, process: &Arc<crate::process::ProcessEntry>, deadline: Option<Instant>) {
        let pid = process.lock_for_runtime().id;
        let mut guard = process.lock_for_runtime();
        let waiter = crate::socket::passive_read::Waiter {
            process, otp: &mut guard.otp, kind: ReceiveKind::Available, deadline,
        };
        assert!(matches!(crate::socket::passive_read::claim(socket, pid, Some(waiter)),
            Some(crate::socket::passive_read::Turn::Queued)));
    }

    /// Queue the call as `queue_call` does, at `now` by the test's clock, so
    /// that a short deadline does not pass before it waits.
    fn queue_call_at(now: Instant, socket: crate::socket::SocketHandle,
        process: &Arc<crate::process::ProcessEntry>, deadline: Option<Instant>) {
        crate::socket::passive_read::set_clock(Some(now));
        queue_call(socket, process, deadline);
        crate::socket::passive_read::set_clock(None);
    }

    fn waiting_call(pid: u64) -> Arc<crate::process::ProcessEntry> {
        let process = Arc::new(crate::process::ProcessEntry::new(crate::process::Process::new(ProcessId::new(pid))));
        process.lock_for_runtime().transition(crate::process::ProcessState::Waiting(crate::process::WaitReason::IoWait));
        process
    }

    fn reading_alone(entry: &crate::socket::SocketEntry, reader: ProcessId) -> bool {
        matches!(entry.opts.lock().receive,
            Some(crate::socket::passive_read::Slot::Reading { pid, next: None }) if pid == reader)
    }

    // Goal: the timer of a call waiting for the slot answers it at its
    // deadline, not before: the call leaves the wait and is woken for the
    // timeout while the turn ahead keeps the slot. A timer whose socket is
    // gone, or whose call already left, does nothing. The call queues by the
    // test's clock, and the reactor's clock is given.
    #[test]
    fn a_turn_deadline_answers_the_call_still_waiting() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_turn_deadline_answers_the_call_still_waiting") else { return };
        answers_reach(&process);
        let entry = crate::socket::get_entry(socket).unwrap();
        let reading = read_turn(socket, ProcessId::new(10));
        let start = Instant::now();
        let deadline = start + Duration::from_millis(20);
        queue_call_at(start, socket, &process, Some(deadline));
        reactor.turn_deadlines.set(socket, Some((deadline, Arc::downgrade(&entry))));
        let gone = crate::socket::SocketHandle::try_from_raw((1 << 32) | 123).unwrap();
        reactor.turn_deadlines.set(gone, Some((start, std::sync::Weak::new())));
        reactor.expire_waits(deadline - Duration::from_millis(1));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), 0, "before its deadline");
        assert_eq!(reactor.turn_deadlines.due.len(), 1);
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        reactor.expire_waits(Instant::now());
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::TIMED_OUT);
        assert!(reactor.turn_deadlines.due.is_empty());
        let answer = crate::socket::passive_read::pick_up(&process, &mut process.lock_for_runtime().otp,
            ProcessId::new(9), crate::socket::passive_read::TIMED_OUT);
        assert!(matches!(answer, Some(IoResult::Timeout)));
        assert!(reading_alone(&entry, ProcessId::new(10)));
        process.io_ready.store(0, Ordering::SeqCst);
        reactor.turn_deadlines.set(socket, Some((Instant::now(), Arc::downgrade(&entry))));
        reactor.expire_waits(Instant::now());
        assert_eq!(process.io_ready.load(Ordering::SeqCst), 0, "the call already left");
        drop(reading);
    }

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
        assert!(GLOBAL_REACTOR.set(handle).is_ok(), "the calls' and the close's commands reach this reactor");
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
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
        assert!(crate::socket::remove_mio(socket, GLOBAL_REACTOR.get()));
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(10));
        // The reactor's late pass, in its order: commands, then timers.
        reactor.drain_commands();
        assert!(reactor.turn_deadlines.due.is_empty(), "the close took its timer");
        reactor.expire_waits(Instant::now());
        assert_eq!(closed.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::CLOSED);
        assert!(reading_alone(&entry, ProcessId::new(10)), "the read keeps the slot");
        let answer = crate::socket::passive_read::pick_up(&closed, &mut closed.lock_for_runtime().otp,
            ProcessId::new(9), closed.io_ready.swap(0, Ordering::SeqCst));
        assert!(matches!(answer, Some(IoResult::Closed)));
        assert_eq!(crate::socket::pending_peer_reset(&entry).map(|error| error.kind()),
            Some(io::ErrorKind::ConnectionReset), "the reset was left for the read");
        drop(reading);

        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let _peer = listener.accept().unwrap();
        let reading = read_turn(socket, ProcessId::new(10));
        let late = waiting_call(11);
        let start = Instant::now();
        let deadline = start + Duration::from_millis(5);
        queue_call_at(start, socket, &late, Some(deadline));
        reactor.drain_commands();
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        reactor.expire_waits(Instant::now());
        assert_eq!(late.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::TIMED_OUT);
        assert!(crate::socket::remove_mio(socket, GLOBAL_REACTOR.get()));
        reactor.drain_commands();
        assert_eq!(late.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::TIMED_OUT, "the close came after");
        drop(reading);
    }

    // Goal: the reactor keeps one timer per socket, for the call that waits
    // for its slot, from the commands of the calls themselves. Calls that
    // queue and are replaced, again and again, with deadlines far off, leave
    // the last one's timer only; an earlier, nearer deadline of a replaced
    // call does not bound the poll; and once the waiting call takes the turn,
    // or leaves by exit, no timer is left.
    #[test]
    fn turn_timers_follow_the_call_that_waits() {
        if crate::socket::isolate_socket_test("reactor::tests::turn_timers_follow_the_call_that_waits") { return; }
        let (handle, mut reactor) = active_registration_fixture();
        assert!(GLOBAL_REACTOR.set(handle).is_ok(), "the calls' commands reach this reactor");
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let _peer = listener.accept().unwrap();
        let reading = read_turn(socket, ProcessId::new(10));
        let now = Instant::now();
        // Every call here queues and takes the turn before its deadline.
        crate::socket::passive_read::set_clock(Some(now));
        let far = now + Duration::from_secs(50 * 86_400);
        for round in 0..1_000 {
            queue_call(socket, &waiting_call(100 + round), Some(far + Duration::from_millis(round)));
        }
        reactor.drain_commands();
        assert_eq!(reactor.turn_deadlines.due.len(), 1);
        assert_eq!(reactor.turn_deadlines.first(), Some(far + Duration::from_millis(999)));

        queue_call(socket, &waiting_call(20), Some(now + Duration::from_millis(20)));
        let live = waiting_call(21);
        queue_call(socket, &live, Some(now + Duration::from_secs(60)));
        reactor.drain_commands();
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(100), "the replaced call's deadline is gone");
        queue_call(socket, &waiting_call(22), Some(now + Duration::from_millis(60)));
        reactor.drain_commands();
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(60));
        queue_call(socket, &waiting_call(23), None);
        reactor.drain_commands();
        assert!(reactor.turn_deadlines.due.is_empty(), "a call with no deadline has no timer");

        let exiting = waiting_call(24);
        queue_call(socket, &exiting, Some(now + Duration::from_secs(60)));
        reactor.drain_commands();
        assert_eq!(reactor.turn_deadlines.due.len(), 1);
        crate::socket::passive_read::abandon(exiting.lock_for_runtime().otp.parked_recv.take(), ProcessId::new(24));
        reactor.drain_commands();
        assert!(reactor.turn_deadlines.due.is_empty(), "the exit took its timer");

        queue_call(socket, &waiting_call(25), Some(now + Duration::from_secs(60)));
        reactor.drain_commands();
        drop(reading);
        reactor.drain_commands();
        crate::socket::passive_read::set_clock(None);
        assert!(matches!(crate::socket::get_entry(socket).unwrap().opts.lock().receive,
            Some(crate::socket::passive_read::Slot::Parked(ref receive)) if receive.pid == ProcessId::new(25)));
        assert!(reactor.turn_deadlines.due.is_empty(), "the call took the turn");
        assert!(reactor.turn_deadlines.by_socket.is_empty());

        assert!(crate::socket::remove_mio(socket, None));
        GLOBAL_REACTOR.get().unwrap().send_command(ReactorCommand::TurnDeadline {
            handle: socket, deadline: Some((Instant::now() + Duration::from_secs(60), std::sync::Weak::new())),
        });
        reactor.drain_commands();
        assert!(reactor.turn_deadlines.due.is_empty(), "a closed socket keeps no timer");
    }

    // Goal: the deadline of a receive a newer one displaced, reached after a
    // close removed the handle and before the close reached the reactor,
    // wakes it to answer `{error, eintr}`, not the timeout.
    #[test]
    fn a_displaced_receive_expiring_after_a_close_answers_eintr() {
        let Some((mut reactor, socket, _peer, process)) =
            notify_pair("a_displaced_receive_expiring_after_a_close_answers_eintr") else { return };
        answers_reach(&process);
        park_receive(&mut reactor, socket, &process, ReceiveKind::Exact(4), b"ab", Some(Instant::now()));
        let newer = read_turn(socket, ProcessId::new(10));
        assert!(crate::socket::remove_mio(socket, None));
        reactor.expire_waits(Instant::now());
        assert_eq!(error_answer(&process), None, "the expiry did not answer it");
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(matches!(resume_receive(&process), Some(IoResult::Interrupted)));
        drop(newer);
    }

    /// Make the socket count `{active, 3}` for pid 9, as `setopts` does.
    fn count_three(socket: crate::socket::SocketHandle) {
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 3;
            opts.controlling_pid = ProcessId::new(9);
        });
    }

    // Goal: a count armed by `setopts` between the signal and the worker's
    // read waits, so the passive receive gets the bytes first.
    #[test]
    fn a_count_armed_after_the_signal_waits_for_the_worker_read() {
        let Some((mut reactor, socket, mut peer, process)) = notify_pair("a_count_armed_after_the_signal_waits_for_the_worker_read") else { return };
        park_notify(&mut reactor, socket, &process, None);
        use std::io::Write;
        peer.write_all(b"first").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(!reactor.active_handle_to_token.contains_key(&socket), "the count waits for the signalled receive");
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(b)) if b == b"first"));
        assert!(!slot_held(socket), "the ended receive gives the count its registration");
        reactor.resume_active(socket);
        assert!(reactor.active_handle_to_token.contains_key(&socket));
        crate::socket::remove(socket);
    }

    // Goal: the signal's own passive cleanup does not arm a count that
    // `setopts` made while the receive waited.
    #[test]
    fn a_count_made_while_the_receive_waits_is_not_armed_by_the_signal() {
        let Some((mut reactor, socket, mut peer, process)) = notify_pair("a_count_made_while_the_receive_waits_is_not_armed_by_the_signal") else { return };
        let token = park_notify(&mut reactor, socket, &process, None);
        count_three(socket);
        use std::io::Write;
        peer.write_all(b"x").unwrap();
        assert_eq!(one_pass(&mut reactor), 1);
        assert!(!reactor.pending.contains_key(&token));
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(!reactor.active_handle_to_token.contains_key(&socket), "the count is not armed at the signal");
        assert!(matches!(resume_receive(&process), Some(IoResult::OkBytes(b)) if b == b"x"));
        reactor.resume_active(socket);
        assert!(reactor.active_handle_to_token.contains_key(&socket), "ResumeActive gives it back");
        crate::socket::remove(socket);
    }

    // Goal: a receive parked ready at once on bytes in the socket's own buffer
    // holds the slot too, though nothing is registered for it.
    #[test]
    fn a_receive_parked_on_buffered_bytes_keeps_the_count_waiting() {
        let Some((mut reactor, socket, _peer, process)) = notify_pair("a_receive_parked_on_buffered_bytes_keeps_the_count_waiting") else { return };
        crate::socket::restore_recv_buffer(socket, b"kept");
        let mut otp = crate::process::OtpProcessState::default();
        let receive = crate::socket::passive_read::Receive::new(ProcessId::new(9), ReceiveKind::Available, Vec::new(), None);
        crate::socket::passive_read::start(&process, &mut otp, socket, receive);
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        count_three(socket);
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(!reactor.active_handle_to_token.contains_key(&socket), "the count waits for the buffered receive");
        let result = crate::socket::passive_read::resume(&process, &mut otp, ProcessId::new(9));
        assert!(matches!(result, Some(IoResult::OkBytes(b)) if b == b"kept"));
        assert!(!slot_held(socket), "the ended receive released it");
        reactor.handle_register_active(socket, ProcessId::new(9));
        assert!(reactor.active_handle_to_token.contains_key(&socket));
        crate::socket::remove(socket);
    }

    // Goal: an exited receiver's registration goes back to the count once the
    // reactor's signal or cancel finds the process gone.
    #[test]
    fn notify_for_an_exited_process_gives_the_count_back_at_once() {
        let Some((mut reactor, socket, mut peer, process)) = notify_pair("notify_for_an_exited_process_gives_the_count_back_at_once") else { return };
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

    // Goal: a peer reset the reactor signalled is still the worker's answer
    // when a close reaches the reactor before the worker reads.
    #[test]
    fn a_reset_signalled_before_a_close_is_reported_by_the_worker() {
        let Some((mut reactor, socket, peer, process)) = notify_pair("a_reset_signalled_before_a_close_is_reported_by_the_worker") else { return };
        let entry = crate::socket::get_entry(socket).unwrap();
        park_notify(&mut reactor, socket, &process, None);
        crate::socket::passive_read::reset_by_peer(peer);
        assert_eq!(one_pass(&mut reactor), 1, "the reset signals the receive");
        assert_eq!(process.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(crate::socket::remove_mio(socket, None));
        reactor.deregister_handle(socket, entry);
        assert!(matches!(resume_receive(&process),
            Some(IoResult::Err(e)) if e.kind() == io::ErrorKind::ConnectionReset));
    }

    // Goal: a queued `ResumeActive` keeps the runtime alive until the reactor
    // has handled it, as a queued `RegisterActive` does.
    #[test]
    fn a_queued_resume_active_is_pending_until_handled() {
        if isolate_active_registration("a_queued_resume_active_is_pending_until_handled") { return; }
        let (handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        count_three(socket);
        handle.send_command(ReactorCommand::ResumeActive { handle: socket });
        assert!(handle.has_pending(), "a queued re-arm must prevent termination");
        let mut observed = false;
        reactor.drain_commands_with(|r| {
            assert!(r.active_regs.is_empty());
            assert!(handle.has_pending(), "a dequeued re-arm must stay pending during processing");
            observed = true;
        });
        assert!(observed);
        assert_eq!(reactor.active_regs.len(), 1, "the count got its registration");
        assert!(handle.has_pending(), "the live registration takes over");
        crate::socket::remove(socket);
    }

    fn queue_active(handle: &ReactorHandle, socket: crate::socket::SocketHandle) {
        handle.send_command(ReactorCommand::RegisterActive {
            stream_handle: socket, controlling_pid: ProcessId::new(1),
        });
    }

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
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let (old, new) = (ProcessId::new(1), ProcessId::new(2));
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 3;
            opts.controlling_pid = new;
        });
        let stranded = |in_flight: &Arc<AtomicBool>| crate::message::MessageFragment::ActiveReadReady {
            stream_handle: socket, in_flight: Arc::clone(in_flight),
        };
        let in_flight = Arc::new(AtomicBool::new(true));
        let mut rearmed = Vec::new();
        abandon_read_with(&stranded(&in_flight), |pid| pid == new, |handle| rearmed.push(handle));
        assert!(!in_flight.load(Ordering::SeqCst));
        assert_eq!(rearmed, [socket]);

        // The count's owner is the exited process: nobody can read, so no re-arm.
        crate::socket::with_entry_opts(socket, |opts| opts.controlling_pid = old);
        in_flight.store(true, Ordering::SeqCst);
        abandon_read_with(&stranded(&in_flight), |pid| pid == new, |handle| rearmed.push(handle));
        assert!(!in_flight.load(Ordering::SeqCst));
        assert_eq!(rearmed.len(), 1);
        crate::socket::remove(socket);
    }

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
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let owner = ProcessId::new(2);
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 2;
            opts.controlling_pid = owner;
        });
        reactor.handle_register_active(socket, owner);
        let token = reactor.active_handle_to_token[&socket];
        peer.write_all(b"x\n").unwrap();
        let mut events = Events::with_capacity(8);
        let mut wait_for_edge = |reactor: &mut IoReactor| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                reactor.poll.poll(&mut events, Some(Duration::from_millis(50))).unwrap();
                if events.iter().any(|event| event.token() == token && event.is_readable()) {
                    return true;
                }
            }
            false
        };
        assert!(wait_for_edge(&mut reactor), "the first edge never arrived");
        assert!(!wait_for_edge(&mut reactor), "an edge-triggered registration repeats nothing");

        let stranded = crate::message::MessageFragment::ActiveReadReady {
            stream_handle: socket,
            in_flight: Arc::new(AtomicBool::new(true)),
        };
        abandon_read_with(&stranded, |pid| pid == owner, |handle| {
            commands.send_command(ReactorCommand::RearmActive { stream_handle: handle });
        });
        reactor.drain_commands();
        assert!(wait_for_edge(&mut reactor), "the live owner was never told about the unread bytes");
        crate::socket::remove(socket);
    }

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
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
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
        let mut publish = |_: &Arc<crate::socket::SocketEntry>, _: crate::socket::active_read::Route, message: ActiveMessage<'_>| match message {
            ActiveMessage::Data(bytes) => sizes.push(bytes.len()),
            ActiveMessage::Passive => notices += 1,
            _ => {}
        };

        in_flight.store(true, Ordering::SeqCst);
        crate::process::run_worker_read_turn(socket, &in_flight, false, &mut publish, || {
            commands.send_command(ReactorCommand::RearmActive { stream_handle: socket });
        });
        assert!(!in_flight.load(Ordering::SeqCst), "the worker releases its slot");
        reactor.drain_commands();
        assert!(in_flight.load(Ordering::SeqCst), "the reactor never dispatched the bytes it still holds");

        crate::process::run_worker_read_turn(socket, &in_flight, false, &mut publish, || {});
        assert_eq!((sizes, notices), (vec![300_001], 1));
        crate::socket::remove(socket);
    }

    /// A counting socket with a send parked behind a peer that is not reading:
    /// the count's registration is attached beside it.
    fn counted_socket_with_parked_send(
        reactor: &mut IoReactor,
    ) -> (crate::socket::SocketHandle, Token, std::net::TcpStream) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 1;
            opts.controlling_pid = ProcessId::new(1);
        });
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(token, PendingOp::Send {
            pid: ProcessId::new(3), stream_handle: socket, buf: vec![7u8; 32 << 20], offset: 0, deadline: None,
        });
        assert!(reactor.pending.contains_key(&token), "the send must park");
        reactor.handle_register_active(socket, ProcessId::new(1));
        assert!(reactor.active_handle_to_token.contains_key(&socket));
        (socket, token, peer)
    }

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
        crate::socket::with_entry_opts(socket, |opts| { opts.active = ActiveMode::Passive; opts.active_count = 0; });
        let mut writer = peer.try_clone().unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let mut sink = vec![0u8; 1 << 20];
        let mut events = Events::with_capacity(8);
        let deadline = Instant::now() + Duration::from_secs(10);
        while reactor.pending.contains_key(&send_token) {
            assert!(Instant::now() < deadline, "the parked send never finished");
            while peer.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
            reactor.poll.poll(&mut events, Some(Duration::from_millis(20))).unwrap();
            for event in events.iter().filter(|event| event.token() == send_token) {
                reactor.handle_event_dir(send_token, event.is_readable(), event.is_writable());
            }
        }
        assert!(reactor.active_handle_to_token.is_empty() && reactor.active_regs.is_empty(),
            "the finished send left the count's token behind");

        let recv_token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(recv_token, PendingOp::Recv {
            pid: ProcessId::new(4), stream_handle: socket, kind: crate::socket::tcp::ReceiveKind::Available,
            buf: Vec::new(), deadline: None,
        });
        assert!(reactor.pending.contains_key(&recv_token), "the receive must park");
        writer.write_all(b"ping").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while reactor.pending.contains_key(&recv_token) {
            assert!(Instant::now() < deadline, "the parked receive never heard the peer");
            reactor.poll.poll(&mut events, Some(Duration::from_millis(20))).unwrap();
            for event in events.iter().filter(|event| event.token() == recv_token) {
                reactor.handle_event_dir(recv_token, event.is_readable(), event.is_writable());
            }
        }
        crate::socket::remove(socket);
    }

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
        crate::socket::with_entry_opts(socket, |opts| { opts.active = ActiveMode::Passive; opts.active_count = 0; });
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
            reactor.poll.poll(&mut events, Some(Duration::from_millis(50))).unwrap();
            writable = events.iter().any(|event| event.token() == token && event.is_writable());
        }
        assert!(writable, "the parked send lost its registration");
        crate::socket::remove(socket);
        drain.join().unwrap();
    }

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
        crate::socket::with_entry_opts(socket, |opts| { opts.active = ActiveMode::Passive; opts.active_count = 0; });
        reactor.cancel_for_pid(ProcessId::new(3));
        assert!(!reactor.handle_to_token.contains_key(&socket));
        assert!(reactor.active_handle_to_token.is_empty() && reactor.active_regs.is_empty());
        crate::socket::remove(socket);
    }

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
            reactor.active_regs[&active].in_flight.load(Ordering::Acquire)
        };
        reactor.handle_event_dir(token, false, true);
        assert!(!in_flight(&reactor), "a writable edge must not start a read");
        reactor.handle_event_dir(token, true, false);
        assert!(in_flight(&reactor), "a readable edge belongs to the count");
        crate::socket::remove(socket);
    }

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
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(token, PendingOp::Recv {
            pid: ProcessId::new(1), stream_handle: socket, kind: ReceiveKind::Exact(4), buf: Vec::new(), deadline: None,
        });
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Passive;
            opts.active_count = 0;
        });
        reactor.handle_register_active(socket, ProcessId::new(1));
        assert!(reactor.active_handle_to_token.is_empty(), "the stale arming must be dropped");
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&token));

        // A read token that predates the parked receive: removing it must not
        // remove the descriptor's registration the receive depends on.
        reactor.active_handle_to_token.insert(socket, Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)));
        reactor.handle_deregister_active(socket);
        // The receive still hears the peer: its registration was not removed.
        use std::io::Write;
        peer.write_all(b"data").unwrap();
        let mut events = Events::with_capacity(8);
        reactor.poll.poll(&mut events, Some(Duration::from_secs(3))).unwrap();
        assert!(events.iter().any(|event| event.token() == token));
        crate::socket::remove(socket);
    }

    // ---- A parked send and the waits beside it ----

    /// Park pid's send of `len` copies of `byte`: the peer is not reading.
    fn park_send(reactor: &mut IoReactor, socket: crate::socket::SocketHandle, pid: u64, byte: u8, len: usize,
        deadline: Option<Instant>) -> Token {
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(token, PendingOp::Send {
            pid: ProcessId::new(pid), stream_handle: socket, buf: vec![byte; len], offset: 0, deadline,
        });
        assert!(reactor.pending.contains_key(&token), "the send must wait for the peer");
        token
    }

    /// The peer reads `total` bytes on a thread of its own.
    fn read_all(mut peer: std::net::TcpStream, total: usize) -> std::thread::JoinHandle<Vec<u8>> {
        use std::io::Read;
        std::thread::spawn(move || {
            peer.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut got = Vec::with_capacity(total);
            let mut chunk = vec![0u8; 1 << 20];
            while got.len() < total {
                let n = peer.read(&mut chunk).unwrap();
                assert!(n > 0, "the peer read the end of stream after {} bytes", got.len());
                got.extend_from_slice(&chunk[..n]);
            }
            got
        })
    }

    /// Poll and dispatch, as the loop does, until `done`.
    fn run_until(reactor: &mut IoReactor, done: impl Fn(&IoReactor) -> bool, what: &str) {
        let give_up = Instant::now() + Duration::from_secs(10);
        while !done(reactor) {
            assert!(Instant::now() < give_up, "{what}");
            one_pass(reactor);
        }
    }

    fn answered_ok(process: &crate::process::ProcessEntry) -> bool {
        process.lock_for_runtime().context.result == crate::term::ErlTerm::atom(crate::atom_table::ATOM_OK).0
    }

    // Goal: a receive that waits while a send is parked takes
    // nothing from the send. The peer's bytes signal the receive, the send
    // keeps waiting, and it finishes once the peer reads, as on OTP.
    #[test]
    fn a_receive_beside_a_parked_send_leaves_the_send_its_wait() {
        use std::io::Write;
        let Some((mut reactor, socket, peer, receiver)) = notify_pair("a_receive_beside_a_parked_send_leaves_the_send_its_wait") else { return };
        let sender = waiting_call(10);
        answers_reach_each(&[(9, &receiver), (10, &sender)]);
        let send = park_send(&mut reactor, socket, 10, 7, 32 << 20, None);
        let receive = park_notify(&mut reactor, socket, &receiver, None);
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&send), "the send keeps the descriptor's registration");
        peer.try_clone().unwrap().write_all(b"ping").unwrap();
        run_until(&mut reactor, |r| !r.pending.contains_key(&receive), "the receive never heard the peer");
        assert!(reactor.pending.contains_key(&send), "the receive's signal left the send waiting");
        assert_eq!(receiver.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(matches!(resume_receive(&receiver), Some(IoResult::OkBytes(bytes)) if bytes == b"ping"));
        let reader = read_all(peer, 32 << 20);
        run_until(&mut reactor, |r| !r.pending.contains_key(&send), "the parked send never finished");
        assert!(reader.join().unwrap() == vec![7u8; 32 << 20], "the peer must get the send's bytes whole");
        assert!(answered_ok(&sender), "the send answers ok");
        assert!(reactor.sends.is_empty() && !reactor.handle_to_token.contains_key(&socket));
        crate::socket::remove(socket);
    }

    // Goal: a send that parks while another send is parked waits
    // behind it. The first keeps its wait, and the peer gets each send's
    // bytes whole, in the order the sends parked, as on OTP.
    #[test]
    fn a_send_behind_a_parked_send_waits_its_turn() {
        let Some((mut reactor, socket, peer, _)) = notify_pair("a_send_behind_a_parked_send_waits_its_turn") else { return };
        let (first, second) = (waiting_call(10), waiting_call(11));
        answers_reach_each(&[(10, &first), (11, &second)]);
        let older = park_send(&mut reactor, socket, 10, 1, 32 << 20, None);
        let newer = park_send(&mut reactor, socket, 11, 2, 1 << 20, None);
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&older), "the first send keeps the registration");
        let reader = read_all(peer, (32 << 20) + (1 << 20));
        run_until(&mut reactor, |r| !r.pending.contains_key(&older) && !r.pending.contains_key(&newer),
            "both sends must finish");
        let got = reader.join().unwrap();
        let ones = got.iter().take_while(|byte| **byte == 1).count();
        assert_eq!((ones, got[ones..].iter().all(|byte| *byte == 2)), (32 << 20, true),
            "the first send's bytes, then the second's");
        assert!(answered_ok(&first) && answered_ok(&second), "both sends answer ok");
        assert!(reactor.sends.is_empty() && !reactor.handle_to_token.contains_key(&socket));
        crate::socket::remove(socket);
    }

    // Goal: a local close answers every wait on the descriptor,
    // the parked send, the send behind it and the receive beside them, with
    // closed; none is left waiting.
    #[test]
    fn a_close_answers_every_wait_beside_a_parked_send() {
        let Some((mut reactor, socket, _peer, receiver)) = notify_pair("a_close_answers_every_wait_beside_a_parked_send") else { return };
        let (first, second) = (waiting_call(10), waiting_call(11));
        answers_reach_each(&[(9, &receiver), (10, &first), (11, &second)]);
        let entry = crate::socket::get_entry(socket).unwrap();
        park_send(&mut reactor, socket, 10, 1, 32 << 20, None);
        park_send(&mut reactor, socket, 11, 2, 1 << 20, None);
        park_notify(&mut reactor, socket, &receiver, None);
        assert!(crate::socket::remove_mio(socket, None));
        reactor.deregister_handle(socket, entry);
        assert!(reactor.pending.is_empty() && reactor.sends.is_empty());
        for process in [&first, &second, &receiver] {
            assert_eq!(error_answer(process).as_deref(), Some("closed"));
        }
    }

    // Goal: when the first send leaves, at its deadline here, the
    // send behind it takes the registration; once that one leaves too, at
    // its process's exit, the receive beside them holds it and still hears
    // the peer.
    #[test]
    fn the_waits_a_parked_send_leaves_keep_the_registration() {
        use std::io::Write;
        let Some((mut reactor, socket, mut peer, receiver)) = notify_pair("the_waits_a_parked_send_leaves_keep_the_registration") else { return };
        let (first, second) = (waiting_call(10), waiting_call(11));
        answers_reach_each(&[(9, &receiver), (10, &first), (11, &second)]);
        let deadline = Instant::now() + Duration::from_secs(60);
        park_send(&mut reactor, socket, 10, 1, 32 << 20, Some(deadline));
        let newer = park_send(&mut reactor, socket, 11, 2, 1 << 20, None);
        let receive = park_notify(&mut reactor, socket, &receiver, None);
        reactor.expire_waits(deadline);
        assert_eq!(error_answer(&first).as_deref(), Some("timeout"));
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&newer), "the send behind takes the registration");
        reactor.cancel_for_pid(ProcessId::new(11));
        assert!(!reactor.pending.contains_key(&newer) && reactor.sends.is_empty());
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&receive), "the receive holds the registration");
        peer.write_all(b"ping").unwrap();
        run_until(&mut reactor, |r| !r.pending.contains_key(&receive), "the receive never heard the peer");
        assert_eq!(receiver.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        crate::socket::remove(socket);
    }

    // Goal: a newer receive's interrupt ends the wait of the
    // receive beside a parked send, and leaves the send its wait.
    #[test]
    fn an_interrupt_beside_a_parked_send_wakes_only_the_receive() {
        let Some((mut reactor, socket, _peer, receiver)) = notify_pair("an_interrupt_beside_a_parked_send_wakes_only_the_receive") else { return };
        let send = park_send(&mut reactor, socket, 10, 1, 32 << 20, None);
        let receive = park_notify(&mut reactor, socket, &receiver, None);
        reactor.interrupt(socket, ProcessId::new(9));
        assert!(!reactor.pending.contains_key(&receive));
        assert_eq!(receiver.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(reactor.pending.contains_key(&send));
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&send));
        crate::socket::remove(socket);
    }

    // Goal: the `once` and `true` reads armed on a socket keep the parked
    // send's wait: the descriptor's one registration still listens for
    // writes, so the send finishes when the peer drains, and the reads get
    // their registration back when it has.
    fn legacy_reads_beside_a_parked_send(name: &str, mode: ActiveMode) {
        use std::io::Write;
        let Some((mut reactor, socket, mut peer, _)) = notify_pair(name) else { return };
        let sender = waiting_call(10);
        answers_reach_each(&[(10, &sender)]);
        let send = park_send(&mut reactor, socket, 10, 7, 32 << 20, None);
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = mode;
            opts.controlling_pid = ProcessId::new(1);
        });
        reactor.handle_register_active(socket, ProcessId::new(1));
        let active = reactor.active_handle_to_token[&socket];
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&send), "the send keeps the registration");
        let reader = read_all(peer.try_clone().unwrap(), 32 << 20);
        run_until(&mut reactor, |r| !r.pending.contains_key(&send), "the parked send never heard the peer drain");
        reader.join().unwrap();
        assert!(answered_ok(&sender));
        peer.write_all(b"x").unwrap();
        let mut events = Events::with_capacity(8);
        reactor.poll.poll(&mut events, Some(Duration::from_secs(3))).unwrap();
        assert!(events.iter().any(|event| event.token() == active && event.is_readable()),
            "the reads are armed again once the send left");
        crate::socket::remove(socket);
    }

    #[test]
    fn active_true_beside_a_parked_send_leaves_the_send_its_wait() {
        legacy_reads_beside_a_parked_send("active_true_beside_a_parked_send_leaves_the_send_its_wait", ActiveMode::Active);
    }

    #[test]
    fn active_once_beside_a_parked_send_leaves_the_send_its_wait() {
        legacy_reads_beside_a_parked_send("active_once_beside_a_parked_send_leaves_the_send_its_wait", ActiveMode::Once);
    }

    // Goal: a registration the poller refuses when the head send leaves does
    // not strand the waits that survive. The departure goes through `leave`,
    // as a finishing send's does: the later send and the receive are answered
    // with the error, none is left pending, and the descriptor keeps no holder.
    #[test]
    fn a_failed_handoff_answers_every_surviving_wait() {
        let Some((mut reactor, socket, _peer, receiver)) = notify_pair("a_failed_handoff_answers_every_surviving_wait") else { return };
        let (first, second) = (waiting_call(10), waiting_call(11));
        answers_reach_each(&[(9, &receiver), (10, &first), (11, &second)]);
        let older = park_send(&mut reactor, socket, 10, 1, 32 << 20, None);
        park_send(&mut reactor, socket, 11, 2, 1 << 20, None);
        park_notify(&mut reactor, socket, &receiver, None);
        reactor.pending.remove(&older);
        REJECT_ARM.with(|reject| reject.set(true));
        reactor.finish_stream_op(ProcessId::new(10), socket, older, IoResult::Ok);
        REJECT_ARM.with(|reject| reject.set(false));
        assert!(reactor.pending.is_empty() && reactor.sends.is_empty());
        assert!(!reactor.handle_to_token.contains_key(&socket));
        for process in [&second, &receiver] {
            assert!(error_answer(process).is_some_and(|reason| reason != "closed"), "answered with the registration error");
        }
        assert!(error_answer(&first).is_none(), "the departing send keeps its own answer");
        crate::socket::remove(socket);
    }

    // Goal: an active read armed after the last send left is armed beside the
    // receive that took the registration, not in its place: the receive keeps
    // the token, and the readable edge reaches it and the reader both. The
    // delayed re-arm, and `once` or `true` set while the receive waits, all
    // go through the same path.
    #[test]
    fn active_reads_armed_after_the_last_send_leaves_keep_the_receive_registered() {
        use std::io::Write;
        let Some((mut reactor, socket, mut peer, receiver)) =
            notify_pair("active_reads_armed_after_the_last_send_leaves_keep_the_receive_registered") else { return };
        let sender = waiting_call(10);
        answers_reach_each(&[(9, &receiver), (10, &sender)]);
        let send = park_send(&mut reactor, socket, 10, 7, 32 << 20, None);
        let receive = park_notify(&mut reactor, socket, &receiver, None);
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Active;
            opts.controlling_pid = ProcessId::new(1);
        });
        reactor.handle_register_active(socket, ProcessId::new(1));
        let active = reactor.active_handle_to_token[&socket];
        let reader = read_all(peer.try_clone().unwrap(), 32 << 20);
        run_until(&mut reactor, |r| !r.pending.contains_key(&send), "the parked send never finished");
        reader.join().unwrap();
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&receive), "the receive took the registration");
        // The delayed re-arm and a second arming, both after the handoff.
        reactor.handle_register_active(socket, ProcessId::new(1));
        assert!(reactor.rearm_read(socket, active));
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&receive), "the arming left the receive registered");
        let reads = COUNTER_ACTIVE_READS_DONE.load(Ordering::Relaxed);
        peer.write_all(b"ping").unwrap();
        run_until(&mut reactor, |r| !r.pending.contains_key(&receive), "the receive never heard the peer");
        assert_eq!(receiver.io_ready.load(Ordering::SeqCst), crate::socket::passive_read::READY);
        assert!(COUNTER_ACTIVE_READS_DONE.load(Ordering::Relaxed) > reads, "the same edge reached the active reader");
        assert!(reactor.active_regs.contains_key(&active));
        crate::socket::remove(socket);
    }

    // Goal: a read interest the poller refuses is not recorded as armed: an
    // active reader that cannot be attached beside a parked send leaves no
    // registration or count, and one that cannot be re-armed is dropped,
    // while the send keeps its wait.
    #[test]
    fn a_refused_active_arm_leaves_no_reader_counted() {
        let Some((mut reactor, socket, _peer, _)) = notify_pair("a_refused_active_arm_leaves_no_reader_counted") else { return };
        let sender = waiting_call(10);
        answers_reach_each(&[(10, &sender)]);
        let send = park_send(&mut reactor, socket, 10, 7, 32 << 20, None);
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Active;
            opts.controlling_pid = ProcessId::new(1);
        });
        let before = PENDING_COUNT.load(Ordering::Relaxed);
        REJECT_ARM.with(|reject| reject.set(true));
        reactor.handle_register_active(socket, ProcessId::new(1));
        REJECT_ARM.with(|reject| reject.set(false));
        assert!(reactor.active_handle_to_token.is_empty() && reactor.active_regs.is_empty());
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), before, "no reader is counted as waiting");
        reactor.handle_register_active(socket, ProcessId::new(1));
        let active = reactor.active_handle_to_token[&socket];
        REJECT_ARM.with(|reject| reject.set(true));
        assert!(!reactor.rearm_read(socket, active));
        REJECT_ARM.with(|reject| reject.set(false));
        assert!(reactor.active_handle_to_token.is_empty() && reactor.active_regs.is_empty());
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), before, "the dropped reader is not counted");
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&send), "the send keeps its wait");
        crate::socket::remove(socket);
    }

    // Goal: a peer reset that reaches a socket while a send is parked and a
    // receive waits beside it is the receive's answer, whichever of the two
    // meets the kernel's pending error first.
    #[test]
    fn a_reset_beside_a_parked_send_is_the_receives_answer() {
        let Some((mut reactor, socket, peer, receiver)) = notify_pair("a_reset_beside_a_parked_send_is_the_receives_answer") else { return };
        let sender = waiting_call(10);
        answers_reach_each(&[(9, &receiver), (10, &sender)]);
        park_send(&mut reactor, socket, 10, 7, 32 << 20, None);
        let receive = park_notify(&mut reactor, socket, &receiver, None);
        crate::socket::passive_read::reset_by_peer(peer);
        run_until(&mut reactor, |r| !r.pending.contains_key(&receive), "the receive never heard the reset");
        assert!(matches!(resume_receive(&receiver),
            Some(IoResult::Err(e)) if e.kind() == io::ErrorKind::ConnectionReset));
        crate::socket::remove(socket);
    }

    // Goal: a process that exits while its send waits behind others on a
    // stalled socket is cancelled through the writer index: the queue keeps
    // the order of the sends that remain, and the index holds nothing for a
    // send that was answered or cancelled.
    #[test]
    fn an_exit_cancels_a_queued_send_through_the_writer_index() {
        let Some((mut reactor, socket, _peer, _)) = notify_pair("an_exit_cancels_a_queued_send_through_the_writer_index") else { return };
        let calls: Vec<_> = (10..14).map(waiting_call).collect();
        answers_reach_each(&calls.iter().enumerate().map(|(i, c)| (10 + i as u64, c)).collect::<Vec<_>>());
        let first = park_send(&mut reactor, socket, 10, 1, 32 << 20, None);
        let middle = park_send(&mut reactor, socket, 11, 2, 1 << 20, None);
        let third = park_send(&mut reactor, socket, 12, 3, 1 << 20, None);
        let last = park_send(&mut reactor, socket, 13, 4, 1 << 20, None);
        assert_eq!(reactor.send_sockets.len(), 4);
        reactor.cancel_for_pid(ProcessId::new(11));
        assert!(!reactor.pending.contains_key(&middle) && !reactor.send_sockets.contains_key(&ProcessId::new(11)));
        assert_eq!(reactor.sends[&socket].first(), Some(first), "the head keeps its wait");
        reactor.cancel_for_pid(ProcessId::new(10));
        assert_eq!(reactor.sends[&socket].first(), Some(third), "the next send in arrival order is promoted");
        assert_eq!(reactor.handle_to_token.get(&socket), Some(&third));
        reactor.cancel_for_pid(ProcessId::new(13));
        assert!(reactor.pending.contains_key(&third) && !reactor.pending.contains_key(&last));
        assert_eq!(reactor.send_sockets.keys().copied().collect::<Vec<_>>(), vec![ProcessId::new(12)]);
        crate::socket::remove(socket);
    }

    // Goal: a send behind the first leaves by a direct lookup, and the sends
    // that remain are served in the order they parked, whatever their tokens.
    // The tokens are scrambled, so a queue keyed by token would serve a
    // different head.
    #[test]
    fn sends_removed_from_the_middle_keep_their_order() {
        let tokens: Vec<Token> = [50, 7, 31, 2, 19].into_iter().map(Token).collect();
        let mut sends = Sends::new(tokens[0], None);
        for token in &tokens[1..] {
            sends.push(*token);
        }
        assert_eq!(sends.first(), Some(tokens[0]));
        for gone in [tokens[3], tokens[1], tokens[3]] {
            sends.remove(gone);
        }
        let mut served = Vec::new();
        for _ in 0..tokens.len() {
            let Some(first) = sends.first() else { break };
            served.push(first);
            sends.remove(first);
        }
        assert_eq!(served, vec![Token(50), Token(31), Token(19)]);
        assert!(sends.first().is_none() && sends.order.is_empty());
    }

    #[test]
    fn expired_receive_releases_registration_and_preserves_prefix() {
        if isolate_active_registration("expired_receive_releases_registration_and_preserves_prefix") { return; }
        let (_handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        use std::io::Write;
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(token, PendingOp::Recv {
            pid: ProcessId::new(1), stream_handle: socket, kind: ReceiveKind::Available, buf: Vec::new(), deadline: Some(Instant::now()),
        });
        assert!(reactor.pending.contains_key(&token));
        reactor.expire_waits(Instant::now());
        assert!(reactor.pending.is_empty());
        assert!(!reactor.handle_to_token.contains_key(&socket));
        reactor.register_pending(token, PendingOp::Recv {
            pid: ProcessId::new(1), stream_handle: socket, kind: ReceiveKind::Exact(4),
            buf: Vec::new(), deadline: None,
        });
        peer.write_all(b"ab").unwrap();
        let mut events = Events::with_capacity(8);
        reactor.poll.poll(&mut events, Some(Duration::from_secs(3))).unwrap();
        assert!(events.iter().any(|event| event.token() == token));
        reactor.handle_event(token);
        let Some(PendingOp::Recv { kind: ReceiveKind::Exact(4), buf, deadline, .. }) = reactor.pending.get_mut(&token) else {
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
        reactor.register_pending(token, PendingOp::Recv {
            pid: ProcessId::new(1), stream_handle: socket, kind: ReceiveKind::Available, buf: Vec::new(), deadline: None,
        });
        assert!(reactor.pending.contains_key(&token));
        peer.write_all(b"cd").unwrap();
        reactor.poll.poll(&mut events, Some(Duration::from_secs(3))).unwrap();
        assert!(events.iter().any(|event| event.token() == token));
        reactor.handle_event(token);
        assert!(reactor.pending.is_empty());
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);
        crate::socket::remove(socket);
    }

    #[test]
    fn canceled_passive_line_read_preserves_prefix() {
        if crate::socket::isolate_socket_test("reactor::tests::canceled_passive_line_read_preserves_prefix") {
            return;
        }
        use std::io::Write;
        let (_handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let reader = ProcessId::new(1);
        let token = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(token, PendingOp::Recv {
            pid: reader,
            kind: ReceiveKind::Line,
            stream_handle: socket,
            buf: Vec::new(),
            deadline: None,
        });
        peer.write_all(b"STATUS\r").unwrap();
        drive_until(&mut reactor, |r| {
            matches!(r.pending.get(&token), Some(PendingOp::Recv { kind: ReceiveKind::Line, buf, .. }) if buf == b"STATUS\r")
        });

        // The socket stays open when a reader other than the owner exits.
        reactor.cancel_for_pid(reader);
        let mut bytes = [0; 7];
        let received = crate::socket::recv_into(socket, &mut bytes);
        assert!(crate::socket::remove(socket));
        assert_eq!(received.unwrap(), 7);
        assert_eq!(&bytes, b"STATUS\r");
    }

    #[test]
    fn active_registration_is_pending_until_published() {
        if isolate_active_registration("active_registration_is_pending_until_published") { return; }
        let (handle, mut reactor) = active_registration_fixture();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        queue_active(&handle, socket);
        assert!(handle.has_pending(), "queued active registration must prevent termination");
        let mut observed = false;
        reactor.drain_commands_with(|r| {
            assert!(r.cmd_rx.is_empty());
            assert!(r.active_regs.is_empty());
            assert_eq!(PENDING_COUNT.load(Ordering::Acquire), 0);
            assert!(handle.has_pending(), "dequeued registration must stay pending during processing");
            observed = true;
        });
        assert!(observed, "observe the actual drain loop before handler publication");
        assert_eq!(reactor.active_regs.len(), 1);
        assert!(handle.has_pending(), "live registration must take over pending ownership");
        // Re-registering the same socket must not leave a second live entry.
        queue_active(&handle, socket);
        reactor.drain_commands();
        assert_eq!(reactor.active_regs.len(), 1);
        reactor.handle_deregister_active(socket);
        assert!(!handle.has_pending(), "deregistration must release all registration work");
        crate::socket::remove(socket);
    }

    #[test]
    fn active_registration_failures_release_pending_work() {
        if isolate_active_registration("active_registration_failures_release_pending_work") { return; }
        let (handle, mut reactor) = active_registration_fixture();
        let gone = crate::socket::SocketHandle::try_from_raw((1 << 32) | 123).unwrap();
        queue_active(&handle, gone);
        assert!(handle.has_pending(), "failed registration is pending until handled");
        reactor.drain_commands();
        assert!(reactor.active_regs.is_empty());
        assert!(!handle.has_pending(), "missing socket must not retain pending work");
        handle.register_op(PendingOp::Recv { pid: ProcessId::new(1), stream_handle: gone, kind: ReceiveKind::Available, buf: Vec::new(), deadline: None });
        assert!(handle.has_pending(), "ordinary registrations share the same queue handoff");
        drop(reactor.cmd_rx.try_recv().unwrap());
        assert!(!handle.has_pending());
        handle.cancel_for_pid(ProcessId::new(1));
        assert!(!handle.has_pending(), "cleanup alone does not create a wake source");
        reactor.drain_commands();
        queue_active(&handle, gone);
        let command = reactor.cmd_rx.try_recv().unwrap();
        assert!(handle.has_pending());
        drop(command); // discarded before processing
        assert!(!handle.has_pending());
        drop(reactor); // failed channel send must also release ownership
        for _ in 0..100 {
            queue_active(&handle, gone);
            assert!(!handle.has_pending(), "disconnected receiver must not leak pending work");
        }
    }

    #[test]
    fn active_registration_clones_keep_each_command_alive() {
        if isolate_active_registration("active_registration_clones_keep_each_command_alive") { return; }
        let (handle, mut reactor) = active_registration_fixture();
        let other = handle.clone();
        let gone = crate::socket::SocketHandle::try_from_raw((1 << 32) | 123).unwrap();
        queue_active(&handle, gone);
        queue_active(&other, gone);
        let first = reactor.cmd_rx.try_recv().unwrap();
        let second = reactor.cmd_rx.try_recv().unwrap();
        assert!(handle.has_pending(), "clones must share queued registration ownership");
        drop(first);
        assert!(other.has_pending(), "dropping one command must not release another");
        drop(second);
        assert!(!handle.has_pending());
        handle.shutdown();
        queue_active(&other, gone);
        reactor.drain_commands(); // returns on Shutdown, leaving registration queued
        assert!(handle.has_pending());
        drop(reactor);
        assert!(!other.has_pending(), "receiver shutdown must release undrained commands");
    }

    // Goal: the poll waits no longer than the first deadline of a call
    // waiting for a socket's slot, counted from when the bound is taken, so
    // the timer runs at that deadline and not at the loop's longest wait,
    // which applies while no deadline comes sooner.
    #[test]
    fn a_turn_deadline_bounds_the_poll() {
        let (_handle, mut reactor) = active_registration_fixture();
        let now = Instant::now();
        let socket = crate::socket::SocketHandle::try_from_raw((1 << 32) | 7).unwrap();
        reactor.turn_deadlines.set(socket, Some((now + Duration::from_millis(30), std::sync::Weak::new())));
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(30));
        assert_eq!(reactor.poll_timeout(now + Duration::from_millis(40)), Duration::ZERO);
        reactor.turn_deadlines.set(socket, Some((now + Duration::from_secs(1), std::sync::Weak::new())));
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(100));
        reactor.turn_deadlines.set(socket, None);
        assert_eq!(reactor.poll_timeout(now), Duration::from_millis(100));
    }

    // NERA-42: neither a queued nor a wake-delivered Shutdown may poll again.
    #[test]
    fn shutdown_never_repolls() {
        for queued in [true, false] {
            let (handle, mut reactor) = active_registration_fixture();
            if queued { handle.shutdown(); }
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
                .args(["--exact", "reactor::tests::concurrent_accepts_preserve_waiters", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr));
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
            active_regs: HashMap::new(),
            active_handle_to_token: HashMap::new(),
            pending_wakes: 0,
            turn_deadlines: TurnDeadlines::default(),
            sends: HashMap::new(),
            send_sockets: HashMap::new(),
        };
        let listener = crate::socket::listen(std::net::Ipv4Addr::LOCALHOST, 0, crate::socket::DEFAULT_LISTEN_BACKLOG).unwrap();
        let port = crate::socket::local_port(listener).unwrap();
        let first = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        let second = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        reactor.register_pending(first, PendingOp::Accept { pid: crate::process::ProcessId::new(41), listener_handle: listener });
        reactor.register_pending(second, PendingOp::Accept { pid: crate::process::ProcessId::new(42), listener_handle: listener });
        // No client exists yet: both requests must remain pending, in order.
        assert!(matches!(reactor.pending.get(&first), Some(PendingOp::Accept { pid, .. }) if *pid == ProcessId::new(41)),
            "a second accept must not discard the first suspended process");

        let _client1 = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        drive_until(&mut reactor, |r| !matches!(r.pending.get(&first), Some(PendingOp::Accept { pid, .. }) if *pid == ProcessId::new(41)));
        assert!(matches!(reactor.pending.get(&first), Some(PendingOp::Accept { pid, .. }) if *pid == ProcessId::new(42)),
            "accepting one connection must leave the next waiter registered");
        let _client2 = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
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
            let _client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            drive_until(&mut reactor, |r| r.pending.get(&token).is_none_or(|op| op.pid() != pid));
            crate::socket::remove_all_for_pid(pid);
        }
        assert!(reactor.pending.is_empty());
        assert!(reactor.accept_waiters.is_empty());
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);

        // Cancelling a head must also serve a connection already ready for
        // the next waiter, without needing a new edge on the listener.
        enqueue_acceptors(&mut reactor, listener, &[crate::process::ProcessId::new(51), crate::process::ProcessId::new(52)]);
        let _client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        reactor.cancel_for_pid(crate::process::ProcessId::new(51));
        drive_until(&mut reactor, |r| r.pending.is_empty());
        assert!(reactor.accept_waiters.is_empty());
        assert_eq!(PENDING_COUNT.load(Ordering::Relaxed), 0);

        // Closing the listener must discard the entire queue, not retain
        // stale waiters to be revived by a future registration.
        enqueue_acceptors(&mut reactor, listener, &[crate::process::ProcessId::new(61), crate::process::ProcessId::new(62), crate::process::ProcessId::new(63)]);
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
                active_regs: HashMap::new(),
                active_handle_to_token: HashMap::new(),
                pending_wakes: 0,
                turn_deadlines: TurnDeadlines::default(),
                sends: HashMap::new(),
            send_sockets: HashMap::new(),
            };
            for listener in 0..listeners {
                let handle = crate::socket::SocketHandle::try_from_raw((1 << 32) | listener as u64).unwrap();
                let token = Token(listener + 1);
                // Heads are never cancelled: no socket access or changes to
                // the global PENDING_COUNT are needed by this measurement.
                reactor.pending.insert(token, PendingOp::Accept {
                    pid: ProcessId::new(ProcessId::MAX - handle.as_raw()),
                    listener_handle: handle,
                });
                reactor.handle_to_token.insert(handle, token);
            }
            for pid in 1..=waiters {
                reactor.accept_waiters.push(crate::socket::SocketHandle::try_from_raw((1 << 32) | (pid % listeners) as u64).unwrap(), crate::process::ProcessId::new(pid as u64));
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
                            "middle" => reactor.cancel_for_pid(crate::process::ProcessId::new((waiters / 2) as u64)),
                            _ => {
                                // Odd stride permutes every PID exactly once
                                // for these power-of-two queue sizes.
                                for i in 0..waiters {
                                    let pid = (i * (waiters / 2 + 1)) % waiters + 1;
                                    reactor.cancel_for_pid(std::hint::black_box(crate::process::ProcessId::new(pid as u64)));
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
                            assert!(!reactor.accept_waiters.contains(crate::process::ProcessId::new((waiters / 2) as u64)));
                        }
                        if sample != 0 { elapsed.push(duration); }
                    }
                    elapsed.sort_unstable();
                    let median = elapsed[elapsed.len() / 2].as_secs_f64() * 1e6;
                    let p95 = elapsed[(elapsed.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1e6;
                    let cancellations = if scenario == "burst" { waiters } else { 1 };
                    println!("{waiters},{listeners},{scenario},{cancellations},{median:.3},{p95:.3}");
                }
            }
        }
    }

    fn enqueue_acceptors(reactor: &mut IoReactor, listener: crate::socket::SocketHandle, pids: &[ProcessId]) -> Token {
        let first = Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
        for (i, &pid) in pids.iter().enumerate() {
            let token = if i == 0 { first } else { Token(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)) };
            reactor.register_pending(token, PendingOp::Accept { pid, listener_handle: listener });
        }
        first
    }

    fn drive_until(reactor: &mut IoReactor, done: impl Fn(&IoReactor) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut events = Events::with_capacity(16);
        while !done(reactor) {
            assert!(std::time::Instant::now() < deadline, "socket did not reach the expected reactor state");
            reactor.poll.poll(&mut events, Some(std::time::Duration::from_millis(10))).unwrap();
            for event in events.iter() {
                reactor.handle_event(event.token());
            }
        }
    }

    #[test]
    fn token_allocation_is_monotonic() {
        let a = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        let b = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        assert!(b > a);
    }
}
