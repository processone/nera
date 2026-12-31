//! Waits for Windows sockets without mutating shared receive timeout options.

use super::active_read::{read_step, ReadPolicy};
use super::tcp::{self, ActiveMessage, LineLimit, ReadPath, ReasonTerm, ReceiveKind};
use super::{
    get_entry, publish_accepted,
    ActiveMode, ActiveRequest, PacketMode, Socket, SocketEntry, SocketHandle, REGISTRY,
};
use crate::process::{IoResult, ProcessId};
use std::io;
use std::net::TcpStream;
use std::os::windows::io::AsRawSocket;
use std::sync::Arc;
use std::time::Instant;
use windows_sys::Win32::Networking::WinSock::{WSAGetLastError, WSAPoll, POLLRDNORM, WSAPOLLFD};

// A cloned socket stays open while a reader or sender owns it. Bound how long
// it can wait before noticing local close, cancellation or a mode change.
const CANCEL_CHECK_MS: u32 = 100;

pub(super) fn on_close(entry: &SocketEntry) {
    let mut opts = entry.opts.lock();
    opts.windows_closed = true;
    entry.windows_active_ready.notify_one();
}

/// Whether `socket` has something to read within `ms`: data, the peer's
/// close, an error or, for a listener, a connection.
fn wait_readable(socket: &impl AsRawSocket, ms: u32) -> io::Result<bool> {
    let mut poll = WSAPOLLFD {
        fd: socket.as_raw_socket() as usize,
        events: POLLRDNORM,
        revents: 0,
    };
    match unsafe { WSAPoll(&mut poll, 1, ms as i32) } {
        -1 => Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() })),
        n => Ok(n > 0),
    }
}

/// One nonblocking accept attempt, serialized with removal.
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

/// Reads what the socket holds now, or `WouldBlock`. The stream stays in
/// blocking mode for the active reader and the senders, so the read is an
/// overlapped one that is cancelled at once when nothing is queued; bytes it
/// won before the cancel are returned, not lost.
pub(super) fn read_now(stream: &TcpStream, chunk: &mut [u8]) -> io::Result<usize> {
    if !wait_readable(stream, 0)? {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    zero_wait_read(read_chunk(stream, Some(Instant::now()), chunk, || false))
}

/// What a zero-wait read's result means for a passive receive. Only the
/// wait's own cancellation, whose error has no OS code, means nothing is
/// queued: a Winsock `WSAETIMEDOUT` is the connection failing, and the receive
/// answers it as a timeout.
fn zero_wait_read(read: io::Result<usize>) -> io::Result<usize> {
    match read {
        Err(error) if error.kind() == io::ErrorKind::TimedOut && error.raw_os_error().is_none() => {
            Err(io::ErrorKind::WouldBlock.into())
        }
        read => read,
    }
}

/// Reads a parked receive takes per attempt. WSAPoll is level-triggered, so a
/// receive that stops with bytes still queued is polled ready again on the
/// next turn, and one large receive cannot hold the readiness thread from the
/// other sockets. The Unix reactor's edge-triggered poll gives no such second
/// look, which is why the bound lives here and not in the shared read loop.
const READS_PER_ATTEMPT: usize = 16;

/// One step of a passive receive: what `tcp::receive` makes of the bytes
/// queued now. A receive started by a process (`Inline`) waits behind any
/// receive already parked on the socket, and gives up at once when it only
/// polls. The parked receive at the head of the socket's queue reads on the
/// readiness thread (`Reactor`).
///
/// An `Inline` step that answers `None` has reserved its parked place and
/// given its prefix back to the front of the socket's queue, both before it
/// let go of the read turn, so no other reader can take bytes from behind the
/// prefix or slip in ahead of the parked receive.
fn step(
    entry: &SocketEntry,
    handle: SocketHandle,
    kind: ReceiveKind,
    bytes: &mut Vec<u8>,
    deadline: Option<Instant>,
    poll_only: bool,
    path: ReadPath,
) -> Option<IoResult> {
    let Socket::Stream(stream) = &entry.socket else {
        return Some(IoResult::Err(io::ErrorKind::NotFound.into()));
    };
    let inline = matches!(path, ReadPath::Inline);
    let reader = {
        let mut opts = entry.opts.lock();
        let reader = if inline && opts.windows_parked > 0 { None } else { entry.windows_read.try_lock() };
        if reader.is_none() && inline && !poll_only {
            opts.windows_parked += 1;
        }
        reader
    };
    let Some(reader) = reader else {
        return poll_only.then(|| tcp::timed_out(handle, bytes));
    };
    let mut reads = 0;
    let result = tcp::receive(handle, kind, bytes, deadline, poll_only, path, |chunk, packet| {
        reads += 1;
        if !inline && reads > READS_PER_ATTEMPT {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        super::recv_entry(entry, stream, chunk, packet)
    });
    // Pair release and notification under the option lock so the active
    // reader cannot miss the notification between try_lock and waiting.
    let mut opts = entry.opts.lock();
    if result.is_none() && inline {
        super::push_front_recv_buffer(&opts, bytes);
        bytes.clear();
        opts.windows_parked += 1;
    }
    drop(reader);
    entry.windows_active_ready.notify_one();
    // Bytes a finished inline receive handed back while a receive was parked
    // lead the socket now, and the parked one must see them without new
    // readiness.
    let handed_back = inline && result.is_some() && opts.windows_parked > 0 && !opts.recv_buffer.lock().is_empty();
    drop(opts);
    if handed_back {
        crate::readiness::nudge();
    }
    result
}

/// A passive receive as `gen_tcp:recv/3` starts it: finished at once, or
/// parked on the readiness thread (`None`) until it can finish.
pub(crate) fn receive(
    handle: SocketHandle,
    pid: ProcessId,
    kind: ReceiveKind,
    deadline: Option<Instant>,
    poll_only: bool,
) -> Option<IoResult> {
    let Some(entry) = get_entry(handle) else {
        return Some(IoResult::Closed);
    };
    let mut bytes = Vec::new();
    if let Some(result) = step(&entry, handle, kind, &mut bytes, deadline, poll_only, ReadPath::Inline) {
        return Some(result);
    }
    let parked = ParkedReceive { entry, handle, kind, bytes };
    crate::readiness::receive(pid, parked, deadline).err()
}

/// A passive receive parked on the readiness thread. While it lives it holds
/// the place its first step reserved: the socket's inline receives wait
/// behind it and the active reader stays out. A receive that ends without a
/// result leaves its prefix as `tcp::timed_out` and `tcp::abandon_receive`
/// say; one dropped any other way, as when its wait could not be parked,
/// gives the prefix back to the front of the socket's queue.
pub(crate) struct ParkedReceive {
    entry: Arc<SocketEntry>,
    handle: SocketHandle,
    kind: ReceiveKind,
    bytes: Vec<u8>,
}

impl ParkedReceive {
    /// A receive that has reserved its parked place, as its first step does.
    #[cfg(test)]
    pub(crate) fn reserve(handle: SocketHandle, kind: ReceiveKind) -> Self {
        let entry = get_entry(handle).expect("an open socket");
        entry.opts.lock().windows_parked += 1;
        ParkedReceive { entry, handle, kind, bytes: Vec::new() }
    }

    pub(crate) fn handle(&self) -> SocketHandle {
        self.handle
    }

    pub(crate) fn kind(&self) -> ReceiveKind {
        self.kind
    }

    /// Whether an attempt can finish without the socket becoming readable:
    /// bytes wait in front of the kernel's queue, or the read side was shut
    /// down, which a poll need not report.
    pub(crate) fn runs_without_readiness(&self) -> bool {
        let opts = self.entry.opts.lock();
        opts.windows_read_shut || !opts.recv_buffer.lock().is_empty()
    }

    /// One step on the readiness thread. A result owns or has given back every
    /// byte the receive read.
    pub(crate) fn attempt(&mut self, deadline: Option<Instant>) -> Option<IoResult> {
        let result = step(&self.entry, self.handle, self.kind, &mut self.bytes, deadline, false, ReadPath::Reactor);
        if result.is_some() {
            self.bytes.clear();
        }
        result
    }

    /// The receive's deadline passed.
    pub(crate) fn time_out(mut self) -> IoResult {
        tcp::timed_out(self.handle, &std::mem::take(&mut self.bytes))
    }

    /// Nobody takes the receive's result: its process exited, or its socket
    /// closed.
    pub(crate) fn abandon(mut self) {
        tcp::abandon_receive(self.handle, self.kind, &std::mem::take(&mut self.bytes));
    }
}

impl Drop for ParkedReceive {
    fn drop(&mut self) {
        let mut opts = self.entry.opts.lock();
        super::push_front_recv_buffer(&opts, &self.bytes);
        opts.windows_parked -= 1;
        if opts.windows_parked == 0 {
            self.entry.windows_active_ready.notify_one();
        }
    }
}

/// A local `shutdown(read)`: receives parked on the socket end as closed, as
/// a receive after it does.
pub(super) fn on_read_shutdown(entry: &SocketEntry) {
    entry.opts.lock().windows_read_shut = true;
    crate::readiness::nudge();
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
            // A parked passive receive owns the socket's bytes until it ends.
            let reader = if opts.windows_parked > 0 { None } else { entry.windows_read.try_lock() };
            let Some(reader) = reader else {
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
            readiness = wait_readable(stream.as_ref(), CANCEL_CHECK_MS);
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
    use std::net::TcpListener;
    use std::rc::Rc;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    #[test]
    fn windows_connection_timeout_ends_a_passive_receive_as_timeout_with_its_prefix() {
        const TEST: &str =
            "socket::windows::tests::windows_connection_timeout_ends_a_passive_receive_as_timeout_with_its_prefix";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        use windows_sys::Win32::Networking::WinSock::WSAETIMEDOUT;
        // A Winsock WSAETIMEDOUT on a parked receive's read is the connection
        // failing, so the receive answers timeout and its prefix leads the next
        // receive, as the blocking receive did; it is not "nothing queued",
        // which parks the receive again. The zero wait's own cancellation is.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let _peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let handle = super::super::register(Socket::Stream(Arc::new(stream))).unwrap();
        let ends = |kind, failure: fn() -> io::Error| {
            let mut reads = 0;
            let mut bytes = Vec::new();
            let result = tcp::receive(handle, kind, &mut bytes, None, false, ReadPath::Reactor, |chunk, _| {
                reads += 1;
                zero_wait_read(if reads == 1 {
                    chunk[..4].copy_from_slice(b"STAT");
                    Ok(4)
                } else {
                    Err(failure())
                })
            });
            let kept: Vec<u8> = get_entry(handle).unwrap().opts.lock().recv_buffer.lock().drain(..).collect();
            (result, kept, bytes)
        };
        let exact = ends(ReceiveKind::Exact(8), || io::Error::from_raw_os_error(WSAETIMEDOUT));
        let line = ends(ReceiveKind::Line, || io::Error::from_raw_os_error(WSAETIMEDOUT));
        let cancelled = ends(ReceiveKind::Exact(8), tcp::deadline_passed);
        assert!(super::super::remove(handle));

        assert!(matches!(exact.0, Some(IoResult::Timeout)), "exact: {:?}", exact.0);
        assert_eq!(exact.1, b"STAT", "exact receive's prefix");
        assert!(matches!(line.0, Some(IoResult::Timeout)), "line: {:?}", line.0);
        assert_eq!(line.1, b"STAT", "line receive's prefix");
        assert!(cancelled.0.is_none(), "cancelled zero wait: {:?}", cancelled.0);
        assert_eq!(cancelled.2, b"STAT", "the parked receive keeps its prefix");
    }

    #[test]
    fn windows_passive_cancel_reaps_and_retains_completed_bytes() {
        const TEST: &str =
            "socket::windows::tests::windows_passive_cancel_reaps_and_retains_completed_bytes";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // NERA-596: if completion wins after the deadline chooses to cancel,
        // the bytes that read won are returned to its reader, not lost.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let prefix = b"STAT";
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
        let mut chunk = [0u8; 8];
        let read = read_chunk(
            &stream,
            Some(Instant::now() + Duration::from_millis(40)),
            &mut chunk,
            || false,
        );
        assert!(
            completed.get(),
            "pending read did not complete before cancellation"
        );
        assert_eq!(read.unwrap(), prefix.len());
        assert_eq!(&chunk[..prefix.len()], prefix);
    }
}
