//! I/O thread pool for async blocking I/O operations.
//!
//! When an FFI function would block (file I/O, a name lookup), it submits a
//! work item to this pool and sets `STATUS_IO_WAIT`. The pool executes the
//! blocking operation on a dedicated I/O thread, then wakes the process by
//! storing the result and re-enqueuing it — identical to how `send_message`
//! wakes a `RECEIVE_WAIT` process.
//!
//! Cancellation is lazy: when a process exits while I/O is in flight, the
//! `pending` mapping is removed. The I/O thread discards the result.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use parking_lot::{Condvar, Mutex};

use crate::atom_table::{ATOM_ERROR, ATOM_OK};
use crate::process::{IoResult, ProcessId, ProcessStatus};
use crate::term::ErlTerm;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

pub type IoRequestId = u64;
pub type IoWork = Box<dyn FnOnce() -> IoResult + Send>;

struct IoRequest {
    id: IoRequestId,
    owner_pid: ProcessId,
    work: IoWork,
}

// ---------------------------------------------------------------------------
// IoPool
// ---------------------------------------------------------------------------

/// A fixed-size pool of OS threads that execute blocking I/O operations.
/// Workers are spawned lazily on the first `submit()` call.
pub struct IoPool {
    num_threads: usize,
    next_id: AtomicU64,
    queue: Arc<Mutex<VecDeque<IoRequest>>>,
    queue_cvar: Arc<Condvar>,
    shutdown: Arc<AtomicBool>,
    /// Active (not-yet-completed, not-cancelled) request per process.
    /// A process can have at most one pending I/O request.
    pending: Arc<Mutex<HashMap<ProcessId, IoRequestId>>>,
    /// Whether worker threads have been spawned.
    started: AtomicBool,
    /// Worker thread handles (populated on first submit).
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl IoPool {
    /// Create a new I/O pool. Does not spawn threads yet — they are
    /// lazily spawned on the first `submit()` call.
    pub fn new(num_threads: usize) -> Self {
        IoPool {
            num_threads: num_threads.max(1),
            next_id: AtomicU64::new(1),
            queue: Arc::new(Mutex::new(VecDeque::new())),
            queue_cvar: Arc::new(Condvar::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            started: AtomicBool::new(false),
            handles: Mutex::new(Vec::new()),
        }
    }

    /// Ensure worker threads are spawned (double-checked locking).
    fn ensure_started(&self) {
        if self.started.load(Ordering::Acquire) {
            return;
        }
        let mut handles = self.handles.lock();
        if self.started.load(Ordering::Acquire) {
            return;
        }
        for i in 0..self.num_threads {
            let queue = Arc::clone(&self.queue);
            let queue_cvar = Arc::clone(&self.queue_cvar);
            let shutdown = Arc::clone(&self.shutdown);
            let pending = Arc::clone(&self.pending);

            let handle = thread::Builder::new()
                .name(format!("nera-io-{}", i))
                .spawn(move || {
                    io_worker_loop(queue, queue_cvar, shutdown, pending);
                })
                .expect("failed to spawn I/O worker thread");
            handles.push(handle);
        }
        self.started.store(true, Ordering::Release);
    }

    /// Submit a blocking I/O operation for the given process.
    /// Lazily spawns worker threads on first call.
    /// Returns the request ID.
    pub fn submit(&self, pid: ProcessId, work: IoWork) -> IoRequestId {
        self.ensure_started();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut p = self.pending.lock();
            p.insert(pid, id);
        }
        {
            let mut q = self.queue.lock();
            q.push_back(IoRequest {
                id,
                owner_pid: pid,
                work,
            });
        }
        self.queue_cvar.notify_one();
        id
    }

    /// Cancel any pending I/O for the given process (lazy cancellation).
    /// The I/O thread will discard the result when it completes.
    pub fn cancel_for_pid(&self, pid: ProcessId) {
        let mut p = self.pending.lock();
        p.remove(&pid);
    }

    /// Returns `true` if there are any non-cancelled I/O requests in flight.
    pub fn has_pending(&self) -> bool {
        let p = self.pending.lock();
        !p.is_empty()
    }

    /// Signal all I/O threads to shut down, wake them, and join.
    pub fn shutdown(&self) {
        self.shutdown_with(|| {});
    }

    fn shutdown_with(&self, before_notify: impl FnOnce()) {
        let _queue = self.queue.lock();
        self.shutdown.store(true, Ordering::SeqCst);
        before_notify();
        self.queue_cvar.notify_all();
    }

    /// Join all worker threads. Call after `shutdown()` and after closing
    /// sockets (to unblock threads stuck in blocking syscalls).
    pub fn join(&self) {
        let mut handles = self.handles.lock();
        for h in handles.drain(..) {
            let _ = h.join();
        }
    }
}

// ---------------------------------------------------------------------------
// I/O worker thread
// ---------------------------------------------------------------------------

/// The request a worker runs, for work that hands its process's wait to
/// another thread.
struct Running {
    pending: Arc<Mutex<HashMap<ProcessId, IoRequestId>>>,
    pid: ProcessId,
    id: IoRequestId,
}

thread_local! {
    static RUNNING: std::cell::RefCell<Option<Running>> = const { std::cell::RefCell::new(None) };
}

/// Hands the wait of the request this worker runs to another thread, which
/// must then answer the process. The worker drops what the work returns, as
/// it does for a cancelled request. False when the request was cancelled
/// already, as by its process's exit, or this is not a worker running one:
/// nothing may answer the process then.
pub(crate) fn hand_off() -> bool {
    RUNNING.with(|running| {
        let Some(Running { pending, pid, id }) = running.borrow_mut().take() else {
            return false;
        };
        let mut pending = pending.lock();
        if pending.get(&pid) != Some(&id) {
            return false;
        }
        pending.remove(&pid);
        true
    })
}

fn io_worker_loop(
    queue: Arc<Mutex<VecDeque<IoRequest>>>,
    queue_cvar: Arc<Condvar>,
    shutdown: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<ProcessId, IoRequestId>>>,
) {
    loop {
        // Dequeue a request (blocking wait)
        let request = {
            let mut q = queue.lock();
            loop {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(req) = q.pop_front() {
                    break req;
                }
                // Shutdown publishes and notifies under this queue lock.
                // Retain the timed fallback for periodic predicate checks.
                queue_cvar.wait_for(&mut q, std::time::Duration::from_millis(100));
            }
        };

        // A request cancelled while it waited in the queue is never started:
        // a killed caller's lookup or connect must not take a worker.
        if pending.lock().get(&request.owner_pid) != Some(&request.id) {
            continue;
        }

        // Execute the blocking I/O operation
        RUNNING.with(|running| {
            *running.borrow_mut() = Some(Running {
                pending: Arc::clone(&pending),
                pid: request.owner_pid,
                id: request.id,
            });
        });
        let result = (request.work)();
        RUNNING.with(|running| running.borrow_mut().take());

        // Check if cancelled (process exited or was killed)
        let cancelled = {
            let mut p = pending.lock();
            match p.get(&request.owner_pid) {
                Some(&id) if id == request.id => {
                    p.remove(&request.owner_pid);
                    false
                }
                _ => true, // Different ID or not present → cancelled
            }
        };
        if cancelled {
            // If the cancelled I/O produced a socket handle (e.g. accept
            // succeeded after the owning process was killed), clean it up
            // to avoid orphaned FDs in the socket registry.
            if let IoResult::OkHandle(h) = &result {
                crate::socket::remove(*h);
            }
            continue;
        }

        // Wake the process with the I/O result
        wake_process_with_result(request.owner_pid, result);
    }
}

/// Convert an `IoResult` to an `ErlTerm` on the process heap and store it
/// in `ctx.result` so the call-site resume can pick it up. Then re-enqueue
/// the process. Follows the same pattern as `send_message` in `ffi.rs`.
///
/// For callers off the reactor thread: the process is queued and one parked
/// worker is woken at once. The reactor uses `complete_io` and wakes workers in
/// batches from its own loop; see `IoReactor::flush_wakes`.
pub(crate) fn wake_process_with_result(pid: ProcessId, result: IoResult) {
    if complete_io(pid, result) {
        if let Some(sched) = crate::scheduler::global_scheduler() {
            sched.wake_workers(1);
        }
    }
}

/// Store `result` for `pid` and queue it on the shared injector without waking
/// a worker. Returns whether this call queued the process; the caller owes the
/// wake.
pub(crate) fn complete_io(pid: ProcessId, result: IoResult) -> bool {
    use std::sync::atomic::Ordering;

    let sched = match crate::scheduler::global_scheduler() {
        Some(s) => s,
        None => return false,
    };

    let entry = match sched.process_table.get(&pid) {
        Some(r) => Arc::clone(&r),
        None => return false, // Process already removed
    };

    // I/O results must be stored in ctx.result, which requires the Mutex.
    {
        let mut proc = entry.lock_for_runtime();
        if proc.status() == ProcessStatus::Exited {
            return false;
        }
        // A close or a timeout the reactor answers ends a parked passive
        // receive here, in the socket's slot too; the worker must not read for
        // it again.
        #[cfg(mio_supported)]
        crate::socket::passive_read::release(proc.otp.parked_recv.take(), pid);
        // Convert IoResult → ErlTerm on the process heap
        let term = io_result_to_term(&mut proc.heap, result);
        proc.context.result = term.0;
        // Update Mutex-protected status (for should_terminate correctness).
        proc.transition_to(crate::process::ProcessState::Ready);
    }

    // Use CAS to atomically transition IO_WAIT → READY. If a message
    // delivery already CAS'd WAITING → READY (which can't happen now
    // that IO_WAIT uses a distinct atomic value), we skip the double-push.
    // The CAS ensures only one waker increments runnable_count.
    if entry.try_wake_io() {
        sched.runnable_count.fetch_add(1, Ordering::AcqRel);
        sched.injector.push(entry);
        return true;
    }
    false
}

/// Convert an `IoResult` into an `ErlTerm` allocated on the given heap.
///
/// Mapping:
/// - `Ok`           → atom `ok`
/// - `OkBytes(b)`   → `{ok, <<binary>>}`
/// - `OkNames(n)`   → `{ok, [string()]}`
/// - `OkHandle(h)`  → `{ok, H}`  (small int)
/// - `Closed`       → `{error, closed}`
/// - `Timeout`      → `{error, timeout}`
/// - `MessageTooLarge` → `{error, emsgsize}`
/// - `Interrupted`  → `{error, eintr}`
/// - `Err(e)`       → `{error, Reason}` where Reason is a POSIX atom
pub(crate) fn io_result_to_term(heap: &mut crate::heap::ProcessHeap, result: IoResult) -> ErlTerm {
    match result {
        IoResult::Ok => ErlTerm::atom(ATOM_OK),
        IoResult::Value(value) => value.into_term(heap),
        IoResult::OkBytes(bytes) => {
            let ok_atom = ErlTerm::atom(ATOM_OK);
            let binary = heap.alloc_binary_auto(&bytes);
            ErlTerm(heap.alloc_tuple(&[ok_atom, binary]).0)
        }
        IoResult::OkNames(names) => {
            let names: Vec<ErlTerm> = names
                .iter()
                .map(|name| {
                    let chars: Vec<ErlTerm> = name
                        .chars()
                        .map(|c| ErlTerm::small_int(i64::from(u32::from(c))))
                        .collect();
                    heap.alloc_list_from_slice(&chars)
                })
                .collect();
            let list = heap.alloc_list_from_slice(&names);
            heap.alloc_tuple(&[ErlTerm::atom(ATOM_OK), list])
        }
        IoResult::OkHandle(h) => {
            let ok_atom = ErlTerm::atom(ATOM_OK);
            let handle_term = h.to_term();
            ErlTerm(heap.alloc_tuple(&[ok_atom, handle_term]).0)
        }
        IoResult::Closed => heap.alloc_tuple(&[
            ErlTerm::atom(ATOM_ERROR),
            ErlTerm::atom(crate::atom_table::ATOM_CLOSED),
        ]),
        IoResult::Timeout => heap.alloc_tuple(&[
            ErlTerm::atom(ATOM_ERROR),
            ErlTerm::atom(crate::atom_table::global_atom_table().intern("timeout")),
        ]),
        IoResult::MessageTooLarge => heap.alloc_tuple(&[
            ErlTerm::atom(ATOM_ERROR),
            ErlTerm::atom(crate::atom_table::global_atom_table().intern("emsgsize")),
        ]),
        IoResult::Interrupted => heap.alloc_tuple(&[
            ErlTerm::atom(ATOM_ERROR),
            ErlTerm::atom(crate::atom_table::global_atom_table().intern("eintr")),
        ]),
        IoResult::Err(e) => {
            let error_atom = ErlTerm::atom(ATOM_ERROR);
            let reason_atom = ErlTerm::atom(io_error_to_atom(&e));
            ErlTerm(heap.alloc_tuple(&[error_atom, reason_atom]).0)
        }
    }
}

fn io_error_to_atom(error: &std::io::Error) -> u32 {
    match crate::io_value::posix_name(error) {
        // The direct errno mapping folds these file errors into einval.
        name @ ("enotdir" | "eilseq") => crate::atom_table::global_atom_table().intern(name),
        _ => crate::ffi::helpers::io_error_to_atom_id(error),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submit_and_cancel() {
        let pool = IoPool::new(1);

        // Submit lazily spawns workers
        let pid = 42;
        let id = pool.submit(
            crate::process::ProcessId::new(pid),
            Box::new(|| {
                // Simulate a slow I/O operation
                std::thread::sleep(std::time::Duration::from_millis(50));
                IoResult::Ok
            }),
        );
        assert!(id > 0);
        pool.cancel_for_pid(crate::process::ProcessId::new(pid));

        // Give the worker time to process
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!pool.has_pending());

        pool.shutdown();
        pool.join();
    }

    #[test]
    fn request_cancelled_while_queued_never_runs() {
        use std::sync::atomic::AtomicBool;
        let pool = IoPool::new(1);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = crate::process::ProcessId::new(7001);
        pool.submit(
            blocker,
            Box::new(move || {
                started_tx.send(()).unwrap();
                let _ = release_rx.recv();
                IoResult::Ok
            }),
        );
        started_rx.recv().unwrap(); // the only worker is now busy
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        let queued = crate::process::ProcessId::new(7002);
        pool.submit(
            queued,
            Box::new(move || {
                flag.store(true, Ordering::SeqCst);
                IoResult::Ok
            }),
        );
        pool.cancel_for_pid(queued);
        // The marker is queued behind the cancelled request on the same worker.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let marker = crate::process::ProcessId::new(7003);
        pool.submit(
            marker,
            Box::new(move || {
                done_tx.send(()).unwrap();
                IoResult::Ok
            }),
        );
        release_tx.send(()).unwrap();
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(!ran.load(Ordering::SeqCst), "cancelled queued work ran");
        pool.shutdown();
        pool.join();
    }

    // NERA-42: notification must be serialized with the worker's queue check.
    #[test]
    fn shutdown_notification_owns_queue_lock() {
        let pool = IoPool::new(1);
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let shutdown = scope.spawn(|| {
                barrier.wait();
                barrier.wait(); // parent has released its queue guard
                pool.shutdown_with(|| {
                    assert!(pool.shutdown.load(Ordering::SeqCst));
                    assert!(pool.queue.try_lock().is_none(), "notify without queue lock");
                });
            });
            // Worker owns the queue while deciding to wait. Release only after
            // the shutdown thread is started; no sleeps or timeout race probe.
            let queue = pool.queue.lock();
            assert!(!pool.shutdown.load(Ordering::SeqCst));
            barrier.wait();
            drop(queue);
            barrier.wait();
            shutdown.join().unwrap();
        });
    }

    #[test]
    fn a_handed_off_request_frees_its_worker_and_a_cancelled_one_cannot_hand_off() {
        // A connect to a name hands its wait to the Unix reactor or the
        // Windows readiness thread once the name is looked up, so the pool
        // stops counting it while the connect is still in progress. A request
        // cancelled by its process's exit while it ran has nobody left to
        // answer and must not hand off.
        use std::sync::mpsc::channel;
        let wait = std::time::Duration::from_secs(5);
        let pool = Arc::new(IoPool::new(1));
        let (handed_tx, handed_rx) = channel();
        let counted = Arc::clone(&pool);
        pool.submit(
            crate::process::ProcessId::new(7101),
            Box::new(move || {
                let handed = hand_off();
                handed_tx.send((handed, counted.has_pending())).unwrap();
                IoResult::Ok
            }),
        );
        let handed_off = handed_rx.recv_timeout(wait).unwrap();
        let (started_tx, started_rx) = channel();
        let (go_tx, go_rx) = channel::<()>();
        let (refused_tx, refused_rx) = channel();
        let cancelled = crate::process::ProcessId::new(7102);
        pool.submit(
            cancelled,
            Box::new(move || {
                started_tx.send(()).unwrap();
                let _ = go_rx.recv();
                refused_tx.send(hand_off()).unwrap();
                IoResult::Ok
            }),
        );
        started_rx.recv_timeout(wait).unwrap();
        pool.cancel_for_pid(cancelled);
        go_tx.send(()).unwrap();
        let cancelled_handed_off = refused_rx.recv_timeout(wait).unwrap();
        pool.shutdown();
        pool.join();

        assert_eq!(
            handed_off,
            (true, false),
            "(handed off, still counted by the pool)"
        );
        assert!(!cancelled_handed_off, "a cancelled request handed off");
        assert!(!hand_off(), "a thread that runs no request handed one off");
    }

    #[test]
    fn shutdown_stops_workers() {
        let pool = IoPool::new(2);
        // Trigger lazy spawn
        pool.ensure_started();
        pool.shutdown();
        pool.join();
    }
}
