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

use std::collections::{HashMap, HashSet};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    /// Cleared by `submit` when the thread could not be woken to see this
    /// wait: the caller was told it failed, so the thread must drop it.
    live: Arc<AtomicBool>,
}

enum Command {
    Wait { handle: u64, waiter: Waiter },
    Cancel(ProcessId),
    Closed(u64),
}

struct Channel {
    tx: Sender<Command>,
    wake: UdpSocket,
    /// Waits this channel's thread holds.
    held: Arc<AtomicUsize>,
    send_wake: SendWake,
}

type SendWake = fn(&UdpSocket) -> std::io::Result<()>;

/// The shared thread, or why it could not start. A failed start is answered
/// to every wait as an error rather than as readiness.
static CHANNEL: OnceLock<Result<Channel, ()>> = OnceLock::new();
/// Processes with a wait that the thread has not yet completed or dropped:
/// exits of any other process queue nothing here.
static PARKED: LazyLock<Mutex<HashSet<ProcessId>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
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
    wake.connect(rx_socket.local_addr()?)?;
    let (tx, rx) = crossbeam_channel::unbounded();
    let held = Arc::new(AtomicUsize::new(0));
    let thread_held = Arc::clone(&held);
    std::thread::Builder::new()
        .name("nera-udp-ready".into())
        .spawn(move || run(rx_socket, rx, poll, thread_held))?;
    Ok(Channel { tx, wake, held, send_wake })
}

fn channel() -> Result<&'static Channel, ()> {
    CHANNEL.get_or_init(|| start(sys::poll).map_err(|_| ())).as_ref().map_err(|_| ())
}

/// Sends one wake datagram. A full queue means the thread is already due to
/// run, so it counts as sent; an interrupted send is retried.
fn send_wake(wake: &UdpSocket) -> std::io::Result<()> {
    loop {
        match wake.send(&[1]) {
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
    (channel.send_wake)(&channel.wake).map_err(|_| ())
}

/// Parks `pid` until `handle` is readable (or writable), `deadline` passes or
/// the socket closes. The caller sets its status to I/O wait. `Err` means the
/// readiness thread is unavailable and nothing was parked.
pub(crate) fn wait(handle: u64, pid: ProcessId, write: bool, deadline: Option<Instant>) -> Result<(), ()> {
    submit(channel()?, handle, pid, write, deadline)
}

fn submit(channel: &Channel, handle: u64, pid: ProcessId, write: bool, deadline: Option<Instant>) -> Result<(), ()> {
    PARKED.lock().insert(pid);
    let live = Arc::new(AtomicBool::new(true));
    let waiter = Waiter { pid, write, deadline, live: Arc::clone(&live) };
    notify(channel, Command::Wait { handle, waiter }).inspect_err(|()| {
        live.store(false, Ordering::Release);
        PARKED.lock().remove(&pid);
    })
}

/// Drops the wait of an exited process, if it has one.
pub(crate) fn cancel_for_pid(pid: ProcessId) {
    if let (true, Ok(channel)) = (PARKED.lock().contains(&pid), channel()) {
        #[cfg(test)]
        CANCELS_SENT.fetch_add(1, Ordering::SeqCst);
        let _ = notify(channel, Command::Cancel(pid));
    }
}

/// Wakes the waiters of a socket that was closed.
pub(crate) fn closed(handle: u64) {
    if let Some(Ok(channel)) = CHANNEL.get() {
        let _ = notify(channel, Command::Closed(handle));
    }
}

/// Number of waits the readiness thread holds.
pub(crate) fn waiting() -> usize {
    CHANNEL.get().and_then(|c| c.as_ref().ok()).map_or(0, |c| c.held.load(Ordering::Acquire))
}

fn wake(pid: ProcessId, outcome: &str) {
    // A process whose wait was failed or cancelled is not parked here.
    if !PARKED.lock().remove(&pid) {
        return;
    }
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
        Command::Wait { handle, waiter } => {
            if waiter.live.load(Ordering::Acquire) {
                watches.entry(handle).or_default().push(waiter);
            }
        }
        Command::Cancel(pid) => {
            for waiters in watches.values_mut() {
                waiters.retain(|w| w.pid != pid);
            }
            PARKED.lock().remove(&pid);
        }
        Command::Closed(handle) => {
            for w in watches.remove(&handle).unwrap_or_default() {
                wake(w.pid, "closed");
            }
        }
    }
}

fn run(wake_socket: UdpSocket, rx: Receiver<Command>, poll: PollFn, held: Arc<AtomicUsize>) {
    let mut watches: HashMap<u64, Vec<Waiter>> = HashMap::new();
    loop {
        for _ in 0..COMMANDS_PER_TURN {
            let Ok(command) = rx.try_recv() else { break };
            apply(command, &mut watches);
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
                        wake(w.pid, "closed");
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
                    wake(w.pid, "error");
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
                wake(w.pid, "timeout");
            }
        }
        for (handle, probe) in &probes {
            let Some(waiters) = watches.get_mut(handle) else { continue };
            let (ready, rest): (Vec<_>, Vec<_>) = std::mem::take(waiters).into_iter()
                .partition(|w| if w.write { probe.can_write } else { probe.can_read });
            *waiters = rest;
            for w in ready {
                wake(w.pid, "ready");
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
        wake.connect(wake.local_addr().unwrap()).unwrap();
        let channel = Channel { tx, wake, held: Arc::new(AtomicUsize::new(0)), send_wake };
        let pid = ProcessId::new(9171);
        assert!(submit(&channel, 1, pid, false, None).is_err());
        assert!(!PARKED.lock().contains(&pid));
    }

    static ARMED: AtomicBool = AtomicBool::new(false);
    static RELEASE: AtomicBool = AtomicBool::new(false);

    /// A poll that is blocked, as an idle one is, until released.
    fn blocked_poll(_: &UdpSocket, _: &mut [(u64, Probe)], _: Option<Duration>, _: &mut bool) -> std::io::Result<()> {
        ARMED.store(true, Ordering::SeqCst);
        while !RELEASE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn failing_send(_: &UdpSocket) -> std::io::Result<()> {
        Err(std::io::Error::from_raw_os_error(9))
    }

    // A wake that cannot be sent while the thread is blocked in poll cannot be
    // made up later by shortening future polls: the wait fails, and the
    // thread drops the command it finds afterwards instead of waking a
    // process that was told the wait failed.
    #[test]
    fn failed_wake_on_a_blocked_poll_fails_the_wait_and_drops_it() {
        let _serial = SERIAL.lock();
        reset();
        ARMED.store(false, Ordering::SeqCst);
        RELEASE.store(false, Ordering::SeqCst);
        let channel = start_with(blocked_poll, failing_send).unwrap();
        until("poll armed", || ARMED.load(Ordering::SeqCst));
        let (handle, _keep, _) = socket();
        let pid = ProcessId::new(9181);
        assert!(submit(&channel, handle, pid, false, None).is_err());
        assert!(!PARKED.lock().contains(&pid));
        RELEASE.store(true, Ordering::SeqCst);
        // The released thread registers nothing for the failed wait.
        until("command consumed", || channel.tx.is_empty());
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(channel.held.load(Ordering::Acquire), 0);
        assert_eq!(outcome(pid), None);
        crate::udp_handle::close(handle);
    }

    #[test]
    fn a_wake_that_cannot_be_sent_is_an_error() {
        let unconnected = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        assert!(send_wake(&unconnected).is_err(), "an unconnected socket cannot send");
    }
}
