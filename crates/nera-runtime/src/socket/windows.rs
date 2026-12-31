//! Winsock reads that wait without mutating shared receive timeout options,
//! and the sends and connects the readiness thread finishes.

use super::active_read::{read_step, Outcome, ReadPolicy};
use super::tcp::{self, ActiveMessage, LineLimit, ReadPath, ReasonTerm, ReceiveKind, WritePath};
use super::{
    get_entry, publish_accepted,
    ActiveMode, ActiveRequest, PacketMode, Socket, SocketEntry, SocketHandle, REGISTRY,
};
use crate::process::{IoResult, ProcessId};
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::os::windows::io::AsRawSocket;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use windows_sys::Win32::Networking::WinSock::{WSAGetLastError, WSAPoll, POLLRDNORM, WSAPOLLFD};

// An overlapped read keeps its socket open until it completes. Bound how long
// one with no deadline waits before it notices a local close.
const CANCEL_CHECK_MS: u32 = 100;

pub(super) fn on_close(entry: &SocketEntry) {
    entry.opts.lock().windows_closed = true;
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
    stream.set_nonblocking(true)?;
    publish_accepted(&entry, stream, handle)?.ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// Reads what the socket holds now, or `WouldBlock`. The read is an
/// overlapped one, cancelled at once when nothing is queued; bytes it won
/// before the cancel are returned, not lost.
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
/// readiness thread (`Resumed`).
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
    // Release the read turn and read the watch under the option lock: the
    // readiness thread leaves an active socket alone while its read turn is
    // taken, so a watch that thread looked at before the release is nudged.
    let mut opts = entry.opts.lock();
    if result.is_none() && inline {
        super::push_front_recv_buffer(&opts, bytes);
        bytes.clear();
        opts.windows_parked += 1;
    }
    drop(reader);
    let finished = inline && result.is_some();
    // Bytes a finished inline receive handed back while a receive was parked
    // lead the socket now, and the parked one must see them without new
    // readiness.
    let handed_back = finished && opts.windows_parked > 0 && !opts.recv_buffer.lock().is_empty();
    let watched = finished && opts.windows_watched;
    drop(opts);
    if handed_back || watched {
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
/// behind it and its active reads stay out. A receive that ends without a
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
        let result = step(&self.entry, self.handle, self.kind, &mut self.bytes, deadline, false, ReadPath::Resumed);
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
    }
}

/// A send as `gen_tcp:send/2` starts it: written at once, or parked on the
/// readiness thread (`None`) with what the socket could not take, until the
/// socket takes it, its deadline passes or it closes.
pub(crate) fn send(handle: SocketHandle, pid: ProcessId, bytes: Vec<u8>, deadline: Option<Instant>) -> Option<IoResult> {
    let (entry, stream) = match super::get_stream_entry(handle) {
        Ok(found) => found,
        Err(error) => return Some(IoResult::Err(error)),
    };
    // Held until the rest is parked, so a send that comes after this one
    // writes after it, and a parked rest is always the oldest unwritten one.
    let turn = entry.windows_write.lock();
    let mut offset = 0;
    if entry.windows_sends.load(Ordering::Acquire) == 0 {
        if let Some(result) = super::send_on(&entry, &stream, &bytes, &mut offset, WritePath::Inline) {
            return Some(result);
        }
    }
    entry.windows_sends.fetch_add(1, Ordering::AcqRel);
    let parked = ParkedSend { entry: Arc::clone(&entry), handle, bytes, offset };
    let parked = crate::readiness::send(pid, parked, deadline).err();
    drop(turn);
    parked
}

/// What a send could not write at once, parked on the readiness thread. While
/// it lives, later sends on its socket park behind it.
pub(crate) struct ParkedSend {
    entry: Arc<SocketEntry>,
    handle: SocketHandle,
    bytes: Vec<u8>,
    offset: usize,
}

impl ParkedSend {
    /// A send that holds its parked place, as one its process parked does.
    #[cfg(test)]
    fn reserve(handle: SocketHandle, bytes: Vec<u8>) -> Self {
        let entry = get_entry(handle).expect("an open socket");
        entry.windows_sends.fetch_add(1, Ordering::AcqRel);
        ParkedSend { entry, handle, bytes, offset: 0 }
    }

    pub(crate) fn handle(&self) -> SocketHandle {
        self.handle
    }

    /// Writes what the socket takes now. A send its socket's close cut off
    /// answers `closed`, as one that starts after the close does.
    pub(crate) fn attempt(&mut self) -> Option<IoResult> {
        let Socket::Stream(stream) = &self.entry.socket else {
            return Some(IoResult::Err(io::ErrorKind::NotFound.into()));
        };
        let _turn = self.entry.windows_write.lock();
        match super::send_on(&self.entry, stream, &self.bytes, &mut self.offset, WritePath::Reactor) {
            // The close marks the socket before it shuts the stream down.
            Some(IoResult::Err(_)) if self.entry.opts.lock().windows_closed => Some(IoResult::Closed),
            result => result,
        }
    }
}

impl Drop for ParkedSend {
    fn drop(&mut self) {
        self.entry.windows_sends.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What a connect does with its result on the thread that finishes it: apply
/// the caller's options to the stream it opened, or answer why it could not.
pub(crate) type Opened = Box<dyn FnOnce(io::Result<SocketHandle>) -> IoResult + Send>;

/// The error a connect answers when its deadline passes. It has no OS code,
/// which keeps it apart from a connection the system timed out.
pub(crate) fn connect_expired() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "connect deadline")
}

/// How a connect stands once started.
pub(crate) enum Connecting {
    /// It connected, or failed, at once.
    Done(IoResult),
    /// Its stream is still connecting, for the readiness thread to finish.
    Pending(ParkedConnect),
}

/// Starts a connect to `targets` in order, as `gen_tcp:connect/4` does: each
/// address is tried until one accepts, every one has failed, or `deadline`
/// passes.
pub(crate) fn connect(
    pid: ProcessId,
    targets: Vec<SocketAddr>,
    deadline: Option<Instant>,
    opened: Opened,
) -> Connecting {
    if deadline.is_some_and(|at| Instant::now() >= at) {
        return Connecting::Done(opened(Err(connect_expired())));
    }
    let mut parked = ParkedConnect {
        pid,
        stream: None,
        targets: targets.into_iter(),
        last: io::Error::new(io::ErrorKind::InvalidInput, "no address to connect to"),
        opened: Some(opened),
    };
    match parked.next() {
        Some(result) => Connecting::Done(result),
        None => Connecting::Pending(parked),
    }
}

/// A connect to a name, run on an I/O worker: the worker looks the name up,
/// which cannot be interrupted, and a connect still in progress afterwards
/// waits on the readiness thread, which answers the process, so the worker
/// is free again. The deadline is checked before the lookup and after it.
pub(crate) fn connect_after_lookup(
    pid: ProcessId,
    addr: &str,
    port: u16,
    deadline: Option<Instant>,
    opened: Opened,
) -> IoResult {
    use std::net::ToSocketAddrs;
    if deadline.is_some_and(|at| Instant::now() >= at) {
        return opened(Err(connect_expired()));
    }
    let targets = match (addr, port).to_socket_addrs() {
        Ok(targets) => targets.collect(),
        Err(error) => return opened(Err(error)),
    };
    let parked = match connect(pid, targets, deadline, opened) {
        Connecting::Done(result) => return result,
        Connecting::Pending(parked) => parked,
    };
    // A cancelled request is answered by nobody: its process exited.
    if !crate::io_pool::hand_off() {
        return IoResult::Closed;
    }
    match crate::readiness::connect(pid, parked, deadline) {
        // An exit whose cleanup ran between the hand-off and the park found
        // no wait to cancel; its status was published before that cleanup.
        Ok(()) if super::has_exited(pid) => crate::readiness::cancel_for_pid(pid),
        Ok(()) => {}
        Err(result) => crate::io_pool::wake_process_with_result(pid, result),
    }
    // The worker drops what a handed-off request returns.
    IoResult::Ok
}

/// A connect in progress on the readiness thread. Its stream stays open, and
/// its poll valid, until the thread drops the connect.
pub(crate) struct ParkedConnect {
    pid: ProcessId,
    stream: Option<Arc<TcpStream>>,
    targets: std::vec::IntoIter<SocketAddr>,
    last: io::Error,
    opened: Option<Opened>,
}

impl ParkedConnect {
    /// The connecting stream, for the poll.
    pub(crate) fn stream(&self) -> Option<&Arc<TcpStream>> {
        self.stream.as_ref()
    }

    /// Where the connect stands: `None` while its stream still connects.
    pub(crate) fn attempt(&mut self) -> Option<IoResult> {
        let Some(stream) = self.stream.take() else {
            return self.next();
        };
        match connected(&stream) {
            None => {
                self.stream = Some(stream);
                None
            }
            Some(Ok(())) => Some(self.open(super::register(Socket::Stream(stream)))),
            Some(Err(error)) => {
                self.last = error;
                self.next()
            }
        }
    }

    /// The deadline passed before a connection was made.
    pub(crate) fn time_out(mut self) -> IoResult {
        self.stream = None;
        self.open(Err(connect_expired()))
    }

    /// Starts the next address: `None` while it connects, or the connect's
    /// answer when it connected at once or no address is left.
    fn next(&mut self) -> Option<IoResult> {
        self.stream = None;
        while let Some(target) = self.targets.next() {
            match start_connect(target) {
                Ok((stream, false)) => {
                    self.stream = Some(Arc::new(stream));
                    return None;
                }
                Ok((stream, true)) => return Some(self.open(super::register(Socket::Stream(Arc::new(stream))))),
                Err(error) => self.last = error,
            }
        }
        let last = std::mem::replace(&mut self.last, io::ErrorKind::Other.into());
        Some(self.open(Err(last)))
    }

    /// The caller's answer for `stream`. A connection made for a process that
    /// exited is closed, as an accepted one is.
    fn open(&mut self, stream: io::Result<SocketHandle>) -> IoResult {
        let Some(opened) = self.opened.take() else {
            return IoResult::Closed;
        };
        match opened(stream) {
            // The caller made the process the stream's owner, so either the
            // exit's cleanup closes it or this sees the exit.
            IoResult::OkHandle(handle) if super::has_exited(self.pid) => {
                super::remove(handle);
                IoResult::Closed
            }
            result => result,
        }
    }
}

/// Starts a nonblocking connect to `target`: the stream, and whether it is
/// connected already.
fn start_connect(target: SocketAddr) -> io::Result<(TcpStream, bool)> {
    use socket2::{Domain, Protocol, Type};
    let socket = socket2::Socket::new(Domain::for_address(target), Type::STREAM, Some(Protocol::TCP))?;
    socket.set_nonblocking(true)?;
    match socket.connect(&target.into()) {
        Ok(()) => Ok((socket.into(), true)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok((socket.into(), false)),
        Err(error) => Err(error),
    }
}

/// Whether a nonblocking connect finished: `None` while it is in progress,
/// otherwise how it ended. Winsock gives a connecting socket its peer address
/// before it connects, and WSAPoll before Windows 10 version 2004 never
/// reports a failed connect, so `select` decides: writable means connected,
/// an exception that the connect failed.
fn connected(stream: &TcpStream) -> Option<io::Result<()>> {
    use windows_sys::Win32::Networking::WinSock::{select, FD_SET, SOCKET_ERROR, TIMEVAL};
    let one = || {
        let mut set = FD_SET { fd_count: 1, fd_array: [0; 64] };
        set.fd_array[0] = stream.as_raw_socket() as usize;
        set
    };
    let (mut writable, mut failed) = (one(), one());
    let now = TIMEVAL { tv_sec: 0, tv_usec: 0 };
    if unsafe { select(0, std::ptr::null_mut(), &mut writable, &mut failed, &now) } == SOCKET_ERROR {
        return Some(Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() })));
    }
    if failed.fd_count > 0 {
        return Some(Err(match stream.take_error() {
            Ok(Some(error)) | Err(error) => error,
            Ok(None) => io::Error::other("connect failed with no error set"),
        }));
    }
    (writable.fd_count > 0).then_some(Ok(()))
}

/// A local `shutdown(read)`: receives parked on the socket end as closed, as
/// a receive after it does.
pub(super) fn on_read_shutdown(entry: &SocketEntry) {
    entry.opts.lock().windows_read_shut = true;
    crate::readiness::nudge();
}

/// Applies `setopts` to a socket. An active stream socket is handed to the
/// readiness thread, which reads it for its owner through `deliver` until it
/// leaves active mode or closes.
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
        if opts.active == ActiveMode::Passive || !matches!(entry.socket, Socket::Stream(_)) {
            return Ok(());
        }
        if opts.windows_watched {
            // The thread polls the socket for the kernel's bytes. Bytes this
            // change handed back to the reads, such as a partial line a
            // switch to raw packets returns, are read only once it looks.
            let handed_back = !opts.recv_buffer.lock().is_empty();
            drop(opts);
            if handed_back {
                crate::readiness::nudge();
            }
            return Ok(());
        }
        opts.windows_watched = true;
    }
    if crate::readiness::watch_active(handle, Box::new(deliver)).is_ok() {
        return Ok(());
    }
    // Nothing reads the socket, so it does not stay active.
    let mut opts = entry.opts.lock();
    opts.windows_watched = false;
    opts.active = ActiveMode::Passive;
    opts.active_count = 0;
    super::requeue_line_buffer(&mut opts);
    Err(io::Error::other("the socket readiness thread is unavailable"))
}

/// How an active socket's messages reach their processes.
pub(crate) type Deliver = Box<dyn Fn(ProcessId, ActiveMessage<'_>) + Send>;

/// What the readiness thread does with an active socket's watch on a turn.
pub(crate) enum Look {
    /// The socket closed or left active mode: the watch ends.
    Ended,
    /// A passive receive holds the socket's bytes; the watch waits for it.
    Held,
    /// Poll the socket, and read it without waiting (`now`) when bytes are
    /// already queued in front of the kernel's.
    Poll { entry: Arc<SocketEntry>, now: bool },
}

/// The active read Windows has always made: a line too long for a passive
/// receive is an error here too. A read error's reason is OTP's atom.
const ACTIVE_READ: ReadPolicy = ReadPolicy {
    lines: LineLimit::Reject,
    reason: ReasonTerm::Atom,
    inline: false,
    stop_on_partial: false,
};

/// What the readiness thread does with the watch of active socket `handle`.
pub(crate) fn active_look(handle: SocketHandle) -> Look {
    let Some(entry) = get_entry(handle) else {
        return Look::Ended;
    };
    let mut opts = entry.opts.lock();
    if opts.active == ActiveMode::Passive || opts.windows_closed {
        opts.windows_watched = false;
        return Look::Ended;
    }
    // A parked receive ends on the readiness thread, which looks again on its
    // next turn; a receive a process runs nudges it when it lets go.
    if opts.windows_parked > 0 || entry.windows_read.is_locked() {
        return Look::Held;
    }
    let now = !opts.recv_buffer.lock().is_empty();
    drop(opts);
    Look::Poll { entry, now }
}

/// What a read turn leaves the watch of an active socket to do.
pub(crate) enum Turn {
    /// The socket closed or left active mode: the watch ends.
    Ended,
    /// Read the socket when it is next readable.
    Wait,
    /// The step stopped at its read bound: read again on the next turn
    /// without waiting for readiness.
    Again,
}

/// One read turn of active socket `handle` on the readiness thread: the
/// shared step over what the socket holds now.
pub(crate) fn active_turn(handle: SocketHandle, deliver: &Deliver) -> Turn {
    active_turn_reading(handle, deliver, read_now)
}

/// An [`active_turn`] whose reads `read` makes, as [`read_now`] does.
fn active_turn_reading(
    handle: SocketHandle,
    deliver: &Deliver,
    read: impl Fn(&TcpStream, &mut [u8]) -> io::Result<usize>,
) -> Turn {
    let Some(entry) = get_entry(handle) else {
        return Turn::Ended;
    };
    let Socket::Stream(stream) = &entry.socket else {
        return Turn::Ended;
    };
    let mut opts = entry.opts.lock();
    if opts.active == ActiveMode::Passive || opts.windows_closed {
        opts.windows_watched = false;
        return Turn::Ended;
    }
    // Never wait on the read lock while holding options. A passive receive
    // can own the read lock while it needs the option lock.
    let reader = if opts.windows_parked > 0 { None } else { entry.windows_read.try_lock() };
    let Some(reader) = reader else {
        return Turn::Wait;
    };
    let outcome = read_step(
        &mut opts,
        u32::MAX,
        ACTIVE_READ,
        |chunk| match read(stream, chunk) {
            Ok(n) => {
                entry.stats.received(n);
                Ok(Some(n))
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        },
        |route, message| deliver(route.owner, message),
    );
    end_turn(handle, &outcome, opts, reader)
}

/// Ends the active reads of `handle` for a readiness thread that can no
/// longer poll: the owner gets the bytes already read and then `error`, as
/// a failed read reports it.
pub(crate) fn active_fail(handle: SocketHandle, deliver: &Deliver, error: &io::Error) {
    let Some(entry) = get_entry(handle) else {
        return;
    };
    // The read turn before the option lock, in the order a receive takes them.
    let reader = entry.windows_read.lock();
    let mut opts = entry.opts.lock();
    if opts.active == ActiveMode::Passive || opts.windows_closed {
        opts.windows_watched = false;
        return;
    }
    let failed = || {
        error
            .raw_os_error()
            .map_or_else(|| io::Error::new(error.kind(), error.to_string()), io::Error::from_raw_os_error)
    };
    let outcome = read_step(
        &mut opts,
        u32::MAX,
        ACTIVE_READ,
        |_| Err(failed()),
        |route, message| deliver(route.owner, message),
    );
    end_turn(handle, &outcome, opts, reader);
}

/// What the watch does after a turn: it goes on while the socket stays active.
fn end_turn(
    handle: SocketHandle,
    outcome: &Outcome,
    mut opts: parking_lot::MutexGuard<'_, super::SocketOpts>,
    reader: parking_lot::MutexGuard<'_, ()>,
) -> Turn {
    if outcome.active && !outcome.ended {
        return if outcome.more { Turn::Again } else { Turn::Wait };
    }
    opts.windows_watched = false;
    drop(reader);
    drop(opts);
    // Removal takes the option lock.
    if outcome.close {
        super::remove(handle);
    }
    Turn::Ended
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
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::rc::Rc;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    /// A registered stream and its unregistered peer, with buffers that bound
    /// what the stream takes before the peer reads.
    fn pair() -> (SocketHandle, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let peer = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
        // Set before the connect, which fixes the window the peer may offer.
        peer.set_recv_buffer_size(256 * 1024).unwrap();
        peer.connect(&listener.local_addr().unwrap().into()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        socket2::SockRef::from(&stream).set_send_buffer_size(256 * 1024).unwrap();
        (super::super::register(Socket::Stream(Arc::new(stream))).unwrap(), peer.into())
    }

    /// Writes to the stream until it takes no more, as a sender whose peer
    /// does not read leaves it, and returns what it wrote. Windows takes a
    /// whole write while the socket's buffer has room, so only a full socket
    /// parks a send.
    fn fill(handle: SocketHandle) -> Vec<u8> {
        let (entry, stream) = super::super::get_stream_entry(handle).unwrap();
        let chunk: Vec<u8> = (0..64 * 1024).map(|i| (i % 241) as u8).collect();
        let mut written = Vec::new();
        loop {
            let mut offset = 0;
            match super::super::send_on(&entry, &stream, &chunk, &mut offset, WritePath::Inline) {
                None => {
                    written.extend_from_slice(&chunk[..offset]);
                    return written;
                }
                Some(IoResult::Ok) => written.extend_from_slice(&chunk),
                Some(other) => panic!("filling the socket failed: {other:?}"),
            }
            assert!(written.len() < 64 << 20, "the socket never filled");
        }
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn answer(pid: ProcessId) -> Option<IoResult> {
        crate::readiness::result(pid)
    }

    #[test]
    fn parked_sends_go_out_whole_in_the_order_they_parked() {
        const TEST: &str = "socket::windows::tests::parked_sends_go_out_whole_in_the_order_they_parked";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // Windows TCP sends must not hold a pool worker while their peer does
        // not read. Two processes send on one such socket: the first send's
        // rest parks on the readiness thread and the second parks behind it.
        // The peer reads each send whole, the first before the second, and
        // each sender is answered once its bytes are written.
        let (handle, mut peer) = pair();
        let (first, second) = (ProcessId::new(69_981), ProcessId::new(69_982));
        let filled = fill(handle);
        let head: Vec<u8> = (0..8 << 20).map(|i| (i % 251) as u8).collect();
        let tail = b"the second send ".repeat(64);
        assert!(send(handle, first, head.clone(), None).is_none(), "the first send did not park");
        assert!(send(handle, second, tail.clone(), None).is_none(), "the second send did not park");
        let waited = (answer(first).is_some(), answer(second).is_some());
        let mut received = vec![0; filled.len() + head.len() + tail.len()];
        peer.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        peer.read_exact(&mut received).unwrap();
        until("both sends' answers", || answer(first).is_some() && answer(second).is_some());
        let answers = (answer(first), answer(second));
        assert!(super::super::remove(handle));

        let (before, sent) = received.split_at(filled.len());
        assert_eq!(waited, (false, false), "a send was answered before the peer read");
        assert!(before == filled, "the bytes written before the sends");
        assert!(sent[..head.len()] == head[..], "the first send's bytes");
        assert!(sent[head.len()..] == tail[..], "the second send's bytes");
        assert!(matches!(answers, (Some(IoResult::Ok), Some(IoResult::Ok))), "{answers:?}");
    }

    #[test]
    fn a_send_never_writes_ahead_of_a_parked_one() {
        const TEST: &str = "socket::windows::tests::a_send_never_writes_ahead_of_a_parked_one";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // The socket can have room again before the readiness thread writes a
        // parked send's rest. A send started then must wait behind it, or its
        // bytes would land inside the parked send's. The parked send here is
        // the test's, so the later one, whose deadline has passed, can only
        // time out where it waits.
        let (handle, mut peer) = pair();
        let parked = ParkedSend::reserve(handle, b"parked".to_vec());
        let later = ProcessId::new(69_983);
        let started = send(handle, later, b"later".to_vec(), Some(Instant::now()));
        assert!(started.is_none(), "the later send wrote ahead of the parked one: {started:?}");
        until("the later send's answer", || answer(later).is_some());
        peer.set_nonblocking(true).unwrap();
        let read = peer.read(&mut [0; 16]);
        drop(parked);
        assert!(super::super::remove(handle));

        assert!(matches!(answer(later), Some(IoResult::Timeout)), "{:?}", answer(later));
        assert!(read.is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock), "the peer received bytes");
    }

    #[test]
    fn a_parked_send_ends_at_its_deadline_or_when_its_socket_closes() {
        const TEST: &str = "socket::windows::tests::a_parked_send_ends_at_its_deadline_or_when_its_socket_closes";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // As with OTP's send_timeout, a send still waiting for its peer at its
        // deadline answers timeout; one waiting when its socket is closed
        // answers closed, as a send after the close does.
        let (handle, _peer) = pair();
        fill(handle);
        let bulk = vec![7u8; 8 << 20];
        let (timed, closed) = (ProcessId::new(69_984), ProcessId::new(69_985));
        let deadline = Instant::now() + Duration::from_millis(200);
        assert!(send(handle, timed, bulk.clone(), Some(deadline)).is_none(), "the timed send did not park");
        until("the timed send's answer", || answer(timed).is_some());
        let timed_at = Instant::now();
        assert!(send(handle, closed, bulk, None).is_none(), "the second send did not park");
        assert!(super::super::remove(handle));
        until("the closed send's answer", || answer(closed).is_some());

        assert!(matches!(answer(timed), Some(IoResult::Timeout)), "{:?}", answer(timed));
        assert!(timed_at >= deadline, "the send timed out before its deadline");
        assert!(matches!(answer(closed), Some(IoResult::Closed)), "{:?}", answer(closed));
    }

    /// A loopback address nothing listens on.
    fn closed_port() -> SocketAddr {
        TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap()
    }

    fn handle_or_error() -> Opened {
        Box::new(|opened| match opened {
            Ok(handle) => IoResult::OkHandle(handle),
            Err(error) if error.kind() == io::ErrorKind::TimedOut && error.raw_os_error().is_none() => {
                IoResult::Timeout
            }
            Err(error) => IoResult::Err(error),
        })
    }

    fn park_connect(pid: ProcessId, targets: Vec<SocketAddr>, deadline: Option<Instant>) {
        match connect(pid, targets, deadline, handle_or_error()) {
            Connecting::Pending(parked) => crate::readiness::connect(pid, parked, deadline).unwrap(),
            Connecting::Done(result) => panic!("the connect did not park: {result:?}"),
        }
    }

    #[test]
    fn a_parked_connect_tries_each_address_in_turn() {
        const TEST: &str = "socket::windows::tests::a_parked_connect_tries_each_address_in_turn";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // Windows TCP connects must not hold a pool worker while they wait,
        // and gen_tcp:connect tries a name's addresses in order. Windows
        // reports a refused loopback connect only after retrying it, so the
        // refusal reaches the readiness thread, which then connects to the
        // next address, or answers the refusal when none is left.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let (refused, opened) = (ProcessId::new(69_986), ProcessId::new(69_987));
        park_connect(refused, vec![closed_port()], None);
        park_connect(opened, vec![closed_port(), listener.local_addr().unwrap()], None);
        until("both connects' answers", || answer(refused).is_some() && answer(opened).is_some());
        let Some(IoResult::OkHandle(handle)) = answer(opened) else {
            panic!("the second address did not connect: {:?}", answer(opened));
        };
        let peer = super::super::peer_addr(handle);
        assert!(super::super::remove(handle));

        assert_eq!(peer.unwrap(), listener.local_addr().unwrap());
        assert!(
            matches!(answer(refused), Some(IoResult::Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused),
            "{:?}",
            answer(refused)
        );
    }

    #[test]
    fn a_parked_connect_answers_timeout_at_its_deadline() {
        const TEST: &str = "socket::windows::tests::a_parked_connect_answers_timeout_at_its_deadline";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // Windows takes about two seconds to report a refused loopback
        // connect, so a connect with a shorter deadline is still waiting when
        // the deadline passes, and answers as gen_tcp:connect/4's timeout.
        let pid = ProcessId::new(69_988);
        let deadline = Instant::now() + Duration::from_millis(200);
        park_connect(pid, vec![closed_port()], Some(deadline));
        until("the connect's answer", || answer(pid).is_some());
        let answered_at = Instant::now();

        assert!(matches!(answer(pid), Some(IoResult::Timeout)), "{:?}", answer(pid));
        assert!(answered_at >= deadline, "the connect timed out before its deadline");
    }

    /// The threads this process runs now.
    fn threads() -> usize {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
        };
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        assert!(snapshot != INVALID_HANDLE_VALUE, "thread snapshot: {}", io::Error::last_os_error());
        let _snapshot_owner = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut thread = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut count = 0;
        let mut more = unsafe { Thread32First(snapshot, &mut thread) } != 0;
        while more {
            count += usize::from(thread.th32OwnerProcessID == std::process::id());
            more = unsafe { Thread32Next(snapshot, &mut thread) } != 0;
        }
        count
    }

    #[test]
    fn windows_active_sockets_are_read_without_a_thread_each() {
        const TEST: &str = "socket::windows::tests::windows_active_sockets_are_read_without_a_thread_each";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // NERA-843: each active socket started a reader thread of its own, so
        // a server with many active connections ran as many threads. Every
        // socket's bytes must still reach its own owner.
        const SOCKETS: usize = 200;
        let before = threads();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut sockets: Vec<(SocketHandle, TcpStream)> = (0..SOCKETS)
            .map(|_| {
                let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                let (stream, _) = listener.accept().unwrap();
                let handle = super::super::register(Socket::Stream(Arc::new(stream))).unwrap();
                let tx = tx.clone();
                let deliver = move |_, message: ActiveMessage<'_>| {
                    if let ActiveMessage::Data(bytes) = message {
                        let _ = tx.send((handle, bytes.to_vec()));
                    }
                };
                set_options(handle, ProcessId::new(1), &[ActiveMode::Active.into()], None, &[], deliver).unwrap();
                (handle, peer)
            })
            .collect();
        let sent: Vec<String> = (0..SOCKETS).map(|i| format!("socket {i}")).collect();
        for ((_, peer), text) in sockets.iter_mut().zip(&sent) {
            peer.write_all(text.as_bytes()).unwrap();
        }
        let mut received: std::collections::HashMap<SocketHandle, Vec<u8>> = Default::default();
        let mut left: usize = sent.iter().map(String::len).sum();
        let end = Instant::now() + Duration::from_secs(5);
        while left > 0 {
            let Ok((handle, bytes)) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) else {
                break;
            };
            left = left.saturating_sub(bytes.len());
            received.entry(handle).or_default().extend(bytes);
        }
        let during = threads();
        for (handle, _) in &sockets {
            super::super::remove(*handle);
        }

        assert!(
            during.saturating_sub(before) < SOCKETS / 2,
            "{SOCKETS} active sockets took the process from {before} to {during} threads"
        );
        for ((handle, _), text) in sockets.iter().zip(&sent) {
            assert_eq!(received.get(handle).map(Vec::as_slice), Some(text.as_bytes()), "{text}");
        }
    }

    #[test]
    fn an_active_socket_is_read_while_a_send_on_it_is_parked() {
        const TEST: &str = "socket::windows::tests::an_active_socket_is_read_while_a_send_on_it_is_parked";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // NERA-843: the readiness thread reads an active socket while a send
        // on that socket waits there for its peer to read. The peer's bytes
        // reach the owner while the send waits, and the send is answered
        // once the peer has read it whole.
        let (handle, mut peer) = pair();
        let (tx, rx) = std::sync::mpsc::channel();
        let deliver = move |_, message: ActiveMessage<'_>| {
            if let ActiveMessage::Data(bytes) = message {
                let _ = tx.send(bytes.to_vec());
            }
        };
        set_options(handle, ProcessId::new(69_989), &[ActiveMode::Active.into()], None, &[], deliver).unwrap();
        let filled = fill(handle);
        let sender = ProcessId::new(69_990);
        let rest: Vec<u8> = (0..1 << 20).map(|i| (i % 239) as u8).collect();
        assert!(send(handle, sender, rest.clone(), None).is_none(), "the send did not park");
        let text = b"sent while the send waits";
        peer.write_all(text).unwrap();
        let mut read = Vec::new();
        let end = Instant::now() + Duration::from_secs(5);
        while read.len() < text.len() {
            let Ok(bytes) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) else {
                break;
            };
            read.extend(bytes);
        }
        let waited = answer(sender).is_some();
        let mut received = vec![0; filled.len() + rest.len()];
        peer.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        peer.read_exact(&mut received).unwrap();
        until("the send's answer", || answer(sender).is_some());
        let answered = answer(sender);
        assert!(super::super::remove(handle));

        assert_eq!(read, text, "the owner's bytes while the send waited");
        assert!(!waited, "the send was answered before the peer read");
        assert!(received[filled.len()..] == rest[..], "the send's bytes");
        assert!(matches!(answered, Some(IoResult::Ok)), "{answered:?}");
    }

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
            let result = tcp::receive(handle, kind, &mut bytes, None, false, ReadPath::Resumed, |chunk, _| {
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

    /// The elements of the tuple `message` sends `handle`'s owner. Only messages
    /// whose elements are immediates, such as `tcp_error` and `tcp_closed`.
    fn told(handle: SocketHandle, message: ActiveMessage<'_>) -> Vec<crate::term::ErlTerm> {
        let mut heap = crate::heap::FragmentHeap::new();
        let term = message.into_term(handle, &mut heap);
        let ptr = term.as_boxed_ptr().expect("a tuple");
        // SAFETY: the heap holds the tuple, whose header word counts the
        // elements that follow it.
        unsafe {
            let arity = crate::term::BoxedHeader(*ptr).arity() as usize;
            (1..=arity).map(|n| crate::term::ErlTerm(*ptr.add(n))).collect()
        }
    }

    #[test]
    fn windows_connection_timeout_ends_active_reads_with_etimedout_then_tcp_closed() {
        const TEST: &str =
            "socket::windows::tests::windows_connection_timeout_ends_active_reads_with_etimedout_then_tcp_closed";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        use crate::term::ErlTerm;
        use windows_sys::Win32::Networking::WinSock::WSAETIMEDOUT;
        // A Winsock WSAETIMEDOUT on an active socket's read is the connection
        // failing, not "nothing queued". The owner is told what OTP's driver
        // sends, {tcp_error, Socket, etimedout} and then {tcp_closed, Socket},
        // and under the default exit_on_close the socket closes. The read
        // stands in for the overlapped read that read_now cancels at once.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let _peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let handle = super::super::register(Socket::Stream(Arc::new(stream))).unwrap();
        super::super::with_entry_opts(handle, |opts| {
            opts.active = ActiveMode::Active;
            opts.windows_watched = true;
        });
        let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let deliver: Deliver = {
            let seen = Arc::clone(&seen);
            Box::new(move |_: ProcessId, message: ActiveMessage<'_>| seen.lock().push(told(handle, message)))
        };
        let turn = active_turn_reading(handle, &deliver, |_, _| {
            zero_wait_read(Err(io::Error::from_raw_os_error(WSAETIMEDOUT)))
        });
        let open = get_entry(handle).is_some();
        if open {
            super::super::remove(handle);
        }

        let atom = |name| ErlTerm::atom(crate::atom_table::global_atom_table().intern(name));
        let socket = handle.to_term();
        assert_eq!(
            *seen.lock(),
            [vec![atom("tcp_error"), socket, atom("etimedout")], vec![atom("tcp_closed"), socket]],
        );
        assert!(matches!(turn, Turn::Ended), "the watch went on after the error");
        assert!(!open, "exit_on_close left the socket open");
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
