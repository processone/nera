//! The one place the reactor registers a live socket with Mio, keyed by the
//! socket. The registry keeps owning every socket; a source only lends it to
//! the poll, so it never closes one.
//!
//! Unix registers the descriptor with `SourceFd`. Mio 1.1 on Windows keeps a
//! registration inside its own `mio::net` object and changes it only through
//! `&mut`, and it has no raw-socket source, so each registered socket gets one
//! view: a `mio::net` object built over the registry's socket with
//! `from_raw_socket`, kept beside an `Arc` of the socket's entry so the socket
//! stays open while the completion port polls it. A view only registers,
//! re-arms and deregisters; it is released with `into_raw_socket`, never
//! dropped, so it cannot close the socket, and a socket has at most one view.
//!
//! Windows readiness (AFD) is reported once and must be armed again, where
//! Unix keeps its edges. The reactor re-arms every wait an event leaves
//! pending with `reregister`; a socket that is ready at that moment completes
//! at once.

use crate::socket::SocketEntry;
use mio::{Interest, Registry, Token};
use std::io;
use std::sync::Arc;

#[cfg(unix)]
pub(super) use unix::{deregister_unconnected, register_unconnected, Sources};
#[cfg(windows)]
pub(super) use windows::Sources;

#[cfg(unix)]
mod unix {
    use super::*;
    use mio::unix::SourceFd;
    use std::os::unix::io::AsRawFd;

    /// Holds nothing: a descriptor registers by number. The field keeps the
    /// type constructed as `default()` on every platform.
    #[derive(Default)]
    pub(in crate::reactor) struct Sources(());

    /// A connecting stream has no registry handle, so it registers by its
    /// descriptor under a token of its own rather than through `Sources`.
    pub(in crate::reactor) fn register_unconnected(
        registry: &Registry,
        stream: &mio::net::TcpStream,
        token: Token,
        interest: Interest,
    ) -> io::Result<()> {
        registry.register(&mut SourceFd(&stream.as_raw_fd()), token, interest)
    }

    pub(in crate::reactor) fn deregister_unconnected(
        registry: &Registry,
        stream: &mio::net::TcpStream,
    ) -> io::Result<()> {
        registry.deregister(&mut SourceFd(&stream.as_raw_fd()))
    }

    impl Sources {
        pub(in crate::reactor) fn register(
            &mut self,
            registry: &Registry,
            entry: &Arc<SocketEntry>,
            token: Token,
            interest: Interest,
        ) -> io::Result<()> {
            registry.register(&mut SourceFd(&entry.socket.raw_fd()), token, interest)
        }

        pub(in crate::reactor) fn reregister(
            &mut self,
            registry: &Registry,
            entry: &Arc<SocketEntry>,
            token: Token,
            interest: Interest,
        ) -> io::Result<()> {
            registry.reregister(&mut SourceFd(&entry.socket.raw_fd()), token, interest)
        }

        pub(in crate::reactor) fn deregister(
            &mut self,
            registry: &Registry,
            entry: &SocketEntry,
        ) -> io::Result<()> {
            registry.deregister(&mut SourceFd(&entry.socket.raw_fd()))
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::socket::Socket;
    use mio::net::{TcpListener, TcpStream};
    use std::collections::HashMap;
    use std::os::windows::io::{AsRawSocket, FromRawSocket, IntoRawSocket, RawSocket};

    enum Lent {
        Listener(TcpListener),
        Stream(TcpStream),
    }

    /// A view over a registry socket. Dropping it gives the socket back
    /// instead of closing it.
    struct View(Option<Lent>);

    impl View {
        fn over(entry: &SocketEntry) -> View {
            // The registry's socket is open while `entry` is held, and the
            // view is released with `into_raw_socket` before that hold ends.
            View(Some(match &entry.socket {
                Socket::Listener(listener) => Lent::Listener(unsafe {
                    TcpListener::from_raw_socket(listener.as_raw_socket())
                }),
                Socket::Stream(stream) => {
                    Lent::Stream(unsafe { TcpStream::from_raw_socket(stream.as_raw_socket()) })
                }
            }))
        }

        fn with<T>(&mut self, use_source: impl FnOnce(&mut dyn mio::event::Source) -> T) -> T {
            match self.0.as_mut().expect("a view is released only by drop") {
                Lent::Listener(listener) => use_source(listener),
                Lent::Stream(stream) => use_source(stream),
            }
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            match self.0.take() {
                Some(Lent::Listener(listener)) => drop(listener.into_raw_socket()),
                Some(Lent::Stream(stream)) => drop(stream.into_raw_socket()),
                None => {}
            }
        }
    }

    struct Held {
        view: View,
        /// Keeps the registry's socket open for as long as the view exists.
        _entry: Arc<SocketEntry>,
        /// What the view last registered with, for `rearm`.
        token: Token,
        interest: Interest,
    }

    #[derive(Default)]
    pub(in crate::reactor) struct Sources {
        held: HashMap<RawSocket, Held>,
    }

    fn raw(entry: &SocketEntry) -> RawSocket {
        match &entry.socket {
            Socket::Listener(listener) => listener.as_raw_socket(),
            Socket::Stream(stream) => stream.as_raw_socket(),
        }
    }

    impl Sources {
        pub(in crate::reactor) fn register(
            &mut self,
            registry: &Registry,
            entry: &Arc<SocketEntry>,
            token: Token,
            interest: Interest,
        ) -> io::Result<()> {
            let socket = raw(entry);
            if self.held.contains_key(&socket) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let mut view = View::over(entry);
            view.with(|source| registry.register(source, token, interest))?;
            self.held.insert(
                socket,
                Held {
                    view,
                    _entry: Arc::clone(entry),
                    token,
                    interest,
                },
            );
            Ok(())
        }

        pub(in crate::reactor) fn reregister(
            &mut self,
            registry: &Registry,
            entry: &Arc<SocketEntry>,
            token: Token,
            interest: Interest,
        ) -> io::Result<()> {
            let held = self
                .held
                .get_mut(&raw(entry))
                .ok_or(io::ErrorKind::NotFound)?;
            held.view
                .with(|source| registry.reregister(source, token, interest))?;
            held.token = token;
            held.interest = interest;
            Ok(())
        }

        /// Deregisters every live view while the poll and the sockets are
        /// still there, before the views are dropped and released.
        pub(in crate::reactor) fn release_all(&mut self, registry: &Registry) {
            for (_, mut held) in self.held.drain() {
                let _ = held.view.with(|source| registry.deregister(source));
            }
        }

        /// Arms the socket again with the token and interest it last
        /// registered with.
        pub(in crate::reactor) fn rearm(
            &mut self,
            registry: &Registry,
            entry: &SocketEntry,
        ) -> io::Result<()> {
            let held = self
                .held
                .get_mut(&raw(entry))
                .ok_or(io::ErrorKind::NotFound)?;
            let (token, interest) = (held.token, held.interest);
            held.view
                .with(|source| registry.reregister(source, token, interest))
        }

        pub(in crate::reactor) fn deregister(
            &mut self,
            registry: &Registry,
            entry: &SocketEntry,
        ) -> io::Result<()> {
            let mut held = self
                .held
                .remove(&raw(entry))
                .ok_or(io::ErrorKind::NotFound)?;
            held.view.with(|source| registry.deregister(source))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use mio::{Events, Poll};
        use std::io::{Read, Write};
        use std::net::TcpStream as StdStream;
        use std::time::{Duration, Instant};

        fn pair() -> (StdStream, Arc<SocketEntry>) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let client = StdStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, _) = listener.accept().unwrap();
            server.set_nonblocking(true).unwrap();
            (client, SocketEntry::new(Socket::Stream(Arc::new(server))))
        }

        /// Mio returns an empty poll when a cancelled AFD poll completes, so a
        /// wait polls until its deadline.
        fn readable(poll: &mut Poll, token: Token, wait: Duration) -> bool {
            let mut events = Events::with_capacity(8);
            let end = Instant::now() + wait;
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                poll.poll(&mut events, Some(left)).unwrap();
                if events
                    .iter()
                    .any(|event| event.token() == token && event.is_readable())
                {
                    return true;
                }
            }
            false
        }

        // Intent: NERA-864's plan - a lent socket reports readiness, is armed
        // again by reregister whether or not its data was read, and is given
        // back open on deregister.
        #[test]
        fn a_lent_socket_reports_rearms_and_is_released_open() {
            let mut poll = Poll::new().unwrap();
            let (mut client, entry) = pair();
            let mut sources = Sources::default();
            let token = Token(7);
            sources
                .register(poll.registry(), &entry, token, Interest::READABLE)
                .unwrap();
            assert!(
                !readable(&mut poll, token, Duration::from_millis(100)),
                "no event while idle"
            );

            client.write_all(b"a").unwrap();
            assert!(
                readable(&mut poll, token, Duration::from_secs(5)),
                "readiness"
            );
            assert!(
                !readable(&mut poll, token, Duration::from_millis(100)),
                "reported once until armed again"
            );

            sources
                .reregister(poll.registry(), &entry, token, Interest::READABLE)
                .unwrap();
            assert!(
                readable(&mut poll, token, Duration::from_secs(5)),
                "unread data completes a re-arm at once"
            );

            let Socket::Stream(stream) = &entry.socket else {
                unreachable!()
            };
            let mut byte = [0u8; 1];
            (&**stream).read_exact(&mut byte).unwrap();
            sources
                .reregister(poll.registry(), &entry, token, Interest::READABLE)
                .unwrap();
            assert!(
                !readable(&mut poll, token, Duration::from_millis(100)),
                "drained and armed: quiet"
            );
            client.write_all(b"b").unwrap();
            assert!(
                readable(&mut poll, token, Duration::from_secs(5)),
                "new data after the re-arm"
            );

            sources.deregister(poll.registry(), &entry).unwrap();
            (&**stream).read_exact(&mut byte).unwrap();
            assert_eq!(&byte, b"b");
            (&**stream).write_all(b"c").unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            client.read_exact(&mut byte).unwrap();
            assert_eq!(
                &byte, b"c",
                "the socket is open for its owner after release"
            );
        }

        // Intent: NERA-864's plan - a socket never has two views, and a view
        // that is dropped or released leaves the socket open.
        #[test]
        fn a_socket_has_one_view_and_dropping_it_leaves_the_socket_open() {
            let poll = Poll::new().unwrap();
            let (mut client, entry) = pair();
            let mut sources = Sources::default();
            sources
                .register(poll.registry(), &entry, Token(1), Interest::READABLE)
                .unwrap();
            let again = sources
                .register(poll.registry(), &entry, Token(2), Interest::READABLE)
                .unwrap_err();
            assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(
                sources
                    .reregister(poll.registry(), &pair().1, Token(3), Interest::READABLE)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::NotFound
            );

            drop(sources);
            client.write_all(b"x").unwrap();
            let Socket::Stream(stream) = &entry.socket else {
                unreachable!()
            };
            let mut byte = [0u8; 1];
            client
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while (&**stream).read(&mut byte).is_err() && Instant::now() < deadline {}
            assert_eq!(
                &byte, b"x",
                "the socket still reads after its view was dropped"
            );
        }

        // Intent: NERA-864's plan - Nera's own read_now and its deadline
        // cancellation work on a socket while its borrowed view stays
        // registered, and the view reports and re-arms afterwards.
        #[test]
        fn production_read_and_pending_cancel_coexist_with_a_registered_view() {
            let mut poll = Poll::new().unwrap();
            let (mut client, entry) = pair();
            let Socket::Stream(stream) = &entry.socket else {
                unreachable!()
            };
            let mut sources = Sources::default();
            let token = Token(9);
            sources
                .register(poll.registry(), &entry, token, Interest::READABLE)
                .unwrap();

            client.write_all(b"hello").unwrap();
            assert!(readable(&mut poll, token, Duration::from_secs(5)));
            let mut chunk = [0u8; 16];
            let read = crate::socket::windows::read_now(stream, &mut chunk).unwrap();
            assert_eq!(&chunk[..read], b"hello");
            sources.rearm(poll.registry(), &entry).unwrap();

            // Nothing is queued, so the read is pending. The probe witnesses
            // that a pending read is cancelled; the TimedOut assertion below
            // checks that the deadline was the cause.
            let pending = std::rc::Rc::new(std::cell::Cell::new(false));
            let seen = std::rc::Rc::clone(&pending);
            let cancelled = crate::socket::windows::read_until_cancelled(
                stream,
                Instant::now() + Duration::from_millis(50),
                &mut chunk,
                move || seen.set(true),
            );
            assert!(pending.get(), "the read was never pending at its deadline");
            assert_eq!(cancelled.unwrap_err().kind(), io::ErrorKind::TimedOut);

            // The same view still reports, and the cancelled read took nothing.
            sources.rearm(poll.registry(), &entry).unwrap();
            client.write_all(b"again").unwrap();
            assert!(readable(&mut poll, token, Duration::from_secs(5)));
            let read = crate::socket::windows::read_now(stream, &mut chunk).unwrap();
            assert_eq!(&chunk[..read], b"again");
            sources.deregister(poll.registry(), &entry).unwrap();
        }
    }
}
