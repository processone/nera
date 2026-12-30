//! Waits for Windows sockets without mutating shared receive timeout options.

use super::active_read::{read_step, ReadPolicy};
use super::tcp::{self, ActiveMessage, LineLimit, ReadPath, ReasonTerm, ReceiveKind};
use super::{
    drain_recv_buffer, get_entry, publish_accepted,
    ActiveMode, ActiveRequest, PacketMode, Socket, SocketEntry, SocketHandle, REGISTRY,
};
use crate::process::{IoResult, ProcessId};
use std::io;
use std::net::{TcpListener, TcpStream};
use std::os::windows::io::AsRawSocket;
use std::time::Instant;
use windows_sys::Win32::Networking::WinSock::{WSAGetLastError, WSAPoll, POLLRDNORM, WSAPOLLFD};

// A cloned socket stays open while a worker owns it. Bound how long the
// worker can wait before noticing local close, cancellation or a mode change.
const CANCEL_CHECK_MS: u32 = 100;

pub(super) fn on_close(entry: &SocketEntry) {
    let mut opts = entry.opts.lock();
    opts.windows_closed = true;
    entry.windows_active_ready.notify_one();
}

fn wait_accept(
    handle: SocketHandle,
    listener: &TcpListener,
    cancelled: impl Fn() -> bool,
) -> io::Result<TcpStream> {
    loop {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if get_entry(handle).is_none() {
            return Err(io::ErrorKind::NotFound.into());
        }
        if !wait_readable(listener)? {
            continue;
        }
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // Serialize the nonblocking accept attempt with removal. Never hold
        // the registry lock while waiting for a connection.
        let result = {
            let registry = REGISTRY.read();
            if registry.get(handle).is_none() {
                return Err(io::ErrorKind::NotFound.into());
            }
            listener.accept()
        };
        match result {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                return Ok(stream);
            }
            // Another acceptor can take the connection that made us ready.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
    }
}

fn wait_readable(socket: &impl AsRawSocket) -> io::Result<bool> {
    let mut poll = WSAPOLLFD {
        fd: socket.as_raw_socket() as usize,
        events: POLLRDNORM,
        revents: 0,
    };
    match unsafe { WSAPoll(&mut poll, 1, CANCEL_CHECK_MS as i32) } {
        -1 => Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() })),
        n => Ok(n > 0),
    }
}

/// One nonblocking accept attempt, serialized with removal like `wait_accept`.
pub(crate) fn try_accept(handle: SocketHandle) -> io::Result<SocketHandle> {
    let entry = get_entry(handle).ok_or(io::ErrorKind::NotFound)?;
    let Socket::Listener(listener) = &entry.socket else {
        return Err(io::ErrorKind::NotFound.into());
    };
    let (stream, _) = {
        let registry = REGISTRY.read();
        if registry.get(handle).is_none() {
            return Err(io::ErrorKind::NotFound.into());
        }
        listener.accept()?
    };
    stream.set_nonblocking(false)?;
    publish_accepted(&entry, stream, handle)?.ok_or_else(|| io::ErrorKind::NotFound.into())
}

pub(crate) fn accept(
    handle: SocketHandle,
    cancelled: impl Fn() -> bool,
) -> io::Result<SocketHandle> {
    let entry = get_entry(handle).ok_or(io::ErrorKind::NotFound)?;
    let Socket::Listener(listener) = &entry.socket else {
        return Err(io::ErrorKind::NotFound.into());
    };
    let stream = wait_accept(handle, listener, cancelled)?;
    publish_accepted(&entry, stream, handle)?.ok_or_else(|| io::ErrorKind::NotFound.into())
}

pub(crate) fn recv_passive(
    handle: SocketHandle,
    kind: ReceiveKind,
    deadline: Option<Instant>,
    poll_only: bool,
) -> IoResult {
    let Some(entry) = get_entry(handle) else {
        return IoResult::Closed;
    };
    let Socket::Stream(stream) = &entry.socket else {
        return IoResult::Err(io::ErrorKind::NotFound.into());
    };
    let reader = if poll_only {
        entry.windows_read.try_lock()
    } else if let Some(deadline) = deadline {
        entry.windows_read.try_lock_until(deadline)
    } else {
        Some(entry.windows_read.lock())
    };
    let Some(reader) = reader else {
        return if get_entry(handle).is_none() {
            IoResult::Closed
        } else {
            IoResult::Timeout
        };
    };
    let result = read_passive(handle, &entry, stream, kind, deadline, poll_only);
    // Pair release and notification under the option lock so the active
    // reader cannot miss the notification between try_lock and waiting.
    let _opts = entry.opts.lock();
    drop(reader);
    entry.windows_active_ready.notify_one();
    result
}

fn read_passive(
    handle: SocketHandle,
    entry: &SocketEntry,
    stream: &TcpStream,
    kind: ReceiveKind,
    deadline: Option<Instant>,
    poll_only: bool,
) -> IoResult {
    let read = |chunk: &mut [u8], packet| {
        let n = {
            let opts = entry.opts.lock();
            if opts.windows_closed {
                return Ok(0);
            }
            drain_recv_buffer(&opts, chunk, packet)
        };
        if n > 0 {
            return Ok(n);
        }
        let read = read_chunk(stream, deadline, chunk, || get_entry(handle).is_none());
        if let Ok(n) = read {
            entry.stats.received(n);
        }
        read
    };
    let mut bytes = Vec::new();
    tcp::receive(
        handle,
        kind,
        &mut bytes,
        deadline,
        poll_only,
        ReadPath::Winsock,
        read,
    )
    .unwrap_or_else(|| tcp::timed_out(handle, &bytes))
}

pub(crate) fn set_options(
    handle: SocketHandle,
    pid: ProcessId,
    active: &[ActiveRequest],
    packet: Option<PacketMode>,
    kernel: &[(super::KernelOption, i64)],
    deliver: impl Fn(ProcessId, ActiveMessage<'_>) + Send + 'static,
) -> io::Result<()> {
    // A closed or unknown socket answers as before: the kernel-option step
    // refuses it.
    let Some(entry) = get_entry(handle) else {
        return super::set_kernel_options(handle, kernel);
    };
    {
        let mut opts = entry.opts.lock();
        if opts.windows_closed {
            drop(opts);
            return super::set_kernel_options(handle, kernel);
        }
        // The count is checked against the live socket before any kernel option
        // changes, so a refused count changes nothing. A kernel failure after an
        // earlier option succeeded leaves that option applied.
        let resolved = super::resolve_active(opts.active, opts.active_count, active)
            .map_err(|()| io::Error::from(io::ErrorKind::InvalidInput))?;
        super::set_entry_kernel_options(&entry, kernel)?;
        super::ensure_owner(&mut opts, pid);
        let notices = super::update_options(&mut opts, packet, Some(resolved), true);
        for _ in 0..notices {
            deliver(opts.controlling_pid, ActiveMessage::Passive);
        }
        if opts.active == ActiveMode::Passive {
            entry.windows_active_ready.notify_one();
            return Ok(());
        }
        if opts.windows_active_reader || !matches!(entry.socket, Socket::Stream(_)) {
            return Ok(());
        }
        opts.windows_active_reader = true;
    }
    std::thread::spawn(move || {
        let Socket::Stream(stream) = &entry.socket else {
            unreachable!()
        };
        let mut readiness = Ok(false);
        loop {
            let mut opts = entry.opts.lock();
            if opts.active == ActiveMode::Passive || opts.windows_closed {
                opts.windows_active_reader = false;
                return;
            }
            // Never wait on the read lock while holding options. A passive
            // receive can own the read lock while it needs the option lock.
            let Some(reader) = entry.windows_read.try_lock() else {
                entry.windows_active_ready.wait(&mut opts);
                continue;
            };
            let mut failed = None;
            let ready = match std::mem::replace(&mut readiness, Ok(false)) {
                Ok(ready) => ready,
                Err(error) => {
                    failed = Some(error);
                    true
                }
            };
            let outcome = read_step(
                &mut opts,
                u32::MAX,
                ReadPolicy { lines: LineLimit::Reject, reason: ReasonTerm::Binary, inline: false, stop_on_partial: false },
                |chunk| {
                    if let Some(error) = failed.take() {
                        return Err(error);
                    }
                    if !ready {
                        return Ok(None);
                    }
                    match read_chunk(stream, Some(Instant::now()), chunk, || false) {
                        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
                        Err(error) => Err(error),
                        Ok(n) => {
                            entry.stats.received(n);
                            Ok(Some(n))
                        }
                    }
                },
                |route, message| deliver(route.owner, message),
            );
            if outcome.ended || !outcome.active {
                opts.windows_active_reader = false;
                if outcome.close {
                    drop(reader);
                    drop(opts);
                    super::remove(handle);
                }
                return;
            }
            // Readiness does not own bytes. Release both locks while idle so a
            // passive poll can take the retained prefix.
            drop(reader);
            drop(opts);
            if outcome.more {
                // The read bound ended the turn with data still queued: let a
                // passive receive or setopts take the locks, then read again.
                std::thread::yield_now();
                readiness = Ok(true);
                continue;
            }
            readiness = wait_readable(stream.as_ref());
        }
    });
    Ok(())
}

#[cfg(test)]
mod cancel_probe {
    use std::cell::RefCell;
    use windows_sys::Win32::Foundation::HANDLE;

    type BeforeCancel = Box<dyn FnOnce(HANDLE)>;
    thread_local! {
        pub(super) static BEFORE_CANCEL: RefCell<Option<BeforeCancel>> = const { RefCell::new(None) };
    }
}

fn read_chunk(
    stream: &TcpStream,
    deadline: Option<Instant>,
    chunk: &mut [u8],
    closed: impl Fn() -> bool,
) -> io::Result<usize> {
    use windows_sys::Win32::Networking::WinSock::{WSARecv, WSABUF, WSAESHUTDOWN};

    if closed() {
        return Ok(0);
    }
    let buf = WSABUF {
        len: chunk.len() as u32,
        buf: chunk.as_mut_ptr(),
    };
    let mut flags = 0;
    let read = overlapped(stream, deadline, &closed, |socket, op| unsafe {
        WSARecv(socket, &buf, 1, std::ptr::null_mut(), &mut flags, op, None)
    });
    // A local close and a shut-down socket both end the stream for a reader.
    if closed() || read.as_ref().is_err_and(|error| error.raw_os_error() == Some(WSAESHUTDOWN)) {
        return Ok(0);
    }
    read
}

/// Writes what the socket takes before the deadline. An overlapped send waits
/// without changing the socket's shared timeout options. A send cut off by the
/// deadline returns its `TimedOut`, and one cut off by close `NotFound`; part
/// of its bytes may already be on their way, as with OTP's `send_timeout`.
pub(crate) fn send_until(
    handle: SocketHandle,
    stream: &TcpStream,
    data: &[u8],
    deadline: Instant,
) -> io::Result<usize> {
    use windows_sys::Win32::Networking::WinSock::{WSASend, WSABUF};

    let closed = || get_entry(handle).is_none();
    let buf = WSABUF {
        len: data.len().min(u32::MAX as usize) as u32,
        buf: data.as_ptr().cast_mut(),
    };
    overlapped(stream, Some(deadline), &closed, |socket, op| unsafe {
        WSASend(socket, &buf, 1, std::ptr::null_mut(), 0, op, None)
    })
}

/// Runs one overlapped Winsock operation that `submit` starts, waiting for it
/// until the deadline or until `closed` turns true, and then cancelling it.
/// The bytes it moved, or the Winsock error it ended with; a cancelled one
/// that did not complete ends with the reason it was cancelled.
fn overlapped(
    stream: &TcpStream,
    deadline: Option<Instant>,
    closed: &impl Fn() -> bool,
    submit: impl FnOnce(usize, *mut windows_sys::Win32::System::IO::OVERLAPPED) -> i32,
) -> io::Result<usize> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Networking::WinSock::{
        WSAGetOverlappedResult, WSA_IO_PENDING, WSA_OPERATION_ABORTED,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};

    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // The operation must keep the socket, event, OVERLAPPED and buffer alive
    // until completion, including when a deadline or close cancels it.
    let _event_owner = unsafe { OwnedHandle::from_raw_handle(event) };
    let socket = stream.as_raw_socket() as usize;
    let mut op = OVERLAPPED {
        hEvent: event,
        ..OVERLAPPED::default()
    };
    let op_ptr = std::ptr::addr_of_mut!(op);
    let submitted = submit(socket, op_ptr);
    let mut cancelled = None;
    if submitted != 0 {
        let error = unsafe { WSAGetLastError() };
        if error != WSA_IO_PENDING {
            return Err(io::Error::from_raw_os_error(error));
        }

        // A pending receive owns its bytes without a readiness-to-read gap,
        // and neither direction changes shared socket options. Recheck even
        // for infinity: shutdown alone need not complete a pending operation.
        cancelled = loop {
            if closed() {
                break Some(io::ErrorKind::NotFound.into());
            }
            let wait_ms = deadline.map_or(CANCEL_CHECK_MS, |at| {
                at.saturating_duration_since(Instant::now())
                    .as_nanos()
                    .div_ceil(1_000_000)
                    .min(u128::from(CANCEL_CHECK_MS)) as u32
            });
            match unsafe { WaitForSingleObject(event, wait_ms) } {
                WAIT_OBJECT_0 => break None,
                WAIT_TIMEOUT if deadline.is_some_and(|at| Instant::now() >= at) => {
                    break Some(tcp::deadline_passed());
                }
                WAIT_TIMEOUT => continue,
                _ => break Some(io::Error::last_os_error()),
            }
        };
        if cancelled.is_some() {
            #[cfg(test)]
            if let Some(probe) = cancel_probe::BEFORE_CANCEL.with(|slot| slot.borrow_mut().take()) {
                probe(event);
            }
            // CancelIoEx targets only this OVERLAPPED. Completion can win the
            // race, so always reap it and keep any bytes it transferred.
            unsafe { CancelIoEx(socket as HANDLE, op_ptr) };
        }
    }

    let mut bytes = 0;
    let mut flags = 0;
    let completed = unsafe { WSAGetOverlappedResult(socket, op_ptr, &mut bytes, 1, &mut flags) };
    let error = (completed == 0).then(|| unsafe { WSAGetLastError() });
    match (error, cancelled) {
        (None, _) => Ok(bytes as usize),
        (Some(WSA_OPERATION_ABORTED), Some(reason)) => Err(reason),
        (Some(error), _) => Err(io::Error::from_raw_os_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::Write;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    #[test]
    fn windows_passive_cancel_reaps_and_retains_completed_bytes() {
        const TEST: &str =
            "socket::windows::tests::windows_passive_cancel_reaps_and_retains_completed_bytes";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // NERA-596: if completion wins after the deadline chooses to cancel,
        // the next passive receive must still see bytes owned by that read.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let handle = super::super::register(Socket::Stream(Arc::new(stream))).unwrap();
        let expected = b"STATUS\r\n";
        let (prefix, suffix) = expected.split_at(b"STAT".len());
        let mut sender = peer.try_clone().unwrap();
        let completed = Rc::new(Cell::new(false));
        let observed = Rc::clone(&completed);
        cancel_probe::BEFORE_CANCEL.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |event| {
                // The deadline fired on a pending read. Let the real socket
                // complete it before CancelIoEx tries to cancel it.
                observed.set(
                    sender.write_all(prefix).is_ok()
                        && unsafe { WaitForSingleObject(event, 2000) } == WAIT_OBJECT_0,
                );
            }));
        });
        let first = recv_passive(
            handle,
            ReceiveKind::Exact(expected.len()),
            Some(Instant::now() + Duration::from_millis(40)),
            false,
        );
        assert!(
            completed.get(),
            "pending read did not complete before cancellation"
        );
        assert!(matches!(first, IoResult::Timeout), "{first:?}");
        peer.write_all(suffix).unwrap();
        let next = recv_passive(
            handle,
            ReceiveKind::Exact(expected.len()),
            Some(Instant::now() + Duration::from_secs(2)),
            false,
        );
        assert!(super::super::remove(handle));
        assert!(matches!(next, IoResult::OkBytes(bytes) if bytes == expected));
    }
}
