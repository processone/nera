//! Work-stealing scheduler for Erlang processes.
//!
//! The scheduler maintains a global injector queue for newly spawned
//! processes and per-worker local deques. Workers first try their own
//! deque, then steal from the global injector, and finally steal from
//! random peers.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use crossbeam_deque::{Injector, Steal, Stealer, Worker};
use crossbeam_queue::SegQueue;
use dashmap::DashMap;
use parking_lot::{Condvar, Mutex, RwLock};

use std::collections::HashSet;

use crate::io_pool::IoPool;
use crate::process::{
    MonitorRef, Process, ProcessEntry, ProcessId, ProcessState, ProcessStatus, RuntimeProcessGuard,
    WaitReason, ASTATUS_EXITED, ASTATUS_IO_WAIT, ASTATUS_READY, ASTATUS_RUNNING, ASTATUS_WAITING,
    REDUCTION_LIMIT, STATUS_EXCEPTION, STATUS_HIBERNATE, STATUS_IO_WAIT, STATUS_OK,
    STATUS_RECEIVE_WAIT, STATUS_YIELD,
};
#[cfg(reactor_supported)]
use crate::reactor::ReactorHandle;
use crate::timer::TimerWheel;

// ---------------------------------------------------------------------------
// Global scheduler reference for FFI access
// ---------------------------------------------------------------------------

static GLOBAL_SCHEDULER: OnceLock<Arc<SchedulerHandle>> = OnceLock::new();
static INITIAL_PROCESS: OnceLock<(Arc<crate::process::AtomicProcessId>, Arc<AtomicBool>)> =
    OnceLock::new();

pub(crate) fn reset_initial_process(pid: ProcessId) {
    if let Some((initial, crashed)) = INITIAL_PROCESS.get() {
        initial.store(pid, Ordering::SeqCst);
        crashed.store(false, Ordering::SeqCst);
    }
}

thread_local! {
    /// The worker_id of the currently running worker thread, or `u8::MAX`
    /// on non-worker threads (reactor, timer, I/O pool, FFI at startup).
    /// Set by `worker_loop` on entry; read by `dispatch_to_worker` to
    /// choose between same-worker inbox push (cache-hot, no unpark) and
    /// cross-worker injector push (any worker can take the work).
    pub(crate) static CURRENT_WORKER: std::cell::Cell<u8> = const { std::cell::Cell::new(u8::MAX) };
}

/// One bit per worker, set while the worker is about to sleep in `park`.
///
/// A producer that has queued work claims a bit with `claim` and unparks that
/// worker. An idle worker sleeps until woken unless a runnable process may be
/// queued out of its sight, so this wake is how it takes new work. `claim`
/// clears the bit, so two claims never pick the same worker. The extra wakes
/// of a batch, from the timer thread or the reactor, do not claim and leave
/// the bit set, so a later claim can pick a worker they already woke; see
/// `wake_parked_batch`.
pub(crate) struct ParkedWorkers {
    words: Vec<AtomicU64>,
    /// One bit per worker a batch has unparked that has not left its park,
    /// so that the next batch wakes another.
    woken: Vec<AtomicU64>,
    /// Idle workers in a timed park, polling to steal. While one polls, a
    /// worker whose process used its slice leaves the work behind it to the
    /// poller: work a woken worker cannot reach, such as a busy worker's
    /// inbox, then costs one wake per poll, not one per slice.
    polling: AtomicUsize,
    /// Set by `request_check`; a worker does not sleep until woken while it is
    /// set, but checks for termination first.
    check_requested: AtomicBool,
}

impl ParkedWorkers {
    pub(crate) fn new(num_workers: usize) -> Self {
        let mask = || {
            (0..num_workers.div_ceil(64).max(1))
                .map(|_| AtomicU64::new(0))
                .collect()
        };
        Self {
            words: mask(),
            woken: mask(),
            polling: AtomicUsize::new(0),
            check_requested: AtomicBool::new(false),
        }
    }

    /// Workers marked as sleeping. A hint: a stale count only delays or adds
    /// one wake.
    fn sleeping(&self) -> usize {
        self.words
            .iter()
            .map(|word| word.load(Ordering::Relaxed).count_ones() as usize)
            .sum()
    }

    /// Whether a sleeper should be woken for work no awake worker is free to
    /// take, such as a process behind a busy worker's process on its deque:
    /// more processes are runnable than workers are awake, and no idle worker
    /// polls to steal it. A runnable count includes the processes being run.
    fn sleeper_needed(&self, runnable_count: &AtomicI64, num_workers: usize) -> bool {
        let sleeping = self.sleeping();
        sleeping > 0
            && self.polling.load(Ordering::Relaxed) == 0
            && runnable_count.load(Ordering::Relaxed) > num_workers.saturating_sub(sleeping) as i64
    }

    /// Clear a check request before reading the runnable count and what
    /// `should_terminate` reads; see `request_check`.
    fn take_check_request(&self) {
        self.check_requested.store(false, Ordering::SeqCst);
        // Pairs with the fence in `request_check`. Either the requester reads
        // the runnable count this worker's last process left, or this worker's
        // reads below see the requester's change.
        std::sync::atomic::fence(Ordering::SeqCst);
    }

    /// SeqCst pairs with the fence in `wake_parked`: a worker that sets its bit
    /// and then rechecks the queues cannot miss a push whose producer saw the
    /// bit clear.
    pub(crate) fn mark(&self, worker: usize) {
        self.woken[worker / 64].fetch_and(!(1 << (worker % 64)), Ordering::SeqCst);
        self.words[worker / 64].fetch_or(1 << (worker % 64), Ordering::SeqCst);
    }

    pub(crate) fn unmark(&self, worker: usize) {
        self.words[worker / 64].fetch_and(!(1 << (worker % 64)), Ordering::SeqCst);
        self.woken[worker / 64].fetch_and(!(1 << (worker % 64)), Ordering::SeqCst);
    }

    fn set_woken(&self, worker: usize) {
        self.woken[worker / 64].fetch_or(1 << (worker % 64), Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn is_marked(&self, worker: usize) -> bool {
        self.words[worker / 64].load(Ordering::SeqCst) & (1 << (worker % 64)) != 0
    }

    /// Marked workers no batch has woken, lowest first, leaving their bits
    /// set.
    fn unwoken(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(index, word)| {
            let mut bits = word.load(Ordering::SeqCst) & !self.woken[index].load(Ordering::SeqCst);
            std::iter::from_fn(move || {
                (bits != 0).then(|| {
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    index * 64 + bit
                })
            })
        })
    }

    /// Clear and return one marked worker, if any.
    pub(crate) fn claim(&self) -> Option<usize> {
        self.claim_among(|_| u64::MAX)
    }

    /// `claim`, but only a worker no batch has woken.
    fn claim_unwoken(&self) -> Option<usize> {
        self.claim_among(|index| !self.woken[index].load(Ordering::SeqCst))
    }

    /// Clear and return one marked worker that `allowed`, a mask per word,
    /// lets through.
    fn claim_among(&self, allowed: impl Fn(usize) -> u64) -> Option<usize> {
        for (index, word) in self.words.iter().enumerate() {
            let mut bits = word.load(Ordering::SeqCst);
            loop {
                let candidates = bits & allowed(index);
                if candidates == 0 {
                    break;
                }
                let bit = candidates.trailing_zeros() as usize;
                match word.compare_exchange(
                    bits,
                    bits & !(1 << bit),
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => return Some(index * 64 + bit),
                    Err(current) => bits = current,
                }
            }
        }
        None
    }
}

/// Unpark up to `count` parked workers, never more than the worker count.
/// The caller has already queued the work these workers will look for.
pub(crate) fn wake_parked(
    parked: &ParkedWorkers,
    threads: &[OnceLock<thread::Thread>],
    count: usize,
) {
    // Orders the caller's queue push before reading the parked bits.
    std::sync::atomic::fence(Ordering::SeqCst);
    for _ in 0..count.min(threads.len()) {
        let Some(worker) = parked.claim() else { return };
        unpark_worker(threads, worker);
    }
}

#[cfg(test)]
thread_local! {
    /// While a test records (`unparks_of`), the workers this thread's wakes
    /// unparked, in order. An unpark leaves nothing a test can read on the
    /// thread it wakes, and a batch's unclaimed wakes leave the parked mask as
    /// it was, so tests that count wakes read this. Off otherwise, so the
    /// worker, timer and reactor threads of other tests keep no record.
    static UNPARKED: std::cell::RefCell<Option<Vec<usize>>> = const { std::cell::RefCell::new(None) };
}

fn unpark_worker(threads: &[OnceLock<thread::Thread>], worker: usize) {
    if let Some(thread) = threads.get(worker).and_then(|t| t.get()) {
        #[cfg(test)]
        UNPARKED.with(|unparked| {
            if let Some(unparked) = unparked.borrow_mut().as_mut() {
                unparked.push(worker);
            }
        });
        thread.unpark();
    }
}

/// Wake one parked worker per process in a batch of `count` the caller has
/// queued, never more than have marked themselves parked.
///
/// A batch skips the workers an earlier batch woke that are still in their
/// park, so that batches close together get one worker up per process: waking
/// the same ones again left the later batch's processes waiting behind the
/// earlier one's, for as long as a native call lasts. One worker is claimed,
/// as any other single wake does, and from a woken one if no other sleeps, so
/// a batch always wakes a sleeper when there is one. The rest are unparked and keep
/// their bits until they leave their park: a wake that the first workers pass
/// along the chain in `worker_loop` while these are still waking lands on one
/// of them instead of on a worker still asleep. Claiming them all sent those passed-along wakes
/// to sleepers, which found the batch already taken: 16 processes on 1 ms
/// receive timeouts took about 19 wakes a round on Linux, more context
/// switches than waking every worker, and 16 passive receives the reactor
/// made ready together took 1.76 context switches each on macOS instead of
/// 1.44. A wake from elsewhere in the same window, which claims as
/// `wake_parked` does, can also land on a worker that is already waking; that
/// worker still rechecks the queues, so the work waits for it instead of for a
/// fresh one, and is never lost.
pub(crate) fn wake_parked_batch(
    parked: &ParkedWorkers,
    threads: &[OnceLock<thread::Thread>],
    count: usize,
) {
    if count == 0 {
        return;
    }
    // Orders the caller's queue pushes before reading the parked bits.
    std::sync::atomic::fence(Ordering::SeqCst);
    let wake = |worker| {
        parked.set_woken(worker);
        unpark_worker(threads, worker);
    };
    if let Some(worker) = parked.claim_unwoken().or_else(|| parked.claim()) {
        wake(worker);
    }
    parked.unwoken().take(count - 1).for_each(wake);
}

/// Wake one sleeping worker of the process-wide scheduler for a process just
/// queued on its injector.
pub(crate) fn wake_one_worker() {
    if let Some(sched) = global_scheduler() {
        sched.wake_one();
    }
}

/// Ask one sleeping worker to check for termination again. A thread that is
/// not a worker calls this after a change to what `should_terminate` reads
/// that queued no process, such as the last pending timer firing for a process
/// that is gone: otherwise no worker wakes to see that every process is
/// blocked, and the program never ends.
fn request_check(
    parked: &ParkedWorkers,
    threads: &[OnceLock<thread::Thread>],
    runnable_count: &AtomicI64,
) {
    // Orders the caller's change before the read of the runnable count.
    std::sync::atomic::fence(Ordering::SeqCst);
    // The worker running a runnable process checks when it next has nothing
    // to run.
    if runnable_count.load(Ordering::Relaxed) > 0 {
        return;
    }
    // With the worker's bit-then-request reads in `park_if_idle`: either this
    // wake finds the bit, or the worker sees the request and does not sleep.
    parked.check_requested.store(true, Ordering::SeqCst);
    wake_parked(parked, threads, 1);
}

/// `request_check` on the process-wide scheduler.
#[cfg(reactor_supported)]
pub(crate) fn request_idle_check() {
    if let Some(sched) = global_scheduler() {
        request_check(&sched.parked, &sched.worker_threads, &sched.runnable_count);
    }
}

/// The worker loop's `park`: `None` sleeps until unparked.
fn park_thread(timeout: Option<Duration>) {
    match timeout {
        Some(timeout) => thread::park_timeout(timeout),
        None => thread::park(),
    }
}

/// Publish that `worker_id` is about to sleep, then recheck the queues, and
/// park only if they are still empty. Returns whether it parked. With no
/// `timeout` the worker sleeps until a wake unparks it, so it also stays awake
/// while a termination check is requested.
///
/// The bit comes first: a producer that queued work before the bit was set is
/// seen by the recheck, and one that queues after sees the bit and unparks the
/// worker (an unpark before `park` leaves a token, so it is not lost). Every
/// sleep in the worker loop goes through here.
fn park_if_idle(
    parked: &ParkedWorkers,
    worker_id: usize,
    queues_empty: impl Fn() -> bool,
    park: &impl Fn(Option<Duration>),
    timeout: Option<Duration>,
) -> bool {
    parked.mark(worker_id);
    let idle =
        queues_empty() && (timeout.is_some() || !parked.check_requested.load(Ordering::SeqCst));
    if idle {
        park(timeout);
    }
    parked.unmark(worker_id);
    idle
}

/// A handle to the scheduler internals that FFI functions can use.
/// This is a separate struct that shares the same underlying data.
pub struct SchedulerHandle {
    pub injector: Arc<Injector<Arc<ProcessEntry>>>,
    pub process_table: Arc<ProcessRegistry>,
    pub(crate) next_pid: Arc<crate::process::ProcessIdAllocator>,
    /// Count of runnable (Ready/Running) processes. Atomically updated
    /// whenever a process transitions to/from Ready/Running state.
    /// When this reaches 0 and stays 0, the scheduler can terminate.
    pub runnable_count: Arc<AtomicI64>,
    /// Count of alive (non-exited) processes. Used by `should_terminate()`
    /// to short-circuit the full table scan when all processes have exited.
    pub alive_count: Arc<AtomicI64>,
    /// Registered process names: atom_id -> pid.
    pub registered_names: Arc<RwLock<HashMap<u32, ProcessId>>>,
    /// Timer wheel for efficient receive...after timeout management.
    pub timer_wheel: Arc<TimerWheel>,
    /// Condvar to wake idle worker threads when new work is available.
    /// Kept for the legacy path (timer wakes, shutdown broadcast).
    pub worker_notify: Arc<(Mutex<()>, Condvar)>,
    /// I/O thread pool for async blocking I/O operations.
    pub io_pool: Arc<IoPool>,
    /// Event-driven I/O reactor (epoll/kqueue/IOCP) for TCP operations.
    #[cfg(reactor_supported)]
    pub reactor: ReactorHandle,
    /// Phase 8: per-worker lock-free inboxes for direct dispatch. Index
    /// matches worker_id. Producers push ready `ProcessEntry`s here;
    /// the owning worker drains into its local deque.
    pub worker_inboxes: Arc<Vec<Arc<SegQueue<Arc<ProcessEntry>>>>>,
    /// Number of workers — used by dispatchers for round-robin.
    pub num_workers: usize,
    /// Phase 8: per-worker Thread handles for targeted `unpark()`.
    /// Pre-allocated with `num_workers` OnceLock entries; each is filled
    /// after the corresponding worker thread is spawned (OnceLock is
    /// interior-mutable). Dispatchers read from here to unpark a
    /// specific worker without a shared condvar.
    pub worker_threads: Arc<Vec<OnceLock<thread::Thread>>>,
    /// Phase 8: round-robin counter for dispatching unhomed processes.
    /// Wraps at `num_workers`. Relaxed ordering is fine — slight
    /// over-dispatch to one worker is harmless; work stealing rebalances.
    pub dispatch_rr: AtomicU32,
    /// Workers about to sleep; see `ParkedWorkers`.
    pub(crate) parked: Arc<ParkedWorkers>,
}

impl SchedulerHandle {
    /// Unpark a sleeping worker for each of `count` processes already queued
    /// on the injector, as a timer batch does; see `wake_parked_batch`.
    pub(crate) fn wake_workers(&self, count: usize) {
        wake_parked_batch(&self.parked, &self.worker_threads, count);
    }

    /// Wake one sleeping worker for a process just queued on the injector on
    /// its own, outside any batch.
    pub(crate) fn wake_one(&self) {
        wake_parked(&self.parked, &self.worker_threads, 1);
    }

    /// Allocate a unique encodable PID, failing closed on domain exhaustion.
    #[inline]
    pub fn next_pid(&self) -> ProcessId {
        self.next_pid.next()
    }

    #[inline]
    pub fn try_next_pid(&self) -> Option<ProcessId> {
        self.next_pid.try_next()
    }

    /// Dispatch a ready process to a worker. Hybrid policy:
    ///
    /// 1. **Non-worker caller** (reactor, timer, I/O pool, FFI at
    ///    startup): push to target's inbox + targeted unpark — fast
    ///    wake of a parked worker for async events.
    /// 2. **Worker caller, same-worker affinity** (target.last_worker
    ///    == current): push to the local inbox, no unpark (this
    ///    thread IS that worker and is running). Drains on next slice.
    /// 3. **Worker caller, cross-worker, sender's inbox non-empty**
    ///    (parallel load): inbox + targeted unpark of the target
    ///    worker — matches commit-3's fast-wake path for onecached
    ///    workloads with many concurrent ready procs.
    /// 4. **Worker caller, sender's inbox empty**: push to the global
    ///    injector. For a process homed on a different worker, also
    ///    wake one sleeper so progress does not depend on the sender
    ///    ending its slice.
    pub fn dispatch_to_worker(&self, entry: Arc<ProcessEntry>) {
        // Guard: no workers or no inboxes (stale handle from tests).
        if self.num_workers == 0 || self.worker_inboxes.is_empty() {
            self.injector.push(entry);
            let (ref _lock, ref cvar) = *self.worker_notify;
            cvar.notify_one();
            return;
        }

        let current = CURRENT_WORKER.with(|c| c.get());
        let home = entry.last_worker.load(Ordering::Relaxed);
        let homed = home < self.num_workers as u8;

        if current != u8::MAX {
            // Called from a running worker.
            if homed && home == current {
                // Same-worker affinity — push to the local inbox. The
                // worker is running; it will drain the inbox on the
                // next scheduler pickup. No unpark needed.
                self.worker_inboxes[current as usize].push(entry);
                return;
            }
            // Cross-worker (or unhomed). Two distinct regimes, chosen
            // by local queue pressure on the sender's worker:
            //
            // - **Parallel load** (sender's inbox has pending items):
            //   the reactor / other producers are actively feeding the
            //   sender's worker; workers won't go idle soon and won't
            //   work-steal from the injector in time. Dispatch to the
            //   target's inbox + targeted unpark — matches the
            //   commit-3 fast-wake path for onecached-style workloads.
            //
            // - **Sender's inbox empty**: leave the process on the injector
            //   so any worker can take it, including the sender after its
            //   next slice boundary.
            //
            // This check is a fast atomic read on the SegQueue head —
            // cheap enough for the hot send-message path.
            let sender_busy = !self.worker_inboxes[current as usize].is_empty();
            if sender_busy {
                let target = if homed {
                    home as usize
                } else {
                    self.dispatch_rr.fetch_add(1, Ordering::Relaxed) as usize % self.num_workers
                };
                self.worker_inboxes[target].push(entry);
                if let Some(t) = self.worker_threads.get(target).and_then(|o| o.get()) {
                    t.unpark();
                }
            } else {
                self.injector.push(entry);
                // A sender can stay inside a native call without yielding.
                // Waking a sleeper can cost a context switch per message hop;
                // do not add that cost to unhomed spawns.
                if homed {
                    self.wake_one();
                }
            }
            return;
        }

        // Non-worker caller: reactor / timer / FFI startup. Target the
        // process's home worker directly and unpark it; this is the
        // Phase 8 commit 2/3 fast-wake path for async dispatch.
        let target = if homed {
            home as usize
        } else {
            self.dispatch_rr.fetch_add(1, Ordering::Relaxed) as usize % self.num_workers
        };
        self.worker_inboxes[target].push(entry);
        if let Some(t) = self.worker_threads.get(target).and_then(|o| o.get()) {
            t.unpark();
        } else {
            let (ref _lock, ref cvar) = *self.worker_notify;
            cvar.notify_one();
        }
    }
}

/// Set the global scheduler handle. Called once during runtime init.
pub fn set_global_scheduler(handle: Arc<SchedulerHandle>) {
    let _ = GLOBAL_SCHEDULER.set(handle);
}

/// Get the global scheduler handle. Returns None if not yet initialized.
pub fn global_scheduler() -> Option<&'static Arc<SchedulerHandle>> {
    GLOBAL_SCHEDULER.get()
}

#[derive(Default)]
pub struct ProcessRegistry {
    entries: DashMap<ProcessId, Arc<ProcessEntry>>,
    // Store IDs, not entries: neither the route nor the ordinary send cache
    // owns a process on behalf of an alias.
    reply_aliases: DashMap<MonitorRef, ProcessId>,
}

impl std::ops::Deref for ProcessRegistry {
    type Target = DashMap<ProcessId, Arc<ProcessEntry>>;

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl ProcessRegistry {
    pub(crate) fn open_reply_alias(&self, reference: MonitorRef, owner: ProcessId) {
        self.reply_aliases.insert(reference, owner);
    }

    pub(crate) fn close_reply_alias(&self, reference: MonitorRef) {
        self.reply_aliases.remove(&reference);
    }

    #[cfg(test)]
    fn active_reply_aliases(&self) -> usize {
        self.reply_aliases.len()
    }

    pub(crate) fn reply_alias_owner(&self, reference: MonitorRef) -> Option<ProcessId> {
        self.reply_aliases.get(&reference).map(|route| *route)
    }

    pub(crate) fn admit_alias_reply(
        &self,
        reference: MonitorRef,
        owner: ProcessId,
        entry: &ProcessEntry,
        fragment: crate::message::MessageFragment,
    ) -> bool {
        // Revocation and the push share this shard lock. Resolving the PID,
        // copying the message and waking the owner must all happen outside it.
        let Some(route) = self.reply_aliases.get(&reference) else {
            return false;
        };
        if *route != owner {
            return false;
        }
        entry.inbox.push(fragment);
        drop(route);
        true
    }
}

/// Shared process registry used by the scheduler and worker threads.
type ProcessTable = Arc<ProcessRegistry>;

// ---------------------------------------------------------------------------
// Worker instrumentation
// ---------------------------------------------------------------------------

/// Per-worker counters used for dispatch-overhead instrumentation.
///
/// Printed on shutdown when `NERA_SCHED_STATS=1`. The key ratio is
/// `pops / parks`: work items processed per actual condvar wait. A high
/// ratio (≫1) means parking amortizes across many dispatches; a low
/// ratio (~1) means every op pays the park/unpark cost.
///
/// Phase 7 addition (2026-04-15): `park_ns_total` measures the
/// cumulative wall time spent inside the `cvar.wait_for` call.
/// Combined with `parks`, this yields the **average park duration**
/// (`park_ns_total / parks`), which distinguishes two very different
/// bottleneck shapes that both show up as "60% of worker wall in
/// `ThreadParker`" in a samply profile:
///
/// - **Many short parks** → per-op dispatch overhead dominates.
///   Fix: reduce park *count* by amortising dispatch (worker-local
///   direct dispatch, spin-before-park on the post-slice path).
/// - **Few long parks** → OS cvar/schedule latency dominates.
///   Fix: reduce park *cost* via direct-handoff mechanisms (futex,
///   per-worker parker, etc.) or eliminate parks entirely.
///
/// Phase 8 addition (2026-04-15): `spin_rescues` counts pops that
/// succeeded after at least one failed pop — i.e., work became
/// visible to the worker during the spin-before-park retry loop
/// instead of requiring a full park. Compare against `parks` to
/// judge whether the current spin budget is catching enough work
/// to be net-positive. Kept after the Phase 8 extended-spin
/// experiment reverted (see plan doc) as general-purpose
/// instrumentation for future bounded-spin work.
#[repr(align(64))] // cache-line align to avoid false sharing between workers
pub struct WorkerStats {
    /// Successful process pops (local deque / injector / stealing).
    pub pops: AtomicU64,
    /// Condvar waits actually entered (idle_spins > 3 path).
    pub parks: AtomicU64,
    /// Idle iterations that used the spin path (idle_spins <= 3).
    pub spin_iters: AtomicU64,
    /// Cumulative nanoseconds spent inside `cvar.wait_for` across all
    /// park calls on this worker. Avg park duration = this / parks.
    pub park_ns_total: AtomicU64,
    /// Pops that came after one or more failed-pop iterations — i.e.,
    /// work arrived during the spin-before-park phase and the park
    /// was avoided. See Phase 8 note above.
    pub spin_rescues: AtomicU64,
}

impl WorkerStats {
    fn new() -> Self {
        Self {
            pops: AtomicU64::new(0),
            parks: AtomicU64::new(0),
            spin_iters: AtomicU64::new(0),
            park_ns_total: AtomicU64::new(0),
            spin_rescues: AtomicU64::new(0),
        }
    }
}

// ---------------------------------------------------------------------------
// Scheduler
// ---------------------------------------------------------------------------

pub struct Scheduler {
    num_threads: usize,
    injector: Arc<Injector<Arc<ProcessEntry>>>,
    process_table: ProcessTable,
    next_pid: Arc<crate::process::ProcessIdAllocator>,
    shutdown: Arc<AtomicBool>,
    runnable_count: Arc<AtomicI64>,
    /// Count of alive (non-exited) processes for fast termination check.
    alive_count: Arc<AtomicI64>,
    /// Set to true if the initial (main) process exited with an uncaught exception.
    any_crash: Arc<AtomicBool>,
    /// PID of the initial (main) process. Set on first `spawn_process` call.
    initial_pid: Arc<crate::process::AtomicProcessId>,
    /// Registered process names: atom_id -> pid.
    registered_names: Arc<RwLock<HashMap<u32, ProcessId>>>,
    /// Timer wheel for efficient receive...after timeout management.
    timer_wheel: Arc<TimerWheel>,
    /// Condvar to wake idle worker threads when new work is available.
    worker_notify: Arc<(Mutex<()>, Condvar)>,
    /// I/O thread pool for async blocking I/O operations.
    io_pool: Arc<IoPool>,
    /// Event-driven I/O reactor handle (accessed via global_reactor()).
    #[cfg(reactor_supported)]
    #[allow(dead_code)]
    reactor: Option<ReactorHandle>,
    /// Per-worker dispatch-overhead counters. One entry per worker thread,
    /// printed on shutdown when `NERA_SCHED_STATS=1`.
    worker_stats: Vec<Arc<WorkerStats>>,
    /// Phase 8: per-worker inboxes for direct dispatch. See
    /// `docs/PHASE8_WORKER_LOCAL_DISPATCH_PLAN.md` for the full design.
    worker_inboxes: Arc<Vec<Arc<SegQueue<Arc<ProcessEntry>>>>>,
    /// The running `run`'s sleeping-worker mask and thread registry, for
    /// `spawn_process` and `shutdown` from outside its workers. The
    /// process-wide handle can belong to another scheduler.
    run_workers: Mutex<Option<RunWorkers>>,
}

type RunWorkers = (Arc<ParkedWorkers>, Arc<Vec<OnceLock<thread::Thread>>>);

impl Scheduler {
    /// Create a new scheduler that will use `num_threads` worker threads.
    pub fn new(num_threads: usize) -> Self {
        let n = num_threads.max(1);
        let worker_stats = (0..n).map(|_| Arc::new(WorkerStats::new())).collect();
        let worker_inboxes = Arc::new(
            (0..n)
                .map(|_| Arc::new(SegQueue::new()))
                .collect::<Vec<_>>(),
        );
        Scheduler {
            num_threads: n,
            injector: Arc::new(Injector::new()),
            process_table: Arc::new(ProcessRegistry::default()),
            next_pid: Arc::new(crate::process::ProcessIdAllocator::new(n)),
            shutdown: Arc::new(AtomicBool::new(false)),
            runnable_count: Arc::new(AtomicI64::new(0)),
            alive_count: Arc::new(AtomicI64::new(0)),
            any_crash: Arc::new(AtomicBool::new(false)),
            initial_pid: Arc::new(crate::process::AtomicProcessId::new(ProcessId::new(0))),
            registered_names: Arc::new(RwLock::new(HashMap::new())),
            timer_wheel: Arc::new(TimerWheel::new()),
            worker_notify: Arc::new((Mutex::new(()), Condvar::new())),
            // On mio platforms TCP I/O uses the reactor; the pool serves file I/O and name lookups.
            #[cfg(mio_supported)]
            io_pool: Arc::new(IoPool::new(2)),
            #[cfg(windows)]
            io_pool: Arc::new(IoPool::new(n.min(4))),
            #[cfg(reactor_supported)]
            reactor: None,
            worker_stats,
            worker_inboxes,
            run_workers: Mutex::new(None),
        }
    }

    /// Allocate the next unique PID.
    pub fn next_pid(&self) -> ProcessId {
        self.next_pid.next()
    }

    #[inline]
    pub fn try_next_pid(&self) -> Option<ProcessId> {
        self.next_pid.try_next()
    }

    /// Spawn a new process and push it into the global injector queue.
    /// Returns the process's PID.
    pub fn spawn_process(&self, process: Process) -> ProcessId {
        let pid = process.id;
        // Capture the initial (main) process PID on first spawn.
        let _ = self.initial_pid.compare_exchange(
            ProcessId::new(0),
            pid,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        let arc = Arc::new(ProcessEntry::new(process));
        self.process_table.insert(pid, Arc::clone(&arc));
        self.alive_count.fetch_add(1, Ordering::AcqRel);
        self.runnable_count.fetch_add(1, Ordering::AcqRel);
        self.injector.push(arc);
        // Before `run`, its workers find the process when they start.
        if let Some((parked, threads)) = &*self.run_workers.lock() {
            wake_parked(parked, threads, 1);
        }
        pid
    }

    /// Look up a process by PID.
    pub fn get_process(&self, pid: ProcessId) -> Option<Arc<ProcessEntry>> {
        self.process_table.get(&pid).map(|r| r.clone())
    }

    /// Signal all worker threads to shut down.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some((_, threads)) = &*self.run_workers.lock() {
            for thread in threads.iter().filter_map(|t| t.get()) {
                thread.unpark();
            }
        }
    }

    /// Run the scheduler. Blocks until all processes have exited (or
    /// entered a waiting state with no ready processes) or until
    /// `shutdown()` is called.
    ///
    /// Returns `true` if all processes exited normally, `false` if any
    /// process crashed with an uncaught exception.
    /// # Safety
    /// All scheduled processes, including those added during execution, must
    /// contain valid process-owned roots. Their compiled functions and Rust
    /// callbacks must preserve the runtime context/heap invariants throughout
    /// execution. No outside code may invalidate stored graphs or their owners.
    /// ```compile_fail,E0133
    /// use nera_runtime::scheduler::Scheduler;
    /// Scheduler::new(1).run();
    /// ```
    pub unsafe fn run(&self) -> bool {
        let _ = INITIAL_PROCESS.set((Arc::clone(&self.initial_pid), Arc::clone(&self.any_crash)));
        // Spawn the mio reactor thread before registering the global handle.
        #[cfg(reactor_supported)]
        let (reactor_handle, reactor_join) = crate::reactor::spawn_reactor();

        // Each run owns its thread registry, even when a previous test has
        // already initialized the global OnceLock.
        let worker_threads = Arc::new(
            (0..self.num_threads)
                .map(|_| OnceLock::new())
                .collect::<Vec<_>>(),
        );
        let parked = Arc::new(ParkedWorkers::new(self.num_threads));
        *self.run_workers.lock() = Some((Arc::clone(&parked), Arc::clone(&worker_threads)));

        // Register the global scheduler handle so FFI functions can access it.
        set_global_scheduler(Arc::new(SchedulerHandle {
            injector: Arc::clone(&self.injector),
            process_table: Arc::clone(&self.process_table),
            next_pid: Arc::clone(&self.next_pid),
            runnable_count: Arc::clone(&self.runnable_count),
            alive_count: Arc::clone(&self.alive_count),
            registered_names: Arc::clone(&self.registered_names),
            timer_wheel: Arc::clone(&self.timer_wheel),
            worker_notify: Arc::clone(&self.worker_notify),
            io_pool: Arc::clone(&self.io_pool),
            #[cfg(reactor_supported)]
            reactor: reactor_handle.clone(),
            worker_inboxes: Arc::clone(&self.worker_inboxes),
            num_workers: self.num_threads,
            worker_threads: Arc::clone(&worker_threads),
            dispatch_rr: AtomicU32::new(0),
            parked: Arc::clone(&parked),
        }));
        let mut workers: Vec<Worker<Arc<ProcessEntry>>> = Vec::new();
        let mut stealers: Vec<Stealer<Arc<ProcessEntry>>> = Vec::new();

        for _ in 0..self.num_threads {
            let w = Worker::new_fifo();
            stealers.push(w.stealer());
            workers.push(w);
        }

        let stealers = Arc::new(stealers);

        // I/O pool workers are spawned lazily on first submit() call.

        // Dispatch-overhead instrumentation: if NERA_SCHED_STATS=1, spawn a
        // background thread that prints per-second aggregate scheduler
        // counters (pops, parks, spin_iters, pops/park ratio, avg park
        // duration). Used for the Phase 5 park/unpark audit and the
        // Phase 7 dispatch-latency decomposition. The last line before
        // the harness terminates the server gives the steady-state
        // reading.
        let stats_handle = if std::env::var("NERA_SCHED_STATS").ok().as_deref() == Some("1") {
            let stats = self.worker_stats.clone();
            let shutdown = Arc::clone(&self.shutdown);
            let runnable = Arc::clone(&self.runnable_count);
            let alive = Arc::clone(&self.alive_count);
            let timers = Arc::clone(&self.timer_wheel);
            let processes = Arc::clone(&self.process_table);
            Some(thread::Builder::new()
                .name("nera-sched-stats".into())
                .spawn(move || {
                    let mut prev_pops: u64 = 0;
                    let mut prev_parks: u64 = 0;
                    let mut prev_spin: u64 = 0;
                    let mut prev_park_ns: u64 = 0;
                    let mut prev_rescues: u64 = 0;
                    eprintln!(
                        "[sched-stats] period=1s; columns: pops/s parks/s spin_iters/s rescues/s pops_per_park avg_park_us park_wall_pct"
                    );
                    loop {
                        thread::sleep(Duration::from_secs(1));
                        if shutdown.load(Ordering::Acquire) {
                            break;
                        }
                        let mut pops = 0u64;
                        let mut parks = 0u64;
                        let mut spin = 0u64;
                        let mut park_ns = 0u64;
                        let mut rescues = 0u64;
                        for s in stats.iter() {
                            pops += s.pops.load(Ordering::Relaxed);
                            parks += s.parks.load(Ordering::Relaxed);
                            spin += s.spin_iters.load(Ordering::Relaxed);
                            park_ns += s.park_ns_total.load(Ordering::Relaxed);
                            rescues += s.spin_rescues.load(Ordering::Relaxed);
                        }
                        let dp = pops.saturating_sub(prev_pops);
                        let dk = parks.saturating_sub(prev_parks);
                        let ds = spin.saturating_sub(prev_spin);
                        let dns = park_ns.saturating_sub(prev_park_ns);
                        let dr = rescues.saturating_sub(prev_rescues);
                        let ratio = if dk > 0 { dp as f64 / dk as f64 } else { f64::INFINITY };
                        // Average park duration in µs (per-park, not per-worker).
                        let avg_park_us = if dk > 0 { (dns as f64 / dk as f64) / 1000.0 } else { 0.0 };
                        // Fraction of aggregate worker wall spent parked over
                        // the last second. Denominator is (num_workers * 1s)
                        // expressed in ns.
                        let num_workers = stats.len() as u64;
                        let wall_ns = num_workers * 1_000_000_000;
                        let park_pct = if wall_ns > 0 { 100.0 * dns as f64 / wall_ns as f64 } else { 0.0 };
                        eprintln!(
                            "[sched-stats] pops={:>8} parks={:>8} spin={:>8} rescues={:>8} pops/park={:>8.2} avg_park_us={:>8.1} park_wall_pct={:>5.1}",
                            dp, dk, ds, dr, ratio, avg_park_us, park_pct,
                        );
                        eprintln!("[sched-state] runnable={} alive={} timers_pending={} next_deadline={:?}",
                            runnable.load(Ordering::Acquire), alive.load(Ordering::Acquire),
                            timers.has_pending_timers(), timers.next_deadline());
                        for entry in processes.iter() {
                            if let Some(proc) = entry.try_lock_for_runtime() {
                                eprintln!("[sched-process] pid={} status={:?} atomic={} wait={:?} deadline={} inbox_empty={} mailbox_empty={}",
                                    proc.id, proc.status(), entry.published_status(),
                                    proc.wait_reason(), proc.context.receive_timeout_deadline,
                                    entry.inbox.is_empty(), proc.mailbox.is_empty());
                            }
                        }
                        prev_pops = pops;
                        prev_parks = parks;
                        prev_spin = spin;
                        prev_park_ns = park_ns;
                        prev_rescues = rescues;
                    }
                })
                .expect("failed to spawn stats thread"))
        } else {
            None
        };

        // Spawn the timer thread before workers.
        let timer_handle = {
            let timer_wheel = Arc::clone(&self.timer_wheel);
            let process_table = Arc::clone(&self.process_table);
            let injector = Arc::clone(&self.injector);
            let runnable_count = Arc::clone(&self.runnable_count);
            let shutdown = Arc::clone(&self.shutdown);
            let parked = Arc::clone(&parked);
            let worker_threads = Arc::clone(&worker_threads);
            thread::Builder::new()
                .name("nera-timer".into())
                .spawn(move || {
                    timer_thread_loop(
                        timer_wheel,
                        process_table,
                        injector,
                        runnable_count,
                        shutdown,
                        parked,
                        worker_threads,
                    );
                })
                .expect("failed to spawn timer thread")
        };

        let mut handles = Vec::new();

        for (worker_id, worker) in workers.into_iter().enumerate() {
            let injector = Arc::clone(&self.injector);
            let stealers = Arc::clone(&stealers);
            let process_table = Arc::clone(&self.process_table);
            let shutdown = Arc::clone(&self.shutdown);
            let runnable_count = Arc::clone(&self.runnable_count);
            let alive_count = Arc::clone(&self.alive_count);
            let any_crash = Arc::clone(&self.any_crash);
            let initial_pid = Arc::clone(&self.initial_pid);
            let num_threads = self.num_threads;
            let registered_names = Arc::clone(&self.registered_names);
            let timer_wheel = Arc::clone(&self.timer_wheel);
            let io_pool = Arc::clone(&self.io_pool);
            let stats = Arc::clone(&self.worker_stats[worker_id]);
            let inbox = Arc::clone(&self.worker_inboxes[worker_id]);
            let run_threads = Arc::clone(&worker_threads);
            let run_parked = Arc::clone(&parked);
            #[cfg(reactor_supported)]
            let reactor = reactor_handle.clone();

            let handle = thread::Builder::new()
                .name(format!("nera-worker-{}", worker_id))
                .spawn(move || {
                    // Register before the loop can advertise itself as parked:
                    // a waker that claims the bit needs a handle to unpark.
                    let _ = run_threads[worker_id].set(thread::current());
                    worker_loop(
                        worker_id,
                        worker,
                        injector,
                        stealers,
                        process_table,
                        shutdown,
                        runnable_count,
                        alive_count,
                        any_crash,
                        initial_pid,
                        num_threads,
                        registered_names,
                        timer_wheel,
                        io_pool,
                        stats,
                        inbox,
                        run_threads,
                        run_parked,
                        park_thread,
                        #[cfg(reactor_supported)]
                        reactor,
                    );
                })
                .expect("failed to spawn worker thread");

            // Registration may follow an early shutdown. A late worker sees
            // the flag on entry, so it cannot miss a wake and go to sleep.
            let _ = worker_threads[worker_id].set(handle.thread().clone());

            handles.push(handle);
        }

        for handle in handles {
            let _ = handle.join();
        }
        *self.run_workers.lock() = None;

        // Shut down the timer thread, I/O pool, and reactor.
        self.shutdown.store(true, Ordering::SeqCst);
        self.timer_wheel.notify();
        #[cfg(reactor_supported)]
        reactor_handle.shutdown();
        shutdown_io(&self.io_pool);
        let _ = timer_handle.join();
        #[cfg(reactor_supported)]
        let _ = reactor_join.join();
        self.io_pool.join();

        if let Some(h) = stats_handle {
            let _ = h.join();
        }

        !self.any_crash.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------
// EXIT / DOWN signal propagation
// ---------------------------------------------------------------------------

/// Free a dead process's registered name and ETS tables, then propagate EXIT signals to
/// linked processes and DOWN signals to monitoring processes. Called from the
/// exit points in `worker_loop` AFTER dropping the dying process's MutexGuard
/// but BEFORE removing it from the process table (so its heap stays alive for
/// deep-copy).
///
/// The name and tables are released first, as on BEAM: a process woken by the
/// 'EXIT' or 'DOWN' on another worker, such as a supervisor restarting a child,
/// must be able to reuse its registered name and named tables without live
/// heirs. Heir transfers and notifications also precede exit signals. A process
/// killed by the link cascade below releases its resources the same way before
/// its signals go out.
///
/// Deadlock safety: the dying process's lock is NOT held. Each linked/monitoring
/// process is locked individually, and the lock is dropped before any recursive
/// propagation.
#[expect(
    clippy::too_many_arguments,
    reason = "Explicit scheduler and GC state avoids changing runtime ownership and locking boundaries"
)]
fn propagate_exit_signals(
    dead_pid: ProcessId,
    exit_reason: crate::term::ErlTerm,
    links: HashSet<ProcessId>,
    monitors_incoming: HashMap<MonitorRef, ProcessId>,
    process_table: &ProcessTable,
    injector: &Arc<Injector<Arc<ProcessEntry>>>,
    runnable_count: &Arc<AtomicI64>,
    alive_count: &Arc<AtomicI64>,
    any_crash: &Arc<AtomicBool>,
    initial_pid: &Arc<crate::process::AtomicProcessId>,
    registered_names: &Arc<RwLock<HashMap<u32, ProcessId>>>,
    timer_wheel: &Arc<TimerWheel>,
    io_pool: &Arc<IoPool>,
    #[cfg(reactor_supported)] reactor: &ReactorHandle,
) {
    use crate::atom_table::*;
    use crate::heap::FragmentHeap;
    use crate::message::{FragmentElem, MessageFragment};
    use crate::term::{BoxedHeader, ErlTerm, REFERENCE_ID_WORD_INDEX, REFERENCE_TOTAL_WORDS};

    unregister_dead_process(dead_pid, registered_names);
    crate::port::cleanup_owner(dead_pid);
    crate::ets::cleanup_tables_owned_by(dead_pid, |id, _, heir| {
        let Some(entry) = process_table.get(&heir.pid).map(|entry| entry.clone()) else {
            return false;
        };
        // Serialize the live check, ownership/index update and notification
        // against the heir's own exit. Never acquire this lock under ETS locks:
        // a running process can call ETS while holding its process lock.
        let proc = entry.lock_for_runtime();
        if proc.status() == ProcessStatus::Exited {
            return false;
        }
        let Some(handle) =
            crate::ets::ets_transfer(ErlTerm::small_int(id as i64), dead_pid, heir.pid)
        else {
            return false;
        };
        if let Some(notification) = heir.notification(handle, dead_pid) {
            entry.inbox.push(notification);
            drop(proc);
            // As for an ordinary message, the receiving worker cancels its
            // receive timer. An I/O wait is not interrupted by ordinary mail.
            if entry.try_wake() {
                runnable_count.fetch_add(1, Ordering::AcqRel);
                injector.push(entry);
                wake_one_worker();
            }
        }
        true
    });

    let is_kill = exit_reason.as_atom_id() == Some(ATOM_KILL);
    let is_normal = exit_reason.as_atom_id() == Some(ATOM_NORMAL);
    let dead_pid_term = ErlTerm::pid(dead_pid);

    // --- Process links ---
    for linked_pid in &links {
        let Some(entry) = process_table.get(linked_pid).map(|r| r.clone()) else {
            continue;
        };
        let mut proc = entry.lock_for_runtime();

        // Remove the dead process from the linked process's link set
        proc.otp.links.remove(&dead_pid);

        if proc.status() == ProcessStatus::Exited {
            continue;
        }

        if proc.otp.trap_exit {
            // Deliver {'EXIT', DeadPid, Reason} as a message via the lock-free
            // inbox to preserve FIFO ordering with regular send_message calls.
            let exit_atom = ErlTerm::atom(ATOM_EXIT_SIGNAL);
            let reason_atom = if is_kill {
                ErlTerm::atom(ATOM_KILLED)
            } else {
                exit_reason
            };
            // Fast path: {'EXIT', Pid, Reason} — all 3 elements are usually
            // immediates (atom, pid, atom). Use SimpleTuple to avoid allocating
            // a 2 KiB ProcessHeap for each EXIT signal.
            let fragment = if dead_pid_term.is_immediate() && reason_atom.is_immediate() {
                MessageFragment::SimpleTuple(vec![
                    FragmentElem::Immediate(crate::message::ImmediateTerm::new(exit_atom)),
                    FragmentElem::Immediate(crate::message::ImmediateTerm::new(dead_pid_term)),
                    FragmentElem::Immediate(crate::message::ImmediateTerm::new(reason_atom)),
                ])
            } else {
                let mut frag_heap = FragmentHeap::new_with_capacity(64);
                // SAFETY: the dying process remains in the table, exited and unmoving,
                // until signal propagation completes; the PID is immediate.
                let pid_copy = unsafe { frag_heap.copy_raw_term(dead_pid_term) };
                let reason_copy = unsafe { frag_heap.copy_raw_term(reason_atom) };
                let msg = frag_heap.alloc_tuple(&[exit_atom, pid_copy, reason_copy]);
                // SAFETY: this root was built/copied entirely into the transferred heap.
                unsafe { crate::message::MessageFragment::from_owned_heap(frag_heap, msg) }
            };
            drop(proc);

            // Trapping has already converted this link signal into a message.
            // Do not reinterpret it if trap_exit changes before delivery.
            entry.inbox.push(fragment);
            // Try waking the process. try_wake() handles receive-waiting,
            // try_wake_io() handles IO-waiting. Only one CAS can succeed.
            // The worker that runs the process cancels its receive timer;
            // see nera_rt_send_message.
            if entry.try_wake() || entry.try_wake_io() {
                runnable_count.fetch_add(1, Ordering::AcqRel);
                injector.push(entry);
                wake_one_worker();
            }
        } else if is_kill || !is_normal {
            // Kill the linked process: either reason is 'kill' (cascade as 'killed')
            // or reason is non-normal (cascade with same reason)
            let cascade_reason = if is_kill {
                ErlTerm::atom(ATOM_KILLED)
            } else {
                exit_reason
            };

            // Take the published state atomically with Exited: a lock-free
            // wake owns a runnable slot even while the locked state is Waiting.
            // An unwoken wait has already released its slot.
            proc.exit_reason = Some(cascade_reason);
            let (was_runnable, their_monitors) = proc.publish_exit(timer_wheel, process_table);

            let their_links = std::mem::take(&mut proc.otp.links);
            let their_pid = *linked_pid;

            drop(proc);

            // Remove from process table and propagate recursively
            if was_runnable {
                runnable_count.fetch_sub(1, Ordering::AcqRel);
            }
            // Set any_crash if cascade is killing the initial (main) process
            // with a non-normal reason. Other cascade kills don't affect exit code.
            if *linked_pid == initial_pid.load(Ordering::SeqCst) {
                any_crash.store(true, Ordering::SeqCst);
            }

            propagate_exit_signals(
                their_pid,
                cascade_reason,
                their_links,
                their_monitors,
                process_table,
                injector,
                runnable_count,
                alive_count,
                any_crash,
                initial_pid,
                registered_names,
                timer_wheel,
                io_pool,
                #[cfg(reactor_supported)]
                reactor,
            );

            timer_wheel.remove_for_pid(their_pid);
            cancel_process_io(
                their_pid,
                io_pool,
                #[cfg(reactor_supported)]
                reactor,
            );
            alive_count.fetch_sub(1, Ordering::AcqRel);
            process_table.remove(&their_pid);
        }
        // else: normal exit + no trap_exit = do nothing (link already removed)
    }

    // --- Process monitors (incoming: others monitor this process) ---
    for (mon_ref, owner_pid) in &monitors_incoming {
        let Some(entry) = process_table.get(owner_pid).map(|r| r.clone()) else {
            continue;
        };
        let mut proc = entry.lock_for_runtime();

        // Remove from the owner's outgoing monitors. When demonitor/1,2 has
        // already removed it, the owner must get no 'DOWN', as on BEAM: the
        // owner may have flushed its mailbox and moved on.
        let Some(monitor) = proc.otp.monitors_outgoing.remove(mon_ref) else {
            continue;
        };

        if proc.status() == ProcessStatus::Exited {
            continue;
        }

        // Deliver DOWN via the inbox to preserve FIFO with regular sends.
        let down_atom = ErlTerm::atom(ATOM_DOWN);
        let process_atom = ErlTerm::atom(ATOM_PROCESS);
        let mut frag_heap = FragmentHeap::new_with_capacity(16);
        let object = monitor.object.term(|fields| frag_heap.alloc_tuple(fields));
        // SAFETY: the dying process remains in the table, exited and unmoving,
        // until signal propagation completes.
        let reason_copy = unsafe { frag_heap.copy_raw_term(exit_reason) };

        // Allocate a reference term for the monitor ref on the fragment heap
        let ref_term = {
            let ptr = frag_heap.alloc_words(REFERENCE_TOTAL_WORDS);
            unsafe {
                *ptr = BoxedHeader::new(crate::term::BoxedSubtype::Reference, 0).0;
                *ptr.add(REFERENCE_ID_WORD_INDEX) = *mon_ref;
            }
            // SAFETY: the allocation reserves u64-aligned words (and ConsCell alignment is 8).
            unsafe { ErlTerm::boxed_unchecked(ptr as *const u64) }
        };

        let msg = frag_heap.alloc_tuple(&[down_atom, ref_term, process_atom, object, reason_copy]);
        // SAFETY: this root was built/copied entirely into the transferred heap.
        let fragment = unsafe { crate::message::MessageFragment::from_owned_heap(frag_heap, msg) };
        // Push while the owner is locked: a running owner holds its own lock,
        // so it cannot demonitor between our removal above and this push and
        // then miss the 'DOWN' when it flushes its mailbox.
        entry.inbox.push(fragment);
        drop(proc);

        // The worker cancels the owner's receive timer, as for a link.
        if entry.try_wake() {
            runnable_count.fetch_add(1, Ordering::AcqRel);
            injector.push(entry);
            wake_one_worker();
        }
    }
}

/// Remove a process's registered name (if any) from the global registry.
/// Called when a process exits, before any of its exit signals is sent.
fn unregister_dead_process(
    pid: ProcessId,
    registered_names: &Arc<RwLock<HashMap<u32, ProcessId>>>,
) {
    let mut names = registered_names.write();
    names.retain(|_name, &mut p| p != pid);
}

/// Shared cleanup for all process-death paths. Frees the registered name and
/// propagates EXIT/DOWN signals, cancels timers and I/O, cleans up sockets,
/// transfers or deletes owned ETS tables, and removes the process from the process table.
#[expect(
    clippy::too_many_arguments,
    reason = "Explicit scheduler and GC state avoids changing runtime ownership and locking boundaries"
)]
fn cleanup_dead_process(
    pid: ProcessId,
    exit_reason: crate::term::ErlTerm,
    links: HashSet<ProcessId>,
    monitors_in: HashMap<MonitorRef, ProcessId>,
    process_table: &ProcessTable,
    injector: &Arc<Injector<Arc<ProcessEntry>>>,
    runnable_count: &Arc<AtomicI64>,
    alive_count: &Arc<AtomicI64>,
    any_crash: &Arc<AtomicBool>,
    initial_pid: &Arc<crate::process::AtomicProcessId>,
    registered_names: &Arc<RwLock<HashMap<u32, ProcessId>>>,
    timer_wheel: &Arc<TimerWheel>,
    io_pool: &Arc<IoPool>,
    #[cfg(reactor_supported)] reactor: &ReactorHandle,
) {
    propagate_exit_signals(
        pid,
        exit_reason,
        links,
        monitors_in,
        process_table,
        injector,
        runnable_count,
        alive_count,
        any_crash,
        initial_pid,
        registered_names,
        timer_wheel,
        io_pool,
        #[cfg(reactor_supported)]
        reactor,
    );
    timer_wheel.remove_for_pid(pid);
    cancel_process_io(
        pid,
        io_pool,
        #[cfg(reactor_supported)]
        reactor,
    );
    alive_count.fetch_sub(1, Ordering::AcqRel);
    process_table.remove(&pid);
}

// ---------------------------------------------------------------------------
// Timer thread
// ---------------------------------------------------------------------------

#[cfg(not(target_env = "msvc"))]
fn decay_idle_arenas() {
    // Refresh the merged-arena statistics; muzzy pages can outlive dirty
    // pages when a program overrides jemalloc's default muzzy decay.
    let cached = tikv_jemalloc_ctl::epoch::advance().and_then(|_| {
        // SAFETY: both controls return size_t; 4096 is MALLCTL_ARENAS_ALL.
        unsafe {
            let dirty = tikv_jemalloc_ctl::raw::read::<usize>(b"stats.arenas.4096.pdirty\0")?;
            let muzzy = tikv_jemalloc_ctl::raw::read::<usize>(b"stats.arenas.4096.pmuzzy\0")?;
            Ok((dirty, muzzy))
        }
    });
    if cached != Ok((0, 0)) {
        // SAFETY: decay is a void mallctl; null pointers and zero lengths
        // invoke it for MALLCTL_ARENAS_ALL without reading or writing a value.
        unsafe {
            tikv_jemalloc_sys::mallctl(
                c"arena.4096.decay".as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
        }
    }
}

fn timer_thread_loop(
    timer_wheel: Arc<TimerWheel>,
    process_table: ProcessTable,
    injector: Arc<Injector<Arc<ProcessEntry>>>,
    runnable_count: Arc<AtomicI64>,
    shutdown: Arc<AtomicBool>,
    parked: Arc<ParkedWorkers>,
    worker_threads: Arc<Vec<OnceLock<thread::Thread>>>,
) {
    use crate::timer::current_time_ms;

    // Inserts and shutdown wake the timer thread; this bound is a fallback.
    const IDLE_WAIT: Duration = Duration::from_millis(100);
    #[cfg(not(target_env = "msvc"))]
    let use_timer_decay = {
        // SAFETY: background_thread is a boolean mallctl. Some jemalloc
        // builds do not support it, in which case this thread advances decay.
        unsafe { tikv_jemalloc_ctl::raw::write(b"background_thread\0", true).is_err() }
    };
    #[cfg(not(target_env = "msvc"))]
    let mut next_decay = std::time::Instant::now() + Duration::from_secs(1);

    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }

        timer_wheel.wait_for_next_deadline(IDLE_WAIT, &shutdown);

        if shutdown.load(Ordering::SeqCst) {
            return;
        }

        fire_due_timers(
            current_time_ms(),
            &timer_wheel,
            &process_table,
            &injector,
            &runnable_count,
            &parked,
            &worker_threads,
        );

        #[cfg(not(target_env = "msvc"))]
        if use_timer_decay && std::time::Instant::now() >= next_decay {
            decay_idle_arenas();
            next_decay = std::time::Instant::now() + Duration::from_secs(1);
        }
    }
}

/// Queue every process whose receive timeout is due at `now_ms` or whose
/// `send_after`/`start_timer` message is due, then wake one sleeping worker
/// per queued process, or ask a sleeper to check for termination when the
/// last pending timer queued nobody.
fn fire_due_timers(
    now_ms: u64,
    timer_wheel: &TimerWheel,
    process_table: &ProcessTable,
    injector: &Arc<Injector<Arc<ProcessEntry>>>,
    runnable_count: &Arc<AtomicI64>,
    parked: &ParkedWorkers,
    worker_threads: &[OnceLock<thread::Thread>],
) {
    let had_pending = timer_wheel.has_pending_timers();
    let mut queued = 0;
    for entry in timer_wheel.pop_expired(now_ms) {
        queued += usize::from(wake_process_for_timer(
            entry.owner_pid,
            process_table,
            injector,
            runnable_count,
        ));
    }
    queued += timer_wheel.fire_due_message_timers(|delivery| {
        deliver_timer_message(delivery, process_table, injector, runnable_count)
    });

    if queued > 0 {
        // All at once, one per process. Waking every worker made those with
        // nothing to take each pay a context switch. Waking one and leaving
        // the rest to the chain in `worker_loop` cost a wake latency per hop:
        // a woken worker takes about half of what is left in the injector, so
        // a batch of 16 waited on five wakes in a row.
        wake_parked_batch(parked, worker_threads, queued);
    } else if had_pending && !timer_wheel.has_pending_timers() {
        // The last pending timer woke nobody, as one sent to a name whose
        // process has exited: every process may now be blocked.
        request_check(parked, worker_threads, runnable_count);
    }
}

/// Publish a fired `send_after`/`start_timer` message. Returns true when it
/// queued its receiver; the caller wakes a sleeper per queued process after
/// the batch.
fn deliver_timer_message(
    delivery: crate::timer::MessageDelivery,
    process_table: &ProcessTable,
    injector: &Arc<Injector<Arc<ProcessEntry>>>,
    runnable_count: &Arc<AtomicI64>,
) -> bool {
    let Some(entry) = process_table.get(&delivery.dest).map(|r| r.clone()) else {
        return false;
    };
    entry.inbox.push(delivery.message);
    // The worker that runs the receiver cancels its receive timer; see
    // nera_rt_send_message.
    if !entry.try_wake() {
        return false;
    }
    runnable_count.fetch_add(1, Ordering::AcqRel);
    injector.push(entry);
    true
}

/// Queue the process whose receive timer fired. Returns true when it queued
/// it; the caller wakes a sleeper per queued process after the batch.
fn wake_process_for_timer(
    pid: ProcessId,
    process_table: &ProcessTable,
    injector: &Arc<Injector<Arc<ProcessEntry>>>,
    runnable_count: &Arc<AtomicI64>,
) -> bool {
    let Some(entry) = process_table.get(&pid).map(|r| r.clone()) else {
        return false;
    };
    // Lock-free wake: CAS Waiting → Ready. No need to lock the Mutex.
    if !entry.try_wake() {
        return false;
    }
    runnable_count.fetch_add(1, Ordering::AcqRel);
    injector.push(entry);
    true
}

/// The two moments `publish_wait_with` lets a test act in: under the
/// process lock before Waiting is published, and after the lock is released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitWindow {
    BeforePublish,
    AfterPublish,
}

/// Publish `state` for a process leaving its slice to wait, releasing its
/// runnable slot. Returns true when the wait already has a wake condition:
/// the process is Ready again, owns a new slot, and the caller queues it.
fn publish_wait(
    proc: RuntimeProcessGuard<'_>,
    entry: &ProcessEntry,
    state: ProcessState,
    timer_wheel: &TimerWheel,
    runnable_count: &AtomicI64,
) -> bool {
    publish_wait_with(
        proc,
        entry,
        state,
        timer_wheel,
        runnable_count,
        false,
        |_| {},
    )
}

/// Return a woken process that found nothing to do to the wait it was in.
/// Its timer, if still pending, already belongs to that wait and is kept:
/// registering it again would leave one more heap entry per such wake
/// until the deadline.
fn rewait(
    proc: RuntimeProcessGuard<'_>,
    entry: &ProcessEntry,
    state: ProcessState,
    timer_wheel: &TimerWheel,
    runnable_count: &AtomicI64,
) -> bool {
    publish_wait_with(
        proc,
        entry,
        state,
        timer_wheel,
        runnable_count,
        true,
        |_| {},
    )
}

fn publish_wait_with(
    mut proc: RuntimeProcessGuard<'_>,
    entry: &ProcessEntry,
    state: ProcessState,
    timer_wheel: &TimerWheel,
    runnable_count: &AtomicI64,
    same_wait: bool,
    mut window: impl FnMut(WaitWindow),
) -> bool {
    let pid = proc.id;
    let deadline = match state {
        ProcessState::Waiting(WaitReason::Receive {
            timeout_deadline_ms,
        }) => timeout_deadline_ms,
        _ => None,
    };
    // Register the timer while the process is still locked. Once Waiting is
    // published, a message can wake the process and another worker can run
    // it into a later timed receive; a registration made after that would
    // replace the later timer with this stale one, and the later receive
    // would wait with no timer at all.
    // A timer that fires between the pending check and the publish is
    // caught by the race check below.
    if let Some(deadline) = deadline {
        if !(same_wait && timer_wheel.has_pending_for(pid)) {
            timer_wheel.insert(deadline, pid);
        }
    }
    window(WaitWindow::BeforePublish);
    proc.transition(state);
    runnable_count.fetch_sub(1, Ordering::AcqRel);
    drop(proc);
    window(WaitWindow::AfterPublish);

    // CRITICAL RACE CHECK: a message may have reached the lock-free inbox,
    // or the timer thread may have taken this receive's expired timer, while
    // the process was not yet published Waiting. Either wake CAS then failed
    // on the earlier state. The timer thread clears its map entry before its
    // CAS, so a timer missing here has already fired or will see Waiting.
    let wake = entry.has_exit_signals.load(Ordering::Acquire)
        || !entry.inbox.is_empty()
        || (deadline.is_some() && !timer_wheel.has_pending_for(pid));
    if wake && entry.try_wake() {
        runnable_count.fetch_add(1, Ordering::AcqRel);
        return true;
    }
    false
}

fn publish_io_wait(
    mut proc: RuntimeProcessGuard<'_>,
    entry: &ProcessEntry,
    runnable_count: &AtomicI64,
) -> bool {
    proc.transition(ProcessState::Waiting(WaitReason::IoWait));
    runnable_count.fetch_sub(1, Ordering::AcqRel);
    // Transfer readiness notifications even if the socket went passive, so
    // their in-flight flags cannot strand or spin the reactor. Ordinary mail
    // does not interrupt an I/O wait, but pending exits need classification.
    proc.drain_inbox();
    #[cfg(mio_supported)]
    let passive_receive = proc.otp.parked_recv.is_some();
    drop(proc);
    // A readiness signal for a parked passive receive that landed before
    // IO_WAIT was published failed its CAS; the transition's Release store
    // needs a SeqCst fence before the flag load (the reactor stores the flag,
    // then CASes, both SeqCst). Other I/O waits get no such signal.
    #[cfg(mio_supported)]
    let signalled = passive_receive && {
        std::sync::atomic::fence(Ordering::SeqCst);
        entry.io_ready.load(Ordering::SeqCst) != 0
    };
    #[cfg(not(mio_supported))]
    let signalled = false;
    if (signalled || entry.has_exit_signals.load(Ordering::Acquire)) && entry.try_wake_io() {
        runnable_count.fetch_add(1, Ordering::AcqRel);
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Worker loop
// ---------------------------------------------------------------------------

fn drain_worker_inbox(inbox: &SegQueue<Arc<ProcessEntry>>, local: &Worker<Arc<ProcessEntry>>) {
    // An inbox can be replenished concurrently. Never let dispatch traffic
    // prevent the worker from reaching an actual process time slice.
    for _ in 0..64 {
        let Some(entry) = inbox.pop() else {
            break;
        };
        local.push(entry);
    }
}

fn cancel_process_io(
    pid: ProcessId,
    io_pool: &IoPool,
    #[cfg(reactor_supported)] reactor: &crate::reactor::ReactorHandle,
) {
    io_pool.cancel_for_pid(pid);
    #[cfg(reactor_supported)]
    reactor.cancel_for_pid(pid);
    crate::socket::remove_all_for_pid(pid);
    crate::file_handle::close_all_for_pid(pid);
    crate::udp_handle::close_all_for_pid(pid);
    #[cfg(any(unix, windows))]
    crate::readiness::cancel_for_pid(pid);
}

fn shutdown_io(io_pool: &IoPool) {
    io_pool.shutdown();
    // Release blocking system calls before joining the pool.
    crate::socket::shutdown_all();
}

fn stop_workers(
    shutdown: &AtomicBool,
    timer_wheel: &TimerWheel,
    io_pool: &IoPool,
    worker_threads: &[OnceLock<thread::Thread>],
) {
    if !shutdown.swap(true, Ordering::SeqCst) {
        timer_wheel.notify();
        shutdown_io(io_pool);
        for slot in worker_threads {
            if let Some(worker) = slot.get() {
                worker.unpark();
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Explicit scheduler and GC state avoids changing runtime ownership and locking boundaries"
)]
fn worker_loop(
    worker_id: usize,
    local: Worker<Arc<ProcessEntry>>,
    injector: Arc<Injector<Arc<ProcessEntry>>>,
    stealers: Arc<Vec<Stealer<Arc<ProcessEntry>>>>,
    process_table: ProcessTable,
    shutdown: Arc<AtomicBool>,
    runnable_count: Arc<AtomicI64>,
    alive_count: Arc<AtomicI64>,
    any_crash: Arc<AtomicBool>,
    initial_pid: Arc<crate::process::AtomicProcessId>,
    num_threads: usize,
    registered_names: Arc<RwLock<HashMap<u32, ProcessId>>>,
    timer_wheel: Arc<TimerWheel>,
    io_pool: Arc<IoPool>,
    stats: Arc<WorkerStats>,
    inbox: Arc<SegQueue<Arc<ProcessEntry>>>,
    worker_threads: Arc<Vec<OnceLock<thread::Thread>>>,
    parked: Arc<ParkedWorkers>,
    park: impl Fn(Option<Duration>),
    #[cfg(reactor_supported)] reactor: ReactorHandle,
) {
    // Phase 8 commit 4: identify this thread as a worker so FFI
    // send_message paths can choose between same-worker inbox push and
    // cross-worker injector push (work-stealing).
    CURRENT_WORKER.with(|c| c.set(worker_id as u8));

    let mut idle_spins: u32 = 0;
    let mut dispatches_since_global_poll = 0;

    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        if alive_count.load(Ordering::Acquire) <= 0 {
            stop_workers(&shutdown, &timer_wheel, &io_pool, &worker_threads);
            return;
        }

        // Phase 8: drain per-worker inbox into local deque. Producers
        // (commit 2: reactor dispatch; commit 3: send_message/spawn)
        // push directly here. Draining first ensures any items pushed
        // between our last park and this point start entering the local queue.
        // Bounded batches ensure a busy inbox cannot prevent execution.
        drain_worker_inbox(&inbox, &local);

        // Local yields can keep this deque nonempty indefinitely. Periodically
        // prefer one global item, rather than consulting the injector only when
        // local work runs out. Keep intervening local dispatches for locality
        // and to prevent a busy injector from starving local processes.
        let from_injector = std::cell::Cell::new(false);
        let global = if dispatches_since_global_poll >= 16 {
            dispatches_since_global_poll = 0;
            match injector.steal() {
                Steal::Success(p) => {
                    from_injector.set(true);
                    Some(p)
                }
                _ => None,
            }
        } else {
            None
        };
        let maybe_proc = global
            .or_else(|| local.pop())
            .or_else(|| {
                // 2. Try injector (steal batch for better throughput).
                match injector.steal_batch_and_pop(&local) {
                    Steal::Success(p) => {
                        from_injector.set(true);
                        Some(p)
                    }
                    _ => None,
                }
            })
            .or_else(|| {
                // 3. Try stealing from a random peer.
                if num_threads <= 1 {
                    return None;
                }
                // Simple round-robin starting from a pseudo-random offset.
                let start =
                    (worker_id.wrapping_mul(7).wrapping_add(idle_spins as usize)) % num_threads;
                for offset in 0..num_threads {
                    let idx = (start + offset) % num_threads;
                    if idx == worker_id {
                        continue;
                    }
                    match stealers[idx].steal() {
                        Steal::Success(p) => return Some(p),
                        _ => continue,
                    }
                }
                None
            });

        let proc_entry = match maybe_proc {
            Some(p) => {
                // Injector work left over after this take: wake one more
                // sleeper so a backlog drains in parallel.
                if from_injector.get() && !injector.is_empty() {
                    wake_parked(&parked, &worker_threads, 1);
                }
                dispatches_since_global_poll += 1;
                stats.pops.fetch_add(1, Ordering::Relaxed);
                if idle_spins > 0 {
                    // This pop followed at least one failed retry —
                    // the spin-before-park loop caught work before
                    // needing to park. `idle_spins` itself is reset
                    // further down (~line 1037), after the Exited /
                    // Waiting checks; we deliberately read it here
                    // so that corner-case Exited/Waiting pops still
                    // count as rescues if they came from a spin.
                    stats.spin_rescues.fetch_add(1, Ordering::Relaxed);
                }
                p
            }
            None => {
                idle_spins += 1;
                // Spin briefly before sleeping on condvar to avoid OS thread
                // wakeup latency (~10-100µs) on the p99.9 path. If work
                // arrives during the spin, we pick it up immediately.
                if idle_spins <= 3 {
                    stats.spin_iters.fetch_add(1, Ordering::Relaxed);
                    for _ in 0..64 {
                        std::hint::spin_loop();
                    }
                    // Re-check queues before sleeping.
                    continue;
                }
                let queues_empty = || injector.is_empty() && inbox.is_empty();
                let blocked = || {
                    runnable_count.load(Ordering::Acquire) <= 0
                        && should_terminate(
                            &process_table,
                            &injector,
                            &timer_wheel,
                            &io_pool,
                            &alive_count,
                            #[cfg(reactor_supported)]
                            &reactor,
                        )
                };
                parked.take_check_request();
                let park_start = std::time::Instant::now();
                let runnable = runnable_count.load(Ordering::Acquire);
                let slept = if runnable <= 0 && blocked() {
                    // Every process looks blocked. Confirm across two short
                    // parks, so that a wake still in flight can land.
                    park_if_idle(
                        &parked,
                        worker_id,
                        queues_empty,
                        &park,
                        Some(Duration::from_millis(2)),
                    );
                    if shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    if blocked() {
                        park_if_idle(
                            &parked,
                            worker_id,
                            queues_empty,
                            &park,
                            Some(Duration::from_millis(1)),
                        );
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        if blocked() {
                            stop_workers(&shutdown, &timer_wheel, &io_pool, &worker_threads);
                            return;
                        }
                    }
                    continue;
                } else if runnable > num_threads.saturating_sub(parked.sleeping() + 1) as i64 {
                    // More processes are runnable than the other awake workers
                    // can be running: one may be queued behind a busy worker's
                    // process, which only a steal reaches. Poll for it.
                    parked.polling.fetch_add(1, Ordering::Relaxed);
                    let slept = park_if_idle(
                        &parked,
                        worker_id,
                        queues_empty,
                        &park,
                        Some(Duration::from_millis(2)),
                    );
                    parked.polling.fetch_sub(1, Ordering::Relaxed);
                    slept
                } else {
                    // Every runnable process can be on an awake worker, so a
                    // timed park would find nothing to take: sleep until woken.
                    // Outside producers and cross-worker messages can wake a
                    // sleeper, as can work queued behind a full slice
                    // (`sleeper_needed`) or a termination check request.
                    park_if_idle(&parked, worker_id, queues_empty, &park, None)
                };
                if !slept {
                    continue;
                }
                stats.parks.fetch_add(1, Ordering::Relaxed);
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                stats
                    .park_ns_total
                    .fetch_add(park_start.elapsed().as_nanos() as u64, Ordering::Relaxed);
                continue;
            }
        };

        // Execute the process for one time-slice.
        let mut proc = proc_entry.lock_for_runtime();

        // Drain even a dead process's inbox: active-read notifications must
        // release their in-flight flags without reading the socket.
        proc.drain_inbox();

        // A linked-exit cascade may have killed this queued process and already
        // released its slot. Do not process pending signals and clean it up a
        // second time, even when the wake itself carried an exit signal.
        if proc.status() == ProcessStatus::Exited {
            drop(proc);
            drop(proc_entry);
            idle_spins += 1;
            continue;
        }

        // Process EXIT signals in the mailbox (from exit/2 or link cascade).
        // Only scan when signals are actually pending (avoids O(mailbox) scan per wake).
        if proc_entry.has_exit_signals.swap(false, Ordering::Acquire) {
            // SAFETY: the worker holds this process's exclusive guard. Inbox
            // draining installs owned fragments on its heap, and GC preserves
            // mailbox roots. No callback or collection runs during the scan;
            // the returned reason is stored immediately, then the process exits
            // without collecting its heap before exit propagation.
            if let Some(exit_reason) = unsafe { crate::process::process_exit_signals(&mut proc) } {
                let pid = proc.id;
                proc.exit_reason = Some(exit_reason);
                let (_, monitors_in) = proc.publish_exit(&timer_wheel, &process_table);
                // Always decrement: any process picked from the work queue has a
                // matching runnable_count slot (spawned, yielded, or woken via
                // try_wake/try_wake_io).
                runnable_count.fetch_sub(1, Ordering::AcqRel);
                // Check if this was the initial process crashing
                if pid == initial_pid.load(Ordering::SeqCst) {
                    let is_normal =
                        exit_reason.as_atom_id() == Some(crate::atom_table::ATOM_NORMAL);
                    if !is_normal {
                        any_crash.store(true, Ordering::SeqCst);
                    }
                }
                let links = std::mem::take(&mut proc.otp.links);
                drop(proc);
                cleanup_dead_process(
                    pid,
                    exit_reason,
                    links,
                    monitors_in,
                    &process_table,
                    &injector,
                    &runnable_count,
                    &alive_count,
                    &any_crash,
                    &initial_pid,
                    &registered_names,
                    &timer_wheel,
                    &io_pool,
                    #[cfg(reactor_supported)]
                    &reactor,
                );
                continue;
            }
        } // has_exit_signals

        // A parked passive receive. With the flag set, this worker does the
        // read, or gives the answer a call waiting for the socket was left
        // with; with it clear (a trapped exit signal woke it, say) or nothing
        // to read, the process waits again.
        #[cfg(mio_supported)]
        if proc.otp.parked_recv.is_some() && proc.wait_reason() == Some(WaitReason::IoWait) {
            let flag = proc_entry.io_ready.swap(0, Ordering::SeqCst);
            let pid = proc.id;
            let result =
                crate::socket::passive_read::pick_up(&proc_entry, &mut proc.otp, pid, flag);
            match result {
                Some(result) => {
                    let term = crate::io_pool::io_result_to_term(&mut proc.heap, result);
                    proc.context.result = term.0;
                    proc.transition_to(ProcessState::Ready);
                    // Fall through to run.
                }
                None => {
                    if publish_io_wait(proc, &proc_entry, &runnable_count) {
                        local.push(proc_entry);
                        continue;
                    }
                    drop(proc_entry);
                    idle_spins += 1;
                    continue;
                }
            }
        }

        if proc.status() == ProcessStatus::Waiting {
            // Safety net: drain_inbox may have delivered messages that arrived
            // via the lock-free inbox after the process entered receive_wait.
            let has_mail = !proc.mailbox.is_empty();
            let waiting_for_receive =
                matches!(proc.wait_reason(), Some(WaitReason::Receive { .. }) | None);

            // Check if the receive timeout has expired (timer-woken process).
            let deadline = proc.context.receive_timeout_deadline;
            let timeout_expired =
                waiting_for_receive && deadline > 0 && crate::timer::current_time_ms() >= deadline;

            if (has_mail && waiting_for_receive) || timeout_expired {
                proc.transition_to(ProcessState::Ready);
                timer_wheel.cancel_for_pid(proc.id);
                // Fall through to run.
            } else {
                // Process is still waiting. Do NOT re-inject — the timer
                // thread or send_message will wake it when appropriate.
                // The readiness notification made this process runnable,
                // even if draining it produced no Erlang message;
                // publish_wait releases that slot before its race check
                // can acquire a new one. That check also covers a
                // MessageFragment pushed while the state was READY, whose
                // try_wake() failed: without it the fragment (and any
                // in_flight flag it carries) is stranded, and the reactor
                // spins on stale edge-trigger events for a half-closed peer.
                let waiting = proc.scheduling_state();
                if rewait(proc, &proc_entry, waiting, &timer_wheel, &runnable_count) {
                    local.push(proc_entry);
                    continue;
                }

                drop(proc_entry);
                idle_spins += 1;
                continue;
            }
        }

        // We found a process to actually run — reset idle counter
        // and update sticky affinity so the next dispatch targets us.
        idle_spins = 0;
        proc_entry
            .last_worker
            .store(worker_id as u8, Ordering::Relaxed);

        proc.transition(ProcessState::Running);
        proc.reductions = if proc.otp.low_priority {
            REDUCTION_LIMIT / 8
        } else {
            REDUCTION_LIMIT
        };

        // Wake from hibernate: make the call erlang:hibernate/3 named.
        if let Some((mod_id, fun_id, args)) = proc.hibernate_mfa.take() {
            crate::ffi::process::init_hibernate_wake(&mut proc, mod_id, fun_id, args);
        }

        // Run one slice.
        // SAFETY: Scheduler::run's caller guarantees valid processes and
        // callbacks; this worker exclusively owns the locked process here.
        unsafe {
            proc.run_slice();
        }

        // Pending hibernate arguments still live in thread-local raw terms.
        // Own them in STATUS_HIBERNATE before any moving GC; hibernate then
        // collects only persistent state, avoiding a redundant collection here.
        // Explicit collection suspends first so all compiled callers have rooted
        // their live values. Do not also perform pressure/idle GC on this slice.
        let collected = unsafe { proc.collect_requested_garbage() };
        if !collected && matches!(proc.context.status, STATUS_RECEIVE_WAIT | STATUS_IO_WAIT) {
            // Choose the idle/full or pressure collection here, never both
            // before and after the state transition. Check heap limits below.
            let receive_wait = proc.context.status == STATUS_RECEIVE_WAIT;
            unsafe {
                proc.collect_garbage_idle(receive_wait);
            }
        } else if !collected && proc.heap.needs_gc() && proc.context.status != STATUS_HIBERNATE {
            // SAFETY: compiled execution has returned under the process lock;
            // the process roots are live and no heap object borrow is retained.
            unsafe { proc.collect_garbage() };
        }
        if proc.heap.exceeds_max_heap_size() {
            #[cfg(debug_assertions)]
            eprintln!("Process {} killed: exceeded max_heap_size", proc.id);
            proc.transition_to(ProcessState::Exited);
            proc.exit_reason = Some(crate::term::ErlTerm::atom(crate::atom_table::ATOM_KILLED));
        }

        // If execution requested completion (including a Rust callback
        // calling finish),
        // honour that immediately regardless of context.status.
        if proc.status() == ProcessStatus::Exited {
            let (_, monitors_in) = proc.publish_exit(&timer_wheel, &process_table);
            runnable_count.fetch_sub(1, Ordering::AcqRel);
            let pid = proc.id;
            let exit_reason = proc
                .exit_reason
                .unwrap_or(crate::term::ErlTerm::atom(crate::atom_table::ATOM_NORMAL));
            let links = std::mem::take(&mut proc.otp.links);
            drop(proc);
            cleanup_dead_process(
                pid,
                exit_reason,
                links,
                monitors_in,
                &process_table,
                &injector,
                &runnable_count,
                &alive_count,
                &any_crash,
                &initial_pid,
                &registered_names,
                &timer_wheel,
                &io_pool,
                #[cfg(reactor_supported)]
                &reactor,
            );
            continue;
        }

        // Determine what to do next based on the process context status.
        let ctx_status = proc.context.status;

        match ctx_status {
            STATUS_YIELD => {
                proc.transition(ProcessState::Ready);
                drop(proc);
                local.push(proc_entry);
                // Work queued behind a process that runs whole slices waits a
                // slice at a time; wake a sleeper to steal it. Work shorter
                // than a slice runs here, where waking a worker for it costs
                // more than it saves.
                if parked.sleeper_needed(&runnable_count, num_threads) {
                    wake_parked(&parked, &worker_threads, 1);
                }
            }
            STATUS_RECEIVE_WAIT => {
                let deadline = proc.context.receive_timeout_deadline;
                let reason = WaitReason::Receive {
                    timeout_deadline_ms: (deadline > 0).then_some(deadline),
                };
                if publish_wait(
                    proc,
                    &proc_entry,
                    ProcessState::Waiting(reason),
                    &timer_wheel,
                    &runnable_count,
                ) {
                    local.push(proc_entry);
                    continue;
                }
                // Do NOT re-inject — timer thread or send_message will wake.
            }
            STATUS_IO_WAIT => {
                if publish_io_wait(proc, &proc_entry, &runnable_count) {
                    local.push(proc_entry);
                }
            }
            STATUS_OK => {
                if proc.continuation.is_none()
                    && proc.initial_fn.is_none()
                    && proc.resume_continuations.is_empty()
                    && proc.rust_fn.is_none()
                {
                    // Nera keeps the initial process alive while it has links
                    // after its entry function completes. This preserves ETS
                    // ownership and link topology. On BEAM, the equivalent
                    // caller must explicitly wait after invoking the entry;
                    // a plain `erl -s` startup process terminates on return.
                    // The process will only exit when it receives an EXIT signal
                    // from a linked process or when the runtime shuts down.
                    let is_initial = proc.id == initial_pid.load(Ordering::Relaxed);
                    if is_initial && !proc.otp.links.is_empty() {
                        // A signal can arrive during the final Running slice
                        // and fail its wake. Publish the wait before checking
                        // the inbox, just as for an explicit receive.
                        if publish_wait(
                            proc,
                            &proc_entry,
                            ProcessState::Waiting(WaitReason::Receive {
                                timeout_deadline_ms: None,
                            }),
                            &timer_wheel,
                            &runnable_count,
                        ) {
                            local.push(proc_entry);
                        }
                        // Otherwise the process sleeps until an EXIT
                        // signal or message wakes it, at which point it will
                        // exit normally (no more code to run).
                        continue;
                    }

                    let (_, monitors_in) = proc.publish_exit(&timer_wheel, &process_table);
                    runnable_count.fetch_sub(1, Ordering::AcqRel);
                    let pid = proc.id;
                    let exit_reason = crate::term::ErlTerm::atom(crate::atom_table::ATOM_NORMAL);
                    let links = std::mem::take(&mut proc.otp.links);
                    drop(proc);
                    propagate_exit_signals(
                        pid,
                        exit_reason,
                        links,
                        monitors_in,
                        &process_table,
                        &injector,
                        &runnable_count,
                        &alive_count,
                        &any_crash,
                        &initial_pid,
                        &registered_names,
                        &timer_wheel,
                        &io_pool,
                        #[cfg(reactor_supported)]
                        &reactor,
                    );
                    timer_wheel.remove_for_pid(pid);
                    cancel_process_io(
                        pid,
                        &io_pool,
                        #[cfg(reactor_supported)]
                        &reactor,
                    );
                    alive_count.fetch_sub(1, Ordering::AcqRel);
                    process_table.remove(&pid);
                } else {
                    // More work to do.
                    proc.transition(ProcessState::Ready);
                    drop(proc);
                    local.push(proc_entry);
                }
            }
            STATUS_HIBERNATE => {
                // Hibernate: discard heap, save MFA for wake-up, suspend.

                // Retrieve the MFA from thread-local (set by nera_rt_hibernate).
                let mfa = crate::ffi::process::HIBERNATE_MFA.with(|cell| cell.borrow_mut().take());

                if let Some((mod_id, fun_id, args)) = mfa {
                    // SAFETY: hibernate arguments belong to the locked, live process.
                    unsafe {
                        proc.retain_hibernate_args(mod_id, fun_id, args);
                    }
                }

                // SAFETY: the process is locked and compiled execution has
                // returned; retained roots still belong to its live heap.
                unsafe { proc.hibernate() };
                let has_queued_messages = !proc.mailbox.is_empty();
                proc.transition(ProcessState::Waiting(WaitReason::Receive {
                    timeout_deadline_ms: None,
                }));
                runnable_count.fetch_sub(1, Ordering::AcqRel);
                drop(proc);

                // Race check: message may have arrived
                if (has_queued_messages || !proc_entry.inbox.is_empty()) && proc_entry.try_wake() {
                    runnable_count.fetch_add(1, Ordering::AcqRel);
                    local.push(proc_entry);
                    continue;
                }
            }
            _ => {
                // STATUS_EXCEPTION or unknown: print crash report and mark exited.
                let exit_reason;
                if ctx_status == STATUS_EXCEPTION {
                    let pid = proc.id;
                    let class_name = match proc.context.exception_class {
                        0 => "throw",
                        1 => "error",
                        2 => "exit",
                        _ => "unknown",
                    };
                    let reason = crate::term::ErlTerm(proc.context.result);
                    exit_reason = match proc.context.exception_class {
                        // Uncaught errors exit with {Reason, Stacktrace} and
                        // uncaught throws with {{nocatch, Value}, Stacktrace},
                        // as on BEAM. Build it before propagation while the
                        // dying process still owns the reason and captured trace.
                        class @ (0 | 1) => {
                            // SAFETY: run_slice refreshed the context's heap/trace
                            // pointers; the process is locked and no GC or compiled
                            // execution runs before its signals have been copied.
                            let stack = unsafe {
                                crate::ffi::nera_rt_get_exception_stacktrace(&mut proc.context)
                            };
                            let reason = if class == 0 {
                                let nocatch = crate::term::ErlTerm::atom(
                                    crate::atom_table::global_atom_table().intern("nocatch"),
                                );
                                proc.heap.alloc_tuple(&[nocatch, reason])
                            } else {
                                reason
                            };
                            proc.heap
                                .alloc_tuple(&[reason, crate::term::ErlTerm(stack)])
                        }
                        _ => reason,
                    };
                    let is_initial_process = pid == initial_pid.load(Ordering::SeqCst);
                    let report_crash = proc.context.exception_class != 2
                        || (is_initial_process
                            && reason.as_atom_id() != Some(crate::atom_table::ATOM_NORMAL));
                    if report_crash {
                        use std::io::Write;
                        // SAFETY: the process guard keeps its heap and borrowed
                        // owners live. Formatting cannot reenter or run moving GC.
                        let reason_str = unsafe { crate::bif::format_crash_term(reason, false) };
                        crate::diagnostic_stderr::write_diagnostic(|stderr| {
                            writeln!(
                                stderr,
                                "Error in process <0.{}.0>: {}:{}",
                                pid, class_name, reason_str
                            )?;
                            let trace = &proc.exception_trace;
                            if !trace.is_empty() {
                                let atoms = crate::atom_table::global_atom_table();
                                let frame_name = |id| match atoms.resolve_name(id) {
                                    Some(name) if name.len() <= 1024 => name,
                                    Some(_) => crate::bif::CRASH_FIELD_TRUNCATED,
                                    None => "?",
                                };
                                writeln!(stderr, "Stacktrace (most recent call first):")?;
                                for frame in trace.iter() {
                                    let mod_name = frame_name(frame.module);
                                    let fun_name = frame_name(frame.function);
                                    if let Some(line) = frame.line.filter(|&line| line > 0) {
                                        writeln!(
                                            stderr,
                                            "  {}:{}/{} ({}.erl, line {})",
                                            mod_name, fun_name, frame.arity, mod_name, line
                                        )?;
                                    } else {
                                        writeln!(
                                            stderr,
                                            "  {}:{}/{}",
                                            mod_name, fun_name, frame.arity
                                        )?;
                                    }
                                }
                            }
                            Ok(())
                        });
                        if is_initial_process {
                            any_crash.store(true, Ordering::SeqCst);
                        }
                    }
                } else {
                    exit_reason = crate::term::ErlTerm::atom(crate::atom_table::ATOM_NORMAL);
                }
                let (_, monitors_in) = proc.publish_exit(&timer_wheel, &process_table);
                runnable_count.fetch_sub(1, Ordering::AcqRel);
                let pid = proc.id;
                let links = std::mem::take(&mut proc.otp.links);
                drop(proc);
                cleanup_dead_process(
                    pid,
                    exit_reason,
                    links,
                    monitors_in,
                    &process_table,
                    &injector,
                    &runnable_count,
                    &alive_count,
                    &any_crash,
                    &initial_pid,
                    &registered_names,
                    &timer_wheel,
                    &io_pool,
                    #[cfg(reactor_supported)]
                    &reactor,
                );
            }
        }
    }
}

/// Check if the scheduler should terminate: all processes have exited
/// or all remaining processes are waiting (deadlock) and the injector
/// is empty of ready processes.
///
/// A process is considered "potentially runnable" if:
/// - Its status is Ready or Running, OR
/// - Its status is Waiting and a wake condition exists (mailbox message,
///   published timed-receive deadline, or pending timer callback).
///
/// A timed receive owns its liveness across registration and expiration
/// handoffs, until the wake CAS publishes Ready.
fn should_terminate(
    process_table: &ProcessTable,
    _injector: &Arc<Injector<Arc<ProcessEntry>>>,
    timer_wheel: &Arc<TimerWheel>,
    io_pool: &Arc<IoPool>,
    alive_count: &Arc<AtomicI64>,
    #[cfg(reactor_supported)] reactor: &ReactorHandle,
) -> bool {
    // Fast path: all processes have exited and been cleaned up.
    if alive_count.load(Ordering::Acquire) <= 0 {
        return true;
    }

    // If there are pending timers, processes will be woken in the future.
    if timer_wheel.has_pending_timers() {
        return false;
    }
    // If there are pending I/O operations, processes will be woken when they complete.
    if io_pool.has_pending() {
        return false;
    }
    // If the reactor has pending operations, processes will be woken on I/O readiness.
    #[cfg(reactor_supported)]
    if reactor.has_pending() {
        return false;
    }

    processes_are_blocked(process_table)
}

/// Final process-state scan, also covering timer registration/expiry handoffs.
fn processes_are_blocked(process_table: &ProcessTable) -> bool {
    // Collect process entry Arcs, then check each individually.
    if process_table.is_empty() {
        return true;
    }
    let entries: Vec<Arc<ProcessEntry>> = process_table.iter().map(|r| r.value().clone()).collect();
    // Check if any process is still runnable.
    for entry in &entries {
        // Fast pre-filter via atomic_status (no Mutex needed).
        let astatus = entry.published_status();
        match astatus {
            ASTATUS_READY | ASTATUS_RUNNING => {
                return false;
            }
            ASTATUS_IO_WAIT => {
                // Process is waiting for I/O — will be woken by io_pool or reactor.
                return false;
            }
            ASTATUS_WAITING => {
                // Check lock-free inbox first (no lock needed).
                if !entry.inbox.is_empty() {
                    return false;
                }
                // Need Mutex to check wait_reason and mailbox.
                let proc = entry.lock_for_runtime();
                // The receive deadline bridges the expiry handoff: the timer
                // thread removes the entry before its wake CAS publishes
                // READY. That is not deadlock. publish_wait registers the
                // timer before WAITING, but stays conservative here.
                if matches!(
                    proc.wait_reason(),
                    Some(WaitReason::Receive {
                        timeout_deadline_ms: Some(_),
                    })
                ) {
                    return false;
                }
                let waiting_for_receive =
                    matches!(proc.wait_reason(), Some(WaitReason::Receive { .. }) | None);
                if waiting_for_receive && !proc.mailbox.is_empty() {
                    return false;
                }
            }
            ASTATUS_EXITED => {
                // Still in the table: its exit cleanup has released its
                // runnable slot but not yet delivered the EXIT and DOWN
                // signals that can wake a linked or monitoring process.
                return false;
            }
            _ => {}
        }
    }
    // All processes are Waiting with empty mailboxes.
    true
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{ProcessInner, ProcessStatus};
    use crate::term::ErlTerm;
    use std::sync::atomic::AtomicU64;
    use std::time::{Duration, Instant};

    #[cfg(not(target_env = "msvc"))]
    #[test]
    fn idle_allocator_decay_releases_dirty_arena_pages() {
        use tikv_jemalloc_ctl::{epoch, raw};
        use tikv_jemalloc_sys::{dallocx, mallocx, MALLOCX_ARENA, MALLOCX_TCACHE_NONE};

        // A private arena keeps other tests from reusing these freed pages.
        let arena = unsafe { raw::read::<u32>(b"arenas.create\0") }.unwrap();
        let decay_name = format!("arena.{arena}.dirty_decay_ms\0");
        let dirty_name = format!("stats.arenas.{arena}.pdirty\0");
        let destroy_name = format!("arena.{arena}.destroy\0");
        unsafe { raw::write(decay_name.as_bytes(), 1000isize) }.unwrap();
        let flags = MALLOCX_ARENA(arena as usize) | MALLOCX_TCACHE_NONE;
        let mut allocations = Vec::with_capacity(4096);
        for _ in 0..4096 {
            let ptr = unsafe { mallocx(4096, flags) };
            assert!(!ptr.is_null());
            unsafe { std::ptr::write_bytes(ptr.cast::<u8>(), 1, 4096) };
            allocations.push(ptr);
        }
        for ptr in allocations {
            unsafe { dallocx(ptr, flags) };
        }
        let read_dirty = || {
            epoch::advance().unwrap();
            unsafe { raw::read::<usize>(dirty_name.as_bytes()) }.unwrap()
        };
        let before = read_dirty();
        let page_size = unsafe { raw::read::<usize>(b"arenas.page\0") }.unwrap();
        let scheduler = Scheduler::new(1);
        let wheel = scheduler.timer_wheel.clone();
        let table = scheduler.process_table.clone();
        let injector = scheduler.injector.clone();
        let runnable = scheduler.runnable_count.clone();
        let shutdown = scheduler.shutdown.clone();
        let timer = thread::spawn(move || {
            timer_thread_loop(
                wheel,
                table,
                injector,
                runnable,
                shutdown,
                Arc::new(ParkedWorkers::new(1)),
                Arc::new(vec![]),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut after = before;
        while Instant::now() < deadline && after > before / 4 {
            thread::sleep(Duration::from_millis(100));
            after = read_dirty();
        }
        scheduler.shutdown.store(true, Ordering::SeqCst);
        scheduler.timer_wheel.notify();
        timer.join().unwrap();
        let destroyed = unsafe {
            tikv_jemalloc_sys::mallctl(
                destroy_name.as_ptr().cast(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(destroyed, 0);
        assert!(
            before >= (16 * 1024 * 1024 / page_size) / 2,
            "expected dirty pages after freeing 16 MiB, got {before}"
        );
        assert!(
            after <= before / 4,
            "dirty pages remained idle: {before} -> {after}"
        );
    }

    // NERA-42: execute the actual worker idle path with controlled park returns.
    // Shutdown lands at each park the idle path reaches: the two
    // deadlock-confirmation parks, and the park until woken while a timer is
    // pending.
    #[test]
    fn shutdown_never_reparks_workers() {
        for (stop_at, timer_pending) in [(0, false), (1, false), (2, false), (1, true)] {
            let scheduler = Scheduler::new(1);
            if stop_at != 0 {
                // A real live process blocked forever on receive exercises
                // the slower deadlock-confirmation path, not the all-exited path.
                let pid = scheduler.next_pid();
                scheduler.spawn_process(Process::new(pid));
                let Steal::Success(entry) = scheduler.injector.steal() else {
                    panic!("new process must be queued");
                };
                entry
                    .lock_for_runtime()
                    .transition(ProcessState::Waiting(WaitReason::Receive {
                        timeout_deadline_ms: None,
                    }));
                scheduler.runnable_count.fetch_sub(1, Ordering::AcqRel);
                if timer_pending {
                    scheduler
                        .timer_wheel
                        .insert(crate::timer::current_time_ms() + 3_600_000, pid);
                }
            }
            let worker = Worker::new_fifo();
            let stealers = Arc::new(vec![worker.stealer()]);
            let parks = std::cell::Cell::new(0);
            #[cfg(reactor_supported)]
            let (reactor, join) = crate::reactor::spawn_reactor();
            worker_loop(
                0,
                worker,
                scheduler.injector.clone(),
                stealers,
                scheduler.process_table.clone(),
                scheduler.shutdown.clone(),
                scheduler.runnable_count.clone(),
                scheduler.alive_count.clone(),
                scheduler.any_crash.clone(),
                scheduler.initial_pid.clone(),
                1,
                scheduler.registered_names.clone(),
                scheduler.timer_wheel.clone(),
                scheduler.io_pool.clone(),
                scheduler.worker_stats[0].clone(),
                scheduler.worker_inboxes[0].clone(),
                Arc::new(vec![]),
                Arc::new(ParkedWorkers::new(1)),
                |_| {
                    let count = parks.get() + 1;
                    parks.set(count);
                    assert!(
                        stop_at > 0 && count <= stop_at,
                        "worker reparked after shutdown"
                    );
                    if count == stop_at {
                        scheduler.shutdown.store(true, Ordering::SeqCst);
                    }
                },
                #[cfg(reactor_supported)]
                reactor.clone(),
            );
            assert_eq!(parks.get(), stop_at);
            #[cfg(reactor_supported)]
            {
                reactor.shutdown();
                join.join().unwrap();
            }
        }
    }

    // NERA-42: every thread in this run must receive the shutdown wake,
    // independently of the process-global scheduler OnceLock.
    #[test]
    fn shutdown_unparks_this_runs_workers() {
        let scheduler = Scheduler::new(2);
        let slots = Arc::new((0..2).map(|_| OnceLock::new()).collect::<Vec<_>>());
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let (done, completed) = std::sync::mpsc::channel();
        let mut handles = Vec::new();
        for id in 0..2 {
            let slots = slots.clone();
            let barrier = barrier.clone();
            let done = done.clone();
            let shutdown = scheduler.shutdown.clone();
            handles.push(thread::spawn(move || {
                slots[id].set(thread::current()).unwrap();
                barrier.wait();
                // Unpark before park leaves a token; unpark during park wakes.
                // Ignore unrelated spurious wakeups.
                loop {
                    thread::park();
                    if shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                }
                done.send(id).unwrap();
            }));
        }
        barrier.wait();
        stop_workers(
            &scheduler.shutdown,
            &scheduler.timer_wheel,
            &scheduler.io_pool,
            &slots,
        );
        let woke = (0..2).all(|_| completed.recv_timeout(Duration::from_secs(5)).is_ok());
        // Bound a broken test without leaving blocked threads behind.
        for handle in &handles {
            handle.thread().unpark();
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert!(woke, "shutdown must unpark all of this run's workers");
    }

    fn monitor_test_handle(
        scheduler: &Scheduler,
        #[cfg(reactor_supported)] reactor: ReactorHandle,
    ) -> SchedulerHandle {
        SchedulerHandle {
            injector: Arc::clone(&scheduler.injector),
            process_table: Arc::clone(&scheduler.process_table),
            next_pid: Arc::clone(&scheduler.next_pid),
            runnable_count: Arc::clone(&scheduler.runnable_count),
            alive_count: Arc::clone(&scheduler.alive_count),
            registered_names: Arc::clone(&scheduler.registered_names),
            timer_wheel: Arc::clone(&scheduler.timer_wheel),
            worker_notify: Arc::clone(&scheduler.worker_notify),
            io_pool: Arc::clone(&scheduler.io_pool),
            #[cfg(reactor_supported)]
            reactor,
            worker_inboxes: Arc::clone(&scheduler.worker_inboxes),
            num_workers: scheduler.num_threads,
            worker_threads: Arc::new(Vec::new()),
            dispatch_rr: AtomicU32::new(0),
            parked: Arc::new(ParkedWorkers::new(scheduler.num_threads)),
        }
    }

    fn with_alias_processes(test: impl FnOnce(&SchedulerHandle, &ProcessEntry, &ProcessEntry)) {
        let scheduler = Scheduler::new(2);
        let (_, owner) = running_process(&scheduler);
        let (_, peer) = running_process(&scheduler);
        #[cfg(reactor_supported)]
        let (reactor, join) = crate::reactor::spawn_reactor();
        let handle = monitor_test_handle(
            &scheduler,
            #[cfg(reactor_supported)]
            reactor.clone(),
        );
        #[cfg(reactor_supported)]
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            test(&handle, &owner, &peer)
        }));
        #[cfg(reactor_supported)]
        {
            reactor.shutdown();
            join.join().unwrap();
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
        }
    }

    fn install_reply_alias(
        context: &mut crate::process::ProcessContext,
        caller: &mut Process,
        handle: &SchedulerHandle,
        peer: ProcessId,
    ) -> (u64, MonitorRef, u64) {
        let atoms = crate::atom_table::global_atom_table();
        let option = caller.heap.alloc_tuple(&[
            ErlTerm::atom(atoms.intern("alias")),
            ErlTerm::atom(atoms.intern("demonitor")),
        ]);
        let opts = caller.heap.alloc_cons(option, ErlTerm::nil());
        let flush = caller
            .heap
            .alloc_cons(ErlTerm::atom(atoms.intern("flush")), ErlTerm::nil());
        context.runtime = handle;
        context.heap_ptr = &mut caller.heap;
        context.otp_ptr = &mut caller.otp;
        context.mailbox_ptr = &mut caller.mailbox;
        // SAFETY: the owner is locked, and the handle and boxed options remain
        // live for all calls using this context.
        unsafe {
            let reference = crate::ffi::process::nera_rt_monitor_3(
                context,
                ErlTerm::atom(crate::atom_table::ATOM_PROCESS).0,
                ErlTerm::pid(peer).0,
                opts.0,
            );
            let pointer = ErlTerm(reference)
                .as_boxed_ptr()
                .expect("monitor reference");
            (
                reference,
                *pointer.add(crate::term::REFERENCE_ID_WORD_INDEX),
                flush.0,
            )
        }
    }

    // NERA-573: exercise the real send's copy boundary, which follows owner
    // resolution but precedes the append, while the caller owns its mailbox.
    fn check_timeout_reply_order(send_first: bool) {
        use crate::ffi::process::*;
        use crate::message::{ImmediateTerm, MessageFragment};
        use crate::process::ProcessContext;
        use std::sync::mpsc::channel;

        with_alias_processes(|handle, owner, peer| {
            let peer_pid = peer.lock().id;
            let mut caller = owner.lock_for_runtime();
            let owner_pid = caller.id;
            let mut ctx = ProcessContext::new(owner_pid);
            let (reference, id, flush) =
                install_reply_alias(&mut ctx, &mut caller, handle, peer_pid);
            let (resolved, at_copy) = channel();
            let (finish_copy, copy_allowed) = channel();
            let guard_wait = Duration::from_secs(5);
            let earlier = ErlTerm::atom(crate::atom_table::global_atom_table().intern("unrelated"));
            let reply = ErlTerm::atom(crate::atom_table::global_atom_table().intern("reply"));
            thread::scope(|scope| {
                let worker = scope.spawn(move || {
                    let mut sender = ProcessContext::new(peer_pid);
                    sender.runtime = handle;
                    // SAFETY: the context is thread-local and the handle
                    // outlives this thread. Both messages are immediate.
                    unsafe {
                        nera_rt_send_message(&mut sender, ErlTerm::pid(owner_pid).0, earlier.0);
                        send_alias(&mut sender, id, || {
                            resolved.send(()).unwrap();
                            copy_allowed.recv_timeout(guard_wait).unwrap();
                            MessageFragment::Immediate(ImmediateTerm::new(reply))
                        });
                    }
                });
                at_copy.recv_timeout(guard_wait).unwrap();
                let pending = if send_first {
                    finish_copy.send(()).unwrap();
                    worker.join().unwrap();
                    assert!(caller.mailbox.is_empty());
                    assert_eq!(owner.inbox.len(), 2);
                    None
                } else {
                    Some(worker)
                };
                // SAFETY: caller guard and context storage remain live.
                unsafe {
                    nera_rt_demonitor_2(&mut ctx, reference, flush);
                }
                if let Some(worker) = pending {
                    finish_copy.send(()).unwrap();
                    worker.join().unwrap();
                }
            });
            // SAFETY: as above. This is the same prefix exposure and mailbox
            // scan used by the compiled zero-wait poll.
            unsafe {
                nera_rt_expose_call_replies(&mut ctx);
            }
            caller.mailbox.reset_scan();
            assert_eq!(
                caller.mailbox.try_match_next().map(|(_, term)| term),
                Some(earlier)
            );
            if send_first {
                assert_eq!(
                    caller.mailbox.try_match_next().map(|(_, term)| term),
                    Some(reply)
                );
                assert_eq!(caller.mailbox.accept_last(), reply);
            }
            assert_eq!(caller.mailbox.messages().collect::<Vec<_>>(), [earlier]);
            assert!(owner.inbox.is_empty());
            assert_eq!(handle.process_table.active_reply_aliases(), 0);
            assert!(caller.otp.monitors_outgoing.is_empty());
            assert!(peer.monitored_by().is_empty());
        });
    }

    #[test]
    fn local_alias_admitted_reply_is_visible_after_timeout_cleanup() {
        check_timeout_reply_order(true);
    }

    #[test]
    fn local_alias_prepared_reply_cannot_append_after_timeout_cleanup() {
        check_timeout_reply_order(false);
    }

    #[test]
    fn local_alias_caller_exit_rejects_a_prepared_reply_and_removes_both_records() {
        use crate::ffi::process::send_alias;
        use crate::message::{ImmediateTerm, MessageFragment};
        use crate::process::ProcessContext;
        use std::sync::mpsc::channel;

        with_alias_processes(|handle, owner, peer| {
            let peer_pid = peer.lock().id;
            let mut caller = owner.lock_for_runtime();
            let mut ctx = ProcessContext::new(caller.id);
            let (_, id, _) = install_reply_alias(&mut ctx, &mut caller, handle, peer_pid);
            assert_eq!(peer.monitored_by(), [caller.id]);
            let (resolved, at_copy) = channel();
            let (finish_copy, copy_allowed) = channel();
            let guard_wait = Duration::from_secs(5);
            thread::scope(|scope| {
                scope.spawn(move || {
                    let mut sender = ProcessContext::new(peer_pid);
                    sender.runtime = handle;
                    // SAFETY: this thread owns its context; the scheduler is
                    // live and the reply payload is immediate.
                    unsafe {
                        send_alias(&mut sender, id, || {
                            resolved.send(()).unwrap();
                            copy_allowed.recv_timeout(guard_wait).unwrap();
                            MessageFragment::Immediate(ImmediateTerm::new(ErlTerm::atom(
                                crate::atom_table::ATOM_OK,
                            )))
                        });
                    }
                });
                at_copy.recv_timeout(guard_wait).unwrap();
                caller.publish_exit(&handle.timer_wheel, &handle.process_table);
                finish_copy.send(()).unwrap();
            });
            assert!(owner.inbox.is_empty());
            assert_eq!(handle.process_table.active_reply_aliases(), 0);
            assert!(caller.otp.monitors_outgoing.is_empty());
            assert!(peer.monitored_by().is_empty());
            assert_ne!(peer.published_status(), ASTATUS_EXITED);
        });
    }

    #[test]
    fn local_alias_pending_exit_reacquires_a_slot_at_receive_and_io_wait() {
        use crate::atom_table::{ATOM_EXIT_SIGNAL, ATOM_KILL, ATOM_KILLED};
        use crate::message::MessageFragment;

        for io_wait in [false, true] {
            let scheduler = Scheduler::new(1);
            let (pid, entry) = running_process(&scheduler);
            let mut guard = entry.lock_for_runtime();
            let proc = &mut *guard;
            let signal = proc.heap.alloc_tuple(&[
                ErlTerm::atom(ATOM_EXIT_SIGNAL),
                ErlTerm::pid(scheduler.next_pid()),
                ErlTerm::atom(ATOM_KILL),
            ]);
            // SAFETY: the running process exclusively owns this live term.
            let fragment = unsafe { MessageFragment::from_term(signal) };
            entry.inbox.push(MessageFragment::ExitSignal {
                message: Box::new(fragment),
                normal_self_exit: false,
            });
            crate::process::expose_inbox_prefix(&entry, proc.id, &mut proc.heap, &mut proc.mailbox);
            assert!(entry.inbox.is_empty());
            assert_eq!(proc.mailbox.visible_len(), 0);
            let woke = if io_wait {
                publish_io_wait(guard, &entry, &scheduler.runnable_count)
            } else {
                let state = ProcessState::Waiting(WaitReason::Receive {
                    timeout_deadline_ms: None,
                });
                publish_wait(
                    guard,
                    &entry,
                    state,
                    &scheduler.timer_wheel,
                    &scheduler.runnable_count,
                )
            };
            assert!(woke, "pending signal must reschedule process {pid}");
            assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 1);
            assert_eq!(entry.published_status(), ASTATUS_READY);
            let mut guard = entry.lock_for_runtime();
            // SAFETY: the rescheduled owner exclusively owns these copied slots.
            assert_eq!(
                unsafe { crate::process::process_exit_signals(&mut guard) },
                Some(ErlTerm::atom(ATOM_KILLED))
            );
        }
    }

    /// Park a passive receive on `entry` over a fresh loopback socket. The
    /// returned peer keeps the connection open.
    #[cfg(mio_supported)]
    fn park_receive_on(entry: &ProcessEntry) -> std::net::TcpStream {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let mut proc = entry.lock_for_runtime();
        let pid = proc.id;
        crate::socket::passive_read::hold(
            &mut proc.otp,
            socket,
            crate::socket::passive_read::Receive::new(
                pid,
                crate::socket::tcp::ReceiveKind::Available,
                Vec::new(),
                None,
            ),
        );
        peer
    }

    /// A readiness signal that lands before IO_WAIT is published fails its
    /// CAS; the worker sees the flag after publishing and queues the process
    /// itself, exactly once.
    #[cfg(mio_supported)]
    #[test]
    fn readiness_before_the_wait_is_published_makes_the_worker_wake_itself() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::readiness_before_the_wait_is_published_makes_the_worker_wake_itself",
        ) {
            return;
        }
        let scheduler = Scheduler::new(1);
        let (_pid, entry) = running_process(&scheduler);
        let _peer = park_receive_on(&entry);
        entry
            .io_ready
            .store(crate::socket::passive_read::READY, Ordering::SeqCst);
        assert!(
            !entry.try_wake_io_seqcst(),
            "a running process cannot leave IO_WAIT"
        );
        let guard = entry.lock_for_runtime();
        assert!(publish_io_wait(guard, &entry, &scheduler.runnable_count));
        assert_eq!(entry.published_status(), ASTATUS_READY);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 1);
        assert!(!entry.try_wake_io_seqcst(), "only one wake leaves IO_WAIT");
    }

    /// An I/O wait with no parked passive receive (an accept, a send, UDP or
    /// pool I/O) gets no readiness signal and does not read the flag.
    #[cfg(mio_supported)]
    #[test]
    fn an_io_wait_without_a_parked_receive_ignores_the_flag() {
        let scheduler = Scheduler::new(1);
        let (_pid, entry) = running_process(&scheduler);
        entry
            .io_ready
            .store(crate::socket::passive_read::READY, Ordering::SeqCst);
        let guard = entry.lock_for_runtime();
        assert!(!publish_io_wait(guard, &entry, &scheduler.runnable_count));
        assert_eq!(entry.published_status(), ASTATUS_IO_WAIT);
    }

    /// With the flag clear the wait is published, and a later signal still
    /// wakes it.
    #[cfg(mio_supported)]
    #[test]
    fn a_wait_published_without_the_flag_is_woken_by_a_later_signal() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::a_wait_published_without_the_flag_is_woken_by_a_later_signal",
        ) {
            return;
        }
        let scheduler = Scheduler::new(1);
        let (_pid, entry) = running_process(&scheduler);
        let _peer = park_receive_on(&entry);
        let guard = entry.lock_for_runtime();
        assert!(!publish_io_wait(guard, &entry, &scheduler.runnable_count));
        assert_eq!(entry.published_status(), ASTATUS_IO_WAIT);
        entry
            .io_ready
            .store(crate::socket::passive_read::READY, Ordering::SeqCst);
        assert!(entry.try_wake_io_seqcst());
        assert_eq!(entry.published_status(), ASTATUS_READY);
    }

    #[test]
    fn reciprocal_monitor_calls_do_not_wait_for_peer_execution() {
        use crate::atom_table::{global_atom_table, ATOM_PROCESS, ATOM_TRUE, LOCAL_NODE_NAME};
        use crate::ffi::process::{nera_rt_demonitor, nera_rt_demonitor_2, nera_rt_monitor};
        use crate::process::ProcessContext;

        let scheduler = Scheduler::new(2);
        let a = scheduler.spawn_process(Process::new(scheduler.next_pid()));
        let b = scheduler.spawn_process(Process::new(scheduler.next_pid()));
        let atoms = global_atom_table();
        let name_a = atoms.intern("reciprocal_monitor_a");
        let name_b = atoms.intern("reciprocal_monitor_b");
        let info = ErlTerm::atom(atoms.intern("info"));
        let node = ErlTerm::atom(atoms.intern(LOCAL_NODE_NAME));
        scheduler
            .registered_names
            .write()
            .extend([(name_a, a), (name_b, b)]);
        #[cfg(reactor_supported)]
        let (reactor, join) = crate::reactor::spawn_reactor();
        let handle = monitor_test_handle(
            &scheduler,
            #[cfg(reactor_supported)]
            reactor.clone(),
        );

        let mut completed = Vec::new();
        for (caller, peer, peer_name) in [(a, b, name_b), (b, a, name_a)] {
            let caller_entry = scheduler.process_table.get(&caller).unwrap().clone();
            let peer_entry = scheduler.process_table.get(&peer).unwrap().clone();
            let handle = &handle;
            // NERA-447: hold both workers' execution guards, but test each edge
            // separately so a failure can release the peer and join the caller.
            let finished_while_peer_running = thread::scope(|scope| {
                let peer_guard = peer_entry.lock_for_runtime();
                let (done, completion) = std::sync::mpsc::channel();
                let worker = scope.spawn(move || {
                    let mut caller_guard = caller_entry.lock_for_runtime();
                    let process = &mut *caller_guard;
                    let name = ErlTerm::atom(peer_name);
                    let object = process.heap.alloc_tuple(&[name, node]);
                    let opts = process.heap.alloc_cons(info, ErlTerm::nil());
                    let mut ctx = ProcessContext::new(caller);
                    ctx.runtime = handle;
                    ctx.heap_ptr = &mut process.heap;
                    ctx.otp_ptr = &mut process.otp;
                    ctx.mailbox_ptr = &mut process.mailbox;
                    let kind = ErlTerm::atom(ATOM_PROCESS).0;
                    // SAFETY: the caller's backing fields stay locked across all calls,
                    // and every boxed argument and reference lives on its heap.
                    let (removed, active) = unsafe {
                        let bare = nera_rt_monitor(&mut ctx, kind, name.0);
                        let tuple = nera_rt_monitor(&mut ctx, kind, object.0);
                        assert!(ErlTerm(bare).is_reference() && ErlTerm(tuple).is_reference());
                        (
                            nera_rt_demonitor(&mut ctx, bare),
                            nera_rt_demonitor_2(&mut ctx, tuple, opts.0),
                        )
                    };
                    assert_eq!(removed, ErlTerm::atom(ATOM_TRUE).0);
                    assert_eq!(active, ErlTerm::atom(ATOM_TRUE).0);
                    done.send(()).unwrap();
                });
                let finished = completion.recv_timeout(Duration::from_secs(2)).is_ok();
                drop(peer_guard);
                worker.join().unwrap();
                finished
            });
            completed.push(finished_while_peer_running);
        }
        #[cfg(reactor_supported)]
        {
            reactor.shutdown();
            join.join().unwrap();
        }
        assert_eq!(
            completed,
            [true, true],
            "reciprocal monitor and demonitor must finish with both execution guards held"
        );
    }

    #[test]
    fn published_exit_blocks_late_monitor_during_timer_cancellation() {
        let scheduler = Scheduler::new(1);
        let (pid, entry) = running_process(&scheduler);
        let observer = scheduler.next_pid();
        let (held, late) = (1, 2);
        assert!(entry.add_incoming_monitor(held, observer));
        let wheel = &scheduler.timer_wheel;
        wheel.register_message_timer(
            1,
            Duration::ZERO,
            crate::timer::MessageDelivery {
                dest: pid,
                message: crate::message::MessageFragment::Immediate(
                    crate::message::ImmediateTerm::new(ErlTerm::atom(crate::atom_table::ATOM_OK)),
                ),
            },
            Some(&entry),
        );
        thread::scope(|scope| {
            let (firing, in_flight) = std::sync::mpsc::channel();
            let (finish, release_timer) = std::sync::mpsc::channel();
            scope.spawn(move || {
                wheel.fire_due_message_timers(|_| {
                    firing.send(()).unwrap();
                    release_timer.recv().is_ok()
                });
            });
            in_flight.recv_timeout(Duration::from_secs(5)).unwrap();
            let exiting = scope.spawn(|| {
                entry
                    .lock_for_runtime()
                    .publish_exit(wheel, &scheduler.process_table)
            });
            // is_process_alive/1 reads this state, even while the exit waits on a fired timer.
            let deadline = Instant::now() + Duration::from_secs(5);
            while entry.published_status() != ASTATUS_EXITED {
                assert!(
                    Instant::now() < deadline,
                    "the process did not publish its exit"
                );
                thread::yield_now();
            }
            let (calling, started) = std::sync::mpsc::channel();
            let (done, completion) = std::sync::mpsc::channel();
            let target = &entry;
            scope.spawn(move || {
                calling.send(()).unwrap();
                done.send(target.add_incoming_monitor(late, observer))
                    .unwrap();
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            let during_cancel = completion.recv_timeout(Duration::from_secs(1));
            finish.send(()).unwrap();
            let installed = during_cancel
                .unwrap_or_else(|_| completion.recv_timeout(Duration::from_secs(5)).unwrap());
            let (_, drained) = exiting.join().unwrap();
            assert!(
                !installed,
                "a monitor attached after liveness reported exited"
            );
            assert_eq!(
                during_cancel,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            );
            assert_eq!(drained, HashMap::from([(held, observer)]));
        });
    }

    /// An exit published through the scheduler's own path releases a readiness
    /// notification still queued for the process; the exit, not only the
    /// cleanup helper, owns this.
    #[test]
    #[cfg(mio_supported)]
    fn publishing_an_exit_releases_a_queued_read_notification() {
        let scheduler = Scheduler::new(1);
        let (_pid, entry) = running_process(&scheduler);
        let in_flight = Arc::new(std::sync::atomic::AtomicBool::new(true));
        entry
            .inbox
            .push(crate::message::MessageFragment::ActiveReadReady {
                stream_handle: crate::socket::SocketHandle::try_from_raw((1 << 32) | 126).unwrap(),
                in_flight: Arc::clone(&in_flight),
            });
        entry
            .lock_for_runtime()
            .publish_exit(&scheduler.timer_wheel, &scheduler.process_table);
        assert!(!in_flight.load(std::sync::atomic::Ordering::SeqCst));
    }

    // demonitor/2 with flush removes only a 'DOWN' already delivered: a
    // monitor its owner removed must deliver none when the monitored process
    // exits, as on BEAM, or the stray 'DOWN' lands in the owner's mailbox
    // after the flush.
    #[test]
    fn exit_delivers_down_only_for_monitors_still_held() {
        let scheduler = Scheduler::new(1);
        let owner_pid = scheduler.spawn_process(Process::new(scheduler.next_pid()));
        let dead_pid = scheduler.next_pid();
        let (held, removed) = (1_u64, 2_u64);
        let owner = scheduler.process_table.get(&owner_pid).unwrap().clone();
        owner
            .lock_for_runtime()
            .add_outgoing_monitor(held, dead_pid);
        let monitors_incoming: HashMap<MonitorRef, ProcessId> =
            [(held, owner_pid), (removed, owner_pid)]
                .into_iter()
                .collect();
        #[cfg(reactor_supported)]
        let (reactor, join) = crate::reactor::spawn_reactor();
        propagate_exit_signals(
            dead_pid,
            ErlTerm::atom(crate::atom_table::ATOM_NORMAL),
            HashSet::new(),
            monitors_incoming,
            &scheduler.process_table,
            &scheduler.injector,
            &scheduler.runnable_count,
            &scheduler.alive_count,
            &scheduler.any_crash,
            &scheduler.initial_pid,
            &scheduler.registered_names,
            &scheduler.timer_wheel,
            &scheduler.io_pool,
            #[cfg(reactor_supported)]
            &reactor,
        );
        #[cfg(reactor_supported)]
        {
            reactor.shutdown();
            join.join().unwrap();
        }
        assert_eq!(
            owner.inbox.len(),
            1,
            "only the held monitor delivers a 'DOWN'"
        );
        assert!(owner.lock_for_runtime().otp.monitors_outgoing.is_empty());
    }

    // A supervisor restarts a named child as soon as it gets the child's
    // 'EXIT', so the dead process's name must already be free, as on BEAM.
    // The dead process is linked to a named process that the exit kills in
    // turn, and an owner monitors that second process. Holding the owner's
    // lock stops propagation just before it delivers the 'DOWN': both names
    // must be free by then, with nothing yet in the owner's inbox.
    #[test]
    fn exit_frees_registered_names_before_any_signal() {
        let scheduler = Scheduler::new(1);
        let atoms = crate::atom_table::global_atom_table();
        let (dead_name, linked_name) = (
            atoms.intern("freed_dead_name"),
            atoms.intern("freed_linked_name"),
        );
        let owner_pid = scheduler.spawn_process(Process::new(scheduler.next_pid()));
        let linked_pid = scheduler.spawn_process(Process::new(scheduler.next_pid()));
        let dead_pid = scheduler.next_pid();
        let monitor = 1_u64;
        let owner = scheduler.process_table.get(&owner_pid).unwrap().clone();
        owner
            .lock_for_runtime()
            .add_outgoing_monitor(monitor, linked_pid);
        {
            let linked = scheduler.process_table.get(&linked_pid).unwrap().clone();
            linked.lock_for_runtime().add_link(dead_pid);
            assert!(linked.add_incoming_monitor(monitor, owner_pid));
        }
        scheduler
            .registered_names
            .write()
            .extend([(dead_name, dead_pid), (linked_name, linked_pid)]);
        #[cfg(reactor_supported)]
        let (reactor, join) = crate::reactor::spawn_reactor();

        let owner_guard = owner.lock_for_runtime();
        let freed_before_down = thread::scope(|scope| {
            let exiting = scope.spawn(|| {
                propagate_exit_signals(
                    dead_pid,
                    ErlTerm::atom(crate::atom_table::ATOM_BADARG),
                    [linked_pid].into_iter().collect(),
                    HashMap::new(),
                    &scheduler.process_table,
                    &scheduler.injector,
                    &scheduler.runnable_count,
                    &scheduler.alive_count,
                    &scheduler.any_crash,
                    &scheduler.initial_pid,
                    &scheduler.registered_names,
                    &scheduler.timer_wheel,
                    &scheduler.io_pool,
                    #[cfg(reactor_supported)]
                    &reactor,
                );
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            let freed = loop {
                if scheduler.registered_names.read().is_empty() {
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                thread::sleep(Duration::from_millis(1));
            };
            let undelivered = owner.inbox.is_empty();
            drop(owner_guard);
            exiting.join().unwrap();
            freed && undelivered
        });
        #[cfg(reactor_supported)]
        {
            reactor.shutdown();
            join.join().unwrap();
        }

        assert!(
            freed_before_down,
            "both names are free before the owner gets the 'DOWN'"
        );
        assert_eq!(
            owner.inbox.len(),
            1,
            "the owner then gets the linked process's 'DOWN'"
        );
    }

    // A supervisor may recreate a named table as soon as EXIT/DOWN arrives.
    // Hold the observer's lock so propagation cannot deliver its first DOWN.
    // Both direct exit and a linked-exit cascade must already have deleted
    // their named and unnamed tables, without touching another owner's table.
    #[test]
    fn exit_deletes_ets_before_any_signal() {
        let mut outcomes = Vec::new();
        for cascade in [false, true] {
            let scheduler = Scheduler::new(1);
            // Dedicated PIDs avoid the process-global ETS fixtures in other tests.
            let dead_pid = ProcessId::new(9_400_000 + u64::from(cascade) * 10);
            let linked_pid = ProcessId::new(dead_pid.get() + 1);
            scheduler.spawn_process(Process::new(dead_pid));
            scheduler
                .process_table
                .get(&dead_pid)
                .unwrap()
                .lock_for_runtime()
                .transition(ProcessState::Exited);
            let observer_pid =
                scheduler.spawn_process(Process::new(ProcessId::new(dead_pid.get() + 2)));
            let observer = scheduler.process_table.get(&observer_pid).unwrap().clone();
            let monitored_pid = if cascade { linked_pid } else { dead_pid };
            let monitor = 1_u64;
            observer
                .lock_for_runtime()
                .add_outgoing_monitor(monitor, monitored_pid);
            let (links, monitors) = if cascade {
                scheduler.spawn_process(Process::new(linked_pid));
                let linked = scheduler.process_table.get(&linked_pid).unwrap().clone();
                linked.lock_for_runtime().add_link(dead_pid);
                assert!(linked.add_incoming_monitor(monitor, observer_pid));
                ([linked_pid].into_iter().collect(), HashMap::new())
            } else {
                (
                    HashSet::new(),
                    [(monitor, observer_pid)].into_iter().collect(),
                )
            };
            let atoms = crate::atom_table::global_atom_table();
            let named = [("named_table".to_string(), ErlTerm::nil())];
            let mut owned_tables = Vec::new();
            for pid in [dead_pid, monitored_pid]
                .into_iter()
                .collect::<HashSet<_>>()
            {
                let name = atoms.intern(&format!("exit_order_ets_{}", pid.get()));
                owned_tables.push(crate::ets::ets_new_handle(name, &named, pid).unwrap());
                owned_tables.push(crate::ets::ets_new_handle(name, &[], pid).unwrap());
            }
            let survivor_name = atoms.intern(&format!("exit_order_survivor_{}", dead_pid.get()));
            let survivor = crate::ets::ets_new_handle(survivor_name, &named, observer_pid).unwrap();
            #[cfg(reactor_supported)]
            let (reactor, join) = crate::reactor::spawn_reactor();

            let guard = observer.lock_for_runtime();
            let mut heap = crate::heap::ProcessHeap::new();
            let undefined = ErlTerm::atom(crate::atom_table::ATOM_UNDEFINED);
            let removed_before_down = thread::scope(|scope| {
                let exiting = scope.spawn(|| {
                    cleanup_dead_process(
                        dead_pid,
                        ErlTerm::atom(crate::atom_table::ATOM_BADARG),
                        links,
                        monitors,
                        &scheduler.process_table,
                        &scheduler.injector,
                        &scheduler.runnable_count,
                        &scheduler.alive_count,
                        &scheduler.any_crash,
                        &scheduler.initial_pid,
                        &scheduler.registered_names,
                        &scheduler.timer_wheel,
                        &scheduler.io_pool,
                        #[cfg(reactor_supported)]
                        &reactor,
                    );
                });
                let deadline = Instant::now() + Duration::from_secs(5);
                let removed = loop {
                    if owned_tables.iter().all(|&table| {
                        crate::ets::ets_info(table, Some("owner"), &mut heap) == undefined
                    }) {
                        break true;
                    }
                    if Instant::now() >= deadline {
                        break false;
                    }
                    thread::yield_now();
                };
                let undelivered = observer.inbox.is_empty();
                drop(guard);
                exiting.join().unwrap();
                removed && undelivered
            });
            #[cfg(reactor_supported)]
            {
                reactor.shutdown();
                join.join().unwrap();
            }

            assert_eq!(observer.inbox.len(), 1, "the observer then gets DOWN");
            assert_eq!(
                crate::ets::ets_info(survivor, Some("owner"), &mut heap),
                ErlTerm::pid(observer_pid)
            );
            assert!(crate::ets::ets_delete_table(survivor));
            // Recreate each name for the observer, not the exited owner.
            for table in owned_tables.into_iter().filter(|table| table.is_atom()) {
                let name = table.as_atom_id().unwrap();
                assert_eq!(
                    crate::ets::ets_new_handle(name, &named, observer_pid),
                    Some(table)
                );
                assert!(crate::ets::ets_delete_table(table));
            }
            outcomes.push((cascade, removed_before_down));
        }
        assert!(
            outcomes.iter().all(|(_, removed)| *removed),
            "direct and cascading exits delete ETS before DOWN: {outcomes:?}"
        );
    }

    #[test]
    fn exit_transfers_ets_before_down_and_wakes_live_heir() {
        for heir_exited in [false, true] {
            let scheduler = Scheduler::new(1);
            let dead_pid = ProcessId::new(9_500_000 + u64::from(heir_exited) * 10);
            let heir_pid = ProcessId::new(dead_pid.get() + 1);
            scheduler.spawn_process(Process::new(dead_pid));
            scheduler.spawn_process(Process::new(heir_pid));
            let owner = scheduler.process_table.get(&dead_pid).unwrap().clone();
            let heir = scheduler.process_table.get(&heir_pid).unwrap().clone();
            owner.lock_for_runtime().transition(ProcessState::Exited);
            {
                let mut proc = heir.lock_for_runtime();
                proc.add_outgoing_monitor(1, dead_pid);
                proc.transition(if heir_exited {
                    ProcessState::Exited
                } else {
                    ProcessState::Waiting(crate::process::WaitReason::Receive {
                        timeout_deadline_ms: None,
                    })
                });
            }
            scheduler.runnable_count.store(0, Ordering::SeqCst);
            let name = crate::atom_table::global_atom_table()
                .intern(&format!("unit_exit_heir_{}", dead_pid.get()));
            // SAFETY: the small-integer gift has no heap storage.
            let config =
                unsafe { crate::ets::EtsHeir::new(heir_pid, Some(ErlTerm::small_int(42))) };
            let table = crate::ets::ets_new_handle_with_heir(
                name,
                &[("named_table".into(), ErlTerm::nil())],
                dead_pid,
                Some(config),
            )
            .unwrap();
            #[cfg(reactor_supported)]
            let (reactor, join) = crate::reactor::spawn_reactor();
            cleanup_dead_process(
                dead_pid,
                ErlTerm::atom(crate::atom_table::ATOM_NORMAL),
                HashSet::new(),
                [(1, heir_pid)].into_iter().collect(),
                &scheduler.process_table,
                &scheduler.injector,
                &scheduler.runnable_count,
                &scheduler.alive_count,
                &scheduler.any_crash,
                &scheduler.initial_pid,
                &scheduler.registered_names,
                &scheduler.timer_wheel,
                &scheduler.io_pool,
                #[cfg(reactor_supported)]
                &reactor,
            );
            #[cfg(reactor_supported)]
            {
                reactor.shutdown();
                join.join().unwrap();
            }
            let mut heap = crate::heap::ProcessHeap::new();
            if heir_exited {
                assert_eq!(
                    crate::ets::ets_info(table, Some("owner"), &mut heap),
                    ErlTerm::atom(crate::atom_table::ATOM_UNDEFINED)
                );
                assert!(heir.inbox.is_empty());
                assert_eq!(scheduler.runnable_count.load(Ordering::SeqCst), 0);
            } else {
                assert_eq!(
                    crate::ets::ets_info(table, Some("owner"), &mut heap),
                    ErlTerm::pid(heir_pid)
                );
                assert_eq!(
                    scheduler.runnable_count.load(Ordering::SeqCst),
                    1,
                    "wake only once for transfer and DOWN"
                );
                assert_eq!(heir.published_status(), crate::process::ASTATUS_READY);
                let first = heir.inbox.pop().unwrap().copy_to_heap(&mut heap);
                let expected = heap.alloc_tuple(&[
                    ErlTerm::atom(crate::atom_table::global_atom_table().intern("ETS-TRANSFER")),
                    table,
                    ErlTerm::pid(dead_pid),
                    ErlTerm::small_int(42),
                ]);
                // SAFETY: heap owns both graphs throughout comparison.
                assert_eq!(
                    unsafe { crate::ffi::compare::compare_terms(first, expected) },
                    0
                );
                let down = heir.inbox.pop().unwrap().copy_to_heap(&mut heap);
                let ptr = down.as_boxed_ptr().unwrap();
                // SAFETY: down is the scheduler's owned DOWN tuple in heap.
                assert_eq!(
                    unsafe { ErlTerm(*ptr.add(1)) },
                    ErlTerm::atom(crate::atom_table::ATOM_DOWN)
                );
                assert!(heir.inbox.is_empty());
                // Its configured heir is itself: the inherited table is freed.
                crate::ets::cleanup_tables_owned_by(heir_pid, |_, _, _| panic!("self heir"));
                assert_eq!(
                    crate::ets::ets_info(table, Some("owner"), &mut heap),
                    ErlTerm::atom(crate::atom_table::ATOM_UNDEFINED)
                );
            }
        }
    }

    // The supervisor_shutdown fixture could learn of a child's exit before
    // the child's worker removed its table entry. Replay DOWN delivery with
    // the entry still present so an introspection check cannot pass merely
    // because the table lookup missed.
    #[test]
    fn exited_process_is_not_alive_or_queryable_after_down() {
        use crate::atom_table::{global_atom_table, ATOM_BADARG, ATOM_UNDEFINED};
        use crate::ffi::process::{
            nera_rt_process_info, nera_rt_process_info_1, nera_rt_try_process_info,
        };

        let scheduler = Scheduler::new(1);
        let supervisor_pid = scheduler.spawn_process(Process::new(scheduler.next_pid()));
        let child_pid = scheduler.spawn_process(Process::new(scheduler.next_pid()));
        let monitor = 1_u64;
        let supervisor = scheduler
            .process_table
            .get(&supervisor_pid)
            .unwrap()
            .clone();
        let child = scheduler.process_table.get(&child_pid).unwrap().clone();
        supervisor
            .lock_for_runtime()
            .add_outgoing_monitor(monitor, child_pid);
        assert!(child.add_incoming_monitor(monitor, supervisor_pid));
        #[cfg(reactor_supported)]
        let (reactor, join) = crate::reactor::spawn_reactor();
        let handle = monitor_test_handle(
            &scheduler,
            #[cfg(reactor_supported)]
            reactor.clone(),
        );
        // The test process asks, through the BIF, with its own context.
        let mut observer = crate::process::ProcessContext::new(scheduler.next_pid());
        observer.runtime = &handle;
        let mut is_alive = |pid: ProcessId| {
            // SAFETY: the context and the scheduler handle it points to
            // outlive the call; a PID is an immediate term.
            let answer = unsafe {
                crate::ffi::process::nera_rt_is_process_alive(&mut observer, ErlTerm::pid(pid).0)
            };
            ErlTerm(answer).as_atom_id() == Some(crate::atom_table::ATOM_TRUE)
        };
        assert!(is_alive(child_pid), "a running child is alive");

        // The child's worker publishes its exit and takes its monitors, as
        // every exit path does, then sends its signals.
        let monitors_in = {
            let mut child = child.lock_for_runtime();
            child
                .publish_exit(&scheduler.timer_wheel, &scheduler.process_table)
                .1
        };
        propagate_exit_signals(
            child_pid,
            ErlTerm::atom(crate::atom_table::global_atom_table().intern("shutdown")),
            HashSet::new(),
            monitors_in,
            &scheduler.process_table,
            &scheduler.injector,
            &scheduler.runnable_count,
            &scheduler.alive_count,
            &scheduler.any_crash,
            &scheduler.initial_pid,
            &scheduler.registered_names,
            &scheduler.timer_wheel,
            &scheduler.io_pool,
            #[cfg(reactor_supported)]
            &reactor,
        );
        #[cfg(reactor_supported)]
        {
            reactor.shutdown();
            join.join().unwrap();
        }
        assert_eq!(
            supervisor.inbox.len(),
            1,
            "the supervisor has the child's 'DOWN'"
        );
        assert!(
            scheduler.process_table.contains_key(&child_pid),
            "the child's entry is not yet removed"
        );
        assert!(
            !child.add_incoming_monitor(monitor + 1, supervisor_pid),
            "a lookup that still sees the entry cannot install a monitor after the exit drain"
        );
        assert!(
            !is_alive(child_pid),
            "a child whose 'DOWN' is out is not alive"
        );
        assert!(is_alive(supervisor_pid), "the supervisor is still alive");

        let trace_query = ErlTerm::atom(global_atom_table().intern("current_stacktrace")).0;
        let unavailable = ErlTerm::atom(global_atom_table().intern("unavailable")).0;
        {
            // A gen_server report must distinguish a client that owns its lock from a dead client.
            let _guard = supervisor.lock_for_runtime();
            // SAFETY: observer and its scheduler are live; both arguments are immediate.
            let actual = unsafe {
                nera_rt_try_process_info(&mut observer, ErlTerm::pid(supervisor_pid).0, trace_query)
            };
            assert_eq!(actual, unavailable);
        }

        let mut heap = crate::heap::ProcessHeap::new();
        let status = ErlTerm::atom(global_atom_table().intern("status"));
        let items = heap.alloc_cons(status, ErlTerm::nil());
        let improper_items = heap.alloc_cons(status, status);
        observer.heap_ptr = &mut heap;
        let pid = ErlTerm::pid(child_pid).0;
        let undefined = ErlTerm::atom(ATOM_UNDEFINED).0;
        // SAFETY: observer, its scheduler and the heap owning both lists
        // remain live through these calls; the terms are not moved by GC.
        unsafe {
            assert_eq!(nera_rt_process_info_1(&mut observer, pid), undefined);
            assert_eq!(
                nera_rt_try_process_info(&mut observer, pid, trace_query),
                undefined
            );
            for item in [status, items, ErlTerm::nil()] {
                assert_eq!(nera_rt_process_info(&mut observer, pid, item.0), undefined);
            }
            nera_rt_process_info(&mut observer, pid, improper_items.0);
        }
        assert_eq!(observer.status, crate::process::STATUS_EXCEPTION);
        assert_eq!(observer.result, ErlTerm::atom(ATOM_BADARG).0);
    }

    #[test]
    fn spawn_and_run_single_process() {
        let scheduler = Scheduler::new(2);
        let counter = Arc::new(AtomicU64::new(0));
        let counter_clone = Arc::clone(&counter);

        let pid = scheduler.next_pid();
        let mut proc = Process::new(pid);
        proc.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
            counter_clone.fetch_add(1, Ordering::SeqCst);
            inner.finish();
        }));
        scheduler.spawn_process(proc);
        unsafe { scheduler.run() };

        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn spawn_many_processes_all_complete() {
        let scheduler = Scheduler::new(4);
        let counter = Arc::new(AtomicU64::new(0));
        let n = 100;

        for _ in 0..n {
            let counter_clone = Arc::clone(&counter);
            let pid = scheduler.next_pid();
            let mut proc = Process::new(pid);
            proc.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
                counter_clone.fetch_add(1, Ordering::SeqCst);
                inner.finish();
            }));
            scheduler.spawn_process(proc);
        }

        unsafe { scheduler.run() };
        assert_eq!(counter.load(Ordering::SeqCst), n);
    }

    #[test]
    fn process_with_no_fn_exits_immediately() {
        let scheduler = Scheduler::new(1);
        let pid = scheduler.next_pid();
        let proc = Process::new(pid);
        scheduler.spawn_process(proc);
        unsafe { scheduler.run() };
        // Should terminate without hanging.
    }

    #[test]
    fn yield_and_reschedule() {
        let scheduler = Scheduler::new(2);
        let counter = Arc::new(AtomicU64::new(0));
        let counter_clone = Arc::clone(&counter);

        let pid = scheduler.next_pid();
        let mut proc = Process::new(pid);
        proc.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
            let count = counter_clone.fetch_add(1, Ordering::SeqCst);
            if count < 3 {
                // Yield: will be rescheduled.
                inner.context.status = STATUS_YIELD;
            } else {
                // Done.
                inner.finish();
            }
        }));
        scheduler.spawn_process(proc);
        unsafe { scheduler.run() };

        // The function should have been called 4 times (0, 1, 2, 3).
        assert_eq!(counter.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn single_worker_global_queue_progresses_while_local_process_yields() {
        let scheduler = Arc::new(Scheduler::new(1));
        let turns = Arc::new(AtomicU64::new(0));
        let observed = Arc::new(AtomicU64::new(u64::MAX));
        let running = Arc::clone(&scheduler);
        let count = Arc::clone(&turns);
        let result = Arc::clone(&observed);
        let mut busy = Process::new(scheduler.next_pid());
        busy.rust_fn = Some(Box::new(move |inner| {
            let turn = count.fetch_add(1, Ordering::SeqCst) + 1;
            if turn == 1 {
                // Arrives after the initial injector batch was taken. The busy
                // process keeps the local deque nonempty until it terminates.
                let mut observer = Process::new(running.next_pid());
                let count = Arc::clone(&count);
                let result = Arc::clone(&result);
                observer.rust_fn = Some(Box::new(move |inner| {
                    result.store(count.load(Ordering::SeqCst), Ordering::SeqCst);
                    inner.finish();
                }));
                running.spawn_process(observer);
            }
            if turn == 128 {
                inner.finish();
            } else {
                inner.context.status = STATUS_YIELD;
            }
        }));
        scheduler.spawn_process(busy);
        assert!(unsafe { scheduler.run() });
        eprintln!(
            "global observer after {} local slices",
            observed.load(Ordering::SeqCst)
        );
        assert!(
            observed.load(Ordering::SeqCst) <= 32,
            "global work waited {} local slices",
            observed.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn worker_inbox_drain_leaves_time_for_execution() {
        let inbox = SegQueue::new();
        let local = Worker::new_fifo();
        for pid in 1..=1024 {
            inbox.push(Arc::new(ProcessEntry::new(Process::new(
                crate::process::ProcessId::new(pid),
            ))));
        }
        drain_worker_inbox(&inbox, &local);
        assert!(!local.is_empty());
        assert!(
            !inbox.is_empty(),
            "draining a busy inbox must leave a bounded batch for the next turn"
        );
        let mut count = 0;
        while !inbox.is_empty() || !local.is_empty() {
            drain_worker_inbox(&inbox, &local);
            while local.pop().is_some() {
                count += 1;
            }
        }
        assert_eq!(count, 1024, "bounded draining must not drop queue entries");
    }

    #[test]
    fn yield_fairness() {
        let scheduler = Scheduler::new(4);
        let counters = Arc::new((0..4).map(|_| AtomicU64::new(0)).collect::<Vec<_>>());

        for idx in 0..4 {
            let counters_clone = Arc::clone(&counters);
            let pid = scheduler.next_pid();
            let mut proc = Process::new(pid);
            proc.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
                let step = counters_clone[idx].fetch_add(1, Ordering::SeqCst);
                if step < 10 {
                    inner.context.status = STATUS_YIELD;
                } else {
                    inner.finish();
                }
            }));
            scheduler.spawn_process(proc);
        }

        assert!(unsafe { scheduler.run() });
        for counter in counters.iter() {
            assert_eq!(counter.load(Ordering::SeqCst), 11);
        }
    }

    // Reproduce the exact handoff states without sleeps or relying on worker
    // timing. Process state, timer heap and runnable count are all local.
    fn receive_timer_handoff_snapshot(expired_before_wake: bool) -> bool {
        let scheduler = Scheduler::new(1);
        let pid = scheduler.next_pid();
        scheduler.spawn_process(Process::new(pid));
        let entry = match scheduler.injector.steal() {
            Steal::Success(entry) => entry,
            _ => panic!("new process must be queued"),
        };
        {
            let mut proc = entry.lock_for_runtime();
            proc.context.receive_timeout_deadline = 1;
            proc.transition(ProcessState::Waiting(WaitReason::Receive {
                timeout_deadline_ms: Some(1),
            }));
            scheduler.runnable_count.fetch_sub(1, Ordering::AcqRel);
        }
        // First window: WAITING was published, but insert has not run yet.
        if expired_before_wake {
            scheduler.timer_wheel.insert(1, pid);
            let expired = scheduler.timer_wheel.pop_expired(1);
            assert_eq!(expired.len(), 1);
            assert_eq!(expired[0].owner_pid, pid);
            // Second window: the expired batch has been extracted, but the
            // timer thread has not yet called wake_process_for_timer.
        }
        assert_eq!(entry.published_status(), ASTATUS_WAITING);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 0);
        assert!(!scheduler.timer_wheel.has_pending_timers());
        assert!(entry.inbox.is_empty());
        // Every asynchronous fast-path counter is empty here. Inspect the
        // exact process-state predicate used by should_terminate, without a
        // global reactor or other tests' pending I/O masking the decision.
        let terminated = processes_are_blocked(&scheduler.process_table);
        if !expired_before_wake {
            scheduler.timer_wheel.insert(1, pid);
            assert_eq!(scheduler.timer_wheel.pop_expired(1).len(), 1);
        }
        // Complete the handoff and verify that exactly one runnable slot and
        // one queue entry are published, including a duplicate wake attempt.
        wake_process_for_timer(
            pid,
            &scheduler.process_table,
            &scheduler.injector,
            &scheduler.runnable_count,
        );
        wake_process_for_timer(
            pid,
            &scheduler.process_table,
            &scheduler.injector,
            &scheduler.runnable_count,
        );
        assert_eq!(entry.published_status(), ASTATUS_READY);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 1);
        assert!(matches!(scheduler.injector.steal(), Steal::Success(_)));
        assert!(scheduler.injector.is_empty());
        assert!(!processes_are_blocked(&scheduler.process_table));
        // An untimed receive with no message really is blocked; the fix must
        // not turn ordinary deadlock detection into an infinite wait.
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::Receive {
                timeout_deadline_ms: None,
            }));
        scheduler.runnable_count.fetch_sub(1, Ordering::AcqRel);
        assert!(processes_are_blocked(&scheduler.process_table));
        terminated
    }

    #[test]
    fn receive_timer_registration_handoff_cannot_terminate() {
        assert!(
            !receive_timer_handoff_snapshot(false),
            "timed receive must stay live before timer registration"
        );
    }

    #[test]
    fn receive_timer_expiration_handoff_cannot_terminate() {
        assert!(
            !receive_timer_handoff_snapshot(true),
            "expired receive must stay live until its wake is published"
        );
    }

    // The three tests below replay, step by step, how a timed receive lost its
    // timer. Cowlib's cow_cookie EUnit suite then hung natively in a few runs
    // out of a hundred: every process waiting, one of them in a receive whose
    // `after` deadline had passed, and no timer left to wake it.
    fn running_process(scheduler: &Scheduler) -> (ProcessId, Arc<ProcessEntry>) {
        let pid = scheduler.next_pid();
        scheduler.spawn_process(Process::new(pid));
        let entry = match scheduler.injector.steal() {
            Steal::Success(entry) => entry,
            _ => panic!("new process must be queued"),
        };
        entry.lock_for_runtime().transition(ProcessState::Running);
        (pid, entry)
    }

    fn timed_wait(deadline_ms: u64) -> ProcessState {
        ProcessState::Waiting(WaitReason::Receive {
            timeout_deadline_ms: Some(deadline_ms),
        })
    }

    fn wake_expired(scheduler: &Scheduler, now_ms: u64) -> usize {
        let expired = scheduler.timer_wheel.pop_expired(now_ms);
        for timer in &expired {
            wake_process_for_timer(
                timer.owner_pid,
                &scheduler.process_table,
                &scheduler.injector,
                &scheduler.runnable_count,
            );
        }
        expired.len()
    }

    #[derive(Clone, Copy, Debug)]
    enum FinalSliceDelivery {
        Message,
        Exit,
        ExitBeforeSenderWake,
        Empty,
    }

    // The initial entry returns while it still owns a link. Deliver in its
    // actual Running slice, after the worker's inbox drain, so the sender's
    // wake fails. The worker must publish its wait and recover that wake.
    fn check_initial_return_with_links(delivery: FinalSliceDelivery) {
        use crate::message::{FragmentElem, ImmediateTerm, MessageFragment};
        use std::cell::RefCell;

        thread_local! {
            static FINAL_SLICE_SEND: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        }
        unsafe extern "C" fn returning_entry(
            _ctx: *mut crate::process::ProcessContext,
            _args: *const u64,
            _nargs: u32,
        ) {
            FINAL_SLICE_SEND.with(|send| {
                if let Some(send) = send.borrow_mut().take() {
                    send();
                }
            });
        }

        let scheduler = Scheduler::new(1);
        let initial_pid = scheduler.next_pid();
        let linked_pid = scheduler.next_pid();
        let mut initial = Process::with_entry(initial_pid, returning_entry, vec![]);
        initial.add_link(linked_pid);
        scheduler.spawn_process(initial);
        let Steal::Success(initial) = scheduler.injector.steal() else {
            panic!("initial process must be queued");
        };
        let mut linked = Process::new(linked_pid);
        linked.add_link(initial_pid);
        scheduler.spawn_process(linked);
        let Steal::Success(linked) = scheduler.injector.steal() else {
            panic!("linked process must be queued");
        };
        assert!(!publish_wait(
            linked.lock_for_runtime(),
            &linked,
            ProcessState::Waiting(WaitReason::Receive {
                timeout_deadline_ms: None
            }),
            &scheduler.timer_wheel,
            &scheduler.runnable_count
        ));
        scheduler.injector.push(initial.clone());

        let observed = Arc::new(AtomicU32::new(0));
        let observation = observed.clone();
        let target = initial.clone();
        FINAL_SLICE_SEND.with(|send| {
            *send.borrow_mut() = Some(Box::new(move || {
                observation.store(target.published_status(), Ordering::Release);
                let fragment = match delivery {
                    FinalSliceDelivery::Message => Some(MessageFragment::Immediate(
                        ImmediateTerm::new(ErlTerm::atom(crate::atom_table::ATOM_OK)),
                    )),
                    FinalSliceDelivery::Exit | FinalSliceDelivery::ExitBeforeSenderWake => {
                        Some(MessageFragment::ExitSignal {
                            message: Box::new(MessageFragment::SimpleTuple(vec![
                                FragmentElem::Immediate(ImmediateTerm::new(ErlTerm::atom(
                                    crate::atom_table::ATOM_EXIT_SIGNAL,
                                ))),
                                FragmentElem::Immediate(ImmediateTerm::new(ErlTerm::pid(
                                    linked_pid,
                                ))),
                                FragmentElem::Immediate(ImmediateTerm::new(ErlTerm::atom(
                                    crate::atom_table::ATOM_BADARG,
                                ))),
                            ])),
                            normal_self_exit: false,
                        })
                    }
                    FinalSliceDelivery::Empty => None,
                };
                if let Some(fragment) = fragment {
                    target.inbox.push(fragment);
                    // Record an unexpected successful sender wake without
                    // panicking across the native entry boundary.
                    if !matches!(delivery, FinalSliceDelivery::ExitBeforeSenderWake)
                        && target.try_wake()
                    {
                        observation.store(u32::MAX, Ordering::Release);
                    }
                }
            }));
        });
        let worker = Worker::new_fifo();
        let stealers = Arc::new(vec![worker.stealer()]);
        // Controlled parks bound the old hang without sleeps or retries.
        let parks = std::cell::Cell::new(0);
        let forced_stop = std::cell::Cell::new(false);
        #[cfg(reactor_supported)]
        let (reactor, join) = crate::reactor::spawn_reactor();
        worker_loop(
            0,
            worker,
            scheduler.injector.clone(),
            stealers,
            scheduler.process_table.clone(),
            scheduler.shutdown.clone(),
            scheduler.runnable_count.clone(),
            scheduler.alive_count.clone(),
            scheduler.any_crash.clone(),
            scheduler.initial_pid.clone(),
            1,
            scheduler.registered_names.clone(),
            scheduler.timer_wheel.clone(),
            scheduler.io_pool.clone(),
            scheduler.worker_stats[0].clone(),
            scheduler.worker_inboxes[0].clone(),
            Arc::new(vec![]),
            Arc::new(ParkedWorkers::new(1)),
            |_| {
                parks.set(parks.get() + 1);
                if parks.get() > 16 {
                    forced_stop.set(true);
                    scheduler.shutdown.store(true, Ordering::SeqCst);
                }
            },
            #[cfg(reactor_supported)]
            reactor.clone(),
        );
        #[cfg(reactor_supported)]
        {
            reactor.shutdown();
            join.join().unwrap();
        }
        FINAL_SLICE_SEND.with(|send| assert!(send.borrow().is_none()));
        eprintln!(
            "initial return: delivery={delivery:?} state_at_send={} inbox_empty={} \
            runnable={} forced_stop={}",
            observed.load(Ordering::Acquire),
            initial.inbox.is_empty(),
            scheduler.runnable_count.load(Ordering::Acquire),
            forced_stop.get()
        );
        assert_eq!(observed.load(Ordering::Acquire), ASTATUS_RUNNING);
        assert!(
            !forced_stop.get(),
            "the final-slice delivery must not strand the worker"
        );
        assert!(initial.inbox.is_empty());
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 0);
        assert!(scheduler.shutdown.load(Ordering::Acquire));
        assert_eq!(
            scheduler.any_crash.load(Ordering::Acquire),
            matches!(
                delivery,
                FinalSliceDelivery::Exit | FinalSliceDelivery::ExitBeforeSenderWake
            )
        );
        if matches!(delivery, FinalSliceDelivery::Empty) {
            assert_eq!(initial.published_status(), ASTATUS_WAITING);
            assert_eq!(initial.lock_for_runtime().otp.links.len(), 1);
        } else {
            assert_eq!(initial.published_status(), ASTATUS_EXITED);
            assert!(scheduler.get_process(initial_pid).is_none());
        }
        assert!(processes_are_blocked(&scheduler.process_table));
    }

    #[test]
    fn initial_return_with_links_observes_final_slice_message() {
        check_initial_return_with_links(FinalSliceDelivery::Message);
    }

    #[test]
    fn initial_return_with_links_observes_final_slice_exit() {
        check_initial_return_with_links(FinalSliceDelivery::Exit);
    }

    #[test]
    fn initial_return_with_links_observes_exit_before_sender_wake() {
        // Pause the sender after inbox publication, before its wake attempt.
        // Classification must already be visible to the receiver's self-wake.
        check_initial_return_with_links(FinalSliceDelivery::ExitBeforeSenderWake);
    }

    #[test]
    fn initial_return_with_links_without_delivery_stays_waiting() {
        check_initial_return_with_links(FinalSliceDelivery::Empty);
    }

    #[test]
    fn stale_receive_timer_cannot_replace_a_later_one() {
        let scheduler = Scheduler::new(1);
        let (pid, entry) = running_process(&scheduler);
        let requeued = publish_wait_with(
            entry.lock_for_runtime(),
            &entry,
            timed_wait(10),
            &scheduler.timer_wheel,
            &scheduler.runnable_count,
            false,
            |window| {
                if window != WaitWindow::AfterPublish {
                    return;
                }
                // Another worker, before this one continues: a message wakes
                // the process, which runs into a later timed receive.
                assert!(entry.try_wake());
                scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
                let mut proc = entry.lock_for_runtime();
                scheduler.timer_wheel.cancel_for_pid(pid);
                proc.transition(ProcessState::Running);
                assert!(!publish_wait(
                    proc,
                    &entry,
                    timed_wait(20),
                    &scheduler.timer_wheel,
                    &scheduler.runnable_count
                ));
            },
        );
        assert!(!requeued, "the later receive has its own timer");
        assert_eq!(entry.published_status(), ASTATUS_WAITING);
        assert_eq!(
            wake_expired(&scheduler, 10),
            0,
            "the first receive's timer must not stand in for the later one"
        );
        assert_eq!(wake_expired(&scheduler, 20), 1);
        assert_eq!(entry.published_status(), ASTATUS_READY);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 1);
    }

    #[test]
    fn receive_timer_taken_before_waiting_is_published_still_wakes() {
        let scheduler = Scheduler::new(1);
        let (pid, entry) = running_process(&scheduler);
        let requeued = publish_wait_with(
            entry.lock_for_runtime(),
            &entry,
            timed_wait(1),
            &scheduler.timer_wheel,
            &scheduler.runnable_count,
            false,
            |window| {
                if window != WaitWindow::BeforePublish {
                    return;
                }
                // The timer thread takes the due timer; its wake fails
                // because the process is still running.
                assert_eq!(wake_expired(&scheduler, 1), 1);
                assert_ne!(entry.published_status(), ASTATUS_READY);
                assert!(scheduler.process_table.contains_key(&pid));
            },
        );
        assert!(requeued, "the expired receive must be queued again");
        assert_eq!(entry.published_status(), ASTATUS_READY);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 1);
        assert!(
            scheduler.injector.is_empty(),
            "the failed timer wake queued nothing"
        );
    }

    #[test]
    fn timer_expiring_during_a_wake_without_mail_still_wakes() {
        let scheduler = Scheduler::new(1);
        let (_, entry) = running_process(&scheduler);
        assert!(!publish_wait(
            entry.lock_for_runtime(),
            &entry,
            timed_wait(1),
            &scheduler.timer_wheel,
            &scheduler.runnable_count
        ));
        // A wake that brings no message, such as an ignored exit signal.
        assert!(entry.try_wake());
        scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
        // The deadline passes while the process is Ready: the timer thread
        // takes the timer and its wake fails.
        assert_eq!(wake_expired(&scheduler, 1), 1);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 1);
        // The worker read the clock just before the deadline, found no
        // message, and returns the process to its wait.
        let proc = entry.lock_for_runtime();
        let waiting = proc.scheduling_state();
        assert_eq!(waiting, timed_wait(1));
        let requeued = rewait(
            proc,
            &entry,
            waiting,
            &scheduler.timer_wheel,
            &scheduler.runnable_count,
        );
        if !requeued {
            wake_expired(&scheduler, 1);
        }
        assert_eq!(
            entry.published_status(),
            ASTATUS_READY,
            "the receive must time out"
        );
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 1);
    }

    // Found in review of the fix above: returning a woken process to its wait
    // registered its still-pending timer again, so each wake that brought
    // nothing (socket readiness, an ignored exit signal) left one more heap
    // entry until the deadline.
    #[test]
    fn waking_without_work_keeps_a_single_timer() {
        let scheduler = Scheduler::new(1);
        let (_, entry) = running_process(&scheduler);
        assert!(!publish_wait(
            entry.lock_for_runtime(),
            &entry,
            timed_wait(1_000),
            &scheduler.timer_wheel,
            &scheduler.runnable_count
        ));
        for _ in 0..100 {
            assert!(entry.try_wake());
            scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
            let proc = entry.lock_for_runtime();
            let waiting = proc.scheduling_state();
            assert!(!rewait(
                proc,
                &entry,
                waiting,
                &scheduler.timer_wheel,
                &scheduler.runnable_count
            ));
        }
        assert_eq!(scheduler.timer_wheel.queued_entries(), 1);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 0);
        assert_eq!(
            wake_expired(&scheduler, 1_000),
            1,
            "the wait keeps its timeout"
        );
        assert_eq!(entry.published_status(), ASTATUS_READY);
    }

    // The same EUnit run also ended early about once in 300 runs, before EUnit
    // reported: a test process had exited and released its runnable slot, but
    // its EXIT signal had not yet reached the linked EUnit process. The idle
    // check saw only waiting processes and stopped the runtime.
    #[test]
    fn exit_cleanup_in_progress_is_not_deadlock() {
        let scheduler = Scheduler::new(1);
        let (_, linked) = running_process(&scheduler);
        let untimed = ProcessState::Waiting(WaitReason::Receive {
            timeout_deadline_ms: None,
        });
        assert!(!publish_wait(
            linked.lock_for_runtime(),
            &linked,
            untimed,
            &scheduler.timer_wheel,
            &scheduler.runnable_count
        ));
        // The worker's exit path: Exited is published and the slot released
        // before cleanup delivers signals and removes the process.
        let (dying_pid, dying) = running_process(&scheduler);
        dying.lock_for_runtime().transition(ProcessState::Exited);
        scheduler.runnable_count.fetch_sub(1, Ordering::AcqRel);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 0);
        assert!(
            !processes_are_blocked(&scheduler.process_table),
            "the exit signal can still wake the linked process"
        );
        // Cleanup finished and woke nobody: now every process is blocked.
        scheduler.process_table.remove(&dying_pid);
        assert!(processes_are_blocked(&scheduler.process_table));
    }

    // A linked exit can acquire the process lock after a lock-free wake, but
    // before a worker reconciles Waiting with the published Ready state. The
    // queued entry still owns one runnable slot; dropping it after the cascade
    // must not release that slot a second time or prevent blocked-only shutdown.
    #[test]
    fn linked_exit_releases_runnable_slot_once() {
        let receive = ProcessState::Waiting(WaitReason::Receive {
            timeout_deadline_ms: None,
        });
        let io = ProcessState::Waiting(WaitReason::IoWait);
        for (state, wake, pending_exit) in [
            (ProcessState::Ready, false, false),
            (ProcessState::Running, false, false),
            (receive, false, false),
            (io, false, false),
            (receive, true, false),
            (io, true, false),
            (receive, true, true),
            (io, true, true),
        ] {
            let scheduler = Scheduler::new(1);
            let (_, blocked) = running_process(&scheduler);
            assert!(!publish_wait(
                blocked.lock_for_runtime(),
                &blocked,
                receive,
                &scheduler.timer_wheel,
                &scheduler.runnable_count
            ));
            let (linked_pid, linked) = running_process(&scheduler);
            let dead_pid = scheduler.next_pid();
            linked.lock_for_runtime().add_link(dead_pid);
            if matches!(state, ProcessState::Waiting(_)) {
                assert!(!publish_wait(
                    linked.lock_for_runtime(),
                    &linked,
                    state,
                    &scheduler.timer_wheel,
                    &scheduler.runnable_count
                ));
                if wake {
                    if pending_exit {
                        use crate::message::{FragmentElem, ImmediateTerm, MessageFragment};
                        // exit/2 can wake the target before another process's
                        // linked exit kills it; the queued kill is now stale.
                        linked.inbox.push(MessageFragment::ExitSignal {
                            message: Box::new(MessageFragment::SimpleTuple(vec![
                                FragmentElem::Immediate(ImmediateTerm::new(ErlTerm::atom(
                                    crate::atom_table::ATOM_EXIT_SIGNAL,
                                ))),
                                FragmentElem::Immediate(ImmediateTerm::new(ErlTerm::pid(dead_pid))),
                                FragmentElem::Immediate(ImmediateTerm::new(ErlTerm::atom(
                                    crate::atom_table::ATOM_KILL,
                                ))),
                            ])),
                            normal_self_exit: false,
                        });
                    }
                    assert!(if state == io {
                        linked.try_wake_io()
                    } else {
                        linked.try_wake()
                    });
                    scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
                    scheduler.injector.push(linked.clone());
                    assert_eq!(linked.published_status(), ASTATUS_READY);
                    assert_eq!(linked.lock_for_runtime().status(), ProcessStatus::Waiting);
                }
            } else {
                linked.lock_for_runtime().transition(state);
                scheduler.injector.push(linked.clone());
            }
            // Socket readiness can be the wake source too. Keep real sockets
            // alive beyond the killed process, as when ownership has moved.
            // One notification exercises the single-fragment drain; a queued
            // kill plus two notifications exercises the batch drain.
            let active_reads: Vec<_> = (0..if wake {
                if pending_exit {
                    2
                } else {
                    1
                }
            } else {
                0
            })
                .map(|_| {
                    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
                    let socket =
                        crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port())
                            .unwrap();
                    let (peer, _) = listener.accept().unwrap();
                    let in_flight = Arc::new(AtomicBool::new(true));
                    linked
                        .inbox
                        .push(crate::message::MessageFragment::ActiveReadReady {
                            stream_handle: socket,
                            in_flight: in_flight.clone(),
                        });
                    (socket, peer, in_flight)
                })
                .collect();
            #[cfg(reactor_supported)]
            let (reactor, join) = crate::reactor::spawn_reactor();
            propagate_exit_signals(
                dead_pid,
                ErlTerm::atom(crate::atom_table::ATOM_BADARG),
                [linked_pid].into_iter().collect(),
                HashMap::new(),
                &scheduler.process_table,
                &scheduler.injector,
                &scheduler.runnable_count,
                &scheduler.alive_count,
                &scheduler.any_crash,
                &scheduler.initial_pid,
                &scheduler.registered_names,
                &scheduler.timer_wheel,
                &scheduler.io_pool,
                #[cfg(reactor_supported)]
                &reactor,
            );
            let after_exit = scheduler.runnable_count.load(Ordering::Acquire);
            // Consume the stale queue entry through the real worker, then take
            // its idle/deadlock path. Controlled park returns avoid sleeps; the
            // cap makes a broken runnable count fail rather than hang the suite.
            let worker = Worker::new_fifo();
            let stealers = Arc::new(vec![worker.stealer()]);
            let parks = std::cell::Cell::new(0);
            let forced_stop = std::cell::Cell::new(false);
            worker_loop(
                0,
                worker,
                scheduler.injector.clone(),
                stealers,
                scheduler.process_table.clone(),
                scheduler.shutdown.clone(),
                scheduler.runnable_count.clone(),
                scheduler.alive_count.clone(),
                scheduler.any_crash.clone(),
                scheduler.initial_pid.clone(),
                1,
                scheduler.registered_names.clone(),
                scheduler.timer_wheel.clone(),
                scheduler.io_pool.clone(),
                scheduler.worker_stats[0].clone(),
                scheduler.worker_inboxes[0].clone(),
                Arc::new(vec![]),
                Arc::new(ParkedWorkers::new(1)),
                |_| {
                    parks.set(parks.get() + 1);
                    if parks.get() > 16 {
                        forced_stop.set(true);
                        scheduler.shutdown.store(true, Ordering::SeqCst);
                    }
                },
                #[cfg(reactor_supported)]
                reactor.clone(),
            );
            #[cfg(reactor_supported)]
            {
                reactor.shutdown();
                join.join().unwrap();
            }
            let after_worker = scheduler.runnable_count.load(Ordering::Acquire);
            let active_reads_cleared = active_reads
                .iter()
                .all(|(_, _, in_flight)| !in_flight.load(Ordering::Acquire));
            for (socket, _, _) in active_reads {
                crate::socket::remove(socket);
            }
            assert!(
                active_reads_cleared,
                "stale entries must release every readiness flag"
            );
            eprintln!("linked exit: state={state:?} wake={wake} pending_exit={pending_exit} \
                after_exit={after_exit} after_worker={after_worker} active_reads_cleared={active_reads_cleared} \
                forced_stop={}", forced_stop.get());
            assert_eq!(
                after_exit, 0,
                "cascade releases the slot for {state:?}, wake={wake}"
            );
            assert_eq!(
                after_worker, 0,
                "the stale queue entry must not release it twice"
            );
            assert!(
                !forced_stop.get(),
                "the blocked-only scheduler must stop on its own"
            );
            assert!(scheduler.shutdown.load(Ordering::Acquire));
            assert!(scheduler.injector.is_empty());
            assert_eq!(linked.published_status(), ASTATUS_EXITED);
            assert_eq!(scheduler.alive_count.load(Ordering::Acquire), 1);
            assert!(processes_are_blocked(&scheduler.process_table));
        }
    }

    // send_after and start_timer messages now come from the timer thread. Like
    // a send, their delivery must not cancel the receiver's receive timer: by
    // then the receiver can be running into a later `receive ... after`.
    #[test]
    fn timer_delivery_leaves_the_receive_timer_to_the_worker() {
        let scheduler = Scheduler::new(1);
        let (pid, entry) = running_process(&scheduler);
        assert!(!publish_wait(
            entry.lock_for_runtime(),
            &entry,
            timed_wait(10),
            &scheduler.timer_wheel,
            &scheduler.runnable_count
        ));
        let delivery = crate::timer::MessageDelivery {
            dest: pid,
            message: crate::message::MessageFragment::Immediate(
                crate::message::ImmediateTerm::new(ErlTerm::atom(crate::atom_table::ATOM_OK)),
            ),
        };
        assert!(deliver_timer_message(
            delivery,
            &scheduler.process_table,
            &scheduler.injector,
            &scheduler.runnable_count
        ));
        assert_eq!(entry.published_status(), ASTATUS_READY);
        assert_eq!(scheduler.runnable_count.load(Ordering::Acquire), 1);
        assert!(matches!(scheduler.injector.steal(), Steal::Success(_)));
        assert!(
            scheduler.timer_wheel.has_pending_for(pid),
            "the worker that runs the receiver cancels its timer, not the timer thread"
        );
    }

    #[test]
    fn receive_timeout_wakeup() {
        let scheduler = Scheduler::new(2);
        let call_count = Arc::new(AtomicU64::new(0));
        let start_ms = Arc::new(AtomicU64::new(0));
        let elapsed_ms = Arc::new(AtomicU64::new(0));

        let call_count_clone = Arc::clone(&call_count);
        let start_ms_clone = Arc::clone(&start_ms);
        let elapsed_ms_clone = Arc::clone(&elapsed_ms);

        let pid = scheduler.next_pid();
        let mut proc = Process::new(pid);
        let start = crate::timer::current_time_ms();
        start_ms.store(start, Ordering::SeqCst);
        proc.context.receive_timeout_deadline = start + 50;
        proc.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
            let turn = call_count_clone.fetch_add(1, Ordering::SeqCst);
            let now = crate::timer::current_time_ms();
            if turn == 0 {
                inner.context.status = STATUS_RECEIVE_WAIT;
            } else {
                let start = start_ms_clone.load(Ordering::SeqCst);
                elapsed_ms_clone.store(now.saturating_sub(start), Ordering::SeqCst);
                inner.finish();
            }
        }));

        scheduler.spawn_process(proc);
        assert!(unsafe { scheduler.run() });

        assert!(call_count.load(Ordering::SeqCst) >= 2);
        assert!(elapsed_ms.load(Ordering::SeqCst) >= 40);
    }

    #[test]
    fn deadlock_detection() {
        let scheduler = Scheduler::new(2);
        let calls = Arc::new(AtomicU64::new(0));

        for _ in 0..3 {
            let calls_clone = Arc::clone(&calls);
            let pid = scheduler.next_pid();
            let mut proc = Process::new(pid);
            proc.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
                calls_clone.fetch_add(1, Ordering::SeqCst);
                inner.context.status = STATUS_RECEIVE_WAIT;
            }));
            scheduler.spawn_process(proc);
        }

        let started = Instant::now();
        assert!(unsafe { scheduler.run() });
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn yield_preserves_scheduling() {
        let scheduler = Scheduler::new(2);
        let counter = Arc::new(AtomicU64::new(0));
        let counter_clone = Arc::clone(&counter);

        let pid = scheduler.next_pid();
        let mut proc = Process::new(pid);
        proc.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
            let step = counter_clone.fetch_add(1, Ordering::SeqCst);
            if step < 100 {
                inner.context.status = STATUS_YIELD;
            } else {
                inner.finish();
            }
        }));

        scheduler.spawn_process(proc);
        assert!(unsafe { scheduler.run() });
        assert_eq!(counter.load(Ordering::SeqCst), 101);
    }

    #[cfg(mio_supported)]
    #[test]
    fn stale_tcp_readiness_releases_runnable_slot() {
        // A reactor notification can wake a receiver without delivering an
        // Erlang message (closed/passive socket, partial line or WouldBlock).
        // Queue exactly that state, without depending on socket timing.
        let scheduler = Arc::new(Scheduler::new(1));
        let pid = scheduler.next_pid();
        let mut proc = Process::new(pid);
        proc.transition_to(ProcessState::Waiting(WaitReason::Receive {
            timeout_deadline_ms: None,
        }));
        scheduler.spawn_process(proc);
        let in_flight = Arc::new(AtomicBool::new(true));
        scheduler.process_table.get(&pid).unwrap().inbox.push(
            crate::message::MessageFragment::ActiveReadReady {
                stream_handle: crate::socket::SocketHandle::try_from_raw((1 << 32) | 123).unwrap(),
                in_flight: Arc::clone(&in_flight),
            },
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let running = Arc::clone(&scheduler);
        let worker = thread::spawn(move || {
            tx.send(unsafe { running.run() }).unwrap();
        });
        let completed = rx.recv_timeout(Duration::from_secs(2));
        // Bound the regression even on the broken scheduler; do not leave
        // a hung worker behind when the assertion fails.
        if completed.is_err() {
            scheduler.shutdown();
        }
        worker.join().unwrap();
        assert!(
            !in_flight.load(Ordering::Acquire),
            "readiness must be drained"
        );
        assert_eq!(
            scheduler.runnable_count.load(Ordering::Acquire),
            0,
            "a wake without a message must release its runnable slot"
        );
        assert!(completed.expect("idle scheduler must terminate"));
    }

    #[test]
    fn mailbox_message_passing_between_processes() {
        // Producer sends a message to consumer via shared scheduler.
        let scheduler = Scheduler::new(2);
        let result = Arc::new(AtomicU64::new(0));

        let consumer_pid_val = scheduler.next_pid();
        let producer_pid_val = scheduler.next_pid();

        let process_table = Arc::clone(&scheduler.process_table);
        let runnable_count_clone = Arc::clone(&scheduler.runnable_count);

        // Consumer: wait for a message, then read it and exit.
        let result_clone = Arc::clone(&result);
        let mut consumer = Process::new(consumer_pid_val);
        consumer.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
            if inner.mailbox.is_empty() {
                inner.context.status = STATUS_RECEIVE_WAIT;
            } else {
                inner.mailbox.reset_scan();
                if let Some((idx, msg)) = inner.mailbox.try_match_next() {
                    let val = msg.as_small_int().unwrap_or(0);
                    result_clone.store(val as u64, Ordering::SeqCst);
                    inner.mailbox.remove_at(idx);
                    inner.finish();
                }
            }
        }));

        // Producer: send a message to the consumer and exit.
        let table_for_producer = Arc::clone(&process_table);
        let rc = Arc::clone(&runnable_count_clone);
        let injector_for_producer = Arc::clone(&scheduler.injector);
        let mut producer = Process::new(producer_pid_val);
        producer.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
            // Send message 42 to the consumer.
            let consumer_arc_opt = table_for_producer.get(&consumer_pid_val).map(|r| r.clone());
            if let Some(consumer_arc) = consumer_arc_opt {
                let was_waiting;
                {
                    let mut consumer_proc = consumer_arc.lock_for_runtime();
                    consumer_proc.mailbox.send(ErlTerm::small_int(42));
                    // Wake consumer.
                    let waiting_for_receive = matches!(
                        consumer_proc.wait_reason(),
                        Some(WaitReason::Receive { .. }) | None
                    );
                    was_waiting =
                        consumer_proc.status() == ProcessStatus::Waiting && waiting_for_receive;
                    if was_waiting {
                        consumer_proc.transition_to(ProcessState::Ready);
                    }
                }
                if was_waiting {
                    rc.fetch_add(1, Ordering::SeqCst);
                    injector_for_producer.push(consumer_arc);
                }
            }
            inner.finish();
        }));

        scheduler.spawn_process(consumer);
        scheduler.spawn_process(producer);
        unsafe { scheduler.run() };

        assert_eq!(result.load(Ordering::SeqCst), 42);
    }
    #[test]
    fn single_scheduler_does_not_recollect_unchanged_idle_heap() {
        let scheduler = Scheduler::new(1);
        let turns = Arc::new(AtomicU64::new(0));
        let observed = turns.clone();
        let mut proc = Process::new(scheduler.next_pid());
        let mut list = crate::term::ErlTerm::nil();
        for _ in 0..300_000 {
            list = proc
                .heap
                .alloc_cons(crate::term::ErlTerm::small_int(65), list);
        }
        proc.mailbox.send(list);
        // Expired timeout keeps the test deterministic without a latency bound.
        proc.context.receive_timeout_deadline = crate::timer::current_time_ms();
        let mut promoted = None;
        proc.rust_fn = Some(Box::new(move |inner| {
            let turn = observed.fetch_add(1, Ordering::SeqCst);
            if turn == 11 {
                assert_eq!(inner.heap.bytes_allocated(), 0);
                inner.finish();
                return;
            }
            if turn == 1 {
                promoted = Some(inner.mailbox.get(0));
            } else if (2..=10).contains(&turn) {
                assert_eq!(
                    Some(inner.mailbox.get(0)),
                    promoted,
                    "unchanged live list was copied again at an idle boundary"
                );
            }
            if turn == 10 {
                inner.mailbox.remove_at(0);
            }
            inner.context.status = STATUS_RECEIVE_WAIT;
        }));
        scheduler.spawn_process(proc);
        assert!(unsafe { scheduler.run() });
        assert_eq!(turns.load(Ordering::SeqCst), 12);
    }

    // The wake tests below share one run stamp, so they take turns. Unless a
    // test asks for the loop's own timeouts, each worker parks for 5 s or until
    // a wake claims it, whatever timeout the loop asked for, so that a wake
    // that never comes shows as a failure here, not as a late pass. Tests that
    // require an unpark produce work only after a worker is inside its park
    // call, past its final queue check, so that only an unpark can deliver it;
    // the before-publication test preloads the queues on purpose and requires
    // that the worker skip its park.
    static WAKE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static WAKE_RUN_NS: AtomicU64 = AtomicU64::new(0);
    static WAKE_BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    const LONG_PARK: Duration = Duration::from_secs(5);
    const WAKE_DEADLINE: Duration = Duration::from_secs(3);

    fn wake_now_ns() -> u64 {
        WAKE_BASE.get_or_init(Instant::now).elapsed().as_nanos() as u64
    }

    unsafe extern "C" fn stamp_run(_: *mut crate::process::ProcessContext, _: *const u64, _: u32) {
        WAKE_RUN_NS.fetch_max(wake_now_ns(), Ordering::SeqCst);
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + WAKE_DEADLINE;
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            thread::yield_now();
        }
    }

    fn new_entry(
        scheduler: &Scheduler,
        entry_fn: crate::process::ErlFn,
    ) -> (ProcessId, Arc<ProcessEntry>) {
        let pid = scheduler.next_pid();
        let entry = Arc::new(ProcessEntry::new(Process::with_entry(
            pid,
            entry_fn,
            vec![],
        )));
        scheduler.process_table.insert(pid, entry.clone());
        scheduler.alive_count.fetch_add(1, Ordering::AcqRel);
        (pid, entry)
    }

    // Queues a runnable process on the injector, as a finished receive does.
    fn queue_process(scheduler: &Scheduler, entry_fn: crate::process::ErlFn) {
        let (_, entry) = new_entry(scheduler, entry_fn);
        scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
        scheduler.injector.push(entry);
    }

    // How a fixture worker's park call sleeps.
    #[derive(Clone, Copy)]
    enum FixturePark {
        // At most this long, whatever timeout the loop asked for.
        Bounded(Duration),
        // Until a wake claims the worker or the fixture shuts down.
        UntilClaimed,
        // For the timeout the loop asked for; with none, until claimed.
        AsAsked,
    }

    // Workers `run` execute the real worker_loop. Workers `busy` are
    // registered threads that never advertise themselves as parked. Dropping
    // stops every thread, also when a test fails.
    struct TestWorkers {
        scheduler: Arc<Scheduler>,
        parked: Arc<ParkedWorkers>,
        threads: Arc<Vec<OnceLock<thread::Thread>>>,
        // Park calls each worker has entered; counted inside the callback,
        // after the loop's final queue check.
        in_park: Arc<Vec<AtomicU64>>,
        // Of those, the calls that asked for a timeout.
        timed_parks: Arc<Vec<AtomicU64>>,
        handles: Vec<thread::JoinHandle<()>>,
    }

    type OnPark = dyn Fn(usize, u64, &TestWorkers) -> bool + Send + Sync;

    impl TestWorkers {
        fn start(n: usize, run: &[usize], busy: &[usize]) -> Self {
            Self::start_with_park(n, run, busy, Arc::new(|_, _, _| true))
        }

        // `on_park(id, entered, workers)` runs inside each park call before it
        // sleeps; `entered` counts that worker's park calls including this one,
        // and returning false returns from the park call at once.
        fn start_with_park(n: usize, run: &[usize], busy: &[usize], on_park: Arc<OnPark>) -> Self {
            Self::start_sleeping(n, run, busy, on_park, FixturePark::Bounded(LONG_PARK))
        }

        // A test that must see a real wake parks `UntilClaimed`, so that it
        // cannot pass on a timeout or a spurious return.
        fn start_sleeping(
            n: usize,
            run: &[usize],
            busy: &[usize],
            on_park: Arc<OnPark>,
            sleep: FixturePark,
        ) -> Self {
            let scheduler = Arc::new(Scheduler::new(n));
            // A far-off timer keeps workers from concluding that every process
            // is deadlocked and shutting the runtime down mid-test.
            let keeper = scheduler.next_pid();
            scheduler
                .timer_wheel
                .insert(crate::timer::current_time_ms() + 3_600_000, keeper);
            scheduler.alive_count.fetch_add(1, Ordering::AcqRel);
            Self::start_on(scheduler, run, busy, on_park, sleep)
        }

        // With no timer to keep them, workers that run out of work see that
        // every process is blocked and stop the runtime, as at the end of a
        // program whose processes wait forever. The one process waits for a
        // message that never comes.
        fn start_blocked(
            n: usize,
            run: &[usize],
            on_park: Arc<OnPark>,
            sleep: FixturePark,
        ) -> Self {
            let scheduler = Arc::new(Scheduler::new(n));
            let (_, waiting) = new_entry(&scheduler, stamp_run);
            waiting
                .lock_for_runtime()
                .transition(ProcessState::Waiting(WaitReason::Receive {
                    timeout_deadline_ms: None,
                }));
            Self::start_on(scheduler, run, &[], on_park, sleep)
        }

        fn start_on(
            scheduler: Arc<Scheduler>,
            run: &[usize],
            busy: &[usize],
            on_park: Arc<OnPark>,
            sleep: FixturePark,
        ) -> Self {
            let n = scheduler.num_threads;
            let counters = || Arc::new((0..n).map(|_| AtomicU64::new(0)).collect::<Vec<_>>());
            let mut workers = TestWorkers {
                scheduler,
                parked: Arc::new(ParkedWorkers::new(n)),
                threads: Arc::new((0..n).map(|_| OnceLock::new()).collect()),
                in_park: counters(),
                timed_parks: counters(),
                handles: Vec::new(),
            };
            let mut locals: Vec<Option<Worker<Arc<ProcessEntry>>>> =
                (0..n).map(|_| Some(Worker::new_fifo())).collect();
            let stealers = Arc::new(
                locals
                    .iter()
                    .map(|w| w.as_ref().unwrap().stealer())
                    .collect::<Vec<_>>(),
            );
            // The loop's own state is shared with the park callback through
            // this view, which holds no thread handles of its own.
            let view = Arc::new(TestWorkers {
                scheduler: workers.scheduler.clone(),
                parked: workers.parked.clone(),
                threads: workers.threads.clone(),
                in_park: workers.in_park.clone(),
                timed_parks: workers.timed_parks.clone(),
                handles: Vec::new(),
            });
            for &id in busy {
                let (threads, scheduler) = (workers.threads.clone(), workers.scheduler.clone());
                let (ready, registered) = std::sync::mpsc::channel();
                workers.handles.push(thread::spawn(move || {
                    threads[id].set(thread::current()).unwrap();
                    ready.send(()).unwrap();
                    while !scheduler.shutdown.load(Ordering::SeqCst) {
                        thread::park_timeout(LONG_PARK);
                    }
                }));
                registered.recv().unwrap();
            }
            for &id in run {
                let local = locals[id].take().unwrap();
                let (scheduler, parked, threads, stealers) = (
                    workers.scheduler.clone(),
                    workers.parked.clone(),
                    workers.threads.clone(),
                    stealers.clone(),
                );
                let (view, on_park) = (view.clone(), on_park.clone());
                let (ready, registered) = std::sync::mpsc::channel();
                workers.handles.push(thread::spawn(move || {
                    threads[id].set(thread::current()).unwrap();
                    ready.send(()).unwrap();
                    worker_loop(
                        id,
                        local,
                        scheduler.injector.clone(),
                        stealers,
                        scheduler.process_table.clone(),
                        scheduler.shutdown.clone(),
                        scheduler.runnable_count.clone(),
                        scheduler.alive_count.clone(),
                        scheduler.any_crash.clone(),
                        scheduler.initial_pid.clone(),
                        n,
                        scheduler.registered_names.clone(),
                        scheduler.timer_wheel.clone(),
                        scheduler.io_pool.clone(),
                        scheduler.worker_stats[id].clone(),
                        scheduler.worker_inboxes[id].clone(),
                        threads,
                        parked,
                        |timeout| {
                            if timeout.is_some() {
                                view.timed_parks[id].fetch_add(1, Ordering::SeqCst);
                            }
                            let entered = view.in_park[id].fetch_add(1, Ordering::SeqCst) + 1;
                            if on_park(id, entered, &view) {
                                match (sleep, timeout) {
                                    (FixturePark::Bounded(limit), _)
                                    | (FixturePark::AsAsked, Some(limit)) => {
                                        thread::park_timeout(limit)
                                    }
                                    // park may return spuriously; a wake that
                                    // claims this worker clears the bit. A
                                    // batch's unclaimed wakes leave it set, so
                                    // these modes do not see them.
                                    (FixturePark::UntilClaimed, _)
                                    | (FixturePark::AsAsked, None) => {
                                        while view.parked.is_marked(id)
                                            && !view.scheduler.shutdown.load(Ordering::SeqCst)
                                        {
                                            thread::park();
                                        }
                                    }
                                }
                            }
                        },
                        #[cfg(reactor_supported)]
                        crate::reactor::detached_reactor(),
                    );
                }));
                registered.recv().unwrap();
            }
            workers
        }

        fn wait_in_park(&self, ids: &[usize]) {
            wait_for("workers never reached their park call", || {
                ids.iter().all(|&id| {
                    self.in_park[id].load(Ordering::SeqCst) > 0 && self.parked.is_marked(id)
                })
            });
        }

        // A handle over this fixture's threads and parked mask, for code that
        // reaches the scheduler through the process-wide handle.
        fn handle(&self) -> SchedulerHandle {
            let s = &self.scheduler;
            SchedulerHandle {
                injector: Arc::clone(&s.injector),
                process_table: Arc::clone(&s.process_table),
                next_pid: Arc::clone(&s.next_pid),
                runnable_count: Arc::clone(&s.runnable_count),
                alive_count: Arc::clone(&s.alive_count),
                registered_names: Arc::clone(&s.registered_names),
                timer_wheel: Arc::clone(&s.timer_wheel),
                worker_notify: Arc::clone(&s.worker_notify),
                io_pool: Arc::clone(&s.io_pool),
                #[cfg(reactor_supported)]
                reactor: crate::reactor::detached_reactor(),
                worker_inboxes: Arc::clone(&s.worker_inboxes),
                num_workers: s.num_threads,
                worker_threads: Arc::clone(&self.threads),
                dispatch_rr: AtomicU32::new(0),
                parked: Arc::clone(&self.parked),
            }
        }
    }

    impl Drop for TestWorkers {
        fn drop(&mut self) {
            self.scheduler.shutdown.store(true, Ordering::SeqCst);
            for t in self.threads.iter().filter_map(|t| t.get()) {
                t.unpark();
            }
            for h in self.handles.drain(..) {
                let _ = h.join();
            }
        }
    }

    #[test]
    fn cross_worker_message_runs_before_sender_returns_from_native_call() {
        use std::sync::mpsc::channel;

        let (delivered, receipt) = channel();
        let (started, sent) = channel();
        let workers = TestWorkers::start_sleeping(
            2,
            &[0, 1],
            &[],
            Arc::new(|_, _, _| true),
            FixturePark::UntilClaimed,
        );
        let scheduler = &workers.scheduler;
        let receiver_pid = scheduler.next_pid();
        let mut receiver = Process::new(receiver_pid);
        receiver.rust_fn = Some(Box::new(move |inner| {
            let message = (!inner.mailbox.is_empty()).then(|| inner.mailbox.get(0));
            delivered
                .send((message, CURRENT_WORKER.with(|id| id.get())))
                .unwrap();
            inner.finish();
        }));
        let receiver = Arc::new(ProcessEntry::new(receiver));
        receiver
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::Receive {
                timeout_deadline_ms: None,
            }));
        receiver.last_worker.store(1, Ordering::Relaxed);
        scheduler.process_table.insert(receiver_pid, receiver);
        scheduler.alive_count.fetch_add(1, Ordering::AcqRel);

        let message = ErlTerm::atom(crate::atom_table::ATOM_OK);
        let handle = Arc::new(workers.handle());
        let (release, native_call) = channel::<()>();
        // If setup fails, a queued sender must not keep its own queues alive.
        let runtime = Arc::downgrade(&handle);
        let sender_pid = scheduler.next_pid();
        let mut sender = Process::new(sender_pid);
        sender.rust_fn = Some(Box::new(move |inner| {
            let handle = runtime
                .upgrade()
                .expect("scheduler handle lives through the send");
            inner.context.runtime = Arc::as_ptr(&handle);
            // SAFETY: the callback owns this context, the handle lives through
            // the call, and both arguments are immediate terms.
            unsafe {
                crate::ffi::process::nera_rt_send_message(
                    &mut inner.context,
                    ErlTerm::pid(receiver_pid).0,
                    message.0,
                );
            }
            started.send(CURRENT_WORKER.with(|id| id.get())).unwrap();
            // A native call cannot yield the slice. The observer releases
            // this one by dropping the channel, including on failure.
            let _ = native_call.recv();
            inner.finish();
        }));
        let sender = Arc::new(ProcessEntry::new(sender));
        scheduler.process_table.insert(sender_pid, sender.clone());

        // Put worker 1 past its final injector check before the send so only
        // a wake can make it run while worker 0 is still in the call.
        workers.wait_in_park(&[0, 1]);
        scheduler.alive_count.fetch_add(1, Ordering::AcqRel);
        scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
        scheduler.worker_inboxes[0].push(sender);
        wake_parked(&workers.parked, &workers.threads, 1);

        let sender_worker = sent.recv_timeout(WAKE_DEADLINE).expect("sender never ran");
        let received = receipt.recv_timeout(WAKE_DEADLINE);
        drop(release);
        let (received, receiver_worker) =
            received.expect("message was not delivered during the native call");
        assert_eq!(
            (received, sender_worker, receiver_worker),
            (Some(message), 0, 1)
        );
    }

    // Goal: a finished receive runs on a sleeping worker while worker 0 stays
    // busy, well under the park timeout. The receive finishes inside a real
    // reactor pass; worker 0 is registered first, as the old first-thread wake
    // would pick it. The scheduler handle is process-wide, so the scenario
    // runs in a process of its own. The delay is printed as measured evidence.
    #[test]
    #[cfg(mio_supported)]
    fn finished_receive_runs_on_sleeping_worker_while_worker_zero_is_busy() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::finished_receive_runs_on_sleeping_worker_while_worker_zero_is_busy",
        ) {
            return;
        }
        let _turn = WAKE_TESTS.lock().unwrap();
        let workers = TestWorkers::start(2, &[1], &[0]);
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[1]);
        let (pid, entry) = new_entry(&workers.scheduler, stamp_run);
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::IoWait));
        let start = wake_now_ns();
        crate::reactor::run_pass_finishing_receive(pid);
        wait_for("the finished receive never ran", || {
            WAKE_RUN_NS.load(Ordering::SeqCst) != 0
        });
        let delay = Duration::from_nanos(WAKE_RUN_NS.load(Ordering::SeqCst) - start);
        eprintln!("receive wake-to-run: {delay:?}");
        assert!(
            delay < LONG_PARK / 2,
            "receive ran {delay:?} after its pass"
        );
    }

    // Goal: a process a reactor command finished is woken while the rest of a
    // long command backlog is still queued. The observer waits, inside the
    // drain and past its first flush boundary, for worker 1 to run the process.
    // Worker 1 parks until a wake claims it, so only a reactor wake can run it.
    #[test]
    #[cfg(mio_supported)]
    fn receive_finished_in_a_command_backlog_wakes_a_worker_before_the_backlog_ends() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::receive_finished_in_a_command_backlog_wakes_a_worker_before_the_backlog_ends") { return; }
        let _turn = WAKE_TESTS.lock().unwrap();
        let workers = TestWorkers::start_sleeping(
            2,
            &[1],
            &[0],
            Arc::new(|_, _, _| true),
            FixturePark::UntilClaimed,
        );
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[1]);
        let (pid, entry) = new_entry(&workers.scheduler, stamp_run);
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::IoWait));
        // The run stamp counts from this first reading, so it is never zero.
        let _ = wake_now_ns();
        crate::reactor::drain_backlog_finishing_receive(pid, |still_queued| {
            assert!(still_queued > 0, "the backlog had already been drained");
            wait_for("the receive was not woken before the backlog ended", || {
                WAKE_RUN_NS.load(Ordering::SeqCst) != 0
            });
        });
    }

    // What the process found as its I/O result when it ran: the bytes of an
    // `{ok, Binary}`, and the worker it ran on.
    #[cfg(mio_supported)]
    static SIGNALLED_RECEIVE: std::sync::Mutex<Option<(Vec<u8>, u8)>> = std::sync::Mutex::new(None);

    #[cfg(mio_supported)]
    unsafe extern "C" fn record_received(
        ctx: *mut crate::process::ProcessContext,
        _: *const u64,
        _: u32,
    ) {
        let result = ErlTerm((*ctx).result);
        let heap = &*(*ctx).heap_ptr;
        let bytes = if result.is_tuple() {
            let ptr = result.as_boxed_ptr().expect("a tuple is boxed");
            let ok = crate::term::BoxedHeader(*ptr).arity() == 2
                && ErlTerm(*ptr.add(1)) == ErlTerm::atom(crate::atom_table::ATOM_OK);
            ok.then(|| {
                ErlTerm(*ptr.add(2))
                    .borrow(heap)
                    .binary_bytes()
                    .map(<[u8]>::to_vec)
            })
            .flatten()
        } else {
            None
        };
        let worker = CURRENT_WORKER.with(|c| c.get());
        *SIGNALLED_RECEIVE.lock().unwrap() = Some((bytes.unwrap_or_default(), worker));
        WAKE_RUN_NS.fetch_max(wake_now_ns(), Ordering::SeqCst);
    }

    // Goal: a passive receive the reactor only signals is read by the worker
    // the signal wakes, which then runs the process with the bytes as its
    // result. Worker 1 parks until a wake claims it and worker 0 never runs, so
    // only the pass's wake can run the process, and only worker 1 can read.
    #[test]
    #[cfg(mio_supported)]
    fn signalled_passive_receive_is_read_by_the_worker_it_wakes() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::signalled_passive_receive_is_read_by_the_worker_it_wakes",
        ) {
            return;
        }
        let _turn = WAKE_TESTS.lock().unwrap();
        let workers = TestWorkers::start_sleeping(
            2,
            &[1],
            &[0],
            Arc::new(|_, _, _| true),
            FixturePark::UntilClaimed,
        );
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[1]);
        let (pid, entry) = new_entry(&workers.scheduler, record_received);
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::IoWait));
        // The run stamp counts from this first reading, so it is never zero.
        let _ = wake_now_ns();
        crate::reactor::run_pass_signalling_receive(
            pid,
            &entry,
            || {},
            || {
                wait_for("the signalled receive never ran", || {
                    WAKE_RUN_NS.load(Ordering::SeqCst) != 0
                });
            },
        );
        assert_eq!(
            SIGNALLED_RECEIVE.lock().unwrap().take(),
            Some((b"ping".to_vec(), 1))
        );
    }

    // Whether the process found `{error, timeout}` as its I/O result when it ran.
    #[cfg(mio_supported)]
    static EXPIRED_RECEIVE: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

    #[cfg(mio_supported)]
    unsafe extern "C" fn record_timeout(
        ctx: *mut crate::process::ProcessContext,
        _: *const u64,
        _: u32,
    ) {
        let result = ErlTerm((*ctx).result);
        let timeout = result.is_tuple() && {
            let ptr = result.as_boxed_ptr().expect("a tuple is boxed");
            crate::term::BoxedHeader(*ptr).arity() == 2
                && ErlTerm(*ptr.add(1)) == ErlTerm::atom(crate::atom_table::ATOM_ERROR)
                && ErlTerm(*ptr.add(2))
                    == ErlTerm::atom(crate::atom_table::global_atom_table().intern("timeout"))
        };
        *EXPIRED_RECEIVE.lock().unwrap() = Some(timeout);
        WAKE_RUN_NS.fetch_max(wake_now_ns(), Ordering::SeqCst);
    }

    // Goal: a due passive receive with nothing waiting is answered by the
    // reactor's expiry: its process wakes and runs with `{error, timeout}`,
    // and the prefix is back on the socket. The worker parks until a wake
    // claims it, so only the expiry's answer can run the process.
    #[test]
    #[cfg(mio_supported)]
    fn a_due_receive_with_nothing_waiting_times_out_with_its_prefix_back() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::a_due_receive_with_nothing_waiting_times_out_with_its_prefix_back",
        ) {
            return;
        }
        let _turn = WAKE_TESTS.lock().unwrap();
        let workers = TestWorkers::start(1, &[0], &[]);
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[0]);
        let (pid, entry) = new_entry(&workers.scheduler, record_timeout);
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::IoWait));
        let _ = wake_now_ns();
        crate::reactor::run_pass_expiring_receive(pid, &entry, || {
            wait_for("the expired receive never ran", || {
                WAKE_RUN_NS.load(Ordering::SeqCst) != 0
            });
        });
        assert_eq!(EXPIRED_RECEIVE.lock().unwrap().take(), Some(true));
    }

    // Goal: a trapped exit signal that wakes a parked passive receive leaves
    // it waiting with no result, and the reactor's later readiness signal
    // still completes it with the bytes.
    #[test]
    #[cfg(mio_supported)]
    fn a_trapped_exit_leaves_a_parked_receive_waiting_for_readiness() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::a_trapped_exit_leaves_a_parked_receive_waiting_for_readiness",
        ) {
            return;
        }
        let _turn = WAKE_TESTS.lock().unwrap();
        let workers = TestWorkers::start(1, &[0], &[]);
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[0]);
        let (pid, entry) = new_entry(&workers.scheduler, record_received);
        {
            let mut proc = entry.lock_for_runtime();
            proc.otp.trap_exit = true;
            proc.transition(ProcessState::Waiting(WaitReason::IoWait));
        }
        let _ = wake_now_ns();
        crate::reactor::run_pass_signalling_receive(
            pid,
            &entry,
            || {
                // SAFETY: a null context sends the signal from outside any process.
                unsafe {
                    crate::ffi::process::nera_rt_exit_2(
                        std::ptr::null_mut(),
                        ErlTerm::pid(pid).0,
                        ErlTerm::atom(crate::atom_table::ATOM_NORMAL).0,
                    );
                }
                wait_for("the trapped exit never reached the mailbox", || {
                    entry.published_status() == ASTATUS_IO_WAIT
                        && entry.lock_for_runtime().mailbox.len() == 1
                });
                let proc = entry.lock_for_runtime();
                assert!(proc.otp.parked_recv.is_some(), "the receive still waits");
                assert_eq!(proc.wait_reason(), Some(WaitReason::IoWait));
                assert!(
                    SIGNALLED_RECEIVE.lock().unwrap().is_none(),
                    "the exit signal must not run the receive"
                );
            },
            || {
                wait_for("the signalled receive never ran", || {
                    WAKE_RUN_NS.load(Ordering::SeqCst) != 0
                });
            },
        );
        assert_eq!(
            SIGNALLED_RECEIVE.lock().unwrap().take(),
            Some((b"ping".to_vec(), 0))
        );
    }

    // Goal: each signal counts as a finished receive, so a long run of them
    // reaches the in-pass wake flush as reactor reads do.
    #[test]
    #[cfg(mio_supported)]
    fn a_readiness_signal_counts_toward_the_in_pass_wake_flush() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::a_readiness_signal_counts_toward_the_in_pass_wake_flush",
        ) {
            return;
        }
        let scheduler = Scheduler::new(1);
        set_global_scheduler(Arc::new(monitor_test_handle(
            &scheduler,
            crate::reactor::detached_reactor(),
        )));
        let (pid, entry) = new_entry(&scheduler, stamp_run);
        crate::reactor::signal_counts_toward_the_wake_flush(pid, &entry);
    }

    // Goal: an answer the reactor gives a parked receive, a close say, also
    // empties the socket's receive slot, so no later receive or count waits
    // for it.
    #[test]
    #[cfg(mio_supported)]
    fn a_reactor_answer_empties_the_receive_slot() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::a_reactor_answer_empties_the_receive_slot",
        ) {
            return;
        }
        let scheduler = Scheduler::new(1);
        set_global_scheduler(Arc::new(monitor_test_handle(
            &scheduler,
            crate::reactor::detached_reactor(),
        )));
        let (pid, entry) = new_entry(&scheduler, stamp_run);
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::IoWait));
        let _peer = park_receive_on(&entry);
        let socket = entry
            .lock_for_runtime()
            .otp
            .parked_recv
            .clone()
            .expect("parked receive")
            .entry;
        assert!(socket.opts.lock().receive.is_some());
        assert!(crate::io_pool::complete_io(
            pid,
            crate::process::IoResult::Closed
        ));
        assert!(
            socket.opts.lock().receive.is_none(),
            "the answer ended the receive in the slot"
        );
        assert!(entry.lock_for_runtime().otp.parked_recv.is_none());
    }

    // Goal: a completion from the I/O pool or UDP path wakes a sleeper at once,
    // with no reactor flush.
    #[test]
    fn io_pool_completion_wakes_a_sleeping_worker_without_a_reactor_pass() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::io_pool_completion_wakes_a_sleeping_worker_without_a_reactor_pass",
        ) {
            return;
        }
        let _turn = WAKE_TESTS.lock().unwrap();
        let workers = TestWorkers::start(2, &[1], &[0]);
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[1]);
        let (pid, entry) = new_entry(&workers.scheduler, stamp_run);
        entry
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::IoWait));
        let start = wake_now_ns();
        crate::io_pool::wake_process_with_result(pid, crate::process::IoResult::Ok);
        wait_for("the pool completion never ran", || {
            WAKE_RUN_NS.load(Ordering::SeqCst) != 0
        });
        let delay = Duration::from_nanos(WAKE_RUN_NS.load(Ordering::SeqCst) - start);
        assert!(
            delay < LONG_PARK / 2,
            "pool completion ran {delay:?} after it finished"
        );
    }

    // The socket the competing receives below use, the processes whose call
    // suspended, and each one's answer.
    #[cfg(mio_supported)]
    static CONTENDED_SOCKET: AtomicU64 = AtomicU64::new(0);
    #[cfg(mio_supported)]
    static CONTENDED_SUSPENDED: std::sync::Mutex<Vec<ProcessId>> =
        std::sync::Mutex::new(Vec::new());
    #[cfg(mio_supported)]
    static CONTENDED_ANSWERS: std::sync::Mutex<Vec<(ProcessId, String)>> =
        std::sync::Mutex::new(Vec::new());

    /// `gen_tcp:recv(Socket, 0, Timeout)`, `Timeout` its one argument. A call
    /// that suspends pushes a continuation, as a compiled call site does, and
    /// records its answer when it is woken: the runtime ends a process that
    /// suspends without one, so the answer would otherwise go unseen.
    #[cfg(mio_supported)]
    unsafe extern "C" fn contended_receive(
        ctx: *mut crate::process::ProcessContext,
        args: *const u64,
        _: u32,
    ) {
        let result = ErlTerm(crate::ffi::nera_rt_gen_tcp_recv_3(
            ctx,
            CONTENDED_SOCKET.load(Ordering::SeqCst),
            ErlTerm::small_int(0).0,
            *args,
        ));
        if (*ctx).status == STATUS_IO_WAIT {
            CONTENDED_SUSPENDED.lock().unwrap().push((*ctx).pid);
            crate::ffi::nera_rt_set_resume(ctx, contended_receive_woken, std::ptr::null(), 0, 0);
            return;
        }
        record_contended_answer(ctx, result);
    }

    #[cfg(mio_supported)]
    unsafe extern "C" fn contended_receive_woken(
        ctx: *mut crate::process::ProcessContext,
        _: *const u64,
        _: u32,
    ) {
        record_contended_answer(ctx, ErlTerm((*ctx).result));
    }

    #[cfg(mio_supported)]
    unsafe fn record_contended_answer(ctx: *mut crate::process::ProcessContext, result: ErlTerm) {
        let heap = &*(*ctx).heap_ptr;
        let ptr = result.as_boxed_ptr().expect("a tuple answer");
        let (tag, value) = (ErlTerm(*ptr.add(1)), ErlTerm(*ptr.add(2)));
        let answer = if tag == ErlTerm::atom(crate::atom_table::ATOM_OK) {
            String::from_utf8_lossy(value.borrow(heap).binary_bytes().expect("a binary"))
                .into_owned()
        } else {
            crate::atom_table::global_atom_table()
                .resolve(value.as_atom_id().expect("a reason"))
                .unwrap()
        };
        CONTENDED_ANSWERS.lock().unwrap().push(((*ctx).pid, answer));
    }

    #[cfg(mio_supported)]
    fn contended_answer(pid: ProcessId) -> Option<String> {
        CONTENDED_ANSWERS
            .lock()
            .unwrap()
            .iter()
            .find(|(of, _)| *of == pid)
            .map(|(_, answer)| answer.clone())
    }

    /// `contended_receive` with its thread's receive clock an hour ahead, so
    /// any finite deadline has passed when the call meets the slot.
    #[cfg(mio_supported)]
    unsafe extern "C" fn late_receive(
        ctx: *mut crate::process::ProcessContext,
        args: *const u64,
        arity: u32,
    ) {
        crate::socket::passive_read::set_clock(Some(Instant::now() + Duration::from_secs(3600)));
        contended_receive(ctx, args, arity);
        crate::socket::passive_read::set_clock(None);
    }

    /// Start a process that calls `gen_tcp:recv` with `timeout`, and wake the
    /// worker for it.
    #[cfg(mio_supported)]
    fn start_receive(workers: &TestWorkers, timeout: ErlTerm) -> (ProcessId, Arc<ProcessEntry>) {
        start_receive_as(workers, contended_receive, timeout)
    }

    #[cfg(mio_supported)]
    fn start_receive_as(
        workers: &TestWorkers,
        call: crate::process::ErlFn,
        timeout: ErlTerm,
    ) -> (ProcessId, Arc<ProcessEntry>) {
        let scheduler = &workers.scheduler;
        let pid = scheduler.next_pid();
        let entry = Arc::new(ProcessEntry::new(Process::with_entry(
            pid,
            call,
            vec![timeout],
        )));
        scheduler.process_table.insert(pid, entry.clone());
        scheduler.alive_count.fetch_add(1, Ordering::AcqRel);
        scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
        scheduler.injector.push(entry.clone());
        wake_parked(&workers.parked, &workers.threads, 1);
        (pid, entry)
    }

    // Goal: a receive that finds another one reading does not hold its
    // worker. With one worker and the socket's slot deliberately held, a
    // receive waiting for it is suspended and an unrelated process runs; a
    // zero timeout, and a finite one whose deadline has passed, answer
    // `{error, timeout}` at their call, leaving the waiting receive in its
    // place; a newer finite receive
    // takes the waiting one's place, which answers `{error, eintr}`, and
    // answers `{error, timeout}` at its deadline while the slot is still
    // held. The bytes that come after are the next receive's.
    #[test]
    #[cfg(mio_supported)]
    fn a_receive_waiting_for_the_slot_leaves_its_worker_to_other_processes() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::a_receive_waiting_for_the_slot_leaves_its_worker_to_other_processes",
        ) {
            return;
        }
        use std::io::Write;
        let _turn = WAKE_TESTS.lock().unwrap();
        let (reactor, reactor_thread) = crate::reactor::spawn_reactor();
        let workers = TestWorkers::start(1, &[0], &[]);
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[0]);
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        CONTENDED_SOCKET.store(socket.to_term().0, Ordering::SeqCst);
        let Some(crate::socket::passive_read::Turn::Read(held)) =
            crate::socket::passive_read::claim(socket, ProcessId::new(0x7777), None)
        else {
            panic!("a free slot")
        };
        let infinity = ErlTerm::atom(crate::atom_table::global_atom_table().intern("infinity"));

        let (waiting, waiting_entry) = start_receive(&workers, infinity);
        wait_for("the waiting receive was not suspended", || {
            waiting_entry.published_status() == ASTATUS_IO_WAIT
        });
        // The run stamp counts from this first reading, so it is never zero.
        let _ = wake_now_ns();
        queue_process(&workers.scheduler, stamp_run);
        wake_parked(&workers.parked, &workers.threads, 1);
        wait_for(
            "an unrelated process did not run while the receive waited",
            || WAKE_RUN_NS.load(Ordering::SeqCst) != 0,
        );
        let (poll, _) = start_receive(&workers, ErlTerm::small_int(0));
        wait_for("the zero timeout was not answered", || {
            contended_answer(poll).is_some()
        });
        assert_eq!(contended_answer(poll).as_deref(), Some("timeout"));
        assert_eq!(
            contended_answer(waiting),
            None,
            "the first receive still waits"
        );

        let (late, _) = start_receive_as(&workers, late_receive, ErlTerm::small_int(20));
        wait_for("the call past its deadline was not answered", || {
            contended_answer(late).is_some()
        });
        assert_eq!(contended_answer(late).as_deref(), Some("timeout"));
        assert!(
            !CONTENDED_SUSPENDED.lock().unwrap().contains(&late),
            "answered at its call, without suspending"
        );
        let socket_entry = crate::socket::get_entry(socket).unwrap();
        assert!(
            matches!(&socket_entry.opts.lock().receive,
            Some(crate::socket::passive_read::Slot::Reading { next: Some(next), .. }) if next.pid() == waiting),
            "the first receive keeps its place"
        );
        assert_eq!(waiting_entry.published_status(), ASTATUS_IO_WAIT);

        let (finite, _) = start_receive(&workers, ErlTerm::small_int(20));
        wait_for("the replaced receive was not answered", || {
            contended_answer(waiting).is_some()
        });
        assert_eq!(contended_answer(waiting).as_deref(), Some("eintr"));
        wait_for(
            "the finite receive was not answered at its deadline while the slot stayed held",
            || contended_answer(finite).is_some(),
        );
        assert_eq!(contended_answer(finite).as_deref(), Some("timeout"));
        peer.write_all(b"late").unwrap();
        drop(held);

        let (next, _) = start_receive(&workers, infinity);
        wait_for("the next receive was not answered", || {
            contended_answer(next).is_some()
        });
        assert_eq!(contended_answer(next).as_deref(), Some("late"));
        reactor.shutdown();
        reactor_thread.join().unwrap();
    }

    #[cfg(mio_supported)]
    static BUSY_RUNNING: AtomicBool = AtomicBool::new(false);
    #[cfg(mio_supported)]
    static BUSY_RELEASED: AtomicBool = AtomicBool::new(false);

    /// Holds its worker until the test releases it.
    #[cfg(mio_supported)]
    unsafe extern "C" fn hold_worker(
        _: *mut crate::process::ProcessContext,
        _: *const u64,
        _: u32,
    ) {
        BUSY_RUNNING.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + WAKE_DEADLINE;
        while !BUSY_RELEASED.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::yield_now();
        }
    }

    // Goal: the handoff of the slot is not readiness. A finite receive that
    // waited for the slot gets it before its deadline with nothing to read,
    // and parks there without a wake; its one worker is busy until well after
    // that deadline. The reactor answers it `{error, timeout}` at its
    // deadline, before the peer sends bytes, which are the next receive's.
    #[test]
    #[cfg(mio_supported)]
    fn a_receive_handed_an_empty_slot_answers_at_its_deadline_however_late_it_runs() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::a_receive_handed_an_empty_slot_answers_at_its_deadline_however_late_it_runs") { return; }
        use std::io::Write;
        let _turn = WAKE_TESTS.lock().unwrap();
        let (reactor, reactor_thread) = crate::reactor::spawn_reactor();
        let workers = TestWorkers::start(1, &[0], &[]);
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[0]);
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        CONTENDED_SOCKET.store(socket.to_term().0, Ordering::SeqCst);
        let Some(crate::socket::passive_read::Turn::Read(held)) =
            crate::socket::passive_read::claim(socket, ProcessId::new(0x7777), None)
        else {
            panic!("a free slot")
        };

        let (finite, finite_entry) = start_receive(&workers, ErlTerm::small_int(300));
        wait_for("the finite receive was not suspended", || {
            finite_entry.published_status() == ASTATUS_IO_WAIT
        });
        queue_process(&workers.scheduler, hold_worker);
        wake_parked(&workers.parked, &workers.threads, 1);
        wait_for("the worker was not taken", || {
            BUSY_RUNNING.load(Ordering::SeqCst)
        });
        drop(held);
        let socket_entry = crate::socket::get_entry(socket).unwrap();
        assert!(
            matches!(&socket_entry.opts.lock().receive,
            Some(crate::socket::passive_read::Slot::Parked(receive)) if receive.pid == finite),
            "the receive took the turn before its deadline"
        );
        assert_eq!(
            finite_entry.published_status(),
            ASTATUS_IO_WAIT,
            "the handoff did not wake it"
        );
        wait_for(
            "the deadline did not answer the receive while its worker was busy",
            || {
                socket_entry.opts.lock().receive.is_none()
                    && finite_entry.published_status() == ASTATUS_READY
            },
        );
        peer.write_all(b"late").unwrap();
        thread::sleep(Duration::from_millis(20));
        assert_eq!(contended_answer(finite), None, "the worker is still busy");
        BUSY_RELEASED.store(true, Ordering::SeqCst);
        wait_for("the finite receive was not answered", || {
            contended_answer(finite).is_some()
        });
        assert_eq!(contended_answer(finite).as_deref(), Some("timeout"));

        let infinity = ErlTerm::atom(crate::atom_table::global_atom_table().intern("infinity"));
        let (next, _) = start_receive(&workers, infinity);
        wait_for("the next receive was not answered", || {
            contended_answer(next).is_some()
        });
        assert_eq!(contended_answer(next).as_deref(), Some("late"));
        reactor.shutdown();
        reactor_thread.join().unwrap();
    }

    // Goal: one wake for two queued processes must reach both. The first
    // process holds its worker until the second has started, so only a second
    // worker, woken by the first's take from the injector, can finish the test
    // before the 5 s park ends.
    static CHAIN_STARTED: AtomicU64 = AtomicU64::new(0);
    static CHAIN_PEER_RAN: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" fn hold_until_peer(
        _: *mut crate::process::ProcessContext,
        _: *const u64,
        _: u32,
    ) {
        if CHAIN_STARTED.fetch_add(1, Ordering::SeqCst) == 0 {
            let deadline = Instant::now() + WAKE_DEADLINE;
            while CHAIN_STARTED.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
                thread::yield_now();
            }
            CHAIN_PEER_RAN.store(CHAIN_STARTED.load(Ordering::SeqCst) >= 2, Ordering::SeqCst);
        }
    }

    #[test]
    fn worker_taking_from_injector_wakes_another_sleeper_for_the_rest() {
        let _turn = WAKE_TESTS.lock().unwrap();
        CHAIN_STARTED.store(0, Ordering::SeqCst);
        CHAIN_PEER_RAN.store(false, Ordering::SeqCst);
        let workers = TestWorkers::start(2, &[0, 1], &[]);
        workers.wait_in_park(&[0, 1]);
        queue_process(&workers.scheduler, hold_until_peer);
        queue_process(&workers.scheduler, hold_until_peer);
        wake_parked(&workers.parked, &workers.threads, 1);
        wait_for("the chain never ran both processes", || {
            CHAIN_STARTED.load(Ordering::SeqCst) >= 2
        });
        wait_for("the first process never finished", || {
            workers.scheduler.alive_count.load(Ordering::SeqCst) <= 1
        });
        assert!(
            CHAIN_PEER_RAN.load(Ordering::SeqCst),
            "the second process waited for a park timeout"
        );
    }

    // Goal: a timer firing that queues one process wakes one sleeping worker,
    // not every worker; each needless wake is a context switch. The real timer
    // thread fires a due receive timeout while four workers sleep. A worker
    // leaves its park only when a wake claims it, so the count of workers that
    // parked twice, once the process has run and all are asleep again, is the
    // count the batch woke.
    #[test]
    fn timer_firing_wakes_one_sleeping_worker() {
        let _turn = WAKE_TESTS.lock().unwrap();
        WAKE_RUN_NS.store(0, Ordering::SeqCst);
        const WORKERS: usize = 4;
        let ids: Vec<usize> = (0..WORKERS).collect();
        let workers = TestWorkers::start_sleeping(
            WORKERS,
            &ids,
            &[],
            Arc::new(|_, _, _| true),
            FixturePark::UntilClaimed,
        );
        workers.wait_in_park(&ids);
        let (pid, entry) = new_entry(&workers.scheduler, stamp_run);
        let deadline = crate::timer::current_time_ms();
        {
            let mut proc = entry.lock_for_runtime();
            proc.context.receive_timeout_deadline = deadline;
            proc.transition(timed_wait(deadline));
        }
        workers.scheduler.timer_wheel.insert(deadline, pid);
        // The run stamp counts from this first reading, so it is never zero.
        let _ = wake_now_ns();

        struct StopTimer(Arc<Scheduler>, Option<thread::JoinHandle<()>>);
        impl Drop for StopTimer {
            fn drop(&mut self) {
                self.0.shutdown.store(true, Ordering::SeqCst);
                self.0.timer_wheel.notify();
                if let Some(timer) = self.1.take() {
                    let _ = timer.join();
                }
            }
        }
        let s = workers.scheduler.clone();
        let (parked, threads) = (workers.parked.clone(), workers.threads.clone());
        let _timer = StopTimer(
            s.clone(),
            Some(thread::spawn(move || {
                timer_thread_loop(
                    s.timer_wheel.clone(),
                    s.process_table.clone(),
                    s.injector.clone(),
                    s.runnable_count.clone(),
                    s.shutdown.clone(),
                    parked,
                    threads,
                )
            })),
        );

        wait_for("the fired process never ran", || {
            WAKE_RUN_NS.load(Ordering::SeqCst) != 0
        });
        let parks = || {
            ids.iter()
                .map(|&id| workers.in_park[id].load(Ordering::SeqCst))
                .collect::<Vec<_>>()
        };
        wait_for("the worker that ran the process never slept again", || {
            parks().iter().sum::<u64>() > WORKERS as u64
                && ids.iter().all(|&id| workers.parked.is_marked(id))
        });
        let woken = parks().iter().filter(|&&entered| entered > 1).count();
        assert_eq!(
            woken,
            1,
            "one timer firing woke {woken} workers; park calls per worker: {:?}",
            parks()
        );
    }

    // Goal: while a process waits on a timer, idle workers sleep until woken,
    // not until a park timeout; each timeout is a context switch, about 17,600
    // a second with 36 workers. Workers park for the timeout the loop asks for,
    // so a timed park would show in the count of timed calls and, once it
    // ends, as a further park call.
    #[test]
    fn idle_workers_sleep_until_woken_while_a_process_waits_on_a_timer() {
        let _turn = WAKE_TESTS.lock().unwrap();
        const WORKERS: usize = 4;
        let ids: Vec<usize> = (0..WORKERS).collect();
        let workers = TestWorkers::start_sleeping(
            WORKERS,
            &ids,
            &[],
            Arc::new(|_, _, _| true),
            FixturePark::AsAsked,
        );
        let (pid, entry) = new_entry(&workers.scheduler, stamp_run);
        let deadline = crate::timer::current_time_ms() + 3_600_000;
        {
            let mut proc = entry.lock_for_runtime();
            proc.context.receive_timeout_deadline = deadline;
            proc.transition(timed_wait(deadline));
        }
        workers.scheduler.timer_wheel.insert(deadline, pid);
        workers.wait_in_park(&ids);
        // Ten of the 2 ms timeouts this test guards against.
        thread::sleep(Duration::from_millis(20));
        let count = |calls: &[AtomicU64]| {
            calls
                .iter()
                .map(|c| c.load(Ordering::SeqCst))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            count(&workers.timed_parks),
            [0; WORKERS],
            "idle workers asked for a park timeout"
        );
        assert_eq!(
            count(&workers.in_park),
            [1; WORKERS],
            "idle workers parked again with no wake"
        );
    }

    // Goal: processes that run whole slices, queued on one worker, spread to a
    // sleeping worker, now that idle workers with nothing runnable do not poll
    // to steal them. Two such processes homed on worker 0 are dispatched to its
    // inbox, as a reactor wake does. Each yields at the end of every slice
    // until both workers have run one. Workers park for the timeouts the loop
    // asks for, so worker 1, asleep until woken, steals one only if a wake
    // reaches it; once awake, a steal that loses a race to worker 0 is retried
    // on the loop's own 2 ms poll.
    #[test]
    fn processes_running_whole_slices_on_one_worker_spread_to_a_sleeper() {
        let _turn = WAKE_TESTS.lock().unwrap();
        let workers = TestWorkers::start_sleeping(
            2,
            &[0, 1],
            &[],
            Arc::new(|_, _, _| true),
            FixturePark::AsAsked,
        );
        workers.wait_in_park(&[0, 1]);
        let ran_on = Arc::new([AtomicBool::new(false), AtomicBool::new(false)]);
        // Well before the wait below ends.
        let give_up = Instant::now() + WAKE_DEADLINE / 2;
        for _ in 0..2 {
            let ran_on = ran_on.clone();
            let pid = workers.scheduler.next_pid();
            let mut proc = Process::new(pid);
            proc.rust_fn = Some(Box::new(move |inner: &mut ProcessInner| {
                ran_on[CURRENT_WORKER.with(|c| c.get()) as usize].store(true, Ordering::SeqCst);
                if ran_on.iter().all(|ran| ran.load(Ordering::SeqCst)) || Instant::now() > give_up {
                    inner.finish();
                } else {
                    inner.context.status = STATUS_YIELD;
                }
            }));
            let entry = Arc::new(ProcessEntry::new(proc));
            workers.scheduler.process_table.insert(pid, entry.clone());
            workers.scheduler.alive_count.fetch_add(1, Ordering::AcqRel);
            workers
                .scheduler
                .runnable_count
                .fetch_add(1, Ordering::AcqRel);
            workers.scheduler.worker_inboxes[0].push(entry);
        }
        // The fixture's untimed park ends only on a claim, which takes the
        // lowest marked worker: worker 0.
        wake_parked(&workers.parked, &workers.threads, 1);
        wait_for("the two processes never finished", || {
            workers.scheduler.alive_count.load(Ordering::SeqCst) <= 1
        });
        assert!(
            ran_on[1].load(Ordering::SeqCst),
            "worker 1 slept while both processes took turns on worker 0"
        );
    }

    // Goal: a program whose last pending timer fires for a process that is gone
    // still ends, now that idle workers sleep until woken. A `send_after` to a
    // name resolves the name when it is set and is not cancelled when that
    // process exits; here the process never existed. The only process waits
    // for a message that never comes.
    #[test]
    fn program_ends_once_its_last_timer_fires_for_a_process_that_is_gone() {
        let scheduler = Arc::new(Scheduler::new(2));
        let mut waiting = Process::new(scheduler.next_pid());
        waiting.rust_fn = Some(Box::new(|inner: &mut ProcessInner| {
            inner.context.status = STATUS_RECEIVE_WAIT
        }));
        scheduler.spawn_process(waiting);
        let delivery = crate::timer::MessageDelivery {
            dest: scheduler.next_pid(),
            message: crate::message::MessageFragment::Immediate(
                crate::message::ImmediateTerm::new(ErlTerm::nil()),
            ),
        };
        scheduler
            .timer_wheel
            .register_message_timer(1, Duration::from_millis(20), delivery, None);
        let (tx, rx) = std::sync::mpsc::channel();
        let running = Arc::clone(&scheduler);
        let runner = thread::spawn(move || tx.send(unsafe { running.run() }).unwrap());
        let ended = rx.recv_timeout(Duration::from_secs(3));
        // Bound the regression; do not leave hung workers behind.
        if ended.is_err() {
            scheduler.shutdown();
        }
        runner.join().unwrap();
        assert!(
            ended.is_ok(),
            "the program did not end after its last timer fired"
        );
    }

    // Goal: a program ends once the reactor cancels the last receive of a
    // process that exited, now that idle workers sleep until woken. The
    // remaining process waits for a message that never comes, so the cancel
    // leaves every process blocked and queues no process to wake a worker. The
    // reactor reaches the scheduler through the process-wide handle, and the
    // stop shuts the process-wide socket registry down, so the scenario runs in
    // a process of its own.
    #[test]
    #[cfg(mio_supported)]
    fn program_ends_once_the_reactor_cancels_the_last_receive() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::program_ends_once_the_reactor_cancels_the_last_receive",
        ) {
            return;
        }
        let _turn = WAKE_TESTS.lock().unwrap();
        let receive = crate::reactor::ParkedReceive::new(ProcessId::new(0x7fff));
        let workers =
            TestWorkers::start_blocked(2, &[0, 1], Arc::new(|_, _, _| true), FixturePark::AsAsked);
        set_global_scheduler(Arc::new(workers.handle()));
        workers.wait_in_park(&[0, 1]);
        receive.cancel_in_a_pass();
        wait_for(
            "idle workers never saw that every process is blocked",
            || workers.scheduler.shutdown.load(Ordering::SeqCst),
        );
    }

    // Two timed receives and one `send_after` message, all due at 1 ms.
    fn queue_timer_batch_of_three(scheduler: &Scheduler) {
        for _ in 0..2 {
            let (_, entry) = running_process(scheduler);
            assert!(!publish_wait(
                entry.lock_for_runtime(),
                &entry,
                timed_wait(1),
                &scheduler.timer_wheel,
                &scheduler.runnable_count
            ));
        }
        let (pid, entry) = running_process(scheduler);
        assert!(!publish_wait(
            entry.lock_for_runtime(),
            &entry,
            ProcessState::Waiting(WaitReason::Receive {
                timeout_deadline_ms: None
            }),
            &scheduler.timer_wheel,
            &scheduler.runnable_count
        ));
        scheduler.timer_wheel.register_message_timer(
            1,
            Duration::ZERO,
            crate::timer::MessageDelivery {
                dest: pid,
                message: crate::message::MessageFragment::Immediate(
                    crate::message::ImmediateTerm::new(ErlTerm::atom(crate::atom_table::ATOM_OK)),
                ),
            },
            Some(&entry),
        );
    }

    fn unparks_of(wake: impl FnOnce()) -> Vec<usize> {
        UNPARKED.with(|unparked| *unparked.borrow_mut() = Some(Vec::new()));
        wake();
        UNPARKED
            .with(|unparked| unparked.borrow_mut().take())
            .expect("the record was on")
    }

    fn distinct(workers: &[usize]) -> Vec<usize> {
        let mut distinct = workers.to_vec();
        distinct.sort_unstable();
        distinct.dedup();
        distinct
    }

    // Goal: a timer batch that queues several processes wakes a sleeper for
    // each of them at once. Waking one and leaving the rest to the worker
    // chain made 16 processes on back-to-back 1 ms receive timeouts run 6%
    // slower on Linux. Two timed receives and one `send_after` message come due
    // together while four threads sleep as parked workers do: bit set, then
    // park. They take no work and pass no wake on, so only the batch can wake
    // them; an unpark sent before a sleeper reaches its park still ends it.
    #[test]
    fn timer_batch_wakes_a_sleeper_for_each_queued_process() {
        const WORKERS: usize = 4;
        let scheduler = Scheduler::new(WORKERS);
        let parked = Arc::new(ParkedWorkers::new(WORKERS));
        let threads: Arc<Vec<OnceLock<thread::Thread>>> =
            Arc::new((0..WORKERS).map(|_| OnceLock::new()).collect());
        let woke: Arc<Vec<AtomicBool>> =
            Arc::new((0..WORKERS).map(|_| AtomicBool::new(false)).collect());
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, marked) = std::sync::mpsc::channel();
        let sleepers: Vec<_> = (0..WORKERS)
            .map(|id| {
                let (parked, threads, woke, stop, ready) = (
                    parked.clone(),
                    threads.clone(),
                    woke.clone(),
                    stop.clone(),
                    ready.clone(),
                );
                thread::spawn(move || {
                    threads[id].set(thread::current()).unwrap();
                    parked.mark(id);
                    ready.send(()).unwrap();
                    thread::park_timeout(LONG_PARK);
                    woke[id].store(!stop.load(Ordering::SeqCst), Ordering::SeqCst);
                })
            })
            .collect();
        for _ in 0..WORKERS {
            marked.recv().unwrap();
        }

        queue_timer_batch_of_three(&scheduler);

        fire_due_timers(
            1,
            &scheduler.timer_wheel,
            &scheduler.process_table,
            &scheduler.injector,
            &scheduler.runnable_count,
            &parked,
            &threads,
        );

        assert_eq!(
            scheduler.runnable_count.load(Ordering::Acquire),
            3,
            "the batch did not queue all three"
        );
        let woken = || woke.iter().filter(|w| w.load(Ordering::SeqCst)).count();
        let deadline = Instant::now() + WAKE_DEADLINE;
        while woken() < 3 && Instant::now() < deadline {
            thread::yield_now();
        }
        let count = woken();
        stop.store(true, Ordering::SeqCst);
        for t in threads.iter().filter_map(|t| t.get()) {
            t.unpark();
        }
        for sleeper in sleepers {
            sleeper.join().unwrap();
        }
        assert!(
            count >= 3,
            "a batch of three woke {count} of {WORKERS} sleepers"
        );
    }

    // Goal: a timer batch wakes no more workers than it queued processes; each
    // extra wake is a context switch for a worker that finds nothing to take.
    // Most of a batch's wakes do not claim, so a woken worker cannot tell one
    // from a spurious return of its park: the count is of the unparks the
    // batch made. A batch of three comes due while four workers are marked
    // parked.
    #[test]
    fn timer_batch_wakes_no_more_workers_than_it_queued() {
        const WORKERS: usize = 4;
        let scheduler = Scheduler::new(WORKERS);
        let parked = ParkedWorkers::new(WORKERS);
        // Finished threads: unparking one records the wake and does nothing else.
        let threads: Vec<OnceLock<thread::Thread>> = (0..WORKERS)
            .map(|_| {
                let finished = thread::spawn(|| {});
                let handle = finished.thread().clone();
                finished.join().unwrap();
                OnceLock::from(handle)
            })
            .collect();
        for id in 0..WORKERS {
            parked.mark(id);
        }

        queue_timer_batch_of_three(&scheduler);

        let unparked = unparks_of(|| {
            fire_due_timers(
                1,
                &scheduler.timer_wheel,
                &scheduler.process_table,
                &scheduler.injector,
                &scheduler.runnable_count,
                &parked,
                &threads,
            )
        });

        assert_eq!(
            scheduler.runnable_count.load(Ordering::Acquire),
            3,
            "the batch did not queue all three"
        );
        assert!(
            distinct(&unparked).len() <= 3,
            "a batch of three unparked workers {unparked:?} of {WORKERS} parked"
        );
    }

    // Goal: a wake for several processes queued at once, as the reactor's flush
    // after a pass gives, unparks one worker per process and leaves the wake
    // that the first worker passes along the chain in `worker_loop` to a worker
    // it already woke. Claiming a worker per process sent that chain wake to a
    // further sleeper, which found the work already taken, at a context switch
    // each. Four registered threads are marked parked; the flush's two wakes
    // and the chain's one are read from the unparks they made.
    #[test]
    fn a_wake_for_several_processes_leaves_the_chain_wake_to_a_worker_it_woke() {
        const WORKERS: usize = 4;
        let ids: Vec<usize> = (0..WORKERS).collect();
        let workers = TestWorkers::start(WORKERS, &[], &ids);
        for &id in &ids {
            workers.parked.mark(id);
        }

        let flushed = unparks_of(|| workers.handle().wake_workers(2));
        let chained = unparks_of(|| wake_parked(&workers.parked, &workers.threads, 1));

        assert_eq!(
            distinct(&flushed).len(),
            2,
            "a wake for two unparked workers {flushed:?} of {WORKERS} parked"
        );
        assert_eq!(chained.len(), 1, "the chain's wake found no parked worker");
        assert!(
            flushed.contains(&chained[0]),
            "the chain woke worker {} after a wake for two unparked {flushed:?}",
            chained[0]
        );
    }

    // Goal: batches close together reach different workers, so that one gets up
    // per queued process. Waking the ones an earlier batch already woke left
    // later processes waiting behind long native calls. With every sleeper
    // woken a batch still wakes one, and a worker that parks again is woken as
    // any other. The registered threads never leave a park, so the marked bits
    // and the unparks are all the state there is.
    #[test]
    fn a_batch_wakes_other_workers_than_an_earlier_one() {
        const WORKERS: usize = 5;
        let ids: Vec<usize> = (0..WORKERS).collect();
        let workers = TestWorkers::start(WORKERS, &[], &ids);
        let mark_all = || ids.iter().for_each(|&id| workers.parked.mark(id));
        let batch = |count| unparks_of(|| workers.handle().wake_workers(count));

        mark_all();
        let first = batch(3);
        // A message's wake is a lone one: it claims as before, woken or not.
        let (_, entry) = new_entry(&workers.scheduler, stamp_run);
        entry.last_worker.store(1, Ordering::Relaxed);
        CURRENT_WORKER.with(|worker| worker.set(0));
        let lone = unparks_of(|| workers.handle().dispatch_to_worker(entry));
        CURRENT_WORKER.with(|worker| worker.set(u8::MAX));
        assert_eq!(lone, [first[1]], "a message's wake after {first:?}");
        let second = batch(2);
        assert_eq!(
            distinct(&[first.clone(), second.clone()].concat()).len(),
            WORKERS,
            "batches of 3 and 2 unparked {first:?} then {second:?} of {WORKERS} parked"
        );
        assert_eq!(
            batch(2).len(),
            1,
            "with every sleeper woken a batch still wakes one"
        );

        mark_all();
        assert_eq!(distinct(&batch(3)).len(), 3, "parked again");
    }

    // Goal: no wake is lost when a worker parks. Two windows: work queued before
    // the worker published its bit (a flush that saw the bit clear), and work
    // queued, with its wake, after the worker's last queue check.
    #[test]
    fn worker_does_not_park_on_work_queued_before_it_published_its_bit() {
        let parked = ParkedWorkers::new(1);
        let injector = Injector::new();
        let inbox = SegQueue::new();
        let scheduler = Scheduler::new(1);
        for queue in ["injector", "inbox"] {
            let (_, entry) = new_entry(&scheduler, stamp_run);
            if queue == "injector" {
                injector.push(entry)
            } else {
                inbox.push(entry)
            }
            let slept = park_if_idle(
                &parked,
                0,
                || injector.is_empty() && inbox.is_empty(),
                &|_| panic!("parked with work in the {queue}"),
                Some(LONG_PARK),
            );
            assert!(!slept);
            assert!(
                !parked.is_marked(0),
                "the bit must clear when the park is skipped"
            );
            while injector.steal().is_success() {}
            while inbox.pop().is_some() {}
        }
        let saw_bit = std::cell::Cell::new(false);
        let slept = park_if_idle(
            &parked,
            0,
            || injector.is_empty() && inbox.is_empty(),
            &|_| saw_bit.set(parked.is_marked(0)),
            Some(LONG_PARK),
        );
        assert!(
            slept && saw_bit.get(),
            "an idle worker advertises itself while it sleeps"
        );
        assert!(!parked.is_marked(0));
    }

    #[test]
    fn wake_between_the_final_queue_check_and_sleep_ends_the_park() {
        let parked = Arc::new(ParkedWorkers::new(1));
        let threads: Arc<Vec<OnceLock<thread::Thread>>> = Arc::new(vec![OnceLock::new()]);
        threads[0].set(thread::current()).unwrap();
        let injector = Injector::new();
        let inbox: SegQueue<Arc<ProcessEntry>> = SegQueue::new();
        let scheduler = Scheduler::new(1);
        let start = Instant::now();
        // The bit must already be published when the queues are read: a flush
        // that runs between the read and the bit would find no worker to wake.
        let queues_empty = || {
            assert!(
                parked.is_marked(0),
                "queues read before the bit was published"
            );
            injector.is_empty() && inbox.is_empty()
        };
        // The producer's flush runs inside the park call, after the queue check.
        let slept = park_if_idle(
            &parked,
            0,
            queues_empty,
            &|_| {
                let (_, entry) = new_entry(&scheduler, stamp_run);
                injector.push(entry);
                wake_parked(&parked, &threads, 1);
                thread::park_timeout(LONG_PARK);
            },
            Some(LONG_PARK),
        );
        assert!(slept);
        assert!(
            start.elapsed() < LONG_PARK / 2,
            "the wake was lost: parked {:?}",
            start.elapsed()
        );
    }

    // The same boundary through worker_loop's first termination-probe park,
    // which is reached once every process looks blocked. Once the queued
    // process has run, the later parks return at once and the worker confirms
    // termination, which shuts the process-wide socket registry down, so the
    // test runs in a process of its own.
    #[test]
    fn wake_at_the_termination_probe_park_is_not_lost() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::wake_at_the_termination_probe_park_is_not_lost",
        ) {
            return;
        }
        let _turn = WAKE_TESTS.lock().unwrap();
        WAKE_RUN_NS.store(0, Ordering::SeqCst);
        let start = Arc::new(AtomicU64::new(0));
        let probe_start = start.clone();
        let workers = TestWorkers::start_blocked(
            1,
            &[0],
            Arc::new(move |_, entered, w| {
                if entered == 1 {
                    probe_start.store(wake_now_ns(), Ordering::SeqCst);
                    queue_process(&w.scheduler, stamp_run);
                    wake_parked(&w.parked, &w.threads, 1);
                }
                entered == 1
            }),
            FixturePark::Bounded(LONG_PARK),
        );
        wait_for("the probe park never ran the process", || {
            WAKE_RUN_NS.load(Ordering::SeqCst) != 0
        });
        let delay =
            Duration::from_nanos(WAKE_RUN_NS.load(Ordering::SeqCst) - start.load(Ordering::SeqCst));
        drop(workers);
        assert!(
            delay < LONG_PARK / 2,
            "process ran {delay:?} after the probe-park wake"
        );
    }

    // The final 1 ms confirmation park, reached once the process table shows
    // every process blocked. Work queued during the earlier probe park is still
    // queued when this one is considered: the worker must not sleep on it. The
    // dead entry stays queued until teardown; the worker confirms termination
    // and shuts the process-wide socket registry down, so the test runs in a
    // process of its own.
    static FINAL_PROBE_CALLS: AtomicU64 = AtomicU64::new(0);
    static PARKED_ON_QUEUED_WORK: AtomicBool = AtomicBool::new(false);

    #[test]
    fn worker_does_not_park_at_the_final_probe_with_work_queued() {
        if crate::socket::isolate_socket_test(
            "scheduler::tests::worker_does_not_park_at_the_final_probe_with_work_queued",
        ) {
            return;
        }
        FINAL_PROBE_CALLS.store(0, Ordering::SeqCst);
        PARKED_ON_QUEUED_WORK.store(false, Ordering::SeqCst);
        let scheduler = Scheduler::new(1);
        let pid = scheduler.next_pid();
        scheduler.spawn_process(Process::new(pid));
        let Steal::Success(blocked) = scheduler.injector.steal() else {
            panic!("queued")
        };
        blocked
            .lock_for_runtime()
            .transition(ProcessState::Waiting(WaitReason::Receive {
                timeout_deadline_ms: None,
            }));
        scheduler.runnable_count.fetch_sub(1, Ordering::AcqRel);
        let worker = Worker::new_fifo();
        let stealers = Arc::new(vec![worker.stealer()]);
        worker_loop(
            0,
            worker,
            scheduler.injector.clone(),
            stealers,
            scheduler.process_table.clone(),
            scheduler.shutdown.clone(),
            scheduler.runnable_count.clone(),
            scheduler.alive_count.clone(),
            scheduler.any_crash.clone(),
            scheduler.initial_pid.clone(),
            1,
            scheduler.registered_names.clone(),
            scheduler.timer_wheel.clone(),
            scheduler.io_pool.clone(),
            scheduler.worker_stats[0].clone(),
            scheduler.worker_inboxes[0].clone(),
            Arc::new(vec![]),
            Arc::new(ParkedWorkers::new(1)),
            |_| {
                let call = FINAL_PROBE_CALLS.fetch_add(1, Ordering::SeqCst) + 1;
                if !scheduler.injector.is_empty() {
                    PARKED_ON_QUEUED_WORK.store(true, Ordering::SeqCst);
                }
                // Call 1 is the first probe park.
                if call == 1 {
                    let dead = Arc::new(ProcessEntry::new(Process::new(ProcessId::new(0x7fff))));
                    dead.lock_for_runtime().transition(ProcessState::Exited);
                    scheduler.injector.push(dead);
                }
                if call > 16 {
                    scheduler.shutdown.store(true, Ordering::SeqCst);
                }
            },
            #[cfg(reactor_supported)]
            crate::reactor::detached_reactor(),
        );
        // A correct worker skips the final park, so the callback runs exactly once.
        assert_eq!(
            FINAL_PROBE_CALLS.load(Ordering::SeqCst),
            1,
            "the probe sequence did not reach the final probe"
        );
        assert!(
            !PARKED_ON_QUEUED_WORK.load(Ordering::SeqCst),
            "a probe park started with work queued"
        );
    }

    #[test]
    fn parked_workers_claim_each_marked_worker_once() {
        let parked = ParkedWorkers::new(70);
        for id in [3, 64, 69] {
            parked.mark(id);
        }
        // Bounded: a claim that stopped clearing bits would never return None.
        let claimed: Vec<Option<usize>> =
            std::iter::repeat_with(|| parked.claim()).take(4).collect();
        assert_eq!(claimed, [Some(3), Some(64), Some(69), None]);
    }
}
