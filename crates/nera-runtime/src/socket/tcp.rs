//! TCP progress and Erlang outcomes, independent of how a socket is driven.

use super::{restore_recv_buffer, SocketHandle};
use crate::atom_table::global_atom_table;
use crate::heap::FragmentHeap;
use crate::heap::ProcessHeap;
use crate::process::IoResult;
use crate::term::ErlTerm;
use std::io::{self, ErrorKind};
use std::time::Instant;

const CHUNK_BYTES: usize = 4096;

pub(crate) fn deadline_reached(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|at| Instant::now() >= at)
}

pub(super) fn line_boundary(bytes: &[u8]) -> (usize, bool) {
    match bytes.iter().position(|&byte| byte == b'\n') {
        Some(end) => (end + 1, true),
        None => (bytes.len(), false),
    }
}

const MAX_LINE_BYTES: usize = 300_000;

#[derive(Clone, Copy)]
pub(crate) enum LineLimit {
    Reject,
    /// The Unix reactor's active reads have always delivered a line whole.
    #[cfg(mio_supported)]
    Unbounded,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LineState {
    Partial,
    Ready,
    Oversized,
}

impl LineLimit {
    pub(crate) fn is_unbounded(self) -> bool {
        #[cfg(mio_supported)]
        return matches!(self, Self::Unbounded);
        #[cfg(windows)]
        false
    }
}

pub(super) fn line_capacity(prefix: usize, capacity: usize) -> usize {
    // One byte beyond the limit distinguishes a complete max-length packet
    // from a longer one without taking bytes that belong to a later packet.
    (MAX_LINE_BYTES + 1 - prefix).min(capacity)
}

pub(super) fn append_line<'a>(
    line: &mut Vec<u8>,
    bytes: &'a [u8],
    limit: LineLimit,
) -> (LineState, &'a [u8]) {
    let (end, complete) = line_boundary(bytes);
    line.extend_from_slice(&bytes[..end]);
    let state = match limit {
        LineLimit::Reject if line.len() > MAX_LINE_BYTES => LineState::Oversized,
        #[cfg(mio_supported)]
        LineLimit::Unbounded => {
            if complete {
                LineState::Ready
            } else {
                LineState::Partial
            }
        }
        _ if complete => LineState::Ready,
        _ => LineState::Partial,
    };
    (state, &bytes[end..])
}

/// None means the nonblocking reader needs another readiness event. The
/// partial line stays with that receive until it completes or times out.
pub(super) fn read_passive_line(
    handle: SocketHandle,
    line: &mut Vec<u8>,
    deadline: Option<Instant>,
    poll_only: bool,
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
) -> Option<IoResult> {
    let mut chunk = [0; 4096];
    loop {
        let amount = line_capacity(line.len(), chunk.len());
        match read(&mut chunk[..amount]) {
            Ok(0) => {
                super::close_at_peer_end(handle);
                return Some(IoResult::Closed);
            }
            Ok(n) => {
                let (state, tail) = append_line(line, &chunk[..n], LineLimit::Reject);
                if state == LineState::Oversized {
                    // A retry must not treat a suffix of the rejected line as a new packet.
                    restore_recv_buffer(handle, line);
                    return Some(IoResult::MessageTooLarge);
                }
                if state == LineState::Ready {
                    restore_recv_buffer(handle, tail);
                    return Some(IoResult::OkBytes(std::mem::take(line)));
                }
                if poll_only {
                    continue;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if deadline.is_none_or(|at| std::time::Instant::now() < at) {
                    return None;
                }
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && super::get_entry(handle).is_none() => {
                return Some(IoResult::Closed);
            }
            Err(e) if e.kind() == ErrorKind::TimedOut && e.raw_os_error().is_none() => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                if poll_only {
                    continue;
                }
            }
            Err(e) => return Some(IoResult::Err(e)),
        }
        if deadline_reached(deadline) {
            break;
        }
    }
    Some(timed_out(handle, line))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReceiveKind {
    Available,
    Exact(usize),
    Line,
}

impl ReceiveKind {
    pub(crate) fn new(length: usize, packet: super::PacketMode) -> Self {
        if length != 0 {
            Self::Exact(length)
        } else if packet == super::PacketMode::Line {
            Self::Line
        } else {
            Self::Available
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ReadPath {
    /// The receiving process's own attempt when it starts the receive.
    Inline,
    /// A parked receive resumed on readiness: read by the Unix reactor or the
    /// worker it wakes, or on Windows by the readiness thread.
    Resumed,
}

pub(super) fn receive(
    handle: SocketHandle,
    kind: ReceiveKind,
    bytes: &mut Vec<u8>,
    deadline: Option<Instant>,
    poll_only: bool,
    path: ReadPath,
    mut read: impl FnMut(&mut [u8], super::PacketMode) -> io::Result<usize>,
) -> Option<IoResult> {
    use super::PacketMode;
    let result = match kind {
        ReceiveKind::Line => read_passive_line(handle, bytes, deadline, poll_only, |chunk| {
            read(chunk, PacketMode::Line)
        }),
        ReceiveKind::Available | ReceiveKind::Exact(_) => {
            let length = match kind {
                ReceiveKind::Exact(n) => n,
                _ => 0,
            };
            read_raw(handle, length, bytes, deadline, poll_only, path, |chunk| {
                read(chunk, PacketMode::Raw)
            })
        }
    };
    // On Windows a resumed reader must claim its answer before closing
    // notifies the other parked operations on the socket.
    if !(cfg!(windows) && matches!(path, ReadPath::Resumed)) {
        if let Some(result) = &result {
            close_on_connection_timeout(handle, result);
        }
    }
    result
}

pub(crate) fn is_connection_timeout(error: &io::Error) -> bool {
    error.kind() == ErrorKind::TimedOut && error.raw_os_error().is_some()
}

pub(crate) fn close_on_connection_timeout(handle: SocketHandle, result: &IoResult) {
    if matches!(result, IoResult::Err(error) if is_connection_timeout(error)) {
        super::close_at_peer_end(handle);
    }
}

/// One raw read or an exact-length receive. `None` parks the receive without
/// giving up the prefix it owns.
#[inline]
pub(crate) fn read_raw(
    handle: SocketHandle,
    length: usize,
    bytes: &mut Vec<u8>,
    deadline: Option<Instant>,
    poll_only: bool,
    path: ReadPath,
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
) -> Option<IoResult> {
    let mut chunk = [0; CHUNK_BYTES];
    loop {
        let mut available;
        let incoming = if length == 0 {
            available = vec![0; CHUNK_BYTES];
            match read(&mut available) {
                Ok(n) if n != 0 => {
                    available.truncate(n);
                    return Some(IoResult::OkBytes(available));
                }
                other => other,
            }
        } else {
            let amount = (length - bytes.len()).min(chunk.len());
            read(&mut chunk[..amount])
        };
        match incoming {
            Ok(0) => {
                super::close_at_peer_end(handle);
                return Some(match path {
                    // The resumed exact reader historically reports an I/O error at EOF.
                    #[cfg(mio_supported)]
                    ReadPath::Resumed if length != 0 => IoResult::Err(io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "connection closed",
                    )),
                    _ => IoResult::Closed,
                });
            }
            Ok(n) => {
                bytes.extend_from_slice(&chunk[..n]);
                if bytes.len() == length {
                    return Some(IoResult::OkBytes(std::mem::take(bytes)));
                }
            }
            Err(e) if reset_is_closed(&e) => return Some(IoResult::Closed),
            Err(e) if e.kind() == ErrorKind::WouldBlock => match path {
                ReadPath::Resumed => return None,
                ReadPath::Inline if !deadline_reached(deadline) => return None,
                ReadPath::Inline => break,
            },
            #[cfg(mio_supported)]
            Err(e)
                if matches!(path, ReadPath::Resumed)
                    && length == 0
                    && e.kind() == ErrorKind::NotFound =>
            {
                return Some(IoResult::Closed);
            }
            // The socket was closed, by its owner or by the peer's end under
            // `exit_on_close`; OTP answers a receive on it with `closed`.
            Err(e) if e.kind() == ErrorKind::NotFound && super::get_entry(handle).is_none() => {
                return Some(IoResult::Closed);
            }
            Err(e) if e.kind() == ErrorKind::TimedOut && e.raw_os_error().is_none() => break,
            // Winsock's interrupted call is a retry: fall through to the deadline check.
            #[cfg(windows)]
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Some(IoResult::Err(e)),
        }
        if !poll_only && deadline_reached(deadline) {
            break;
        }
        if matches!(path, ReadPath::Inline) && !poll_only {
            return None;
        }
    }
    Some(timed_out(handle, bytes))
}

pub(crate) fn timed_out(handle: SocketHandle, bytes: &[u8]) -> IoResult {
    restore_recv_buffer(handle, bytes);
    IoResult::Timeout
}

/// What a parked receive leaves when its process exits before taking its
/// result: a line's bytes lead the socket's next receive, and the bytes any
/// other receive read are dropped. The Unix reactor and the Windows readiness
/// thread end abandoned receives alike.
pub(crate) fn abandon_receive(handle: SocketHandle, kind: ReceiveKind, bytes: &[u8]) {
    if kind == ReceiveKind::Line {
        restore_recv_buffer(handle, bytes);
    }
}

/// Who runs a nonblocking send: the process that called it, which parks the
/// rest when the socket is full, or the thread that finishes a parked send
/// (the Unix reactor or the Windows readiness thread), which owns its
/// deadline and expires it there.
#[derive(Clone, Copy)]
pub(crate) enum WritePath {
    Inline,
    Reactor,
}

/// The error an overlapped Winsock read returns when its own deadline passes.
/// It has no OS code, which keeps it apart from a kernel `ETIMEDOUT` on a dead
/// peer.
#[cfg(windows)]
pub(crate) fn deadline_passed() -> io::Error {
    ErrorKind::TimedOut.into()
}

/// Whether a peer's reset makes a passive receive or a send answer `closed`.
/// OTP 29 on Windows does, for an operation the reset ends and for one after
/// it, and Winsock reports the later ones as aborted; on Unix both answer
/// `econnreset`. The active read keeps its own mapping in
/// `ActiveMessage::read_error`.
pub(crate) fn reset_is_closed(error: &io::Error) -> bool {
    cfg!(windows)
        && matches!(
            error.kind(),
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
        )
}

/// Return `None` when a nonblocking writer must keep the offset and resume.
/// The thread that holds a parked send ends it as `Timeout` at its deadline;
/// how much of it the peer will receive is unknown, as with OTP's
/// `send_timeout`.
#[inline]
pub(crate) fn write_progress(
    data: &[u8],
    offset: &mut usize,
    path: WritePath,
    mut write: impl FnMut(&[u8]) -> io::Result<usize>,
) -> Option<IoResult> {
    #[cfg(windows)]
    if data.is_empty() {
        return Some(IoResult::Ok);
    }
    loop {
        match write(&data[*offset..]) {
            Ok(n) if *offset + n == data.len() => return Some(IoResult::Ok),
            Ok(n) if matches!(path, WritePath::Inline) => {
                *offset += n;
                return None;
            }
            Ok(0) => return Some(IoResult::Err(io::ErrorKind::WriteZero.into())),
            Ok(n) => *offset += n,
            Err(e) if e.kind() == ErrorKind::WouldBlock => return None,
            Err(e) if reset_is_closed(&e) => return Some(IoResult::Closed),
            Err(e) => return Some(IoResult::Err(e)),
        }
    }
}

/// The error a line too long for its socket reports, as a passive receive does.
pub(crate) fn message_too_large() -> io::Error {
    #[cfg(windows)]
    return io::Error::from_raw_os_error(windows_sys::Win32::Networking::WinSock::WSAEMSGSIZE);
    #[cfg(unix)]
    return io::Error::from_raw_os_error(libc::EMSGSIZE);
    #[cfg(not(any(windows, unix)))]
    io::Error::new(io::ErrorKind::InvalidData, "message too large")
}

/// OTP's reason atom for an active read error. The shared mapping, which file
/// and UDP errors also use, has no `emsgsize`.
fn reason_atom(error: &io::Error) -> ErlTerm {
    let too_large = message_too_large().raw_os_error();
    if too_large.is_some() && error.raw_os_error() == too_large {
        return ErlTerm::atom(global_atom_table().intern("emsgsize"));
    }
    ErlTerm::atom(crate::ffi::helpers::io_error_to_atom_id(error))
}

pub(crate) enum ActiveMessage<'a> {
    Data(&'a [u8]),
    Closed,
    /// `{tcp_passive, Socket}`: an `{active, N}` count ran out.
    Passive,
    Error(&'a io::Error),
}

impl<'a> ActiveMessage<'a> {
    pub(crate) fn read_error(error: &'a io::Error, reset_is_close: bool) -> Self {
        if reset_is_close
            && matches!(
                error.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            )
            || cfg!(windows) && error.kind() == ErrorKind::UnexpectedEof
        {
            Self::Closed
        } else {
            Self::Error(error)
        }
    }

    pub(crate) fn into_term(self, handle: SocketHandle, heap: &mut impl MessageHeap) -> ErlTerm {
        let atom = |name| ErlTerm::atom(global_atom_table().intern(name));
        let socket = handle.to_term();
        match self {
            Self::Data(bytes) => {
                let bytes = heap.tcp_binary(bytes);
                heap.tcp_tuple(&[atom("tcp"), socket, bytes])
            }
            Self::Closed => heap.tcp_tuple(&[atom("tcp_closed"), socket]),
            Self::Passive => heap.tcp_tuple(&[atom("tcp_passive"), socket]),
            Self::Error(error) => heap.tcp_tuple(&[atom("tcp_error"), socket, reason_atom(error)]),
        }
    }
}

pub(crate) trait MessageHeap {
    fn tcp_binary(&mut self, bytes: &[u8]) -> ErlTerm;
    fn tcp_tuple(&mut self, items: &[ErlTerm]) -> ErlTerm;
}

impl MessageHeap for ProcessHeap {
    fn tcp_binary(&mut self, bytes: &[u8]) -> ErlTerm {
        self.alloc_binary_auto(bytes)
    }
    fn tcp_tuple(&mut self, items: &[ErlTerm]) -> ErlTerm {
        self.alloc_tuple(items)
    }
}

impl MessageHeap for FragmentHeap {
    fn tcp_binary(&mut self, bytes: &[u8]) -> ErlTerm {
        self.alloc_binary_auto(bytes)
    }
    fn tcp_tuple(&mut self, items: &[ErlTerm]) -> ErlTerm {
        self.alloc_tuple(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_passive_connection_timeout_is_etimedout_and_obeys_exit_on_close() {
        const TEST: &str =
            "socket::tcp::tests::a_passive_connection_timeout_is_etimedout_and_obeys_exit_on_close";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // OTP's inet driver replies with the kernel error atom and closes
        // only with exit_on_close. Supply the kernel timeout at the read
        // boundary, since loopback cannot lose a peer to a routing outage.
        #[cfg(windows)]
        let errno = windows_sys::Win32::Networking::WinSock::WSAETIMEDOUT;
        #[cfg(unix)]
        let errno = libc::ETIMEDOUT;
        for kind in [
            ReceiveKind::Available,
            ReceiveKind::Exact(8),
            ReceiveKind::Line,
        ] {
            for exit_on_close in [true, false] {
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
                let handle =
                    super::super::connect("127.0.0.1", listener.local_addr().unwrap().port())
                        .unwrap();
                let (_peer, _) = listener.accept().unwrap();
                super::super::with_entry_opts(handle, |opts| opts.exit_on_close = exit_on_close)
                    .unwrap();
                let result = receive(
                    handle,
                    kind,
                    &mut Vec::new(),
                    None,
                    false,
                    ReadPath::Inline,
                    |_, _| Err(io::Error::from_raw_os_error(errno)),
                )
                .expect("a connection failure finishes the call");
                let mut heap = ProcessHeap::new();
                let term = crate::io_pool::io_result_to_term(&mut heap, result);
                // SAFETY: the process heap still owns `term`.
                assert_eq!(
                    unsafe { crate::bif::format_term(term) },
                    "{error,etimedout}"
                );
                assert_eq!(super::super::is_unconnected(handle), exit_on_close);
                assert_eq!(super::super::get_entry(handle).is_none(), exit_on_close);
                super::super::remove(handle);
            }
        }
    }
}
