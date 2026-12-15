//! Waits for Windows sockets without mutating shared receive timeout options.

use super::{
    append_line_bytes, drain_recv_buffer, get_entry, push_front_recv_buffer, read_passive_line,
    register, requeue_line_buffer, restore_recv_buffer, set_packet, ActiveMode, PacketMode, Socket,
    SocketEntry, SocketHandle, SocketOpts, MAX_LINE_BYTES, REGISTRY,
};
use crate::process::{IoResult, ProcessId};
use std::io;
use std::net::{TcpListener, TcpStream};
use std::os::windows::io::AsRawSocket;
use std::sync::Arc;
use std::time::Instant;
use windows_sys::Win32::Networking::WinSock::{WSAGetLastError, WSAPoll, POLLRDNORM, WSAPOLLFD};

// A cloned socket stays open while a worker owns it. Bound how long the
// worker can wait before noticing local close, cancellation or a mode change.
const CANCEL_CHECK_MS: u32 = 100;

pub(super) fn remove(handle: SocketHandle) -> bool {
    let removed = REGISTRY.write().remove(handle);
    let Some(entry) = removed else {
        return false;
    };
    {
        let mut opts = entry.opts.lock();
        opts.windows_closed = true;
        entry.windows_active_ready.notify_one();
    }
    if let Socket::Stream(stream) = &entry.socket {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
    true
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

pub(crate) fn accept(
    handle: SocketHandle,
    cancelled: impl Fn() -> bool,
) -> io::Result<SocketHandle> {
    let entry = get_entry(handle).ok_or(io::ErrorKind::NotFound)?;
    let Socket::Listener(listener) = &entry.socket else {
        return Err(io::ErrorKind::NotFound.into());
    };
    let stream = wait_accept(handle, listener, cancelled)?;
    let socket = register(Socket::Stream(Arc::new(stream)))?;
    let packet = entry.opts.lock().packet;
    set_packet(socket, packet);
    Ok(socket)
}

pub(crate) fn recv_passive(
    handle: SocketHandle,
    length: usize,
    packet: PacketMode,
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
    let result = read_passive(handle, &entry, stream, length, packet, deadline, poll_only);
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
    length: usize,
    packet: PacketMode,
    deadline: Option<Instant>,
    poll_only: bool,
) -> IoResult {
    let read = |chunk: &mut [u8]| {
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
        read_chunk(stream, deadline, chunk, || get_entry(handle).is_none())
    };
    let mut bytes = Vec::new();
    if packet == PacketMode::Line {
        return read_passive_line(handle, &mut bytes, deadline, poll_only, read).unwrap_or_else(
            || {
                restore_recv_buffer(handle, &bytes);
                IoResult::Timeout
            },
        );
    }

    let mut chunk = [0; 4096];
    loop {
        let amount = if length == 0 {
            chunk.len()
        } else {
            (length - bytes.len()).min(chunk.len())
        };
        match read(&mut chunk[..amount]) {
            Ok(0) => return IoResult::Closed,
            Ok(n) => {
                bytes.extend_from_slice(&chunk[..n]);
                if length == 0 || bytes.len() == length {
                    return IoResult::OkBytes(bytes);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return IoResult::Err(e),
        }
        if !poll_only && deadline.is_some_and(|at| Instant::now() >= at) {
            break;
        }
    }
    restore_recv_buffer(handle, &bytes);
    IoResult::Timeout
}

pub(crate) fn set_options(
    handle: SocketHandle,
    pid: ProcessId,
    active: Option<ActiveMode>,
    packet: Option<PacketMode>,
    deliver: impl Fn(ProcessId, io::Result<Vec<u8>>) + Send + 'static,
) {
    let Some(entry) = get_entry(handle) else {
        return;
    };
    {
        let mut opts = entry.opts.lock();
        if opts.windows_closed {
            return;
        }
        if opts.controlling_pid.get() == 0 {
            opts.controlling_pid = pid;
        }
        if let Some(packet) = packet {
            opts.packet = packet;
        }
        if let Some(active) = active {
            opts.active = active;
        }
        if opts.active == ActiveMode::Passive || opts.packet == PacketMode::Raw {
            requeue_line_buffer(&mut opts);
        }
        if opts.active == ActiveMode::Passive {
            entry.windows_active_ready.notify_one();
            return;
        }
        if opts.windows_active_reader || !matches!(entry.socket, Socket::Stream(_)) {
            return;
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
            let result = std::mem::replace(&mut readiness, Ok(false))
                .and_then(|ready| read_active_chunk(stream, &mut opts, ready));
            match result {
                Ok(ActiveRead::Wait) => {
                    // Readiness does not own bytes. Release both locks while
                    // idle so a passive poll can take the retained prefix.
                    drop(reader);
                    drop(opts);
                    readiness = wait_readable(stream.as_ref());
                }
                Ok(ActiveRead::More) => {}
                Ok(ActiveRead::Packet(bytes)) => {
                    let once = opts.active == ActiveMode::Once;
                    if once {
                        opts.active = ActiveMode::Passive;
                        opts.windows_active_reader = false;
                    }
                    // Publish before releasing options so no active message
                    // from this read can follow a completed demotion.
                    deliver(opts.controlling_pid, Ok(bytes));
                    if once {
                        return;
                    }
                }
                Err(error) => {
                    opts.line_buffer.clear();
                    opts.active = ActiveMode::Passive;
                    opts.windows_active_reader = false;
                    deliver(opts.controlling_pid, Err(error));
                    return;
                }
            }
        }
    });
}

enum ActiveRead {
    Wait,
    More,
    Packet(Vec<u8>),
}

fn read_active_chunk(
    stream: &TcpStream,
    opts: &mut SocketOpts,
    ready: bool,
) -> io::Result<ActiveRead> {
    let mut chunk = [0; 4096];
    let amount = if opts.packet == PacketMode::Line {
        (MAX_LINE_BYTES + 1 - opts.line_buffer.len()).min(chunk.len())
    } else {
        chunk.len()
    };
    let chunk = &mut chunk[..amount];
    let n = drain_recv_buffer(opts, chunk, opts.packet);
    let n = if n > 0 {
        n
    } else if ready {
        match read_chunk(stream, Some(Instant::now()), chunk, || false) {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(ActiveRead::Wait),
            result => result?,
        }
    } else {
        return Ok(ActiveRead::Wait);
    };
    if n == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if opts.packet == PacketMode::Raw {
        return Ok(ActiveRead::Packet(chunk[..n].to_vec()));
    }
    let (complete, tail) = append_line_bytes(&mut opts.line_buffer, &chunk[..n]);
    if opts.line_buffer.len() > MAX_LINE_BYTES {
        use windows_sys::Win32::Networking::WinSock::WSAEMSGSIZE;
        requeue_line_buffer(opts);
        return Err(io::Error::from_raw_os_error(WSAEMSGSIZE));
    }
    if complete {
        push_front_recv_buffer(opts, tail);
        Ok(ActiveRead::Packet(std::mem::take(&mut opts.line_buffer)))
    } else {
        Ok(ActiveRead::More)
    }
}

fn read_chunk(
    stream: &TcpStream,
    deadline: Option<Instant>,
    chunk: &mut [u8],
    closed: impl Fn() -> bool,
) -> io::Result<usize> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Networking::WinSock::{
        WSAGetOverlappedResult, WSARecv, WSABUF, WSAESHUTDOWN, WSA_IO_PENDING,
        WSA_OPERATION_ABORTED,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};

    if closed() {
        return Ok(0);
    }

    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // The operation must keep the socket, event, OVERLAPPED and buffer alive
    // until completion, including when a deadline or close cancels the read.
    let _event_owner = unsafe { OwnedHandle::from_raw_handle(event) };
    let socket = stream.as_raw_socket() as usize;
    let mut op = OVERLAPPED {
        hEvent: event,
        ..OVERLAPPED::default()
    };
    let op_ptr = std::ptr::addr_of_mut!(op);
    let buf = WSABUF {
        len: chunk.len() as u32,
        buf: chunk.as_mut_ptr(),
    };
    let mut flags = 0;
    let submitted = unsafe {
        WSARecv(
            socket,
            &buf,
            1,
            std::ptr::null_mut(),
            &mut flags,
            op_ptr,
            None,
        )
    };
    let mut cancelled = None;
    if submitted != 0 {
        let error = unsafe { WSAGetLastError() };
        if error != WSA_IO_PENDING {
            return if error == WSAESHUTDOWN || closed() {
                Ok(0)
            } else {
                Err(io::Error::from_raw_os_error(error))
            };
        }

        // A pending operation owns its bytes without a readiness-to-read gap
        // and does not change shared socket options. Recheck even for infinity:
        // shutdown alone need not complete an already pending receive.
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
                    break Some(io::ErrorKind::TimedOut.into());
                }
                WAIT_TIMEOUT => continue,
                _ => break Some(io::Error::last_os_error()),
            }
        };
        if cancelled.is_some() {
            // CancelIoEx targets only this OVERLAPPED. Completion can win the
            // race, so always reap it and keep any bytes it transferred.
            unsafe { CancelIoEx(socket as HANDLE, op_ptr) };
        }
    }

    let mut bytes = 0;
    let completed = unsafe { WSAGetOverlappedResult(socket, op_ptr, &mut bytes, 1, &mut flags) };
    let error = (completed == 0).then(|| unsafe { WSAGetLastError() });
    if closed() || error == Some(WSAESHUTDOWN) {
        return Ok(0);
    }
    match (error, cancelled) {
        (None, _) => Ok(bytes as usize),
        (Some(WSA_OPERATION_ABORTED), Some(reason)) => Err(reason),
        (Some(error), _) => Err(io::Error::from_raw_os_error(error)),
    }
}
