//! TCP connects that wait without holding a worker, for every backend.
//!
//! A connect to a literal address starts on its process's own thread; one to
//! a name is looked up on an I/O worker first, since a lookup cannot be
//! interrupted. A connect still in progress then parks where the platform
//! waits on sockets, the Unix reactor or the Windows readiness thread, which
//! tries each address in turn, answers timeout at the deadline and closes a
//! connection made for a process that exited. Only `connected`, the look at
//! whether a nonblocking connect has finished, and the place a connect parks
//! differ by platform.

use super::{KernelOption, Socket, SocketHandle, TcpStream};
use crate::process::{IoResult, ProcessId};
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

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
    /// Its stream is still connecting, for [`park`] to finish.
    Pending(ParkedConnect),
}

#[cfg(test)]
pub(crate) fn connect(
    pid: ProcessId,
    targets: Vec<SocketAddr>,
    deadline: Option<Instant>,
    opened: Opened,
) -> Connecting {
    connect_with_tos(pid, targets, deadline, None, opened)
}

/// Starts a connect to `targets` in order, as `gen_tcp:connect/4` does: each
/// address is tried until one accepts, every one has failed, or `deadline`
/// passes.
pub(crate) fn connect_with_tos(
    pid: ProcessId,
    targets: Vec<SocketAddr>,
    deadline: Option<Instant>,
    tos: Option<i64>,
    opened: Opened,
) -> Connecting {
    if deadline.is_some_and(|at| Instant::now() >= at) {
        return Connecting::Done(opened(Err(connect_expired())));
    }
    let mut parked = ParkedConnect {
        pid,
        stream: None,
        targets: targets.into_iter(),
        tos,
        last: io::Error::new(io::ErrorKind::InvalidInput, "no address to connect to"),
        opened: Some(opened),
    };
    match parked.next() {
        Some(result) => Connecting::Done(result),
        None => Connecting::Pending(parked),
    }
}

/// A connect to a name, run on an I/O worker: the worker looks the name up,
/// and a connect still in progress afterwards parks, and is answered where
/// it parked, so the worker is free again. The deadline is checked before
/// the lookup and after it.
pub(crate) fn connect_after_lookup(
    pid: ProcessId,
    addr: &str,
    port: u16,
    deadline: Option<Instant>,
    tos: Option<i64>,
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
    let parked = match connect_with_tos(pid, targets, deadline, tos, opened) {
        Connecting::Done(result) => return result,
        Connecting::Pending(parked) => parked,
    };
    // A cancelled request is answered by nobody: its process exited.
    if !crate::io_pool::hand_off() {
        return IoResult::Closed;
    }
    match park(pid, parked, deadline) {
        // An exit whose cleanup ran between the hand-off and the park found
        // no wait to cancel; its status was published before that cleanup.
        Ok(()) if super::has_exited(pid) => cancel(pid),
        Ok(()) => {}
        Err(result) => crate::io_pool::wake_process_with_result(pid, result),
    }
    // The worker drops what a handed-off request returns.
    IoResult::Ok
}

/// Parks a connect still in progress until it connects, fails on every
/// address, passes its deadline or its process exits. `Err` is the process's
/// answer when nothing can wait for it.
pub(crate) fn park(
    pid: ProcessId,
    parked: ParkedConnect,
    deadline: Option<Instant>,
) -> Result<(), IoResult> {
    #[cfg(mio_supported)]
    {
        let Some(reactor) = crate::reactor::global_reactor() else {
            return Err(IoResult::Err(io::Error::other(
                "the socket reactor is not running",
            )));
        };
        reactor.park_connect(pid, parked, deadline);
        Ok(())
    }
    #[cfg(windows)]
    {
        crate::readiness::connect(pid, parked, deadline)
    }
}

/// Ends the waits of `pid`, whose exit's cleanup may have missed its connect.
fn cancel(pid: ProcessId) {
    #[cfg(mio_supported)]
    if let Some(reactor) = crate::reactor::global_reactor() {
        reactor.cancel_for_pid(pid);
    }
    #[cfg(windows)]
    crate::readiness::cancel_for_pid(pid);
}

/// A connect in progress where it parked. Its stream stays open until the
/// connect moves on to the next address or is dropped.
pub struct ParkedConnect {
    pid: ProcessId,
    stream: Option<Arc<TcpStream>>,
    targets: std::vec::IntoIter<SocketAddr>,
    tos: Option<i64>,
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
    pub(crate) fn time_out(self) -> IoResult {
        self.end(connect_expired())
    }

    /// Ends the connect with `error`, such as a poll that could not take its
    /// stream.
    pub(crate) fn end(mut self, error: io::Error) -> IoResult {
        self.stream = None;
        self.open(Err(error))
    }

    /// Starts the next address: `None` while it connects, or the connect's
    /// answer when it connected at once or no address is left.
    fn next(&mut self) -> Option<IoResult> {
        self.stream = None;
        while let Some(target) = self.targets.next() {
            match start_connect(target, self.tos) {
                Ok((stream, false)) => {
                    self.stream = Some(Arc::new(stream));
                    return None;
                }
                Ok((stream, true)) => {
                    return Some(self.open(super::register(Socket::Stream(Arc::new(stream)))))
                }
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
fn start_connect(target: SocketAddr, tos: Option<i64>) -> io::Result<(TcpStream, bool)> {
    use socket2::{Domain, Protocol, Type};
    let socket = socket2::Socket::new(
        Domain::for_address(target),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    if let Some(tos) = tos {
        super::apply_option(&socket, KernelOption::Tos, tos)?;
    }
    socket.set_nonblocking(true)?;
    let connected = match socket.connect(&target.into()) {
        Ok(()) => true,
        Err(error) if started(&error) => false,
        Err(error) => return Err(error),
    };
    #[cfg(mio_supported)]
    let stream = TcpStream::from_std(socket.into());
    #[cfg(windows)]
    let stream = socket.into();
    Ok((stream, connected))
}

/// Whether a nonblocking connect's error means it started and goes on in
/// the background. POSIX also lets a signal interrupt it with EINTR, and the
/// connect then goes on as well. `io::ErrorKind::InProgress` is not stable,
/// so Unix reads the OS code.
#[cfg(mio_supported)]
fn started(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::EINPROGRESS | libc::EINTR))
}

#[cfg(windows)]
fn started(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
}

/// Whether a nonblocking connect finished: `None` while it is in progress,
/// otherwise how it ended. A failed connect leaves its error on the socket,
/// and a connected one has a peer.
#[cfg(mio_supported)]
fn connected(stream: &TcpStream) -> Option<io::Result<()>> {
    match stream.take_error() {
        Ok(Some(error)) | Err(error) => return Some(Err(error)),
        Ok(None) => {}
    }
    match stream.peer_addr() {
        Ok(_) => Some(Ok(())),
        Err(error) if error.kind() == io::ErrorKind::NotConnected || started(&error) => None,
        // A refusal or a reset can land between the two looks. macOS then
        // answers getpeername with EINVAL, as the connection is gone, and
        // the refusal or reset waits on the socket as its error.
        Err(error) => Some(Err(stream.take_error().ok().flatten().unwrap_or(error))),
    }
}

/// Whether a nonblocking connect finished: `None` while it is in progress,
/// otherwise how it ended. Winsock gives a connecting socket its peer address
/// before it connects, and WSAPoll before Windows 10 version 2004 never
/// reports a failed connect, so `select` decides: writable means connected,
/// an exception that the connect failed.
#[cfg(windows)]
fn connected(stream: &TcpStream) -> Option<io::Result<()>> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        select, WSAGetLastError, FD_SET, SOCKET_ERROR, TIMEVAL,
    };
    let one = || {
        let mut set = FD_SET {
            fd_count: 1,
            fd_array: [0; 64],
        };
        set.fd_array[0] = stream.as_raw_socket() as usize;
        set
    };
    let (mut writable, mut failed) = (one(), one());
    let now = TIMEVAL {
        tv_sec: 0,
        tv_usec: 0,
    };
    if unsafe { select(0, std::ptr::null_mut(), &mut writable, &mut failed, &now) } == SOCKET_ERROR
    {
        return Some(Err(io::Error::from_raw_os_error(unsafe {
            WSAGetLastError()
        })));
    }
    if failed.fd_count > 0 {
        return Some(Err(match stream.take_error() {
            Ok(Some(error)) | Err(error) => error,
            Ok(None) => io::Error::other("connect failed with no error set"),
        }));
    }
    (writable.fd_count > 0).then_some(Ok(()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    /// A loopback address nothing listens on.
    fn closed_port() -> SocketAddr {
        TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
    }

    /// An address where a connect stays in progress for well over a second,
    /// with what must stay open meanwhile.
    pub(crate) struct Stalled {
        pub(crate) addr: SocketAddr,
        _held: Vec<Box<dyn std::any::Any>>,
    }

    /// Where a connect waits on this system. Windows retries a refused
    /// loopback connect and reports it about two seconds later. Linux drops
    /// a connect to a listener whose accept queue is full, and a backlog of
    /// 0 holds one connection. Other Unix systems, such as macOS, drop
    /// packets to a loopback address they do not have, and 127.0.0.2 is not
    /// assigned by default.
    pub(crate) fn stalled() -> Stalled {
        #[cfg(windows)]
        let stalled = Stalled {
            addr: closed_port(),
            _held: Vec::new(),
        };
        #[cfg(target_os = "linux")]
        let stalled = {
            use socket2::{Domain, Protocol, Type};
            let listener =
                socket2::Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
            listener
                .bind(&SocketAddr::from(([127, 0, 0, 1], 0)).into())
                .unwrap();
            listener.listen(0).unwrap();
            let addr = listener.local_addr().unwrap().as_socket().unwrap();
            let mut held: Vec<Box<dyn std::any::Any>> = vec![Box::new(listener)];
            for _ in 0..8 {
                match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
                    Ok(filler) => held.push(Box::new(filler)),
                    Err(_) => break,
                }
            }
            Stalled { addr, _held: held }
        };
        #[cfg(all(unix, not(target_os = "linux")))]
        let stalled = Stalled {
            addr: SocketAddr::from(([127, 0, 0, 2], 9)),
            _held: Vec::new(),
        };
        let probe = std::net::TcpStream::connect_timeout(&stalled.addr, Duration::from_millis(100));
        assert!(
            matches!(&probe, Err(error) if error.kind() == io::ErrorKind::TimedOut),
            "a connect to {} did not stay in progress: {probe:?}",
            stalled.addr
        );
        stalled
    }

    /// Starts what connects park on: the Unix reactor's thread. Windows
    /// starts its readiness thread at the first park.
    fn start_waiting() {
        #[cfg(mio_supported)]
        drop(crate::reactor::spawn_reactor());
    }

    /// An `Opened` that reports what the connect made, as `gen_tcp`'s applies
    /// options to it.
    pub(crate) fn reported() -> (Opened, Receiver<io::Result<SocketHandle>>) {
        let (tx, rx) = channel();
        let opened: Opened = Box::new(move |opened: io::Result<SocketHandle>| {
            let answer = match &opened {
                Ok(handle) => IoResult::OkHandle(*handle),
                Err(error) => IoResult::Err(io::Error::new(error.kind(), error.to_string())),
            };
            tx.send(opened).unwrap();
            answer
        });
        (opened, rx)
    }

    fn parked(
        pid: ProcessId,
        targets: Vec<SocketAddr>,
        deadline: Option<Instant>,
    ) -> Receiver<io::Result<SocketHandle>> {
        let (opened, made) = reported();
        match connect(pid, targets, deadline, opened) {
            Connecting::Pending(parked) => park(pid, parked, deadline).unwrap(),
            Connecting::Done(result) => panic!("the connect did not park: {result:?}"),
        }
        made
    }

    #[test]
    fn a_parked_connect_tries_each_address_in_turn() {
        const TEST: &str = "socket::connect::tests::a_parked_connect_tries_each_address_in_turn";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // NERA-842 and NERA-873: a TCP connect waits without holding a pool
        // worker, on Windows and Unix, and gen_tcp:connect tries a name's
        // addresses in order. A refused loopback connect is reported after
        // it started, so the refusal reaches the thread the connect parked
        // on, which then connects to the next address, or answers the
        // refusal when none is left.
        start_waiting();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let refused = parked(ProcessId::new(69_986), vec![closed_port()], None);
        let opened = parked(
            ProcessId::new(69_987),
            vec![closed_port(), listener.local_addr().unwrap()],
            None,
        );
        let wait = Duration::from_secs(10);
        let refused = refused
            .recv_timeout(wait)
            .expect("the refused connect's answer");
        let handle = opened
            .recv_timeout(wait)
            .expect("the second connect's answer")
            .expect("the second address connected");
        let peer = super::super::peer_addr(handle);
        assert!(super::super::remove(handle));

        assert_eq!(peer.unwrap(), listener.local_addr().unwrap());
        assert_eq!(
            refused.unwrap_err().kind(),
            io::ErrorKind::ConnectionRefused
        );
    }

    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    #[test]
    fn a_connect_that_fails_while_parked_moves_on_to_the_next_address() {
        const TEST: &str = "socket::connect::tests::a_connect_that_fails_while_parked_moves_on_to_the_next_address";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // NERA-873: the Unix reactor waits on a connect's stream, so when an
        // address fails after the connect parked, it must wait on the next
        // address's stream instead. A loopback refusal is there before the
        // reactor first looks, so the system's own connect timeout ends the
        // first address here, after about a second on macOS and three on
        // Linux.
        start_waiting();
        let stalled = stalled();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let (opened, made) = reported();
        let pid = ProcessId::new(69_989);
        let targets = vec![stalled.addr, listener.local_addr().unwrap()];
        let Connecting::Pending(parked) = connect(pid, targets, None, opened) else {
            panic!("the connect did not park");
        };
        give_up_soon(parked.stream().expect("a connecting stream"));
        park(pid, parked, None).unwrap();
        let handle = made
            .recv_timeout(Duration::from_secs(10))
            .expect("the connect's answer")
            .expect("the second address connected");
        let peer = super::super::peer_addr(handle);
        assert!(super::super::remove(handle));

        assert_eq!(peer.unwrap(), listener.local_addr().unwrap());
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_connect_reset_as_it_finishes_answers_the_reset() {
        const TEST: &str =
            "socket::connect::tests::a_connect_reset_as_it_finishes_answers_the_reset";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // NERA-913: once a loopback listener's queue is full, macOS completes
        // a new connect and resets it straight after. A reset that landed
        // between the look at the socket's error and the look at its peer
        // made getpeername answer EINVAL, and gen_tcp:connect/4 returned
        // {error, einval}, as in tests/inet_sockets.erl. Each connect may
        // still connect before its reset, or miss its deadline if the system
        // drops it, but it never fails with another error.
        start_waiting();
        use socket2::{Domain, Protocol, Type};
        let listener =
            socket2::Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
        listener
            .bind(&SocketAddr::from(([127, 0, 0, 1], 0)).into())
            .unwrap();
        listener.listen(0).unwrap();
        let addr = listener.local_addr().unwrap().as_socket().unwrap();
        let mut queued = Vec::new();
        while let Ok(stream) =
            std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300))
        {
            queued.push(stream);
            assert!(queued.len() < 1000, "the listener's queue never filled");
        }
        let mut answers = std::collections::BTreeMap::<String, usize>::new();
        for n in 0..200 {
            let (opened, made) = reported();
            let pid = ProcessId::new(70_000 + n);
            let deadline = Instant::now() + Duration::from_millis(300);
            if let Connecting::Pending(parked) = connect(pid, vec![addr], Some(deadline), opened) {
                park(pid, parked, Some(deadline)).unwrap();
            }
            let answer = match made
                .recv_timeout(Duration::from_secs(10))
                .expect("the connect's answer")
            {
                Ok(handle) => {
                    assert!(super::super::remove(handle));
                    "connected".to_owned()
                }
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset => "reset".to_owned(),
                Err(error)
                    if (error.kind(), error.raw_os_error()) == (io::ErrorKind::TimedOut, None) =>
                {
                    "deadline".to_owned()
                }
                Err(error) => format!("{error:?}"),
            };
            *answers.entry(answer).or_default() += 1;
        }

        answers.retain(|answer, _| !["connected", "reset", "deadline"].contains(&answer.as_str()));
        assert!(
            answers.is_empty(),
            "connects past the full queue failed otherwise: {answers:?}"
        );
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_connect_refused_as_it_finishes_answers_the_refusal() {
        const TEST: &str =
            "socket::connect::tests::a_connect_refused_as_it_finishes_answers_the_refusal";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // tests/ssl_policy.erl connects to a loopback port nothing listens on
        // and must get {error, econnrefused}; on macOS it sometimes got
        // {error, einval}. A loopback refusal can land between the look at
        // the connect's error and the look at its peer, as a reset can.
        // Without the second look at the error, more than one parked connect
        // in a hundred answered EINVAL, which a thousand connects almost
        // always show.
        start_waiting();
        let addr = closed_port();
        let mut answers = std::collections::BTreeMap::<String, usize>::new();
        for n in 0..1000 {
            let (opened, made) = reported();
            let pid = ProcessId::new(71_000 + n);
            if let Connecting::Pending(parked) = connect(pid, vec![addr], None, opened) {
                park(pid, parked, None).unwrap();
            }
            let answer = match made
                .recv_timeout(Duration::from_secs(10))
                .expect("the connect's answer")
            {
                Ok(handle) => {
                    assert!(super::super::remove(handle));
                    "connected".to_owned()
                }
                Err(error) => format!("{:?} ({:?})", error.kind(), error.raw_os_error()),
            };
            *answers.entry(answer).or_default() += 1;
        }

        let refused = format!(
            "{:?} ({:?})",
            io::ErrorKind::ConnectionRefused,
            Some(libc::ECONNREFUSED)
        );
        assert_eq!(
            answers,
            [(refused, 1000)].into(),
            "refused connects answered otherwise"
        );
    }

    /// Makes the system end `stream`'s connect after its first retry: Linux
    /// counts SYN retries, macOS takes seconds.
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    fn give_up_soon(stream: &TcpStream) {
        use std::os::unix::io::AsRawFd;
        #[cfg(target_os = "linux")]
        let option = libc::TCP_SYNCNT;
        // TCP_CONNECTIONTIMEOUT in Darwin's <netinet/tcp.h>, which the libc
        // crate does not export.
        #[cfg(target_vendor = "apple")]
        let option: libc::c_int = 0x20;
        let value: libc::c_int = 1;
        let set = unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                option,
                (&value as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        assert_eq!(set, 0, "{}", io::Error::last_os_error());
    }

    #[test]
    fn a_parked_connect_answers_timeout_at_its_deadline() {
        const TEST: &str =
            "socket::connect::tests::a_parked_connect_answers_timeout_at_its_deadline";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // NERA-842 and NERA-873: gen_tcp:connect/4 answers timeout when its
        // connect is still waiting at the deadline, on Windows and Unix.
        start_waiting();
        let stalled = stalled();
        let deadline = Instant::now() + Duration::from_millis(200);
        let made = parked(ProcessId::new(69_988), vec![stalled.addr], Some(deadline));
        let error = made
            .recv_timeout(Duration::from_secs(10))
            .expect("the connect's answer")
            .unwrap_err();
        let answered_at = Instant::now();

        assert_eq!(
            (error.kind(), error.raw_os_error()),
            (io::ErrorKind::TimedOut, None),
            "{error}"
        );
        assert!(
            answered_at >= deadline,
            "the connect timed out before its deadline"
        );
    }
}
