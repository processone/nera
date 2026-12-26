//! Readiness waits for UDP sockets on platforms with mio.
//!
//! A process that finds no datagram queued (or no room to send) parks here
//! instead of holding a worker or polling on a timer: one thread watches every
//! waited-on descriptor and wakes the process when it is ready, when its
//! deadline passes, or when the socket is closed. Only the descriptor wait is
//! platform specific; the wait protocol is the one `gen_udp` uses everywhere.

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use mio::unix::SourceFd;
use mio::{Events, Interest, Poll, Token, Waker};

use crate::io_value::IoValue;
use crate::process::{IoResult, ProcessId};

const WAKER: Token = Token(0);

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
    waker: Arc<Waker>,
}

static CHANNEL: OnceLock<Channel> = OnceLock::new();

fn channel() -> &'static Channel {
    CHANNEL.get_or_init(|| {
        let poll = Poll::new().expect("udp readiness poll");
        let waker = Arc::new(Waker::new(poll.registry(), WAKER).expect("udp readiness waker"));
        let (tx, rx) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("nera-udp-ready".into())
            .spawn(move || run(poll, rx))
            .expect("udp readiness thread");
        Channel { tx, waker }
    })
}

fn send(command: Command) {
    let channel = channel();
    let _ = channel.tx.send(command);
    let _ = channel.waker.wake();
}

/// Parks `pid` until `handle` is readable (or writable), `deadline` passes or
/// the socket closes. The caller sets its status to I/O wait.
pub(crate) fn wait(handle: u64, pid: ProcessId, write: bool, deadline: Option<Instant>) {
    send(Command::Wait { handle, waiter: Waiter { pid, write, deadline } });
}

/// Drops the waits of an exited process.
pub(crate) fn cancel_for_pid(pid: ProcessId) {
    if CHANNEL.get().is_some() {
        send(Command::Cancel(pid));
    }
}

/// Wakes the waiters of a socket that was closed.
pub(crate) fn closed(handle: u64) {
    if CHANNEL.get().is_some() {
        send(Command::Closed(handle));
    }
}

fn wake(pid: ProcessId, outcome: &str) {
    crate::io_pool::wake_process_with_result(pid, IoResult::Value(IoValue::atom(outcome)));
}

struct Watch {
    waiters: Vec<Waiter>,
    interest: Option<Interest>,
}

fn interest_of(waiters: &[Waiter]) -> Option<Interest> {
    waiters.iter().fold(None, |acc, w| {
        let one = if w.write { Interest::WRITABLE } else { Interest::READABLE };
        Some(acc.map_or(one, |a| a | one))
    })
}

fn run(mut poll: Poll, rx: Receiver<Command>) {
    let mut watches: HashMap<u64, Watch> = HashMap::new();
    let mut events = Events::with_capacity(256);
    loop {
        let now = Instant::now();
        let timeout = watches.values().flat_map(|w| &w.waiters).filter_map(|w| w.deadline)
            .min().map(|d| d.saturating_duration_since(now));
        let _ = poll.poll(&mut events, timeout.map(|t| t + Duration::from_millis(1)));

        while let Ok(command) = rx.try_recv() {
            match command {
                Command::Wait { handle, waiter } => add(&poll, &mut watches, handle, waiter),
                Command::Cancel(pid) => {
                    for watch in watches.values_mut() {
                        watch.waiters.retain(|w| w.pid != pid);
                    }
                    refresh(&poll, &mut watches);
                }
                Command::Closed(handle) => {
                    if let Some(watch) = watches.remove(&handle) {
                        unregister(&poll, handle);
                        for w in watch.waiters {
                            wake(w.pid, "closed");
                        }
                    }
                }
            }
        }

        for event in events.iter() {
            if event.token() == WAKER {
                continue;
            }
            let handle = event.token().0 as u64 - 1;
            let Some(watch) = watches.get_mut(&handle) else { continue };
            let (ready, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut watch.waiters).into_iter()
                .partition(|w| if w.write { event.is_writable() || event.is_error() } else { event.is_readable() || event.is_error() });
            watch.waiters = rest;
            for w in ready {
                wake(w.pid, "ready");
            }
        }

        let now = Instant::now();
        for watch in watches.values_mut() {
            let (expired, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut watch.waiters).into_iter()
                .partition(|w| w.deadline.is_some_and(|d| d <= now));
            watch.waiters = rest;
            for w in expired {
                wake(w.pid, "timeout");
            }
        }
        refresh(&poll, &mut watches);
    }
}

fn add(poll: &Poll, watches: &mut HashMap<u64, Watch>, handle: u64, waiter: Waiter) {
    let Some(entry) = crate::udp_handle::get(handle) else {
        wake(waiter.pid, "closed");
        return;
    };
    if !waiter.write {
        // A datagram that arrived before the registration raises no new edge.
        let mut probe = [0u8; 1];
        match entry.socket.peek_from(&mut probe) {
            Ok(_) => return wake(waiter.pid, "ready"),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => return wake(waiter.pid, "ready"),
        }
    }
    let watch = watches.entry(handle).or_insert(Watch { waiters: Vec::new(), interest: None });
    watch.waiters.push(waiter);
    let wanted = interest_of(&watch.waiters);
    if wanted != watch.interest {
        let fd = entry.socket.as_raw_fd();
        let token = Token(handle as usize + 1);
        let result = match (watch.interest, wanted) {
            (None, Some(interest)) => poll.registry().register(&mut SourceFd(&fd), token, interest),
            (Some(_), Some(interest)) => poll.registry().reregister(&mut SourceFd(&fd), token, interest),
            _ => Ok(()),
        };
        match result {
            Ok(()) => watch.interest = wanted,
            Err(_) => {
                if let Some(watch) = watches.remove(&handle) {
                    for w in watch.waiters {
                        wake(w.pid, "ready");
                    }
                }
            }
        }
    }
}

/// Drops watches with no waiter left so a descriptor is never registered idle.
fn refresh(poll: &Poll, watches: &mut HashMap<u64, Watch>) {
    let empty: Vec<u64> = watches.iter().filter(|(_, w)| w.waiters.is_empty()).map(|(h, _)| *h).collect();
    for handle in empty {
        watches.remove(&handle);
        unregister(poll, handle);
    }
}

fn unregister(poll: &Poll, handle: u64) {
    if let Some(entry) = crate::udp_handle::get(handle) {
        let fd = entry.socket.as_raw_fd();
        let _ = poll.registry().deregister(&mut SourceFd(&fd));
    }
}
