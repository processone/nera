//! Readiness waits for UDP sockets.
//!
//! A process that finds no datagram queued (or no room to send) parks here
//! instead of holding a worker or polling on a timer: one thread polls every
//! waited-on socket and wakes the process when it is ready, when its deadline
//! passes, or when the socket is closed. The wait protocol, deadlines and
//! cancellation are shared by every platform; `sys` is the only part that
//! differs, one level-triggered descriptor poll per OS. Level-triggered, so a
//! socket that is already ready when its wait is registered (or whose edge
//! arrived between a failed try and the registration) is seen at once.

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;

use crate::io_value::IoValue;
use crate::process::{IoResult, ProcessId};

/// Commands handled per loop turn, so a burst of exits cannot hold back the
/// readiness and deadline work that follows the drain.
const COMMANDS_PER_TURN: usize = 64;
/// Wake datagrams read per loop turn, for the same reason.
const DRAIN_PER_TURN: usize = 16;

struct Waiter {
    pid: ProcessId,
    write: bool,
    deadline: Option<Instant>,
    /// Names this wait in `PARKED`; the thread acts on the waiter only while
    /// that entry still carries this id.
    id: u64,
}

enum Command {
    Wait { handle: u64, waiter: Waiter },
    /// Nothing to apply: the thread drops waiters that were completed or
    /// cancelled elsewhere at the start of every turn, and this starts one.
    Sweep,
}

struct Channel {
    tx: Sender<Command>,
    wake: UdpSocket,
    /// Where the thread's wake socket listens, for a send that needs no
    /// socket of the channel's own.
    wake_addr: SocketAddr,
    /// Waits this channel's thread holds.
    held: Arc<AtomicUsize>,
    send_wake: SendWake,
}

type SendWake = fn(&UdpSocket, SocketAddr) -> std::io::Result<()>;

/// The shared thread, or why it could not start. A failed start is answered
/// to every wait as an error rather than as readiness.
static CHANNEL: OnceLock<Result<Channel, ()>> = OnceLock::new();
/// Each parked process with its wait's id and socket. Whoever removes the
/// entry owns the wait's single outcome: the thread when it completes the
/// wait, a closer or a cancelling exit directly, or `submit` when the thread
/// could not be told. A stale waiter in the thread can then never act on a
/// later wait of the same process, and close and cancel do not depend on the
/// thread being reachable. Exits of processes with no entry queue nothing.
static PARKED: LazyLock<Mutex<HashMap<ProcessId, (u64, u64)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_WAIT: AtomicU64 = AtomicU64::new(1);
#[cfg(test)]
static CANCELS_SENT: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static OUTCOMES: LazyLock<Mutex<Vec<(ProcessId, String)>>> = LazyLock::new(|| Mutex::new(Vec::new()));

type PollFn = fn(&UdpSocket, &mut [(u64, Probe)], Option<Duration>, &mut bool) -> std::io::Result<()>;

fn start(poll: PollFn) -> std::io::Result<Channel> {
    start_with(poll, send_wake)
}

fn start_with(poll: PollFn, send_wake: SendWake) -> std::io::Result<Channel> {
    let rx_socket = UdpSocket::bind(("127.0.0.1", 0))?;
    rx_socket.set_nonblocking(true)?;
    let wake = UdpSocket::bind(("127.0.0.1", 0))?;
    // A full wake queue means the thread is already due to run, so a send
    // that would block is as good as one that went through.
    wake.set_nonblocking(true)?;
    let wake_addr = rx_socket.local_addr()?;
    wake.connect(wake_addr)?;
    let (tx, rx) = crossbeam_channel::unbounded();
    let held = Arc::new(AtomicUsize::new(0));
    let thread_held = Arc::clone(&held);
    std::thread::Builder::new()
        .name("nera-udp-ready".into())
        .spawn(move || run(rx_socket, rx, poll, thread_held))?;
    Ok(Channel { tx, wake, wake_addr, held, send_wake })
}

fn channel() -> Result<&'static Channel, ()> {
    CHANNEL.get_or_init(|| start(sys::poll).map_err(|_| ())).as_ref().map_err(|_| ())
}

/// Sends one wake datagram, from a fresh socket if the channel's own cannot
/// send: a poll already blocked is only reached by a datagram, and it holds
/// the descriptors of every socket it watches, so a close or cancel that
/// could not wake it would leave a closed socket's port bound. A full queue
/// means the thread is already due to run, so it counts as sent.
fn send_wake(wake: &UdpSocket, addr: SocketAddr) -> std::io::Result<()> {
    send_wake_with(|| wake.send(&[1]), addr)
}

/// `primary` is the channel's own send. The fresh socket is nonblocking like
/// it, as this runs inside close, wait and exit cleanup on a scheduler.
fn send_wake_with(primary: impl FnMut() -> std::io::Result<usize>, addr: SocketAddr) -> std::io::Result<()> {
    send_datagram(primary).or_else(|_| {
        let fresh = UdpSocket::bind(("127.0.0.1", 0))?;
        fresh.set_nonblocking(true)?;
        send_datagram(|| fresh.send_to(&[1], addr))
    })
}

fn send_datagram(mut send: impl FnMut() -> std::io::Result<usize>) -> std::io::Result<()> {
    loop {
        match send() {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Queues a command and wakes the thread. `Err` means the thread may not see
/// the command until something else wakes it, or never: a poll already
/// blocked cannot be shortened afterwards, so the caller must fail its wait
/// rather than park on it.
fn notify(channel: &Channel, command: Command) -> Result<(), ()> {
    channel.tx.send(command).map_err(|_| ())?;
    (channel.send_wake)(&channel.wake, channel.wake_addr).map_err(|_| ())
}

/// Parks `pid` until `handle` is readable (or writable), `deadline` passes or
/// the socket closes. The caller sets its status to I/O wait. `Err` means the
/// readiness thread is unavailable and nothing was parked.
pub(crate) fn wait(handle: u64, pid: ProcessId, write: bool, deadline: Option<Instant>) -> Result<(), ()> {
    submit(channel()?, handle, pid, write, deadline)
}

fn submit(channel: &Channel, handle: u64, pid: ProcessId, write: bool, deadline: Option<Instant>) -> Result<(), ()> {
    let id = NEXT_WAIT.fetch_add(1, Ordering::Relaxed);
    PARKED.lock().insert(pid, (id, handle));
    let waiter = Waiter { pid, write, deadline, id };
    match notify(channel, Command::Wait { handle, waiter }) {
        Ok(()) => Ok(()),
        // Unless the thread already took the wait and is publishing its
        // outcome, in which case the caller is parked on that outcome.
        Err(()) if claim(pid, id) => Err(()),
        Err(()) => Ok(()),
    }
}

/// Takes the outcome of `pid`'s wait `id`; false when someone else has it.
fn claim(pid: ProcessId, id: u64) -> bool {
    let mut parked = PARKED.lock();
    if parked.get(&pid).is_some_and(|(parked_id, _)| *parked_id == id) {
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

/// Wakes the waiters of a socket that was closed.
pub(crate) fn closed(handle: u64) {
    close_waits(CHANNEL.get().and_then(|c| c.as_ref().ok()), handle);
}

fn close_waits(channel: Option<&Channel>, handle: u64) {
    let hit: Vec<ProcessId> = {
        let mut parked = PARKED.lock();
        let hit: Vec<_> = parked.iter().filter(|(_, (_, h))| *h == handle).map(|(pid, _)| *pid).collect();
        for pid in &hit {
            parked.remove(pid);
        }
        hit
    };
    // A poll already blocked on this socket cannot be reached if the wake
    // fails, so the waiters are answered here rather than by the thread.
    for pid in hit {
        publish(pid, "closed");
    }
    if let Some(channel) = channel {
        let _ = notify(channel, Command::Sweep);
    }
}

/// Number of waits the readiness thread holds.
pub(crate) fn waiting() -> usize {
    CHANNEL.get().and_then(|c| c.as_ref().ok()).map_or(0, |c| c.held.load(Ordering::Acquire))
}

fn wake(waiter: &Waiter, outcome: &str) {
    if claim(waiter.pid, waiter.id) {
        publish(waiter.pid, outcome);
    }
}

fn publish(pid: ProcessId, outcome: &str) {
    #[cfg(test)]
    OUTCOMES.lock().push((pid, outcome.to_string()));
    crate::io_pool::wake_process_with_result(pid, IoResult::Value(IoValue::atom(outcome)));
}

/// One descriptor to poll, with the directions asked for and found ready.
struct Probe {
    socket: Arc<crate::udp_handle::UdpEntry>,
    want_read: bool,
    want_write: bool,
    can_read: bool,
    can_write: bool,
}

fn apply(command: Command, watches: &mut HashMap<u64, Vec<Waiter>>) {
    match command {
        Command::Wait { handle, waiter } => watches.entry(handle).or_default().push(waiter),
        Command::Sweep => {}
    }
}

fn run(wake_socket: UdpSocket, rx: Receiver<Command>, poll: PollFn, held: Arc<AtomicUsize>) {
    let mut watches: HashMap<u64, Vec<Waiter>> = HashMap::new();
    loop {
        for _ in 0..COMMANDS_PER_TURN {
            let Ok(command) = rx.try_recv() else { break };
            apply(command, &mut watches);
        }
        {
            let parked = PARKED.lock();
            for waiters in watches.values_mut() {
                waiters.retain(|w| parked.get(&w.pid).is_some_and(|(id, _)| *id == w.id));
            }
        }

        let mut probes: Vec<(u64, Probe)> = Vec::new();
        for (handle, waiters) in &mut watches {
            match crate::udp_handle::get(*handle) {
                Some(socket) => probes.push((*handle, Probe {
                    socket,
                    want_read: waiters.iter().any(|w| !w.write),
                    want_write: waiters.iter().any(|w| w.write),
                    can_read: false,
                    can_write: false,
                })),
                None => {
                    for w in waiters.drain(..) {
                        wake(&w, "closed");
                    }
                }
            }
        }
        watches.retain(|_, waiters| !waiters.is_empty());
        held.store(watches.values().map(Vec::len).sum(), Ordering::Release);

        let timeout = if rx.is_empty() {
            watches.values().flatten().filter_map(|w| w.deadline).min()
                .map(|d| d.saturating_duration_since(Instant::now()))
        } else {
            Some(Duration::ZERO)
        };
        let mut woken = false;
        if poll(&wake_socket, &mut probes, timeout, &mut woken).is_err() {
            // A poll that fails for good cannot report readiness: every wait
            // is ended with an error instead of parking with no source.
            for waiters in watches.values_mut() {
                for w in waiters.drain(..) {
                    wake(&w, "error");
                }
            }
            watches.clear();
            held.store(0, Ordering::Release);
            // Nothing can be polled, so block for the next command rather
            // than retry a failing poll in a tight loop.
            match rx.recv() {
                Ok(command) => apply(command, &mut watches),
                Err(_) => return,
            }
            continue;
        }
        if woken {
            // Every notification means the same thing, so a bounded drain
            // loses nothing: the next poll sees the wake socket again if
            // bytes remain.
            let mut sink = [0u8; 64];
            for _ in 0..DRAIN_PER_TURN {
                if wake_socket.recv(&mut sink).is_err() {
                    break;
                }
            }
        }

        // Deadlines first: a packet that arrives after a waiter's deadline
        // stays queued for a later receive instead of being reported ready.
        let now = Instant::now();
        for waiters in watches.values_mut() {
            let (expired, rest): (Vec<_>, Vec<_>) = std::mem::take(waiters).into_iter()
                .partition(|w| w.deadline.is_some_and(|d| d <= now));
            *waiters = rest;
            for w in expired {
                wake(&w, "timeout");
            }
        }
        for (handle, probe) in &probes {
            let Some(waiters) = watches.get_mut(handle) else { continue };
            let (ready, rest): (Vec<_>, Vec<_>) = std::mem::take(waiters).into_iter()
                .partition(|w| if w.write { probe.can_write } else { probe.can_read });
            *waiters = rest;
            for w in ready {
                wake(&w, "ready");
            }
        }
        watches.retain(|_, waiters| !waiters.is_empty());
        held.store(watches.values().map(Vec::len).sum(), Ordering::Release);
    }
}

#[cfg(unix)]
mod sys {
    use super::Probe;
    use std::net::UdpSocket;
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    pub(super) fn poll(wake: &UdpSocket, probes: &mut [(u64, Probe)], timeout: Option<Duration>, woken: &mut bool) -> std::io::Result<()> {
        let mut fds = vec![libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        for (_, p) in probes.iter() {
            let mut events = 0;
            if p.want_read { events |= libc::POLLIN; }
            if p.want_write { events |= libc::POLLOUT; }
            fds.push(libc::pollfd { fd: p.socket.socket.as_raw_fd(), events, revents: 0 });
        }
        let ms = timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128 - 1) as i32 + 1);
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            // An interrupted poll only runs the loop again.
            return if error.kind() == std::io::ErrorKind::Interrupted { Ok(()) } else { Err(error) };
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
    use super::Probe;
    use std::net::UdpSocket;
    use std::os::windows::io::AsRawSocket;
    use std::time::Duration;
    use windows_sys::Win32::Networking::WinSock::{
        WSAPoll, POLLERR, POLLHUP, POLLNVAL, POLLRDNORM, POLLWRNORM, WSAPOLLFD,
    };

    pub(super) fn poll(wake: &UdpSocket, probes: &mut [(u64, Probe)], timeout: Option<Duration>, woken: &mut bool) -> std::io::Result<()> {
        let mut fds = vec![WSAPOLLFD { fd: wake.as_raw_socket() as usize, events: POLLRDNORM as i16, revents: 0 }];
        for (_, p) in probes.iter() {
            let mut events = 0;
            if p.want_read { events |= POLLRDNORM; }
            if p.want_write { events |= POLLWRNORM; }
            fds.push(WSAPOLLFD { fd: p.socket.socket.as_raw_socket() as usize, events: events as i16, revents: 0 });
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
        let failed = (POLLERR | POLLHUP | POLLNVAL) as i16;
        for ((_, p), fd) in probes.iter_mut().zip(&fds[1..]) {
            p.can_read = p.want_read && fd.revents & (POLLRDNORM as i16 | failed) != 0;
            p.can_write = p.want_write && fd.revents & (POLLWRNORM as i16 | failed) != 0;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn outcome(pid: ProcessId) -> Option<String> {
        OUTCOMES.lock().iter().find(|(p, _)| *p == pid).map(|(_, o)| o.clone())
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
        until("both ready", || outcome(reader).is_some() && outcome(writer).is_some());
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
        UdpSocket::bind(("127.0.0.1", 0)).unwrap().send_to(b"x", addr).unwrap();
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
        UdpSocket::bind(("127.0.0.1", 0)).unwrap().send_to(b"x", addr).unwrap();
        let pid = ProcessId::new(9121);
        wait(handle, pid, false, Some(Instant::now() - Duration::from_millis(1))).unwrap();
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
        wait(first, timed, false, Some(Instant::now() + Duration::from_millis(30))).unwrap();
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
        assert_eq!(CANCELS_SENT.load(Ordering::SeqCst), sent, "a process that never waited queues no cancel");
        cancel_for_pid(gone);
        assert_eq!(CANCELS_SENT.load(Ordering::SeqCst), sent + 1);
        until("one wait", || waiting() == 1);
        assert_eq!(outcome(gone), None, "a cancelled wait is dropped, not woken");
        assert_eq!(outcome(stays), None);
        crate::udp_handle::close(handle);
        until("closed", || outcome(stays).is_some());
    }

    fn failing_poll(_: &UdpSocket, _: &mut [(u64, Probe)], _: Option<Duration>, _: &mut bool) -> std::io::Result<()> {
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
        until("no held waits", || channel.held.load(Ordering::Acquire) == 0);
        crate::udp_handle::close(handle);
    }

    static FLOOD_READY: AtomicBool = AtomicBool::new(false);
    static FLOOD_POLLS: AtomicUsize = AtomicUsize::new(0);
    static FLOOD_LEFT: AtomicUsize = AtomicUsize::new(usize::MAX);

    /// A poll whose first turn reports the wake socket readable once the test
    /// has queued its datagrams, and whose second turn counts what the first
    /// turn left behind before failing, which ends the thread.
    fn flood_poll(wake: &UdpSocket, _: &mut [(u64, Probe)], _: Option<Duration>, woken: &mut bool) -> std::io::Result<()> {
        if FLOOD_POLLS.fetch_add(1, Ordering::SeqCst) == 0 {
            while !FLOOD_READY.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            *woken = true;
            return Ok(());
        }
        let mut sink = [0u8; 64];
        let mut left = 0;
        while wake.recv(&mut sink).is_ok() {
            left += 1;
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
            channel.wake.send(&[1]).unwrap();
        }
        FLOOD_READY.store(true, Ordering::SeqCst);
        until("second poll", || FLOOD_LEFT.load(Ordering::SeqCst) != usize::MAX);
        assert_eq!(FLOOD_LEFT.load(Ordering::SeqCst), sent - DRAIN_PER_TURN);
    }

    // A thread that is gone answers a new wait with an error and leaves
    // nothing parked, instead of reporting a wait that can never end.
    #[test]
    fn wait_on_a_stopped_thread_fails() {
        let _serial = SERIAL.lock();
        let (tx, rx) = crossbeam_channel::unbounded();
        drop(rx);
        let wake = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let wake_addr = wake.local_addr().unwrap();
        wake.connect(wake_addr).unwrap();
        let channel = Channel { tx, wake, wake_addr, held: Arc::new(AtomicUsize::new(0)), send_wake };
        let pid = ProcessId::new(9171);
        assert!(submit(&channel, 1, pid, false, None).is_err());
        assert!(!PARKED.lock().contains_key(&pid));
    }

    static ARMED: AtomicBool = AtomicBool::new(false);
    static RELEASE: AtomicBool = AtomicBool::new(false);
    static FAIL_SEND: AtomicBool = AtomicBool::new(false);
    static FRESH_WORKS: AtomicBool = AtomicBool::new(false);
    static POLLS: AtomicUsize = AtomicUsize::new(0);
    static HOLDS_SOCKET: AtomicBool = AtomicBool::new(false);

    /// A poll that is blocked, as an idle one is, until released; after the
    /// release it fails, which parks the thread on its command queue.
    fn blocked_poll(_: &UdpSocket, _: &mut [(u64, Probe)], _: Option<Duration>, _: &mut bool) -> std::io::Result<()> {
        POLLS.fetch_add(1, Ordering::SeqCst);
        ARMED.store(true, Ordering::SeqCst);
        while !RELEASE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(std::io::Error::from_raw_os_error(9))
    }

    /// A poll that stays blocked, holding the sockets it watches, until a
    /// wake datagram arrives, as the real one does.
    fn wake_aware_poll(wake: &UdpSocket, probes: &mut [(u64, Probe)], _: Option<Duration>, woken: &mut bool) -> std::io::Result<()> {
        POLLS.fetch_add(1, Ordering::SeqCst);
        ARMED.store(true, Ordering::SeqCst);
        if !probes.is_empty() {
            HOLDS_SOCKET.store(true, Ordering::SeqCst);
        }
        let mut sink = [0u8; 8];
        loop {
            if RELEASE.load(Ordering::SeqCst) {
                return Err(std::io::Error::from_raw_os_error(9));
            }
            if wake.recv(&mut sink).is_ok() {
                *woken = true;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The channel's own socket fails while `FAIL_SEND` is set; the production
    /// fresh-socket fallback still runs while `FRESH_WORKS` is.
    fn switchable_send(wake: &UdpSocket, addr: SocketAddr) -> std::io::Result<()> {
        if !FAIL_SEND.load(Ordering::SeqCst) {
            return send_wake(wake, addr);
        }
        if FRESH_WORKS.load(Ordering::SeqCst) {
            return send_wake_with(|| Err(std::io::Error::from_raw_os_error(9)), addr);
        }
        Err(std::io::Error::from_raw_os_error(9))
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
            for flag in [&ARMED, &RELEASE, &FAIL_SEND, &FRESH_WORKS, &HOLDS_SOCKET] {
                flag.store(false, Ordering::SeqCst);
            }
            POLLS.store(0, Ordering::SeqCst);
            let channel = start_with(poll, send).unwrap();
            Running { thread_refs: Arc::clone(&channel.held), channel: Some(channel) }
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
                assert!(Instant::now() < end || std::thread::panicking(), "the readiness thread did not end");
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
            until("queued commands processed", || POLLS.load(Ordering::SeqCst) >= 2);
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
        assert!(PARKED.lock().contains_key(&stays), "another process keeps its wait");
        cancel_waits(None, stays);
        blocked.finish();
        assert_eq!((outcome(gone), outcome(stays)), (None, None));
        crate::udp_handle::close(handle);
    }

    // The poll holds the descriptor of every socket it watches, so a closed
    // socket's port stays bound until the poll returns. When the channel's own
    // wake socket cannot send, close still reaches the poll, which then lets
    // go of the descriptor.
    #[test]
    fn close_releases_the_port_held_by_an_armed_poll_when_the_channel_socket_fails() {
        let _serial = SERIAL.lock();
        let mut running = Running::armed(wake_aware_poll, switchable_send);
        let socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let addr = socket.local_addr().unwrap();
        let handle = crate::udp_handle::register(socket, ProcessId::new(9000));
        let pid = ProcessId::new(9196);
        submit(running.channel(), handle, pid, false, None).unwrap();
        until("poll holds the socket", || HOLDS_SOCKET.load(Ordering::SeqCst));
        assert!(UdpSocket::bind(addr).is_err(), "the watched port is bound");
        FAIL_SEND.store(true, Ordering::SeqCst);
        FRESH_WORKS.store(true, Ordering::SeqCst);
        crate::udp_handle::close(handle);
        close_waits(Some(running.channel()), handle);
        assert_eq!(outcome(pid).as_deref(), Some("closed"));
        until("port released", || UdpSocket::bind(addr).is_ok());
        running.end();
    }

    static RACE_PID: AtomicUsize = AtomicUsize::new(0);

    /// A poll that finds every wanted direction ready at once.
    fn ready_poll(_: &UdpSocket, probes: &mut [(u64, Probe)], _: Option<Duration>, _: &mut bool) -> std::io::Result<()> {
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
    fn send_failing_after_completion(_: &UdpSocket, _: SocketAddr) -> std::io::Result<()> {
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
        assert!(result.is_ok(), "the wait completed, so the caller parks on its outcome");
        assert_eq!(outcome(pid).as_deref(), Some("ready"));
        assert_eq!(OUTCOMES.lock().iter().filter(|(p, _)| *p == pid).count(), 1);
        drop(running);
        crate::udp_handle::close(handle);
    }

    // A channel socket that cannot send is replaced by a fresh one, so a
    // blocked poll can still be reached.
    #[test]
    fn a_wake_that_fails_on_the_channel_socket_is_sent_from_a_fresh_one() {
        let listener = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        listener.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let unconnected = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        send_wake(&unconnected, listener.local_addr().unwrap()).unwrap();
        let mut byte = [0u8; 1];
        assert_eq!(listener.recv(&mut byte).unwrap(), 1);
    }
}
