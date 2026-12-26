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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;

use crate::io_value::IoValue;
use crate::process::{IoResult, ProcessId};

/// Commands handled per loop turn, so a burst of exits cannot hold back the
/// readiness and deadline work that follows the drain.
const COMMANDS_PER_TURN: usize = 64;

struct Waiter {
    pid: ProcessId,
    write: bool,
    deadline: Option<Instant>,
}

enum Command {
    Wait { handle: u64, waiter: Waiter },
    Cancel(ProcessId),
    Closed(u64),
}

struct Channel {
    tx: Sender<Command>,
    wake: UdpSocket,
}

static CHANNEL: OnceLock<Channel> = OnceLock::new();
/// Processes with a wait that the thread has not yet completed or dropped:
/// exits of any other process queue nothing here.
static PARKED: LazyLock<Mutex<HashSet<ProcessId>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
#[cfg(test)]
static OUTCOMES: LazyLock<Mutex<Vec<(ProcessId, String)>>> = LazyLock::new(|| Mutex::new(Vec::new()));
/// Waits the thread holds right now.
static WAITING: AtomicUsize = AtomicUsize::new(0);

fn channel() -> &'static Channel {
    CHANNEL.get_or_init(|| {
        let rx_socket = UdpSocket::bind(("127.0.0.1", 0)).expect("udp readiness wake socket");
        rx_socket.set_nonblocking(true).expect("udp readiness wake socket");
        let wake = UdpSocket::bind(("127.0.0.1", 0)).expect("udp readiness wake sender");
        wake.connect(rx_socket.local_addr().expect("udp readiness wake address"))
            .expect("udp readiness wake sender");
        let (tx, rx) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("nera-udp-ready".into())
            .spawn(move || run(rx_socket, rx))
            .expect("udp readiness thread");
        Channel { tx, wake }
    })
}

fn send(command: Command) {
    let channel = channel();
    let _ = channel.tx.send(command);
    let _ = channel.wake.send(&[1]);
}

/// Parks `pid` until `handle` is readable (or writable), `deadline` passes or
/// the socket closes. The caller sets its status to I/O wait.
pub(crate) fn wait(handle: u64, pid: ProcessId, write: bool, deadline: Option<Instant>) {
    PARKED.lock().insert(pid);
    send(Command::Wait { handle, waiter: Waiter { pid, write, deadline } });
}

/// Drops the wait of an exited process, if it has one.
pub(crate) fn cancel_for_pid(pid: ProcessId) {
    if PARKED.lock().contains(&pid) {
        send(Command::Cancel(pid));
    }
}

/// Wakes the waiters of a socket that was closed.
pub(crate) fn closed(handle: u64) {
    if CHANNEL.get().is_some() {
        send(Command::Closed(handle));
    }
}

/// Number of waits the readiness thread holds.
pub(crate) fn waiting() -> usize {
    WAITING.load(Ordering::Acquire)
}

fn wake(pid: ProcessId, outcome: &str) {
    PARKED.lock().remove(&pid);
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

fn run(wake_socket: UdpSocket, rx: Receiver<Command>) {
    let mut watches: HashMap<u64, Vec<Waiter>> = HashMap::new();
    loop {
        for _ in 0..COMMANDS_PER_TURN {
            let Ok(command) = rx.try_recv() else { break };
            match command {
                Command::Wait { handle, waiter } => watches.entry(handle).or_default().push(waiter),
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
        WAITING.store(watches.values().map(Vec::len).sum(), Ordering::Release);

        let timeout = if rx.is_empty() {
            watches.values().flatten().filter_map(|w| w.deadline).min()
                .map(|d| d.saturating_duration_since(Instant::now()))
        } else {
            Some(std::time::Duration::ZERO)
        };
        let mut woken = false;
        sys::poll(&wake_socket, &mut probes, timeout, &mut woken);
        if woken {
            let mut sink = [0u8; 64];
            while wake_socket.recv(&mut sink).is_ok() {}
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
        WAITING.store(watches.values().map(Vec::len).sum(), Ordering::Release);
    }
}

#[cfg(unix)]
mod sys {
    use super::Probe;
    use std::net::UdpSocket;
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    pub(super) fn poll(wake: &UdpSocket, probes: &mut [(u64, Probe)], timeout: Option<Duration>, woken: &mut bool) {
        let mut fds = vec![libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        for (_, p) in probes.iter() {
            let mut events = 0;
            if p.want_read { events |= libc::POLLIN; }
            if p.want_write { events |= libc::POLLOUT; }
            fds.push(libc::pollfd { fd: p.socket.socket.as_raw_fd(), events, revents: 0 });
        }
        let ms = timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128 - 1) as i32 + 1);
        // EINTR or any other failure leaves every revents at zero: the loop
        // runs again and polls afresh.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
        if ready <= 0 {
            return;
        }
        *woken = fds[0].revents != 0;
        let failed = libc::POLLERR | libc::POLLHUP | libc::POLLNVAL;
        for ((_, p), fd) in probes.iter_mut().zip(&fds[1..]) {
            p.can_read = p.want_read && fd.revents & (libc::POLLIN | failed) != 0;
            p.can_write = p.want_write && fd.revents & (libc::POLLOUT | failed) != 0;
        }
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

    pub(super) fn poll(wake: &UdpSocket, probes: &mut [(u64, Probe)], timeout: Option<Duration>, woken: &mut bool) {
        let mut fds = vec![WSAPOLLFD { fd: wake.as_raw_socket() as usize, events: POLLRDNORM as i16, revents: 0 }];
        for (_, p) in probes.iter() {
            let mut events = 0;
            if p.want_read { events |= POLLRDNORM; }
            if p.want_write { events |= POLLWRNORM; }
            fds.push(WSAPOLLFD { fd: p.socket.socket.as_raw_socket() as usize, events: events as i16, revents: 0 });
        }
        let ms = timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128 - 1) as i32 + 1);
        let ready = unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, ms) };
        if ready <= 0 {
            return;
        }
        *woken = fds[0].revents != 0;
        let failed = (POLLERR | POLLHUP | POLLNVAL) as i16;
        for ((_, p), fd) in probes.iter_mut().zip(&fds[1..]) {
            p.can_read = p.want_read && fd.revents & (POLLRDNORM as i16 | failed) != 0;
            p.can_write = p.want_write && fd.revents & (POLLWRNORM as i16 | failed) != 0;
        }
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
        wait(handle, reader, false, None);
        wait(handle, writer, true, None);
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
        wait(handle, reader, false, None);
        wait(handle, writer, true, None);
        until("writer released", || outcome(writer).is_some());
        assert_eq!(outcome(writer).as_deref(), Some("ready"));
        assert_eq!(waiting(), 1);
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
        wait(handle, pid, false, Some(Instant::now() - Duration::from_millis(1)));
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
        wait(first, timed, false, Some(Instant::now() + Duration::from_millis(30)));
        wait(second, closing, false, None);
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
        wait(handle, gone, false, None);
        wait(handle, stays, false, None);
        until("two waits", || waiting() == 2);
        cancel_for_pid(ProcessId::new(9143));
        assert!(!PARKED.lock().contains(&ProcessId::new(9143)));
        cancel_for_pid(gone);
        until("one wait", || waiting() == 1);
        assert_eq!(outcome(gone), None, "a cancelled wait is dropped, not woken");
        assert_eq!(outcome(stays), None);
        crate::udp_handle::close(handle);
        until("closed", || outcome(stays).is_some());
    }
}
