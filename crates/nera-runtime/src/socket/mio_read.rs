//! The Unix reactor's adapter for the shared active read step: a nonblocking
//! `recv` on the socket's descriptor, run inline by `setopts` or on the worker
//! that owns the owner's mailbox.

use super::active_read::{read_step, ReadPolicy, Route};
use super::tcp::{ActiveMessage, LineLimit};
use super::SocketHandle;
use std::io::ErrorKind;
use std::os::unix::io::AsRawFd;

/// Messages one unbounded worker turn sends, so a busy peer cannot keep the
/// socket's option lock and gate from a `setopts` for long.
const WORKER_TURN_MESSAGES: u32 = 64;

#[derive(Clone, Copy)]
pub(crate) enum ReadTurn {
    Inline,
    Worker { bounded: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    Unavailable,
    Pending,
    Packet,
    Ended,
}

enum Turn {
    Passive,
    Held,
    Read(super::active_read::Outcome),
}

pub(crate) struct Settled {
    pub delivery: Delivery,
    /// The socket is still in an active mode and its readiness stays armed.
    pub active: bool,
}

/// Read under the socket's live mode and send what it yields through `send`,
/// which is told where a counted message goes. A count that ran out is followed
/// by `{tcp_passive, Socket}`.
///
/// The caller holds the socket's `active_gate`, so setopts transitions and
/// other turns wait; the option lock held inside the shared step orders the
/// mode, the bytes consumed and the publication.
pub(crate) fn read_active(
    handle: SocketHandle,
    turn: ReadTurn,
    send: impl FnMut(Route, ActiveMessage<'_>),
) -> Settled {
    let Ok((entry, stream)) = super::get_stream_entry(handle) else {
        return Settled {
            delivery: Delivery::Unavailable,
            active: false,
        };
    };
    let fd = stream.as_raw_fd();
    let inline = matches!(turn, ReadTurn::Inline);
    let cap = match turn {
        ReadTurn::Worker { bounded: false } => WORKER_TURN_MESSAGES,
        _ => 1,
    };
    let outcome = super::with_entry_opts(handle, |opts| {
        if !opts.active_read_armed() {
            return Turn::Passive;
        }
        // A parked passive receive gets the bytes first. The count reads once
        // the receive gives its registration back.
        if opts.active == super::ActiveMode::Counted && opts.receive.is_some() {
            return Turn::Held;
        }
        let style = ReadPolicy {
            lines: LineLimit::Unbounded,
            inline,
            stop_on_partial: inline && opts.active != super::ActiveMode::Counted,
        };
        Turn::Read(read_step(
            opts,
            cap,
            style,
            |buf| match super::consume_fd(fd, buf) {
                Ok(n) => {
                    entry.stats.received(n);
                    Ok(Some(n))
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(None),
                Err(error) => Err(error),
            },
            send,
        ))
    });
    match outcome {
        None => Settled {
            delivery: Delivery::Unavailable,
            active: false,
        },
        Some(Turn::Passive) => Settled {
            delivery: Delivery::Pending,
            active: false,
        },
        // `setopts` still sends the count's registration, which waits for the
        // receive; a worker turn leaves it to the receive's end.
        Some(Turn::Held) => Settled {
            delivery: Delivery::Pending,
            active: inline,
        },
        Some(Turn::Read(outcome)) => {
            if outcome.close {
                super::remove(handle);
            }
            let delivery = if outcome.ended {
                Delivery::Ended
            } else if outcome.sent > 0 {
                Delivery::Packet
            } else {
                Delivery::Pending
            };
            // A read-bound stop keeps the socket armed, so the worker re-arms and the
            // reactor sends the next readiness.
            Settled {
                delivery,
                active: outcome.active || outcome.more,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::socket::tcp::ActiveMessage;
    use crate::socket::{ActiveMode, PacketMode};

    #[test]
    fn an_inline_line_read_reports_the_reset_as_an_atom() {
        const TEST: &str =
            "socket::mio_read::tests::an_inline_line_read_reports_the_reset_as_an_atom";
        if super::super::isolate_socket_test(TEST) {
            return;
        }
        // OTP's inet driver uses a reason atom when it reports a reset. A
        // pending reset on a line socket takes the Unix inline error path.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            super::super::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        socket2::SockRef::from(&peer)
            .set_linger(Some(std::time::Duration::ZERO))
            .unwrap();
        drop(peer);
        let mut poll = libc::pollfd {
            fd: super::super::get_raw_fd(socket).unwrap(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll` is one initialized pollfd on the live socket.
        assert_eq!(
            unsafe { libc::poll(&mut poll, 1, 2000) },
            1,
            "the reset did not reach the socket"
        );
        super::super::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Once;
            opts.packet = PacketMode::Line;
        });
        let mut heap = crate::heap::FragmentHeap::new();
        let mut reasons = Vec::new();
        read_active(socket, ReadTurn::Inline, |_, message| {
            if let ActiveMessage::Error(_) = &message {
                let term = message.into_term(socket, &mut heap);
                let tuple = term.as_boxed_ptr().unwrap();
                // SAFETY: the live fragment owns this three-element tuple.
                let reason = unsafe { crate::term::ErlTerm(*tuple.add(3)) };
                reasons.push(
                    reason
                        .as_atom_id()
                        .and_then(|id| crate::atom_table::global_atom_table().resolve(id)),
                );
            }
        });
        assert_eq!(reasons, [Some("econnreset".to_owned())]);
    }

    /// A retained line longer than one turn's read bound is finished by the next
    /// turn with no new write from the peer.
    #[test]
    fn a_long_retained_line_continues_across_turns_without_new_bytes() {
        if crate::socket::isolate_socket_test(
            "socket::mio_read::tests::a_long_retained_line_continues_across_turns_without_new_bytes",
        ) {
            return;
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let mut line = vec![b'x'; 300_000];
        line.push(b'\n');
        crate::socket::with_entry_opts(socket, |opts| {
            opts.active = ActiveMode::Counted;
            opts.active_count = 1;
            opts.packet = PacketMode::Line;
            opts.controlling_pid = crate::process::ProcessId::new(5);
            opts.recv_buffer.lock().extend(line.iter().copied());
        });
        let mut sizes = Vec::new();
        let mut notices = 0;
        let mut turn = || {
            read_active(
                socket,
                ReadTurn::Worker { bounded: false },
                |_, message| match message {
                    ActiveMessage::Data(bytes) => sizes.push(bytes.len()),
                    ActiveMessage::Passive => notices += 1,
                    _ => {}
                },
            )
        };
        let first = turn();
        assert!(first.active, "the count stays armed after a bound stop");
        assert!(first.delivery == Delivery::Pending);
        let held = crate::socket::with_entry_opts(socket, |opts| opts.line_buffer.len()).unwrap();
        assert_eq!(held, 64 * 4096);
        let second = turn();
        assert!(!second.active && second.delivery == Delivery::Packet);
        assert_eq!((sizes, notices), (vec![300_001], 1));
        crate::socket::remove(socket);
    }
}
