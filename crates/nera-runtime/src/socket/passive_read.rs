//! The worker-side passive TCP read.
//!
//! A passive `gen_tcp:recv` whose first nonblocking read finds nothing parks
//! its receive in the socket's receive slot (`SocketOpts::receive`), and the
//! reactor is asked only to report readiness or the deadline. The slot is the
//! receive's one owner until its answer, and each step changes it under the
//! socket's option lock: the worker the reactor wakes takes the receive out
//! and reads on its own thread, into the process heap, with no process lock
//! or copy on the reactor thread; the reactor decides an expiry from it, and
//! empties it when another operation takes the receive's readiness wait; the
//! exit path empties it. The process keeps only which socket holds it.
//!
//! Stream order. A receive reads only while it holds the slot, from its first
//! read at its call to its answer, so every byte taken from the socket and not
//! yet answered is, in stream order, in the slot's prefix, then the socket's
//! buffer, then the descriptor. A newer receive claims the slot before its
//! first read, and takes it from a parked receive by putting that prefix at
//! the front of the buffer, where its own first read finds it. While a
//! receive reads, the newer call does not block its thread: its process is
//! suspended in the slot, and the read's end hands it the slot, with the
//! unfinished receive's bytes at the front of the buffer. It parks there as
//! at its call: ready if bytes wait in the socket's buffer, else registered
//! for readiness and its deadline. A zero timeout answers the timeout
//! instead. The receive a newer one displaces answers `{error, eintr}` on its
//! worker, or at its call.
//!
//! Answers. Each receive is answered once, by whoever takes it out of the
//! slot under the option lock: its worker, its call, the reactor at its
//! deadline or a close, or its exit. A receive no longer in the slot was
//! displaced, and the reactor only wakes it.
//!
//! The slot holds one passive receive at a time, and defers a count's reads
//! while it holds one. Reads of the `{active, once}` and `{active, true}`
//! modes are not deferred.
//!
//! Wake order. Reactor: store the flag (SeqCst), then CAS IO_WAIT -> READY
//! (SeqCst). Worker: publish IO_WAIT, fence SeqCst, load the flag and wake
//! itself if it is set. Only one CAS out of IO_WAIT succeeds, so the process
//! is queued and counted once.
//!
//! Read registration. While the slot holds a receive, also while its worker
//! reads, a count armed by `{active, N}` neither registers nor reads: the
//! receive gets the bytes first, as it does when the reactor reads. Whoever
//! empties the slot gives a waiting count its registration back.
//!
//! Expiry. Bytes, an end of stream or an error already waiting at the
//! deadline, in the descriptor or the socket's own buffer, make the receive
//! ready, and its worker reads them as at the deadline. Otherwise the receive
//! leaves the slot with its prefix back in the socket's buffer, and the answer
//! is the timeout: data or a close that comes later does not change it. Once
//! readiness has won, the worker reads what is queued when it first reads
//! after the deadline, however late it runs, and the end of stream or error
//! behind it; bytes that come after that do not extend the receive.
//!
//! Waiting calls. A call waiting for the slot leaves the wait when whoever
//! takes it out, under the option lock, decides its answer, and a delayed
//! wake does not change it. A worker or a call ending a read turn decides a
//! close first: one that removed the handle before the turn's end answers
//! `{error, closed}`, whatever the deadline, and the read goes on as if the
//! call had not come. Otherwise it decides by the clock: the timeout once the
//! deadline has passed, else the turn at the read's end, or `{error, eintr}`
//! for a newer call that takes its place. The reactor decides in its own
//! order, as for a parked receive: the call's timer answers the timeout, and
//! a close it handles before that timer answers `{error, closed}`, leaving
//! the pending reset to the receive reading. A call past its deadline takes
//! neither the turn nor the place of a call waiting: it answers the timeout,
//! and the read ahead goes on as if it had not come. The reactor keeps one
//! timer per socket, for the call that waits (`ReactorCommand::TurnDeadline`).

use super::active_read::MAX_READS;
use super::tcp::{ReadPath, ReceiveKind};
use super::{SocketEntry, SocketHandle, SocketOpts};
use crate::process::{IoResult, OtpProcessState, ProcessEntry, ProcessId};
use crate::socket::ActiveMode;
use std::io::ErrorKind;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

/// The socket is readable, or broke.
pub(crate) const READY: u8 = 1;

/// The call waited for the slot past its deadline: its answer is the timeout.
pub(crate) const TIMED_OUT: u8 = 2;

/// A close reached the call while it waited for the slot: its answer is
/// `{error, closed}`.
pub(crate) const CLOSED: u8 = 3;

/// A parked receive: the process waiting and what it has read so far.
#[derive(Clone)]
pub(crate) struct Receive {
    pub pid: ProcessId,
    pub kind: ReceiveKind,
    pub bytes: Vec<u8>,
    pub deadline: Option<Instant>,
    /// After the deadline, how many more bytes the receive may take: those
    /// queued when its first read after the deadline began.
    late: Option<usize>,
}

impl Receive {
    pub(crate) fn new(
        pid: ProcessId,
        kind: ReceiveKind,
        bytes: Vec<u8>,
        deadline: Option<Instant>,
    ) -> Self {
        Receive {
            pid,
            kind,
            bytes,
            deadline,
            late: None,
        }
    }
}

impl std::fmt::Debug for Receive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Receive")
            .field("pid", &self.pid)
            .field("prefix", &self.bytes.len())
            .field("deadline", &self.deadline)
            .finish()
    }
}

/// What a socket's receive slot holds.
#[derive(Clone, Debug)]
pub(crate) enum Slot {
    /// Waiting for readiness or the deadline.
    Parked(Receive),
    /// Taken by its process, which reads without the option lock: at its call,
    /// or on the worker the reactor woke. `next` is a newer call that came
    /// meanwhile; whoever ends the turn gives it the slot.
    Reading {
        pid: ProcessId,
        next: Option<Waiting>,
    },
}

/// A call waiting for the slot while another receive reads. Its process is
/// suspended in IO_WAIT with no readiness registration, and the reactor keeps
/// a finite deadline. The end of the turn ahead hands this receive the slot.
#[derive(Clone)]
pub(crate) struct Waiting {
    receive: Receive,
    process: Arc<ProcessEntry>,
}

impl std::fmt::Debug for Waiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.receive.fmt(f)
    }
}

impl Waiting {
    /// Its answer when a newer call takes its place: `{error, eintr}` on its
    /// worker, or the timeout once its deadline has passed.
    fn replaced(self) -> Left {
        let flag = if reached(self.receive.deadline) {
            TIMED_OUT
        } else {
            READY
        };
        self.answer(flag)
    }

    /// Its answer, `flag`, decided under the option lock that takes it out of
    /// the wait, so a late wake does not change it.
    fn answer(self, flag: u8) -> Left {
        Left {
            process: self.process,
            flag,
        }
    }

    #[cfg(test)]
    pub(crate) fn pid(&self) -> ProcessId {
        self.receive.pid
    }
}

/// Whether a receive's or a waiting call's deadline has passed. A test sets
/// its thread's clock to put a step before or after a deadline whatever the
/// host's scheduling.
fn reached(deadline: Option<Instant>) -> bool {
    #[cfg(test)]
    if let Some(now) = CLOCK.with(std::cell::Cell::get) {
        return deadline.is_some_and(|at| now >= at);
    }
    super::tcp::deadline_reached(deadline)
}

/// A call taken out of its wait for the slot, with its answer.
pub(crate) struct Left {
    process: Arc<ProcessEntry>,
    flag: u8,
}

impl Left {
    /// Wake the call for its answer. Returns whether this queued it.
    pub(crate) fn wake(self) -> bool {
        #[cfg(test)]
        BEFORE_WAKE.with(|hook| {
            if let Some(hook) = hook.take() {
                hook()
            }
        });
        signal(&self.process, self.flag)
    }
}

/// Change the call waiting for the slot, returning the one it replaces. The
/// reactor keeps one timer per socket, for the call that waits, so a call
/// that left sets no bound: the change is sent under the option lock, which
/// orders it with every other change to the wait.
fn replace_waiting(
    next: &mut Option<Waiting>,
    handle: SocketHandle,
    waiting: Option<(Waiting, std::sync::Weak<SocketEntry>)>,
) -> Option<Waiting> {
    let timer = waiting
        .as_ref()
        .and_then(|(waiting, entry)| Some((waiting.receive.deadline?, entry.clone())));
    let left = std::mem::replace(next, waiting.map(|(waiting, _)| waiting));
    let left_timer = left
        .as_ref()
        .is_some_and(|left| left.receive.deadline.is_some());
    if timer.is_some() || left_timer {
        if let Some(reactor) = crate::reactor::global_reactor() {
            reactor.send_command(crate::reactor::ReactorCommand::TurnDeadline {
                handle,
                deadline: timer,
            });
        }
    }
    left
}

/// The process's side of a parked receive. `entry` keeps the socket's slot,
/// descriptor and pending error reachable after a close removes the handle.
#[derive(Clone)]
pub(crate) struct ParkedReceive {
    pub handle: SocketHandle,
    pub entry: Arc<SocketEntry>,
}

impl std::fmt::Debug for ParkedReceive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParkedReceive")
            .field("handle", &self.handle)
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

/// A receive's hold on its socket's slot from its call: its first read, then
/// its park or its answer. Dropped without parking, it leaves the slot to the
/// call waiting for it, or empty.
pub(crate) struct Claim {
    handle: SocketHandle,
    /// Taken by `park`, which leaves the slot to the parked receive.
    entry: Option<Arc<SocketEntry>>,
    pid: ProcessId,
}

/// What a call found at the slot before its first read.
pub(crate) enum Turn {
    /// The call reads now, then parks or answers.
    Read(Claim),
    /// Another receive is reading; the call's process waits for the slot.
    Queued,
    /// Another receive is reading, and the call cannot wait: it gave no way
    /// to, or its deadline has passed.
    Busy,
}

/// A call that can wait for the slot: its process, suspended until the turn
/// ahead of it ends, and its receive.
pub(crate) struct Waiter<'a> {
    pub process: &'a Arc<ProcessEntry>,
    pub otp: &'a mut OtpProcessState,
    pub kind: ReceiveKind,
    pub deadline: Option<Instant>,
}

/// Claim the slot for `pid`'s receive before its first read. A parked receive
/// is displaced, its prefix at the front of the buffer for this receive to
/// read first. While a receive reads, its bytes are outside the socket, so
/// the call waits: with a `waiter` still before its deadline, it takes the
/// turn after that read, displacing a call that waited there, and its process
/// is suspended; otherwise it is `Busy`, and a call that waited keeps its
/// place. Nothing here blocks the caller's thread. `None` for a handle a close
/// removed.
pub(crate) fn claim(
    handle: SocketHandle,
    pid: ProcessId,
    waiter: Option<Waiter<'_>>,
) -> Option<Turn> {
    let entry = super::get_entry(handle)?;
    let mut opts = entry.opts.lock();
    if let Some(Slot::Reading { next, .. }) = &mut opts.receive {
        let Some(waiter) = waiter.filter(|waiter| !reached(waiter.deadline)) else {
            return Some(Turn::Busy);
        };
        // Before the waiter is visible: the turn's end stores the flag that
        // wakes it.
        waiter.process.io_ready.store(0, Ordering::Relaxed);
        let waiting = Waiting {
            receive: Receive::new(pid, waiter.kind, Vec::new(), waiter.deadline),
            process: Arc::clone(waiter.process),
        };
        // The call it replaces has no registration to end.
        let displaced = replace_waiting(next, handle, Some((waiting, Arc::downgrade(&entry))))
            .map(Waiting::replaced);
        drop(opts);
        if let Some(displaced) = displaced {
            off_reactor(displaced.wake());
        }
        waiter.otp.parked_recv = Some(ParkedReceive { handle, entry });
        return Some(Turn::Queued);
    }
    let displaced = match opts.receive.take() {
        Some(Slot::Parked(receive)) => {
            super::push_front_recv_buffer(&opts, &receive.bytes);
            Some(receive.pid)
        }
        _ => None,
    };
    opts.receive = Some(Slot::Reading { pid, next: None });
    drop(opts);
    // Its readiness wait reached the reactor before this command: `park`
    // registers under the option lock the claim took after it.
    if let (Some(displaced), Some(reactor)) = (displaced, crate::reactor::global_reactor()) {
        reactor.send_command(crate::reactor::ReactorCommand::Interrupt {
            handle,
            pid: displaced,
        });
    }
    Some(Turn::Read(Claim {
        handle,
        entry: Some(entry),
        pid,
    }))
}

impl Claim {
    /// Park the receive its first read did not finish, for a readiness signal
    /// or its deadline. A call that came during the read and is still before
    /// its deadline takes the slot instead, with this receive's bytes at the
    /// front of the buffer, and the answer is `Some(Interrupted)`. One past
    /// its deadline answers the timeout, or one a close reached answers
    /// `{error, closed}`, and this receive parks.
    pub(crate) fn park(
        mut self,
        process: &Arc<ProcessEntry>,
        otp: &mut OtpProcessState,
        receive: Receive,
    ) -> Option<IoResult> {
        let entry = self.entry.take().expect("an unparked claim");
        let mut opts = entry.opts.lock();
        let (next, late) = take_next(&mut opts, self.handle, self.pid);
        let answer = if let Some(next) = next {
            super::push_front_recv_buffer(&opts, &receive.bytes);
            pass_on(&entry, opts, self.handle, Some(next));
            Some(IoResult::Interrupted)
        } else {
            park(&entry, &mut opts, process, self.handle, receive, false);
            drop(opts);
            otp.parked_recv = Some(ParkedReceive {
                handle: self.handle,
                entry,
            });
            None
        };
        if let Some(late) = late {
            off_reactor(late.wake());
        }
        answer
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let Some(entry) = self.entry.take() else {
            return;
        };
        let mut opts = entry.opts.lock();
        if matches!(&opts.receive, Some(Slot::Reading { pid, .. }) if *pid == self.pid) {
            let (next, late) = take_next(&mut opts, self.handle, self.pid);
            pass_on(&entry, opts, self.handle, next);
            if let Some(late) = late {
                off_reactor(late.wake());
            }
        }
    }
}

/// The call that came during `pid`'s read turn, if one did. A close that
/// removed the handle before the turn ended, by the owner or by the end of
/// stream the turn met under `exit_on_close`, comes first: the call leaves
/// the wait with `{error, closed}`, whatever its deadline, as at the
/// reactor's close, since its timer has not answered it. It reads nothing,
/// and a reset that came is left for the reading receive. Otherwise, before
/// its deadline, the call takes the turn (first); past it, it leaves the
/// wait with the timeout. A call that leaves is returned second, for the
/// caller to wake once it unlocks, and the turn goes on as if no call had
/// come. Decided under the option lock, before the reading receive gives
/// anything up.
///
/// Only a turn a call waits behind looks the handle up. The registry lock
/// comes before the option lock, never under it, so the turn lets the option
/// lock go, takes the registry's, then takes the option lock back, and holds
/// both until the call is decided: a close removes the handle under the
/// registry's write lock, so none falls between the lookup and the decision.
/// The turn is still this receive's when the lock is back: only its end
/// changes the reading receive.
fn take_next(
    opts: &mut parking_lot::MutexGuard<'_, SocketOpts>,
    handle: SocketHandle,
    pid: ProcessId,
) -> (Option<Waiting>, Option<Left>) {
    if !matches!(&opts.receive, Some(Slot::Reading { pid: reading, next: Some(_) }) if *reading == pid)
    {
        return (None, None);
    }
    let registry = parking_lot::MutexGuard::unlocked(opts, || {
        let registry = super::REGISTRY.read();
        #[cfg(test)]
        AT_CLOSE_CHECK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook()
            }
        });
        registry
    });
    let closed = registry.get(handle).is_none();
    let Some(Slot::Reading { pid: reading, next }) = &mut opts.receive else {
        return (None, None);
    };
    if *reading != pid {
        return (None, None);
    }
    match replace_waiting(next, handle, None) {
        Some(next) if closed => (None, Some(next.answer(CLOSED))),
        Some(next) if !reached(next.receive.deadline) => (Some(next), None),
        late => (None, late.map(|late| late.answer(TIMED_OUT))),
    }
}

/// End a read turn whose receive leaves the slot. The call that waited for it
/// parks in the slot as at its call: the handoff is not readiness, and a
/// socket with nothing in its buffer leaves the call to the reactor's signal
/// or deadline. Otherwise the slot is emptied and a waiting count gets its
/// registration.
fn pass_on(
    entry: &Arc<SocketEntry>,
    mut opts: parking_lot::MutexGuard<'_, SocketOpts>,
    handle: SocketHandle,
    next: Option<Waiting>,
) {
    match next {
        Some(Waiting { receive, process }) => {
            let ready = park(entry, &mut opts, &process, handle, receive, false);
            drop(opts);
            if ready {
                off_reactor(wake(&process));
            }
        }
        None => {
            opts.receive = None;
            let counted = opts.active == ActiveMode::Counted;
            drop(opts);
            if counted {
                give_back(handle);
            }
        }
    }
}

/// Wake a process whose receive waits in a socket's slot, or waited there: its
/// worker reads, or answers a displaced receive. Returns whether this call
/// queued it; the caller then wakes a worker for it.
pub(crate) fn wake(process: &Arc<ProcessEntry>) -> bool {
    signal(process, READY)
}

fn signal(process: &Arc<ProcessEntry>, flag: u8) -> bool {
    process.io_ready.store(flag, Ordering::SeqCst);
    if !process.try_wake_io_seqcst() {
        return false;
    }
    let Some(scheduler) = crate::scheduler::global_scheduler() else {
        return false;
    };
    scheduler.runnable_count.fetch_add(1, Ordering::AcqRel);
    scheduler.injector.push(Arc::clone(process));
    true
}

/// From a worker or a call, wake a worker for a process this queued. The
/// reactor batches its worker wakes instead.
fn off_reactor(queued: bool) {
    if queued {
        if let Some(scheduler) = crate::scheduler::global_scheduler() {
            scheduler.wake_workers(1);
        }
    }
}

/// Put the receive in the slot, and register for a readiness signal or, when
/// bytes already wait, set the process's flag and return true: a worker that
/// publishes IO_WAIT after this sees the flag and resumes the read, and a
/// process already suspended must be woken.
///
/// The registration is sent under the option lock, so it reaches the reactor
/// before the command of any claim that displaces this receive.
fn park(
    entry: &Arc<SocketEntry>,
    opts: &mut SocketOpts,
    process: &Arc<ProcessEntry>,
    handle: SocketHandle,
    receive: Receive,
    more: bool,
) -> bool {
    let (pid, deadline) = (receive.pid, receive.deadline);
    opts.receive = Some(Slot::Parked(receive));
    // Bytes a receive handed back (the rest of a rejected line, say) wait in
    // the socket's own buffer, where no readiness edge will report them.
    let ready = more || !opts.recv_buffer.lock().is_empty();
    // The command channel orders this store before the reactor's signal.
    process
        .io_ready
        .store(if ready { READY } else { 0 }, Ordering::Relaxed);
    if ready {
        return true;
    }
    if let Some(reactor) = crate::reactor::global_reactor() {
        reactor.register_op(crate::reactor::PendingOp::RecvNotify {
            pid,
            stream_handle: handle,
            deadline,
            process: Arc::clone(process),
            entry: Arc::clone(entry),
        });
    }
    false
}

/// Test support: claim and park a receive, as a call whose first read found
/// nothing does.
#[cfg(test)]
pub(crate) fn start(
    process: &Arc<ProcessEntry>,
    otp: &mut OtpProcessState,
    handle: SocketHandle,
    receive: Receive,
) {
    let Some(Turn::Read(claim)) = claim(handle, receive.pid, None) else {
        panic!("a live socket with no receive reading");
    };
    assert!(claim.park(process, otp, receive).is_none());
}

/// The worker's read of a receive it took from the slot. Data, end of stream
/// and errors map as the reactor's own read maps them; a handle removed by a
/// close reads as closed there too. An end of stream the read meets is its
/// answer even though `exit_on_close` removes the handle on it: a reset that
/// comes after the end is not read, as OTP answers `closed` then.
///
/// The receive was signalled, so readiness already won over its deadline:
/// however late the worker picks it up, the read takes the bytes queued at the
/// first of its reads that finds the deadline passed, in this turn or an
/// earlier one, and only then answers the deadline. A peer that keeps sending
/// cannot hold it past its deadline.
pub(crate) fn read(handle: SocketHandle, entry: &SocketEntry, receive: &mut Receive) -> Progress {
    let deadline = receive.deadline;
    let mut late = receive.late;
    let mut reads = 0;
    let mut met_end = false;
    // A large exact receive fed as fast as it is read would otherwise hold
    // this worker, as the active read's bound prevents. At the bound the
    // source reports nothing more to read, which leaves the prefix and
    // end-of-stream answers to the shared receive.
    let result = super::tcp::receive(
        handle,
        receive.kind,
        &mut receive.bytes,
        None,
        false,
        ReadPath::Resumed,
        |chunk, packet| {
            if reads == MAX_READS {
                return Err(ErrorKind::WouldBlock.into());
            }
            reads += 1;
            if late.is_none() && reached(deadline) {
                late = Some(queued(entry));
            }
            let read = match &mut late {
                None => super::recv_into_with_packet(handle, chunk, packet),
                Some(0) => end_or_error(handle),
                Some(left) => {
                    let limit = chunk.len().min(*left);
                    super::recv_into_with_packet(handle, &mut chunk[..limit], packet)
                        .inspect(|read| *left -= read)
                }
            };
            met_end |= matches!(read, Ok(0));
            #[cfg(test)]
            AFTER_SOURCE_READ.with(|hooks| {
                let hook = hooks.borrow_mut().pop_front();
                if let Some(hook) = hook {
                    hook()
                }
            });
            read
        },
    );
    receive.late = late;
    match result {
        // The end of stream is the answer, unless a send beside the receive
        // consumed the reset that ended the stream: then the receive answers
        // the reset, as it would have read it.
        Some(result) if met_end => {
            let result = super::report_local_close(handle, result);
            Progress::Done(if super::consumed_reset(entry, &result) {
                IoResult::Err(ErrorKind::ConnectionReset.into())
            } else {
                result
            })
        }
        Some(result) => Progress::Done(closed_or_reset(
            handle,
            entry,
            super::report_local_close(handle, result),
        )),
        None if reads == MAX_READS => Progress::Yield,
        None if reached(receive.deadline) => {
            Progress::Done(super::tcp::timed_out(handle, &receive.bytes))
        }
        None => Progress::Wait,
    }
}

/// The bytes queued for the socket now, in its own buffer and the descriptor.
fn queued(entry: &SocketEntry) -> usize {
    let buffered = entry.opts.lock().recv_buffer.lock().len();
    let mut pending: libc::c_int = 0;
    // SAFETY: a live descriptor and the int FIONREAD fills.
    let rc = unsafe { libc::ioctl(entry.socket.raw_fd(), libc::FIONREAD, &mut pending) };
    let pending = if rc == 0 {
        usize::try_from(pending).unwrap_or(0)
    } else {
        0
    };
    buffered + pending
}

/// Once a late receive has read its queued bytes: an end of stream or error
/// waiting behind them is its answer, as a read would report it; bytes that
/// came later are left on the socket.
fn end_or_error(handle: SocketHandle) -> std::io::Result<usize> {
    let (entry, stream) = super::get_stream_entry(handle)?;
    loop {
        match stream.peek(&mut [0; 1]) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            // A reset a send consumed is this end of stream's answer, decided
            // on the held entry before the parser's peer-end close, as in a
            // read.
            Ok(0) if entry.take_reset() => return Err(ErrorKind::ConnectionReset.into()),
            Ok(0) => return Ok(0),
            Ok(_) => return Err(ErrorKind::WouldBlock.into()),
            Err(error) => return Err(error),
        }
    }
}

/// A close that removed the handle before or during the read: a reset that
/// reached the socket first still wins, as on the reactor's close path. Only
/// the receive that holds the slot may ask: reading the reset clears it.
pub(crate) fn closed_or_reset(
    handle: SocketHandle,
    entry: &SocketEntry,
    result: IoResult,
) -> IoResult {
    match result {
        // The end of stream behind the queued bytes is the reset a send beside
        // the receive consumed, the answer the receive alone would have read.
        IoResult::Closed | IoResult::Err(_) if super::consumed_reset(entry, &result) => {
            IoResult::Err(ErrorKind::ConnectionReset.into())
        }
        IoResult::Closed if super::get_entry(handle).is_none() => {
            super::pending_peer_reset(entry).map_or(IoResult::Closed, IoResult::Err)
        }
        result => result,
    }
}

/// A worker's pickup of a process woken in its passive receive, with the flag
/// that woke it: 0 for another reason, a trapped exit say. Returns the result
/// to store, or `None` after parking again.
pub(crate) fn pick_up(
    process: &Arc<ProcessEntry>,
    otp: &mut OtpProcessState,
    pid: ProcessId,
    flag: u8,
) -> Option<IoResult> {
    match flag {
        0 => None,
        TIMED_OUT => {
            otp.parked_recv = None;
            Some(IoResult::Timeout)
        }
        CLOSED => {
            otp.parked_recv = None;
            Some(IoResult::Closed)
        }
        _ => resume(process, otp, pid),
    }
}

/// Resume a signalled process at worker pickup. Returns the result to store,
/// or `None` after parking again.
pub(crate) fn resume(
    process: &Arc<ProcessEntry>,
    otp: &mut OtpProcessState,
    pid: ProcessId,
) -> Option<IoResult> {
    let parked = otp.parked_recv.as_ref()?;
    let (handle, entry) = (parked.handle, Arc::clone(&parked.entry));
    let mut receive = {
        let mut opts = entry.opts.lock();
        match opts.receive.take() {
            Some(Slot::Parked(receive)) if receive.pid == pid => {
                opts.receive = Some(Slot::Reading { pid, next: None });
                receive
            }
            // A newer receive took the slot, with this prefix, or took this
            // call's place in the wait for it. A parked send leaves the
            // receive's wait beside its own, so it never ends one. A
            // signalled receive has no wait left at the reactor, so nothing
            // else answers it.
            other => {
                opts.receive = other;
                drop(opts);
                otp.parked_recv = None;
                return Some(IoResult::Interrupted);
            }
        }
    };
    #[cfg(test)]
    DURING_READ.with(|hook| {
        if let Some(hook) = hook.take() {
            hook(handle)
        }
    });
    let progress = read(handle, &entry, &mut receive);
    let mut opts = entry.opts.lock();
    let (next, late) = take_next(&mut opts, handle, pid);
    let result = match (progress, next) {
        (Progress::Done(result), next) => {
            pass_on(&entry, opts, handle, next);
            Some(result)
        }
        // A newer call came during the turn, before its deadline: it takes
        // the slot and this receive's bytes, as if it had displaced the
        // receive parked.
        (_, Some(next)) => {
            super::push_front_recv_buffer(&opts, &receive.bytes);
            pass_on(&entry, opts, handle, Some(next));
            Some(IoResult::Interrupted)
        }
        (progress, None) => {
            park(
                &entry,
                &mut opts,
                process,
                handle,
                receive,
                matches!(progress, Progress::Yield),
            );
            None
        }
    };
    if let Some(late) = late {
        off_reactor(late.wake());
    }
    if result.is_some() {
        otp.parked_recv = None;
    }
    result
}

// Runs once in `resume` after the worker took the receive and before it
// reads, so a test can act while the slot says `Reading`.
#[cfg(test)]
thread_local! {
    static DURING_READ: std::cell::Cell<Option<fn(SocketHandle)>> = const { std::cell::Cell::new(None) };
    // Each of a worker read's source reads runs the next of these after it,
    // so a test can act between two reads of one turn.
    static AFTER_SOURCE_READ: std::cell::RefCell<std::collections::VecDeque<Box<dyn FnOnce()>>> =
        Default::default();
    // Runs once in a turn's end after it takes the registry to look its
    // handle up and before it takes the option lock back to decide the call
    // waiting, so a test can close the socket there.
    static AT_CLOSE_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
    // Runs once before a call taken out of its wait is woken, so a test can
    // delay the wake.
    static BEFORE_WAKE: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
    // The time `reached` reads on this thread, when a test sets one.
    static CLOCK: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// What the reactor's expiry of a parked receive decided.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Expiry {
    /// Bytes, end of stream or an error wait: signal, and the worker reads
    /// them as at the deadline.
    Ready,
    /// The answer is the timeout, and the receive has left the slot. The
    /// prefix is back in the socket's buffer.
    TimedOut,
    /// The slot holds no receive of this process: a newer receive displaced
    /// it. Signal, and the worker answers it as interrupted.
    Gone,
}

/// Decide a parked receive whose deadline passed. Runs on the reactor thread.
/// `entry` is the socket the receive parked on, also after a close removed
/// its handle.
pub(crate) fn expire(handle: SocketHandle, entry: &SocketEntry, pid: ProcessId) -> Expiry {
    // A close removed the handle and its deregistration has not reached the
    // reactor yet: the expiry answers first, as for a receive it reads.
    let removed = super::get_entry(handle).is_none();
    let mut opts = entry.opts.lock();
    let receive = match opts.receive.take() {
        Some(Slot::Parked(receive)) if receive.pid == pid => receive,
        other => {
            opts.receive = other;
            return Expiry::Gone;
        }
    };
    if !removed && (!opts.recv_buffer.lock().is_empty() || readable(entry)) {
        opts.receive = Some(Slot::Parked(receive));
        return Expiry::Ready;
    }
    super::push_front_recv_buffer(&opts, &receive.bytes);
    Expiry::TimedOut
}

/// Whether the descriptor has bytes, end of stream or an error to read. A
/// registration made in this reactor pass has not been polled yet.
///
/// The probe must leave a pending error for the worker's read: on Linux a
/// peek that meets a reset clears it, and the read would see only the end of
/// stream. A probe that fails says ready, and the read decides.
fn readable(entry: &SocketEntry) -> bool {
    let mut probe = libc::pollfd {
        fd: entry.socket.raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: one initialized pollfd, and a zero timeout.
        match unsafe { libc::poll(&mut probe, 1, 0) } {
            -1 if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted => continue,
            ready => return ready != 0,
        }
    }
}

/// The reactor answers `pid`'s parked receive itself, at a close or a failed
/// registration. It may only while the receive still holds the slot, which
/// this empties: returns whether it did. Otherwise a newer receive displaced
/// it, and the reactor wakes it to answer `{error, eintr}` on its worker.
pub(crate) fn settle(handle: SocketHandle, entry: &SocketEntry, pid: ProcessId) -> bool {
    let mut opts = entry.opts.lock();
    if !matches!(&opts.receive, Some(Slot::Parked(receive)) if receive.pid == pid) {
        return false;
    }
    opts.receive = None;
    let counted = opts.active == ActiveMode::Counted;
    drop(opts);
    if counted {
        give_back(handle);
    }
    true
}

/// The reactor's timer for the call waiting for the slot: one still waiting
/// at its deadline leaves the wait with the timeout.
pub(crate) fn expire_wait(entry: &SocketEntry) -> Option<Left> {
    let mut opts = entry.opts.lock();
    match &mut opts.receive {
        Some(Slot::Reading { next, .. })
            if next
                .as_ref()
                .is_some_and(|waiting| reached(waiting.receive.deadline)) =>
        {
            next.take().map(|waiting| waiting.answer(TIMED_OUT))
        }
        _ => None,
    }
}

/// The reactor's close of the socket: the call waiting for the slot leaves
/// the wait answering `{error, closed}`. Its timer has not answered it, so the
/// close came first in the reactor's order, however late the reactor handles
/// it. It does not read the pending reset, which the receive reading answers.
pub(crate) fn close_wait(entry: &SocketEntry) -> Option<Left> {
    match &mut entry.opts.lock().receive {
        Some(Slot::Reading { next, .. }) => next.take().map(|waiting| waiting.answer(CLOSED)),
        _ => None,
    }
}

/// The reactor answered the receive, a close say: empty the slot if the
/// receive still holds it.
pub(crate) fn release(parked: Option<ParkedReceive>, pid: ProcessId) {
    let Some(parked) = parked else { return };
    if end(&parked.entry, parked.handle, pid, |_, _| {}) {
        give_back(parked.handle);
    }
}

/// Exit path: a killed line reader leaves its prefix for the next reader, as
/// the reactor's cancel does; an exact reader's prefix goes with it. A call
/// still waiting for the slot leaves that wait.
pub(crate) fn abandon(parked: Option<ParkedReceive>, pid: ProcessId) {
    let Some(parked) = parked else { return };
    let counted = end(&parked.entry, parked.handle, pid, |opts, receive| {
        if receive.kind == ReceiveKind::Line {
            super::push_front_recv_buffer(opts, &receive.bytes);
        }
    });
    if counted {
        give_back(parked.handle);
    }
}

/// A newer operation on the socket took the readiness registration of
/// `pid`'s parked receive, as one does from any operation it replaces. The
/// receive leaves the slot with its prefix back in the socket's buffer, so
/// no byte is lost and later receives and a count are not held behind it.
/// Runs on the reactor thread, which then gives a waiting count its
/// registration and wakes the process, whose worker answers it as interrupted.
pub(crate) fn displace(handle: SocketHandle, pid: ProcessId) {
    if let Some(entry) = super::get_entry(handle) {
        end(&entry, handle, pid, |opts, receive| {
            super::push_front_recv_buffer(opts, &receive.bytes)
        });
    }
}

/// Take `pid`'s receive out of the slot where it is parked or waits for its
/// turn. Returns whether a count waits for the registration: only an emptied
/// slot gives it back, and a read turn keeps it.
fn end(
    entry: &SocketEntry,
    handle: SocketHandle,
    pid: ProcessId,
    leave: impl FnOnce(&SocketOpts, Receive),
) -> bool {
    let mut opts = entry.opts.lock();
    match &mut opts.receive {
        Some(Slot::Parked(receive)) if receive.pid == pid => {
            let Some(Slot::Parked(receive)) = opts.receive.take() else {
                unreachable!("matched a parked receive")
            };
            leave(&opts, receive);
            opts.active == ActiveMode::Counted
        }
        Some(Slot::Reading { next, .. })
            if next
                .as_ref()
                .is_some_and(|waiting| waiting.receive.pid == pid) =>
        {
            replace_waiting(next, handle, None);
            false
        }
        _ => false,
    }
}

/// Give a count that waited for the receive its registration.
fn give_back(handle: SocketHandle) {
    if let Some(reactor) = crate::reactor::global_reactor() {
        reactor.send_command(crate::reactor::ReactorCommand::ResumeActive { handle });
    }
}

/// Test support: put a receive in the slot as `start` does, without the
/// readiness registration, which the caller makes.
#[cfg(test)]
pub(crate) fn hold(otp: &mut OtpProcessState, handle: SocketHandle, receive: Receive) {
    let entry = super::get_entry(handle).expect("a live socket");
    entry.opts.lock().receive = Some(Slot::Parked(receive));
    otp.parked_recv = Some(ParkedReceive { handle, entry });
}

/// Test support: the time `reached` reads on this thread, or the real clock
/// for `None`.
#[cfg(test)]
pub(crate) fn set_clock(now: Option<Instant>) {
    CLOCK.with(|clock| clock.set(now));
}

/// Test support: the peer closes with a reset, and the reset reaches the
/// socket.
#[cfg(test)]
pub(crate) fn reset_by_peer(peer: std::net::TcpStream) {
    let linger = libc::linger {
        l_onoff: 1,
        l_linger: 0,
    };
    // SAFETY: a live descriptor and a linger value of the size passed.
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
    std::thread::sleep(std::time::Duration::from_millis(20));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Duration;

    const PID: ProcessId = ProcessId::new(7);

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

    fn receive(kind: ReceiveKind, bytes: &[u8], deadline: Option<Instant>) -> Receive {
        Receive::new(PID, kind, bytes.to_vec(), deadline)
    }

    fn entry(handle: SocketHandle) -> Arc<SocketEntry> {
        super::super::get_entry(handle).unwrap()
    }

    /// The error the socket holds, taken: a read that took a reset's record
    /// leaves none.
    fn left_error(entry: &SocketEntry) -> Option<std::io::ErrorKind> {
        match &entry.socket {
            super::super::Socket::Stream(stream) => {
                stream.take_error().unwrap().map(|error| error.kind())
            }
            super::super::Socket::Listener(_) => None,
        }
    }

    /// How the kernel records a peer's reset that reaches a socket which has
    /// read the peer's end and not yet closed: Linux's `tcp_reset` records a
    /// reset in CLOSE_WAIT as EPIPE, where BSD and macOS record ECONNRESET.
    const RESET_AFTER_THE_END: std::io::ErrorKind = if cfg!(target_os = "linux") {
        std::io::ErrorKind::BrokenPipe
    } else {
        std::io::ErrorKind::ConnectionReset
    };

    fn read_now(handle: SocketHandle, receive: &mut Receive) -> Progress {
        read(handle, &entry(handle), receive)
    }

    fn settle() {
        std::thread::sleep(Duration::from_millis(20));
    }

    /// Waits until `bytes` bytes are queued for the socket: a loopback write
    /// may reach the socket only after the write returns.
    fn arrived(handle: SocketHandle, bytes: usize) {
        let entry = entry(handle);
        let give_up = Instant::now() + Duration::from_secs(10);
        while queued(&entry) < bytes {
            assert!(
                Instant::now() < give_up,
                "{bytes} bytes never reached the socket"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn drain_buffer(handle: SocketHandle) -> Vec<u8> {
        super::super::with_entry_opts(handle, |opts| opts.recv_buffer.lock().drain(..).collect())
            .unwrap()
    }

    fn slot(handle: SocketHandle) -> Option<Slot> {
        super::super::with_entry_opts(handle, |opts| opts.receive.clone()).unwrap()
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

    fn process() -> (Arc<ProcessEntry>, OtpProcessState) {
        let process = Arc::new(ProcessEntry::new(crate::process::Process::new(PID)));
        (process, OtpProcessState::default())
    }

    fn start_on(
        process: &Arc<ProcessEntry>,
        otp: &mut OtpProcessState,
        handle: SocketHandle,
        receive: Receive,
    ) {
        start(process, otp, handle, receive);
    }

    #[test]
    fn exact_receive_keeps_its_prefix_across_signals() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::exact_receive_keeps_its_prefix_across_signals")
        else {
            return;
        };
        let mut parked = receive(ReceiveKind::Exact(6), b"", None);
        assert!(
            is_wait(read_now(socket, &mut parked)),
            "nothing to read parks again"
        );
        peer.write_all(b"abc").unwrap();
        settle();
        assert!(is_wait(read_now(socket, &mut parked)));
        assert_eq!(parked.bytes, b"abc");
        peer.write_all(b"defg").unwrap();
        settle();
        assert_eq!(bytes(read_now(socket, &mut parked)).unwrap(), b"abcdef");
        // The byte past the exact length stays for the next read.
        let mut next = receive(ReceiveKind::Available, b"", None);
        assert_eq!(bytes(read_now(socket, &mut next)).unwrap(), b"g");
        super::super::remove(socket);
    }

    #[test]
    fn deadline_without_data_times_out_and_returns_the_prefix() {
        let Some((socket, _peer)) = pair(
            "socket::passive_read::tests::deadline_without_data_times_out_and_returns_the_prefix",
        ) else {
            return;
        };
        let mut parked = receive(ReceiveKind::Exact(4), b"ab", Some(Instant::now()));
        assert!(matches!(
            read_now(socket, &mut parked),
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
        let mut parked = receive(ReceiveKind::Available, b"", Some(Instant::now()));
        assert_eq!(bytes(read_now(socket, &mut parked)).unwrap(), b"late");
        super::super::remove(socket);
    }

    // Goal: a signalled receive its worker picks up after the deadline still
    // gets a whole exact receive or line of several chunks already waiting.
    #[test]
    fn a_late_pickup_reads_a_whole_receive_already_waiting() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_late_pickup_reads_a_whole_receive_already_waiting",
        ) else {
            return;
        };
        const LONG: usize = 3 * 4096 + 5;
        let due = Some(Instant::now());
        let mut line = vec![b'y'; LONG];
        line.push(b'\n');
        peer.write_all(&[b'x'; LONG]).unwrap();
        peer.write_all(&line).unwrap();
        settle();
        let mut exact = receive(ReceiveKind::Exact(LONG + 2), b"ab", due);
        let mut expected = b"ab".to_vec();
        expected.extend([b'x'; LONG]);
        assert_eq!(bytes(read_now(socket, &mut exact)).unwrap(), expected);
        let mut next = receive(ReceiveKind::Line, b"", due);
        assert_eq!(bytes(read_now(socket, &mut next)).unwrap(), line);
        super::super::remove(socket);
    }

    // Goal: a late pickup that finds its receive still incomplete answers the
    // passed deadline, with the prefix and every byte it read back in order.
    #[test]
    fn a_late_pickup_of_an_incomplete_receive_times_out_with_its_bytes_back() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_late_pickup_of_an_incomplete_receive_times_out_with_its_bytes_back",
        ) else {
            return;
        };
        for (kind, prefix) in [
            (ReceiveKind::Exact(4 * 4096), &b"ab"[..]),
            (ReceiveKind::Line, b"par"),
        ] {
            let due = Some(Instant::now());
            peer.write_all(&[b'z'; 2 * 4096 + 7]).unwrap();
            settle();
            let mut parked = receive(kind, prefix, due);
            assert!(matches!(
                read_now(socket, &mut parked),
                Progress::Done(IoResult::Timeout)
            ));
            let mut expected = prefix.to_vec();
            expected.extend([b'z'; 2 * 4096 + 7]);
            assert_eq!(drain_buffer(socket), expected);
        }
        super::super::remove(socket);
    }

    // Goal: an expiry with nothing waiting ends the receive in the slot: the
    // prefix is back in the socket's buffer, and data that comes later is not
    // read for it.
    #[test]
    fn an_expiry_with_nothing_waiting_is_the_timeout() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::an_expiry_with_nothing_waiting_is_the_timeout")
        else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"ab", Some(Instant::now())),
        );
        assert_eq!(expire(socket, &entry(socket), PID), Expiry::TimedOut);
        assert!(slot(socket).is_none());
        // The reactor's timeout answer ends the process's side, as
        // `complete_io` does.
        release(otp.parked_recv.take(), PID);
        peer.write_all(b"cd").unwrap();
        settle();
        assert!(
            resume(&process, &mut otp, PID).is_none(),
            "the worker does not read for it"
        );
        // The prefix leads, and the later bytes stay unread behind it.
        let mut next = receive(ReceiveKind::Exact(4), b"", None);
        assert_eq!(bytes(read_now(socket, &mut next)).unwrap(), b"abcd");
        super::super::remove(socket);
    }

    // Goal: bytes already waiting at the deadline, in the descriptor or the
    // socket's own buffer, make the receive ready, and its worker reads them.
    #[test]
    fn bytes_waiting_at_the_expiry_are_the_receives_data() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::bytes_waiting_at_the_expiry_are_the_receives_data")
        else {
            return;
        };
        let (process, mut otp) = process();
        let due = Some(Instant::now());
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Available, b"", due),
        );
        peer.write_all(b"late").unwrap();
        settle();
        assert_eq!(expire(socket, &entry(socket), PID), Expiry::Ready);
        assert!(
            matches!(slot(socket), Some(Slot::Parked(_))),
            "the receive stays for its worker"
        );
        let result = resume(&process, &mut otp, PID);
        assert!(matches!(result, Some(IoResult::OkBytes(b)) if b == b"late"));
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Available, b"", due),
        );
        super::super::restore_recv_buffer(socket, b"kept");
        assert_eq!(expire(socket, &entry(socket), PID), Expiry::Ready);
        let result = resume(&process, &mut otp, PID);
        assert!(matches!(result, Some(IoResult::OkBytes(b)) if b == b"kept"));
        super::super::remove(socket);
    }

    // Goal: an expiry decides only its own process's receive, and a close
    // that removed the handle before the reactor heard of it times out.
    #[test]
    fn an_expiry_for_another_process_or_a_removed_handle() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::an_expiry_for_another_process_or_a_removed_handle")
        else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Available, b"", Some(Instant::now())),
        );
        let socket_entry = entry(socket);
        assert_eq!(
            expire(socket, &socket_entry, ProcessId::new(8)),
            Expiry::Gone
        );
        assert!(slot(socket).is_some(), "the owner's receive stays");
        super::super::remove(socket);
        assert_eq!(expire(socket, &socket_entry, PID), Expiry::TimedOut);
        assert!(
            socket_entry.opts.lock().receive.is_none(),
            "the timeout took the receive out"
        );
    }

    // Goal: a receive a newer one displaced is woken, not timed out, by its
    // expiry, also when a close removed the handle after the displacement.
    #[test]
    fn an_expiry_after_a_displacement_and_a_close_is_gone() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::an_expiry_after_a_displacement_and_a_close_is_gone")
        else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"ab", Some(Instant::now())),
        );
        let socket_entry = entry(socket);
        let newer = read_turn(socket, ProcessId::new(8));
        super::super::remove(socket);
        assert_eq!(expire(socket, &socket_entry, PID), Expiry::Gone);
        assert!(matches!(
            resume(&process, &mut otp, PID),
            Some(IoResult::Interrupted)
        ));
        drop(newer);
    }

    // Goal: a reader killed after its expiry leaves the prefix the expiry
    // gave back, once; the exit path finds the slot empty.
    #[test]
    fn an_expired_exact_prefix_survives_the_readers_exit() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::an_expired_exact_prefix_survives_the_readers_exit")
        else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"ab", Some(Instant::now())),
        );
        assert_eq!(expire(socket, &entry(socket), PID), Expiry::TimedOut);
        abandon(otp.parked_recv.take(), PID);
        assert_eq!(drain_buffer(socket), b"ab");
        super::super::remove(socket);
    }

    // Goal: the slot stays held while the worker reads without the option
    // lock, so a count set meanwhile reads nothing and the receive gets the
    // bytes.
    #[test]
    fn a_count_set_during_the_workers_read_reads_nothing() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::a_count_set_during_the_workers_read_reads_nothing")
        else {
            return;
        };
        let (process, mut otp) = process();
        super::super::restore_recv_buffer(socket, b"mine");
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Available, b"", None),
        );
        DURING_READ.with(|hook| {
            hook.set(Some(|handle| {
                super::super::with_entry_opts(handle, |opts| {
                    assert!(matches!(opts.receive, Some(Slot::Reading { pid, .. }) if pid == PID));
                    opts.active = ActiveMode::Counted;
                    opts.active_count = 3;
                });
                use super::super::mio_read::{read_active, Delivery, ReadTurn};
                let settled = read_active(handle, ReadTurn::Inline, |_, _| {
                    panic!("the count read the receive's bytes")
                });
                assert!(settled.delivery == Delivery::Pending);
            }))
        });
        let result = resume(&process, &mut otp, PID);
        assert!(matches!(result, Some(IoResult::OkBytes(b)) if b == b"mine"));
        super::super::remove(socket);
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
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(bound + 3), b"", None),
        );
        assert!(resume(&process, &mut otp, PID).is_none());
        assert!(matches!(slot(socket), Some(Slot::Parked(r)) if r.bytes.len() == bound));
        assert!(drain_buffer(socket).is_empty());
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            READY,
            "the yield makes the process ready at once"
        );
        peer.write_all(b"end").unwrap();
        settle();
        let result = resume(&process, &mut otp, PID);
        assert!(
            matches!(result, Some(IoResult::OkBytes(b)) if b.len() == bound + 3 && b.ends_with(b"\x01end"))
        );
        super::super::remove(socket);
    }

    // Goal: a receive picked up after its deadline reads only the bytes queued
    // at its first read, across the bound's yields; bytes the peer sends after
    // that do not hold it past the deadline, and they stay on the socket.
    #[test]
    fn a_late_receive_leaves_bytes_sent_after_its_pickup() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::a_late_receive_leaves_bytes_sent_after_its_pickup")
        else {
            return;
        };
        let (process, mut otp) = process();
        let bound = MAX_READS as usize * 4096;
        // The socket's own buffer fills the first turn's reads; ten queued
        // bytes wait in the descriptor for the next turn.
        super::super::restore_recv_buffer(socket, &vec![1; bound]);
        peer.write_all(&[b'q'; 10]).unwrap();
        settle();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(bound + 13), b"", Some(Instant::now())),
        );
        assert!(
            resume(&process, &mut otp, PID).is_none(),
            "the bound yields before the deadline answers"
        );
        assert!(matches!(slot(socket), Some(Slot::Parked(r)) if r.bytes.len() == bound));
        // Behind the queued bytes in the descriptor, these would complete it.
        peer.write_all(b"end").unwrap();
        settle();
        assert!(matches!(
            resume(&process, &mut otp, PID),
            Some(IoResult::Timeout)
        ));
        let mut expected = vec![1; bound];
        expected.extend([b'q'; 10]);
        assert_eq!(drain_buffer(socket), expected);
        let mut next = Vec::new();
        assert!(matches!(
            super::super::try_receive(socket, ReceiveKind::Available, &mut next, None, true, ReadPath::Inline),
            Some(IoResult::OkBytes(b)) if b == b"end"
        ));
        super::super::remove(socket);
    }

    // Goal: a turn that starts before the deadline and crosses it starts the
    // cap at its first read after the deadline: bytes sent after that read
    // stay on the socket for the next receive, and the answer is the timeout.
    // The test's clock puts the first read before the deadline and the next
    // after it, and each read waits for the bytes sent before it to arrive.
    #[test]
    fn a_turn_crossing_the_deadline_leaves_bytes_sent_after_it() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_turn_crossing_the_deadline_leaves_bytes_sent_after_it",
        ) else {
            return;
        };
        let start = Instant::now();
        let deadline = start + Duration::from_secs(3600);
        peer.write_all(b"abcd").unwrap();
        arrived(socket, 4);
        let mut later = peer.try_clone().unwrap();
        AFTER_SOURCE_READ.with(|hooks| {
            let mut hooks = hooks.borrow_mut();
            // The first read took "abcd"; the deadline passes, then four bytes
            // come before the read that starts the cap.
            hooks.push_back(Box::new(move || {
                set_clock(Some(deadline));
                peer.write_all(b"efgh").unwrap();
                arrived(socket, 4);
            }));
            // These would complete the receive.
            hooks.push_back(Box::new(move || {
                later.write_all(b"end").unwrap();
                arrived(socket, 3);
            }));
        });
        let mut parked = receive(ReceiveKind::Exact(11), b"", Some(deadline));
        set_clock(Some(start));
        let progress = read_now(socket, &mut parked);
        set_clock(None);
        assert!(matches!(progress, Progress::Done(IoResult::Timeout)));
        assert_eq!(drain_buffer(socket), b"abcdefgh");
        let mut next = Vec::new();
        assert!(matches!(
            super::super::try_receive(socket, ReceiveKind::Available, &mut next, None, true, ReadPath::Inline),
            Some(IoResult::OkBytes(b)) if b == b"end"
        ));
        super::super::remove(socket);
    }

    // Goal: an end of stream behind the bytes a late receive found queued is
    // still its answer.
    #[test]
    fn a_late_receive_answers_the_end_of_stream_behind_its_bytes() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_late_receive_answers_the_end_of_stream_behind_its_bytes",
        ) else {
            return;
        };
        peer.write_all(b"tial").unwrap();
        drop(peer);
        settle();
        let mut parked = receive(ReceiveKind::Line, b"par", Some(Instant::now()));
        assert!(matches!(
            read_now(socket, &mut parked),
            Progress::Done(IoResult::Closed)
        ));
        super::super::remove(socket);
    }

    // Goal (review of the parked-send change): a late receive that reaches the
    // end of its stream behind a reset a send consumed answers the reset, on a
    // line and an exact read, before any close; the next receive meets the end.
    #[test]
    fn a_late_receive_answers_a_consumed_reset_before_closing() {
        for kind in [ReceiveKind::Line, ReceiveKind::Exact(10)] {
            let Some((socket, mut peer)) = pair(
                "socket::passive_read::tests::a_late_receive_answers_a_consumed_reset_before_closing",
            ) else {
                return;
            };
            let entry = entry(socket);
            peer.write_all(b"tial").unwrap();
            drop(peer);
            settle();
            entry.reset_written(true);
            let mut parked = receive(kind, b"par", Some(Instant::now()));
            assert!(matches!(
                read_now(socket, &mut parked),
                Progress::Done(IoResult::Err(ref e)) if e.kind() == ErrorKind::ConnectionReset
            ));
            assert!(
                super::super::get_entry(socket).is_some(),
                "the reset left the socket open"
            );
            let mut next = Vec::new();
            assert!(matches!(
                super::super::try_receive(
                    socket,
                    ReceiveKind::Available,
                    &mut next,
                    None,
                    false,
                    ReadPath::Inline
                ),
                Some(IoResult::Closed)
            ));
            assert!(
                super::super::get_entry(socket).is_none(),
                "the end of the stream closed it"
            );
        }
    }

    #[test]
    fn line_receive_waits_for_the_terminator() {
        let Some((socket, mut peer)) =
            pair("socket::passive_read::tests::line_receive_waits_for_the_terminator")
        else {
            return;
        };
        let mut parked = receive(ReceiveKind::Line, b"", None);
        peer.write_all(b"par").unwrap();
        settle();
        assert!(is_wait(read_now(socket, &mut parked)));
        peer.write_all(b"tial\nnext").unwrap();
        settle();
        assert_eq!(bytes(read_now(socket, &mut parked)).unwrap(), b"partial\n");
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
            let entry = entry(socket);
            let mut parked = receive(kind, prefix, None);
            super::super::remove(socket);
            assert!(
                matches!(
                    read(socket, &entry, &mut parked),
                    Progress::Done(IoResult::Closed)
                ),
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
            let entry = entry(socket);
            let mut parked = receive(kind, prefix, None);
            reset_by_peer(peer);
            super::super::remove(socket);
            assert!(matches!(read(socket, &entry, &mut parked),
                Progress::Done(IoResult::Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset));
        }
    }

    // Goal: a read that meets the peer's end answers closed for every kind, as
    // OTP does, though the end closes the socket under the default
    // exit_on_close and a reset reaches the socket before the answer.
    #[test]
    fn the_end_a_read_meets_answers_closed_though_a_reset_follows() {
        if super::super::isolate_socket_test(
            "socket::passive_read::tests::the_end_a_read_meets_answers_closed_though_a_reset_follows",
        ) {
            return;
        }
        for (index, (kind, prefix)) in KINDS.into_iter().enumerate() {
            let (socket, peer) = connected();
            let entry = entry(socket);
            peer.shutdown(std::net::Shutdown::Write).unwrap();
            settle();
            AFTER_SOURCE_READ.with(|hooks| {
                hooks
                    .borrow_mut()
                    .push_back(Box::new(move || reset_by_peer(peer)));
            });
            let mut parked = receive(kind, prefix, None);
            let progress = read(socket, &entry, &mut parked);
            assert!(
                matches!(progress, Progress::Done(IoResult::Closed)),
                "kind {index} answered {progress:?}"
            );
            assert!(
                super::super::get_entry(socket).is_none(),
                "the end closed the socket"
            );
            assert_eq!(
                left_error(&entry),
                Some(RESET_AFTER_THE_END),
                "kind {index}: the reset reached the socket and was left unread"
            );
        }
    }

    // Goal: a call waiting for the slot behind a read that meets the peer's
    // end answers closed, as at the reactor's close, when the call's own turn
    // ends and when a worker's turn ends; a reset that follows the end is not
    // its answer and stays unread. The end came before the call's deadline,
    // and the turn ends after it with the close not yet at the reactor: the
    // close still wins. The test's clock reaches the deadline after the end.
    #[test]
    fn a_call_waiting_behind_a_read_that_meets_the_end_answers_closed() {
        if super::super::isolate_socket_test(
            "socket::passive_read::tests::a_call_waiting_behind_a_read_that_meets_the_end_answers_closed",
        ) {
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(3600);

        let (socket, peer) = connected();
        let entry = entry(socket);
        let reading = read_turn(socket, PID);
        let (other, mut other_otp) = process_with(ProcessId::new(8));
        queue(
            socket,
            &other,
            &mut other_otp,
            ReceiveKind::Available,
            Some(deadline),
        );
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        settle();
        // The call's read met the end; the peer's reset comes before the end
        // closes the socket.
        let answer =
            first_read_pausing_at_the_end(socket, ReceiveKind::Available, || reset_by_peer(peer));
        assert!(matches!(answer, Some(IoResult::Closed)));
        set_clock(Some(deadline));
        drop(reading);
        set_clock(None);
        assert!(
            matches!(pick(&other, &mut other_otp), Some(IoResult::Closed)),
            "after the call's turn"
        );
        assert!(other_otp.parked_recv.is_none());
        assert!(entry.opts.lock().receive.is_none());
        assert_eq!(
            left_error(&entry),
            Some(RESET_AFTER_THE_END),
            "after the call's turn, the reset was left unread"
        );

        let (socket, peer) = connected();
        let entry = super::super::get_entry(socket).unwrap();
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Available, b"", None),
        );
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        settle();
        let (other, other_otp) = process_with(ProcessId::new(8));
        let other_otp = std::rc::Rc::new(std::cell::RefCell::new(other_otp));
        let (waiting, waiting_otp) = (Arc::clone(&other), std::rc::Rc::clone(&other_otp));
        AFTER_SOURCE_READ.with(|hooks| {
            // The worker's read met the end; a call comes before the turn
            // ends, then the peer's reset.
            hooks.borrow_mut().push_back(Box::new(move || {
                queue(
                    socket,
                    &waiting,
                    &mut waiting_otp.borrow_mut(),
                    ReceiveKind::Available,
                    Some(deadline),
                );
                reset_by_peer(peer);
                set_clock(Some(deadline));
            }));
        });
        assert!(matches!(
            resume(&process, &mut otp, PID),
            Some(IoResult::Closed)
        ));
        set_clock(None);
        let mut other_otp = other_otp.borrow_mut();
        assert!(
            matches!(pick(&other, &mut other_otp), Some(IoResult::Closed)),
            "after a worker's turn"
        );
        assert!(other_otp.parked_recv.is_none());
        assert!(entry.opts.lock().receive.is_none());
        assert_eq!(
            left_error(&entry),
            Some(RESET_AFTER_THE_END),
            "after a worker's turn, the reset was left unread"
        );
    }

    // Goal: the owner's close during a turn that does not finish answers the
    // call waiting behind it `{error, closed}`, before its deadline, and the
    // turn parks as if no call had come, keeping its bytes rather than giving
    // them up as interrupted. The reset that reached the socket before the
    // close stays for that receive, which the reactor's late registration
    // answers. At a call's own read, then at a worker's.
    #[test]
    fn a_close_during_an_unfinished_turn_answers_the_waiting_call_and_the_turn_parks() {
        if super::super::isolate_socket_test(
            "socket::passive_read::tests::a_close_during_an_unfinished_turn_answers_the_waiting_call_and_the_turn_parks",
        ) {
            return;
        }
        // The reactor's answer at a registration that finds the handle gone.
        let reactor_answer = |socket, entry: &SocketEntry| {
            assert!(
                super::settle(socket, entry, PID),
                "the parked receive holds the slot"
            );
            closed_or_reset(socket, entry, IoResult::Closed)
        };
        let is_reset = |result: &IoResult| matches!(result, IoResult::Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset);

        let (socket, peer) = connected();
        let entry = entry(socket);
        super::super::restore_recv_buffer(socket, b"ab");
        let (process, mut otp) = process();
        let first = read_turn(socket, PID);
        let (result, bytes) = first_read(socket, ReceiveKind::Exact(4));
        assert!(result.is_none());
        let (other, mut other_otp) = process_with(ProcessId::new(8));
        queue(socket, &other, &mut other_otp, ReceiveKind::Available, None);
        reset_by_peer(peer);
        super::super::remove(socket);
        assert!(
            first
                .park(
                    &process,
                    &mut otp,
                    Receive::new(PID, ReceiveKind::Exact(4), bytes, None)
                )
                .is_none(),
            "the call's turn parks"
        );
        assert!(
            matches!(pick(&other, &mut other_otp), Some(IoResult::Closed)),
            "after the call's turn"
        );
        assert!(other_otp.parked_recv.is_none());
        assert!(
            matches!(&entry.opts.lock().receive, Some(Slot::Parked(receive)) if receive.pid == PID && receive.bytes == b"ab")
        );
        let answer = reactor_answer(socket, &entry);
        assert!(
            is_reset(&answer),
            "after the call's turn, the parked receive answered {answer:?}"
        );

        let (socket, mut peer) = connected();
        let entry = super::super::get_entry(socket).unwrap();
        let (process, mut otp) = process_with(PID);
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"", None),
        );
        peer.write_all(b"ab").unwrap();
        settle();
        let (other, other_otp) = process_with(ProcessId::new(8));
        let other_otp = std::rc::Rc::new(std::cell::RefCell::new(other_otp));
        let (waiting, waiting_otp) = (Arc::clone(&other), std::rc::Rc::clone(&other_otp));
        AFTER_SOURCE_READ.with(|hooks| {
            let mut hooks = hooks.borrow_mut();
            hooks.push_back(Box::new(|| {}));
            // The worker's second read found nothing more; a call comes, the
            // peer resets and the owner closes before the turn ends.
            hooks.push_back(Box::new(move || {
                queue(
                    socket,
                    &waiting,
                    &mut waiting_otp.borrow_mut(),
                    ReceiveKind::Available,
                    None,
                );
                reset_by_peer(peer);
                super::super::remove(socket);
            }));
        });
        assert!(
            resume(&process, &mut otp, PID).is_none(),
            "the worker's turn parks"
        );
        assert!(otp.parked_recv.is_some());
        let mut other_otp = other_otp.borrow_mut();
        assert!(
            matches!(pick(&other, &mut other_otp), Some(IoResult::Closed)),
            "after a worker's turn"
        );
        assert!(other_otp.parked_recv.is_none());
        assert!(
            matches!(&entry.opts.lock().receive, Some(Slot::Parked(receive)) if receive.pid == PID && receive.bytes == b"ab")
        );
        let answer = reactor_answer(socket, &entry);
        assert!(
            is_reset(&answer),
            "after a worker's turn, the parked receive answered {answer:?}"
        );
    }

    // Goal: a close that comes while a turn's end looks its handle up waits
    // until the turn has decided the call waiting behind it, so the decision
    // never rests on a handle the close already removed. Here the lookup finds
    // the socket open: the call takes the turn, the unfinished read answers
    // `{error, eintr}`, and the close, with no reactor to handle it, finds the
    // call already in the slot. At a call's own read, then at a worker's.
    #[test]
    fn a_close_during_the_turns_lookup_waits_for_the_waiting_call_to_be_decided() {
        if super::super::isolate_socket_test(
            "socket::passive_read::tests::a_close_during_the_turns_lookup_waits_for_the_waiting_call_to_be_decided",
        ) {
            return;
        }
        type Closer =
            std::rc::Rc<std::cell::RefCell<Option<(std::thread::JoinHandle<Option<Slot>>, bool)>>>;
        // At the turn's lookup, close the socket from another thread. The
        // close cannot finish there, so the wait always runs out; one that
        // could would finish at once. Keeps whether it finished there, and
        // what the slot held once it had.
        fn close_at_lookup(socket: SocketHandle, entry: Arc<SocketEntry>) -> Closer {
            let closer = Closer::default();
            let kept = std::rc::Rc::clone(&closer);
            AT_CLOSE_CHECK.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    let (done, finished) = std::sync::mpsc::channel();
                    let thread = std::thread::spawn(move || {
                        super::super::remove(socket);
                        let seen = entry.opts.lock().receive.clone();
                        let _ = done.send(());
                        seen
                    });
                    let in_lookup = finished.recv_timeout(Duration::from_millis(200)).is_ok();
                    *kept.borrow_mut() = Some((thread, in_lookup));
                }));
            });
            closer
        }
        let waiting_pid = ProcessId::new(8);
        let check = |closer: Closer, turn: &str| {
            let (thread, in_lookup) = closer
                .borrow_mut()
                .take()
                .expect("the turn looked its handle up");
            let seen = thread.join().unwrap();
            assert!(!in_lookup, "{turn}: the close finished during the lookup");
            assert!(
                matches!(&seen, Some(Slot::Parked(receive)) if receive.pid == waiting_pid),
                "{turn}: the close found {seen:?}"
            );
        };

        let (socket, _peer) = connected();
        let entry = entry(socket);
        super::super::restore_recv_buffer(socket, b"ab");
        let (process, mut otp) = process();
        let first = read_turn(socket, PID);
        let (result, bytes) = first_read(socket, ReceiveKind::Exact(4));
        assert!(result.is_none());
        let (other, mut other_otp) = process_with(waiting_pid);
        queue(socket, &other, &mut other_otp, ReceiveKind::Available, None);
        let closer = close_at_lookup(socket, Arc::clone(&entry));
        let answer = first.park(
            &process,
            &mut otp,
            Receive::new(PID, ReceiveKind::Exact(4), bytes, None),
        );
        assert!(
            matches!(answer, Some(IoResult::Interrupted)),
            "the call's turn answered {answer:?}"
        );
        check(closer, "after the call's turn");

        let (socket, mut peer) = connected();
        let entry = super::super::get_entry(socket).unwrap();
        let (process, mut otp) = process_with(PID);
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"", None),
        );
        peer.write_all(b"ab").unwrap();
        settle();
        let (other, other_otp) = process_with(waiting_pid);
        let other_otp = std::rc::Rc::new(std::cell::RefCell::new(other_otp));
        let (waiting, waiting_otp) = (Arc::clone(&other), std::rc::Rc::clone(&other_otp));
        AFTER_SOURCE_READ.with(|hooks| {
            let mut hooks = hooks.borrow_mut();
            hooks.push_back(Box::new(|| {}));
            // The worker's second read found nothing more; a call comes.
            hooks.push_back(Box::new(move || {
                queue(
                    socket,
                    &waiting,
                    &mut waiting_otp.borrow_mut(),
                    ReceiveKind::Available,
                    None,
                );
            }));
        });
        let closer = close_at_lookup(socket, Arc::clone(&entry));
        let answer = resume(&process, &mut otp, PID);
        assert!(
            matches!(answer, Some(IoResult::Interrupted)),
            "the worker's turn answered {answer:?}"
        );
        check(closer, "after a worker's turn");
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
        let entry = entry(socket);
        reset_by_peer(peer);
        super::super::remove(socket);
        assert!(matches!(closed_or_reset(socket, &entry, IoResult::Closed),
            IoResult::Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset));
    }

    // Goal: a reset that a send beside the receive consumed is the receive's
    // answer once the bytes queued before it are read, and only once.
    #[test]
    fn a_reset_a_send_consumed_is_answered_after_the_queued_bytes() {
        use std::io::Write;
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_reset_a_send_consumed_is_answered_after_the_queued_bytes",
        ) else {
            return;
        };
        let entry = entry(socket);
        peer.write_all(b"ab").unwrap();
        drop(peer);
        settle();
        entry.reset_written(true);
        let mut parked = receive(ReceiveKind::Available, b"", None);
        assert!(matches!(read(socket, &entry, &mut parked),
            Progress::Done(IoResult::OkBytes(bytes)) if bytes == b"ab"));
        let mut parked = receive(ReceiveKind::Available, b"", None);
        assert!(matches!(read(socket, &entry, &mut parked),
            Progress::Done(IoResult::Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset));
        let mut parked = receive(ReceiveKind::Available, b"", None);
        assert!(
            matches!(
                read(socket, &entry, &mut parked),
                Progress::Done(IoResult::Closed)
            ),
            "the reset is answered once"
        );
    }

    // Goal: the reset a send consumed is the answer of an exact receive too,
    // and of a signalled worker's read of the same socket; it is taken once.
    #[test]
    fn a_consumed_reset_is_an_exact_receives_answer() {
        let Some((socket, peer)) =
            pair("socket::passive_read::tests::a_consumed_reset_is_an_exact_receives_answer")
        else {
            return;
        };
        let entry = entry(socket);
        drop(peer);
        settle();
        entry.reset_written(true);
        let mut parked = receive(ReceiveKind::Exact(4), b"ab", None);
        assert!(matches!(read(socket, &entry, &mut parked),
            Progress::Done(IoResult::Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset));
        let mut parked = receive(ReceiveKind::Exact(4), b"ab", None);
        assert!(
            matches!(
                read(socket, &entry, &mut parked),
                Progress::Done(IoResult::Closed)
            ),
            "the reset is answered once"
        );
    }

    // Goal (review of the parked-send change): a reset a send consumed is the
    // answer of the next real receive after a short read, of the reactor's own
    // read, and of a line or exact read, each taking it once. As a kernel
    // reset does, it leaves the socket open: the end of the stream follows on
    // the receive after it and closes the socket then.
    #[test]
    fn a_consumed_reset_is_the_answer_of_the_next_inline_and_reactor_reads() {
        for path in [ReadPath::Inline, ReadPath::Resumed] {
            for (kind, queued) in [
                (ReceiveKind::Available, &b"ab"[..]),
                (ReceiveKind::Exact(2), b"ab"),
                (ReceiveKind::Line, b"ab\n"),
            ] {
                let Some((socket, mut peer)) = pair("socket::passive_read::tests::a_consumed_reset_is_the_answer_of_the_next_inline_and_reactor_reads") else {
                    return;
                };
                let entry = entry(socket);
                peer.write_all(queued).unwrap();
                drop(peer);
                settle();
                entry.reset_written(true);
                let mut buf = Vec::new();
                let first = crate::socket::try_receive(socket, kind, &mut buf, None, false, path);
                assert!(
                    matches!(first, Some(IoResult::OkBytes(ref bytes)) if bytes == queued),
                    "the queued bytes come first"
                );
                let reset = crate::socket::try_receive(socket, kind, &mut buf, None, false, path);
                assert!(
                    matches!(reset, Some(IoResult::Err(ref e)) if e.kind() == std::io::ErrorKind::ConnectionReset)
                );
                assert!(
                    crate::socket::get_entry(socket).is_some(),
                    "the reset leaves the socket open"
                );
                let end = crate::socket::try_receive(socket, kind, &mut buf, None, false, path);
                assert!(
                    matches!(end, Some(IoResult::Closed) | Some(IoResult::Err(_))),
                    "the end of the stream follows"
                );
                assert!(
                    crate::socket::get_entry(socket).is_none(),
                    "and closes the socket"
                );
                crate::socket::remove(socket);
            }
        }
    }

    // Goal (review of the rebase onto main): an active reader that met the end
    // first must not hide a reset a send's write consumed; the receive answers
    // it before the end, whichever read path takes it.
    #[test]
    fn an_ended_active_reader_does_not_hide_a_consumed_reset() {
        for path in [ReadPath::Inline, ReadPath::Resumed] {
            for kind in [
                ReceiveKind::Available,
                ReceiveKind::Exact(2),
                ReceiveKind::Line,
            ] {
                let Some((socket, _peer)) = pair("socket::passive_read::tests::an_ended_active_reader_does_not_hide_a_consumed_reset") else {
                    return;
                };
                let entry = entry(socket);
                entry.opts.lock().active_read_ended = true;
                entry.reset_written(true);
                let mut buf = Vec::new();
                let reset = crate::socket::try_receive(socket, kind, &mut buf, None, false, path);
                assert!(
                    matches!(reset, Some(IoResult::Err(ref e)) if e.kind() == std::io::ErrorKind::ConnectionReset),
                    "the reset comes before the end"
                );
                assert!(
                    crate::socket::get_entry(socket).is_some(),
                    "the reset leaves the socket open"
                );
                let end = crate::socket::try_receive(socket, kind, &mut buf, None, false, path);
                // An exact receive resumed by a worker reports the short end as
                // `UnexpectedEof`; every other path answers the closed end.
                let exact_resumed =
                    matches!(kind, ReceiveKind::Exact(_)) && !matches!(path, ReadPath::Inline);
                if exact_resumed {
                    assert!(
                        matches!(end, Some(IoResult::Err(ref e)) if e.kind() == std::io::ErrorKind::UnexpectedEof),
                        "the short end follows"
                    );
                } else {
                    assert!(
                        matches!(end, Some(IoResult::Closed)),
                        "the closed end follows"
                    );
                }
                assert!(
                    crate::socket::get_entry(socket).is_none(),
                    "and closes the socket"
                );
                crate::socket::remove(socket);
            }
        }
    }

    // Goal (review of the parked-send change): a reader that reaches the end of
    // stream while a send's write is in progress waits for the write's verdict,
    // so a reset the write consumed is never missed.
    #[test]
    fn a_reader_at_the_end_waits_for_a_write_in_progress_to_publish_its_reset() {
        let Some((socket, _peer)) = pair("socket::passive_read::tests::a_reader_at_the_end_waits_for_a_write_in_progress_to_publish_its_reset") else {
            return;
        };
        let entry = entry(socket);
        entry.reset_writing();
        let reader = {
            let entry = Arc::clone(&entry);
            std::thread::spawn(move || entry.take_reset())
        };
        // The reader has entered the check and is waiting on the write.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while entry.reset_waits.load(Ordering::SeqCst) == 0 {
            assert!(
                std::time::Instant::now() < end,
                "the reader never reached the check"
            );
            std::thread::yield_now();
        }
        assert!(
            !reader.is_finished(),
            "the reader answered before the write published"
        );
        entry.reset_written(true);
        assert!(
            reader.join().unwrap(),
            "the reset the write consumed is the reader's"
        );
        assert!(!entry.take_reset(), "taken once");
    }

    #[test]
    fn bytes_in_the_socket_buffer_make_the_park_ready_at_once() {
        let Some((socket, _peer)) = pair(
            "socket::passive_read::tests::bytes_in_the_socket_buffer_make_the_park_ready_at_once",
        ) else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(8), b"", None),
        );
        assert_eq!(
            process.io_ready.load(Ordering::SeqCst),
            0,
            "an empty buffer waits for readiness"
        );
        release(otp.parked_recv.take(), PID);
        super::super::restore_recv_buffer(socket, b"handed back");
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(8), b"", None),
        );
        assert_eq!(process.io_ready.load(Ordering::SeqCst), READY);
        let result = resume(&process, &mut otp, PID);
        assert!(matches!(result, Some(IoResult::OkBytes(b)) if b == b"handed b"));
        super::super::remove(socket);
    }

    fn buffered(handle: SocketHandle) -> Vec<u8> {
        super::super::with_entry_opts(handle, |opts| {
            opts.recv_buffer.lock().iter().copied().collect()
        })
        .unwrap()
    }

    /// A receive's call: its first read, at once.
    fn first_read(handle: SocketHandle, kind: ReceiveKind) -> (Option<IoResult>, Vec<u8>) {
        let mut bytes = Vec::new();
        let result =
            super::super::try_receive(handle, kind, &mut bytes, None, false, ReadPath::Inline);
        (result, bytes)
    }

    /// A call's own read, the one `try_receive` makes, that runs `at_end`
    /// once its source read meets the peer's end and before the end closes
    /// the socket: `try_receive` has no point between the two.
    fn first_read_pausing_at_the_end(
        handle: SocketHandle,
        kind: ReceiveKind,
        at_end: impl FnOnce(),
    ) -> Option<IoResult> {
        let mut at_end = Some(at_end);
        let mut bytes = Vec::new();
        super::super::tcp::receive(
            handle,
            kind,
            &mut bytes,
            None,
            false,
            ReadPath::Inline,
            |chunk, packet| {
                let read = super::super::recv_into_with_packet(handle, chunk, packet);
                if matches!(read, Ok(0)) {
                    if let Some(at_end) = at_end.take() {
                        at_end()
                    }
                }
                read
            },
        )
    }

    /// Claim the slot for a call that reads now.
    fn read_turn(socket: SocketHandle, pid: ProcessId) -> Claim {
        match claim(socket, pid, None) {
            Some(Turn::Read(claim)) => claim,
            _ => panic!("the slot was not free to read"),
        }
    }

    /// A call by `process` that finds a receive reading: it waits for the
    /// slot, suspended.
    fn queue(
        socket: SocketHandle,
        process: &Arc<ProcessEntry>,
        otp: &mut OtpProcessState,
        kind: ReceiveKind,
        deadline: Option<Instant>,
    ) {
        let pid = process.lock_for_runtime().id;
        let waiter = Waiter {
            process,
            otp,
            kind,
            deadline,
        };
        assert!(matches!(
            claim(socket, pid, Some(waiter)),
            Some(Turn::Queued)
        ));
    }

    fn woken(process: &ProcessEntry) -> bool {
        process.io_ready.load(Ordering::SeqCst) == READY
    }

    /// A worker's pickup of the process, with the flag that woke it, as the
    /// scheduler takes it.
    fn pick(process: &Arc<ProcessEntry>, otp: &mut OtpProcessState) -> Option<IoResult> {
        let pid = process.lock_for_runtime().id;
        pick_up(
            process,
            otp,
            pid,
            process.io_ready.swap(0, Ordering::SeqCst),
        )
    }

    // Goal: a newer receive takes the slot from a parked one, as the newer
    // call runs: the parked prefix goes to the front of the socket's buffer,
    // for the newer receive's first read, and the parked receive's worker
    // answers `{error, eintr}` without reading.
    #[test]
    fn a_newer_receive_displaces_a_parked_one_and_reads_its_prefix_first() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_newer_receive_displaces_a_parked_one_and_reads_its_prefix_first",
        ) else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"ab", None),
        );
        peer.write_all(b"cdef").unwrap();
        settle();
        let newer = ProcessId::new(8);
        let (other, mut other_otp) = process_with(newer);
        let claim = read_turn(socket, newer);
        assert!(matches!(slot(socket), Some(Slot::Reading { pid, .. }) if pid == newer));
        assert_eq!(buffered(socket), b"ab");
        let (result, bytes) = first_read(socket, ReceiveKind::Exact(4));
        assert!(result.is_none());
        assert_eq!(bytes, b"ab");
        assert!(claim
            .park(
                &other,
                &mut other_otp,
                Receive::new(newer, ReceiveKind::Exact(4), bytes, None)
            )
            .is_none());
        assert!(matches!(
            resume(&process, &mut otp, PID),
            Some(IoResult::Interrupted)
        ));
        assert!(otp.parked_recv.is_none());
        assert!(
            matches!(resume(&other, &mut other_otp, newer), Some(IoResult::OkBytes(b)) if b == b"abcd")
        );
        assert!(slot(socket).is_none());
        assert!(
            matches!(first_read(socket, ReceiveKind::Available).0, Some(IoResult::OkBytes(b)) if b == b"ef")
        );
        super::super::remove(socket);
    }

    // Goal: the schedule that once reversed stream order. A newer receive
    // reads "ab" at its call and pauses before it parks; the receive it
    // displaced, signalled before, runs on its worker meanwhile. That one
    // answers `{error, eintr}` and reads nothing, so the "cd" the peer sent in
    // the pause follows "ab" in the newer receive, and the rest stays on the
    // socket.
    #[test]
    fn a_displaced_receive_reads_nothing_while_the_newer_one_pauses() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_displaced_receive_reads_nothing_while_the_newer_one_pauses",
        ) else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"", None),
        );
        peer.write_all(b"ab").unwrap();
        settle();
        let newer = ProcessId::new(8);
        let (other, mut other_otp) = process_with(newer);
        let claim = read_turn(socket, newer);
        let (result, bytes) = first_read(socket, ReceiveKind::Exact(4));
        assert!(result.is_none());
        assert_eq!(bytes, b"ab");
        peer.write_all(b"cdef").unwrap();
        settle();
        assert!(matches!(
            resume(&process, &mut otp, PID),
            Some(IoResult::Interrupted)
        ));
        assert!(
            buffered(socket).is_empty(),
            "the displaced receive read nothing"
        );
        assert!(claim
            .park(
                &other,
                &mut other_otp,
                Receive::new(newer, ReceiveKind::Exact(4), bytes, None)
            )
            .is_none());
        assert!(
            matches!(resume(&other, &mut other_otp, newer), Some(IoResult::OkBytes(b)) if b == b"abcd")
        );
        assert!(
            matches!(first_read(socket, ReceiveKind::Available).0, Some(IoResult::OkBytes(b)) if b == b"ef")
        );
        super::super::remove(socket);
    }

    // Goal: a call during a worker's read turn does not wait on the caller's
    // thread. A zero timeout finds the slot busy; any other call is queued
    // at once and its process suspended. The turn that finds nothing more
    // gives the waiting call the slot, with the bytes it had read at the
    // front of the buffer and nothing else there, answers `{error, eintr}`,
    // and wakes the waiting call, which reads them first.
    #[test]
    fn a_call_during_a_worker_read_waits_suspended_and_reads_its_bytes_first() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_call_during_a_worker_read_waits_suspended_and_reads_its_bytes_first",
        ) else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"", None),
        );
        peer.write_all(b"ab").unwrap();
        settle();
        let newer = ProcessId::new(8);
        let (other, other_otp) = process_with(newer);
        let other_otp = std::rc::Rc::new(std::cell::RefCell::new(other_otp));
        let (waiting, waiting_otp) = (Arc::clone(&other), std::rc::Rc::clone(&other_otp));
        AFTER_SOURCE_READ.with(|hooks| {
            // The worker's first read took "ab"; the newer calls come now.
            hooks.borrow_mut().push_back(Box::new(move || {
                assert!(
                    matches!(claim(socket, newer, None), Some(Turn::Busy)),
                    "a zero timeout does not wait"
                );
                queue(
                    socket,
                    &waiting,
                    &mut waiting_otp.borrow_mut(),
                    ReceiveKind::Exact(4),
                    None,
                );
                assert!(
                    waiting_otp.borrow().parked_recv.is_some(),
                    "the caller is suspended on the socket"
                );
                assert!(!woken(&waiting));
            }));
        });
        assert!(matches!(
            resume(&process, &mut otp, PID),
            Some(IoResult::Interrupted)
        ));
        assert!(otp.parked_recv.is_none());
        assert_eq!(
            buffered(socket),
            b"ab",
            "the unfinished receive's bytes, and nothing else, lead the buffer"
        );
        assert!(matches!(slot(socket), Some(Slot::Parked(receive)) if receive.pid == newer));
        assert!(woken(&other), "the end of the turn wakes the waiting call");
        peer.write_all(b"cdef").unwrap();
        settle();
        let mut other_otp = other_otp.borrow_mut();
        assert!(
            matches!(resume(&other, &mut other_otp, newer), Some(IoResult::OkBytes(b)) if b == b"abcd")
        );
        assert!(
            matches!(first_read(socket, ReceiveKind::Available).0, Some(IoResult::OkBytes(b)) if b == b"ef")
        );
        super::super::remove(socket);
    }

    // Goal: a turn that answers its receive hands the slot to the call that
    // waited during it, which reads what follows. The handoff is not
    // readiness: with nothing in the socket's buffer the call parks for the
    // reactor's signal, and a pickup before it reads nothing.
    #[test]
    fn a_turn_that_answers_hands_the_slot_to_the_waiting_call() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_turn_that_answers_hands_the_slot_to_the_waiting_call",
        ) else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"", None),
        );
        peer.write_all(b"ab").unwrap();
        settle();
        let mut tail = peer.try_clone().unwrap();
        let newer = ProcessId::new(8);
        let (other, other_otp) = process_with(newer);
        let other_otp = std::rc::Rc::new(std::cell::RefCell::new(other_otp));
        let (waiting, waiting_otp) = (Arc::clone(&other), std::rc::Rc::clone(&other_otp));
        AFTER_SOURCE_READ.with(|hooks| {
            // The worker's first read took "ab"; the next call comes, and
            // "cd" ends this turn's receive.
            hooks.borrow_mut().push_back(Box::new(move || {
                queue(
                    socket,
                    &waiting,
                    &mut waiting_otp.borrow_mut(),
                    ReceiveKind::Available,
                    None,
                );
                tail.write_all(b"cdef").unwrap();
                settle();
            }));
        });
        assert!(
            matches!(resume(&process, &mut otp, PID), Some(IoResult::OkBytes(b)) if b == b"abcd")
        );
        assert!(matches!(slot(socket), Some(Slot::Parked(receive)) if receive.pid == newer));
        assert!(!woken(&other), "waits for the reactor's signal");
        let mut other_otp = other_otp.borrow_mut();
        assert!(pick(&other, &mut other_otp).is_none());
        assert!(
            matches!(resume(&other, &mut other_otp, newer), Some(IoResult::OkBytes(b)) if b == b"ef")
        );
        assert!(slot(socket).is_none());
        super::super::remove(socket);
    }

    // Goal: a call that reads at its call keeps the slot through that read.
    // A call meanwhile waits; the first call's park then gives way to it and
    // answers `{error, eintr}` at once, its bytes first in the buffer, which
    // make the waiting call ready. A call that answers at once also gives the
    // slot to the one waiting, which parks for readiness on an empty socket.
    #[test]
    fn a_calls_own_read_hands_the_slot_to_the_call_that_waited() {
        let Some((socket, _peer)) = pair(
            "socket::passive_read::tests::a_calls_own_read_hands_the_slot_to_the_call_that_waited",
        ) else {
            return;
        };
        super::super::restore_recv_buffer(socket, b"ab");
        let (process, mut otp) = process();
        let first = read_turn(socket, PID);
        let (result, bytes) = first_read(socket, ReceiveKind::Exact(4));
        assert!(result.is_none());
        let newer = ProcessId::new(8);
        let (other, mut other_otp) = process_with(newer);
        queue(socket, &other, &mut other_otp, ReceiveKind::Exact(2), None);
        let answer = first.park(
            &process,
            &mut otp,
            Receive::new(PID, ReceiveKind::Exact(4), bytes, None),
        );
        assert!(matches!(answer, Some(IoResult::Interrupted)));
        assert!(otp.parked_recv.is_none());
        assert!(woken(&other));
        assert!(
            matches!(resume(&other, &mut other_otp, newer), Some(IoResult::OkBytes(b)) if b == b"ab")
        );
        let answered = read_turn(socket, PID);
        let (other, mut other_otp) = process_with(newer);
        queue(socket, &other, &mut other_otp, ReceiveKind::Available, None);
        drop(answered);
        assert!(matches!(slot(socket), Some(Slot::Parked(receive)) if receive.pid == newer));
        assert!(!woken(&other));
        super::super::remove(socket);
    }

    // Goal: a third call takes the place of the one waiting; that one is woken
    // and answers `{error, eintr}` without reading, and the third gets the
    // slot when the turn ends.
    #[test]
    fn a_newer_call_takes_the_place_of_one_waiting() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::a_newer_call_takes_the_place_of_one_waiting")
        else {
            return;
        };
        super::super::restore_recv_buffer(socket, b"xy");
        let reading = read_turn(socket, PID);
        let (second, mut second_otp) = process_with(ProcessId::new(8));
        queue(
            socket,
            &second,
            &mut second_otp,
            ReceiveKind::Available,
            None,
        );
        let (third, mut third_otp) = process_with(ProcessId::new(9));
        queue(socket, &third, &mut third_otp, ReceiveKind::Available, None);
        assert!(woken(&second));
        assert!(!woken(&third));
        assert!(matches!(
            resume(&second, &mut second_otp, ProcessId::new(8)),
            Some(IoResult::Interrupted)
        ));
        assert!(second_otp.parked_recv.is_none());
        assert_eq!(buffered(socket), b"xy", "the replaced call read nothing");
        drop(reading);
        assert!(woken(&third));
        assert!(
            matches!(resume(&third, &mut third_otp, ProcessId::new(9)), Some(IoResult::OkBytes(b)) if b == b"xy")
        );
        super::super::remove(socket);
    }

    // Goal: a call whose deadline passes while it waits for the slot reads
    // nothing, and its answer is the timeout, decided when its wait ends and
    // not changed after: by the turn's end, before bytes or an end of stream
    // that came after its deadline, which stay for the next receive, and by a
    // newer call taking its place, which otherwise answers `{error, eintr}`.
    // The test's clock reaches each call's deadline after it queued.
    #[test]
    fn a_call_past_its_deadline_while_waiting_reads_nothing() {
        let Some((socket, peer)) = pair(
            "socket::passive_read::tests::a_call_past_its_deadline_while_waiting_reads_nothing",
        ) else {
            return;
        };
        let reading = read_turn(socket, PID);
        let newer = ProcessId::new(8);
        let (other, mut other_otp) = process_with(newer);
        let deadline = Instant::now() + Duration::from_secs(3600);
        queue(
            socket,
            &other,
            &mut other_otp,
            ReceiveKind::Available,
            Some(deadline),
        );
        set_clock(Some(deadline));
        let mut late = peer.try_clone().unwrap();
        late.write_all(b"late").unwrap();
        settle();
        drop(reading);
        assert!(
            slot(socket).is_none(),
            "the turn's end answered it and left the slot free"
        );
        let claimed = read_turn(socket, PID);
        assert!(matches!(
            pick(&other, &mut other_otp),
            Some(IoResult::Timeout)
        ));
        assert!(other_otp.parked_recv.is_none());
        drop(claimed);
        assert!(
            matches!(first_read(socket, ReceiveKind::Available).0, Some(IoResult::OkBytes(b)) if b == b"late")
        );

        let reading = read_turn(socket, PID);
        let (other, mut other_otp) = process_with(newer);
        set_clock(None);
        let deadline = Instant::now() + Duration::from_secs(3600);
        queue(
            socket,
            &other,
            &mut other_otp,
            ReceiveKind::Available,
            Some(deadline),
        );
        set_clock(Some(deadline));
        drop(peer);
        drop(late);
        settle();
        drop(reading);
        assert!(matches!(
            pick(&other, &mut other_otp),
            Some(IoResult::Timeout)
        ));
        assert!(matches!(
            first_read(socket, ReceiveKind::Available).0,
            Some(IoResult::Closed)
        ));

        // The end closed the socket, under the default exit_on_close.
        let (socket, _peer) = connected();
        let reading = read_turn(socket, PID);
        let (other, mut other_otp) = process_with(newer);
        set_clock(None);
        let deadline = Instant::now() + Duration::from_secs(3600);
        queue(
            socket,
            &other,
            &mut other_otp,
            ReceiveKind::Available,
            Some(deadline),
        );
        set_clock(Some(deadline));
        let (on_time, mut on_time_otp) = process_with(ProcessId::new(9));
        queue(
            socket,
            &on_time,
            &mut on_time_otp,
            ReceiveKind::Available,
            None,
        );
        let (third, mut third_otp) = process_with(ProcessId::new(10));
        queue(socket, &third, &mut third_otp, ReceiveKind::Available, None);
        assert!(matches!(
            pick(&other, &mut other_otp),
            Some(IoResult::Timeout)
        ));
        assert!(matches!(
            pick(&on_time, &mut on_time_otp),
            Some(IoResult::Interrupted)
        ));
        set_clock(None);
        drop(reading);
        super::super::remove(socket);
    }

    // Goal: a call a newer one takes the place of before its deadline answers
    // `{error, eintr}`, decided when it was replaced, even when its wake comes
    // only after its deadline. The test's clock holds the queue and the
    // replacement before the deadline; the wake comes after it by any clock.
    #[test]
    fn a_call_replaced_on_time_answers_eintr_however_late_its_wake() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::a_call_replaced_on_time_answers_eintr_however_late_its_wake")
        else {
            return;
        };
        let reading = read_turn(socket, PID);
        let (other, mut other_otp) = process_with(ProcessId::new(8));
        let start = Instant::now();
        let deadline = start + Duration::from_millis(5);
        set_clock(Some(start));
        queue(
            socket,
            &other,
            &mut other_otp,
            ReceiveKind::Available,
            Some(deadline),
        );
        BEFORE_WAKE.with(|hook| {
            hook.set(Some(|| {
                set_clock(None);
                std::thread::sleep(Duration::from_millis(10));
            }))
        });
        let (newer, mut newer_otp) = process_with(ProcessId::new(9));
        queue(socket, &newer, &mut newer_otp, ReceiveKind::Available, None);
        assert!(BEFORE_WAKE.with(|hook| hook.take()).is_none());
        assert!(reached(Some(deadline)), "the wake came after the deadline");
        assert!(matches!(
            pick(&other, &mut other_otp),
            Some(IoResult::Interrupted)
        ));
        drop(reading);
        super::super::remove(socket);
    }

    // Goal: a call that reaches a busy slot past its own deadline cannot
    // wait, so it is `Busy`, which its caller answers as the timeout, and it
    // does not take the place of the call waiting there. That call is not
    // woken, and it takes the turn and the bytes when the read ends.
    #[test]
    fn a_call_past_its_deadline_at_a_busy_slot_leaves_the_call_waiting_its_turn() {
        let Some((socket, _peer)) = pair(
            "socket::passive_read::tests::a_call_past_its_deadline_at_a_busy_slot_leaves_the_call_waiting_its_turn",
        ) else {
            return;
        };
        super::super::restore_recv_buffer(socket, b"xy");
        let reading = read_turn(socket, PID);
        let waiting_pid = ProcessId::new(8);
        let (waiting, mut waiting_otp) = process_with(waiting_pid);
        queue(
            socket,
            &waiting,
            &mut waiting_otp,
            ReceiveKind::Available,
            Some(Instant::now() + Duration::from_secs(3600)),
        );
        let late_pid = ProcessId::new(9);
        let (late, mut late_otp) = process_with(late_pid);
        let waiter = Waiter {
            process: &late,
            otp: &mut late_otp,
            kind: ReceiveKind::Available,
            deadline: Some(Instant::now()),
        };
        assert!(
            matches!(claim(socket, late_pid, Some(waiter)), Some(Turn::Busy)),
            "it cannot wait"
        );
        assert!(late_otp.parked_recv.is_none());
        assert!(!woken(&waiting), "the call waiting keeps its place");
        assert!(
            matches!(slot(socket), Some(Slot::Reading { next: Some(next), .. }) if next.receive.pid == waiting_pid)
        );
        drop(reading);
        assert!(
            woken(&waiting),
            "it takes the turn, with the bytes in the buffer"
        );
        assert!(
            matches!(resume(&waiting, &mut waiting_otp, waiting_pid), Some(IoResult::OkBytes(b)) if b == b"xy")
        );
        super::super::remove(socket);
    }

    // Goal: a call whose deadline passes while it waits does not take the turn
    // from the read ahead of it. A worker's turn that finds nothing more, with
    // no reactor to answer the call first, keeps its bytes and parks; the call
    // answers the timeout, and the parked receive reads the rest. The test's
    // clock reaches the call's deadline after it queued.
    #[test]
    fn a_turn_keeps_its_receive_when_the_call_waiting_is_past_its_deadline() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_turn_keeps_its_receive_when_the_call_waiting_is_past_its_deadline",
        ) else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(4), b"", None),
        );
        peer.write_all(b"ab").unwrap();
        settle();
        let newer = ProcessId::new(8);
        let (other, other_otp) = process_with(newer);
        let other_otp = std::rc::Rc::new(std::cell::RefCell::new(other_otp));
        let (waiting, waiting_otp) = (Arc::clone(&other), std::rc::Rc::clone(&other_otp));
        AFTER_SOURCE_READ.with(|hooks| {
            hooks.borrow_mut().push_back(Box::new(move || {
                let deadline = Instant::now() + Duration::from_secs(3600);
                queue(
                    socket,
                    &waiting,
                    &mut waiting_otp.borrow_mut(),
                    ReceiveKind::Available,
                    Some(deadline),
                );
                set_clock(Some(deadline));
            }));
        });
        assert!(resume(&process, &mut otp, PID).is_none(), "the turn parks");
        set_clock(None);
        assert!(otp.parked_recv.is_some());
        assert!(
            matches!(slot(socket), Some(Slot::Parked(receive)) if receive.pid == PID && receive.bytes == b"ab")
        );
        assert!(buffered(socket).is_empty());
        assert!(matches!(
            pick(&other, &mut other_otp.borrow_mut()),
            Some(IoResult::Timeout)
        ));
        peer.write_all(b"cd").unwrap();
        settle();
        assert!(
            matches!(resume(&process, &mut otp, PID), Some(IoResult::OkBytes(b)) if b == b"abcd")
        );
        super::super::remove(socket);
    }

    // Goal: the same at a call's own read: its park keeps its bytes when the
    // call that came during the read is past its deadline, which answers the
    // timeout. The test's clock reaches the deadline after the call queued.
    #[test]
    fn a_calls_park_keeps_its_receive_when_the_call_waiting_is_past_its_deadline() {
        let Some((socket, mut peer)) = pair(
            "socket::passive_read::tests::a_calls_park_keeps_its_receive_when_the_call_waiting_is_past_its_deadline",
        ) else {
            return;
        };
        super::super::restore_recv_buffer(socket, b"ab");
        let (process, mut otp) = process();
        let first = read_turn(socket, PID);
        let (result, bytes) = first_read(socket, ReceiveKind::Exact(4));
        assert!(result.is_none());
        let (other, mut other_otp) = process_with(ProcessId::new(8));
        let deadline = Instant::now() + Duration::from_secs(3600);
        queue(
            socket,
            &other,
            &mut other_otp,
            ReceiveKind::Available,
            Some(deadline),
        );
        set_clock(Some(deadline));
        assert!(first
            .park(
                &process,
                &mut otp,
                Receive::new(PID, ReceiveKind::Exact(4), bytes, None)
            )
            .is_none());
        set_clock(None);
        assert!(
            matches!(slot(socket), Some(Slot::Parked(receive)) if receive.pid == PID && receive.bytes == b"ab")
        );
        assert!(matches!(
            pick(&other, &mut other_otp),
            Some(IoResult::Timeout)
        ));
        peer.write_all(b"cd").unwrap();
        settle();
        assert!(
            matches!(resume(&process, &mut otp, PID), Some(IoResult::OkBytes(b)) if b == b"abcd")
        );
        super::super::remove(socket);
    }

    // Goal: the reactor's timer takes a call still waiting at its deadline
    // out of the wait, for the timeout, while the turn ahead keeps reading;
    // the turn then parks as if no call had come. Before the deadline, or for
    // a call that already left, the timer does nothing. The test's clock puts
    // each check before or at the deadline.
    #[test]
    fn a_waiting_call_at_its_deadline_leaves_the_wait() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::a_waiting_call_at_its_deadline_leaves_the_wait")
        else {
            return;
        };
        let entry = entry(socket);
        let reading = read_turn(socket, PID);
        assert!(expire_wait(&entry).is_none(), "no call waits");
        let (other, mut other_otp) = process_with(ProcessId::new(8));
        let deadline = Instant::now() + Duration::from_secs(3600);
        queue(
            socket,
            &other,
            &mut other_otp,
            ReceiveKind::Available,
            Some(deadline),
        );
        set_clock(Some(deadline - Duration::from_millis(1)));
        assert!(expire_wait(&entry).is_none(), "before its deadline");
        set_clock(Some(deadline));
        let waiting = expire_wait(&entry).expect("the call waited until its deadline");
        set_clock(None);
        waiting.wake();
        assert!(matches!(slot(socket), Some(Slot::Reading { pid, next: None }) if pid == PID));
        assert!(matches!(
            pick(&other, &mut other_otp),
            Some(IoResult::Timeout)
        ));
        assert!(expire_wait(&entry).is_none(), "the call already left");
        let (process, mut otp) = process();
        assert!(reading
            .park(
                &process,
                &mut otp,
                receive(ReceiveKind::Available, b"", None)
            )
            .is_none());
        assert!(matches!(slot(socket), Some(Slot::Parked(receive)) if receive.pid == PID));
        super::super::remove(socket);
    }

    // Goal: a call killed while it waits for the slot leaves the wait; the
    // turn ahead of it then parks as if no call had come.
    #[test]
    fn a_killed_waiting_call_leaves_the_turn_to_park() {
        let Some((socket, _peer)) =
            pair("socket::passive_read::tests::a_killed_waiting_call_leaves_the_turn_to_park")
        else {
            return;
        };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Line, b"", None),
        );
        super::super::restore_recv_buffer(socket, b"par");
        let newer = ProcessId::new(8);
        let (other, other_otp) = process_with(newer);
        let other_otp = std::rc::Rc::new(std::cell::RefCell::new(other_otp));
        let (waiting, waiting_otp) = (Arc::clone(&other), std::rc::Rc::clone(&other_otp));
        AFTER_SOURCE_READ.with(|hooks| {
            hooks.borrow_mut().push_back(Box::new(move || {
                queue(
                    socket,
                    &waiting,
                    &mut waiting_otp.borrow_mut(),
                    ReceiveKind::Line,
                    None,
                );
                abandon(waiting_otp.borrow_mut().parked_recv.take(), newer);
            }));
        });
        assert!(
            resume(&process, &mut otp, PID).is_none(),
            "no line yet: it parks"
        );
        assert!(
            matches!(slot(socket), Some(Slot::Parked(receive)) if receive.pid == PID && receive.bytes == b"par")
        );
        assert!(!woken(&other));
        super::super::remove(socket);
    }

    fn process_with(pid: ProcessId) -> (Arc<ProcessEntry>, OtpProcessState) {
        let process = Arc::new(ProcessEntry::new(crate::process::Process::new(pid)));
        (process, OtpProcessState::default())
    }

    #[test]
    fn a_killed_line_reader_leaves_its_prefix_and_releases_the_registration() {
        let Some((socket, _peer)) = pair("socket::passive_read::tests::a_killed_line_reader_leaves_its_prefix_and_releases_the_registration") else { return };
        let (process, mut otp) = process();
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Line, b"half", None),
        );
        assert!(slot(socket).is_some());
        // Another process's exit leaves the receive where it is.
        abandon(otp.parked_recv.clone(), ProcessId::new(8));
        assert!(slot(socket).is_some());
        abandon(otp.parked_recv.take(), PID);
        assert_eq!(drain_buffer(socket), b"half");
        assert!(slot(socket).is_none());
        // An exact reader's prefix is dropped, as the reactor's cancel does today.
        start_on(
            &process,
            &mut otp,
            socket,
            receive(ReceiveKind::Exact(9), b"gone", None),
        );
        abandon(otp.parked_recv.take(), PID);
        assert!(drain_buffer(socket).is_empty());
        assert!(slot(socket).is_none());
        super::super::remove(socket);
    }
}
