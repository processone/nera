//! Mio stream reads that can run inline or on the worker owning the mailbox.

use super::tcp::{line_boundary, ActiveMessage, ReasonTerm};
use super::{ActiveMode, PacketMode, SocketHandle};
use std::io::ErrorKind;
use std::os::unix::io::AsRawFd;

/// Messages one worker turn sends before it releases the socket's gate, so a
/// `setopts` waits for at most this many messages of a busy peer.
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

impl ReadTurn {
    fn inline(self) -> bool {
        matches!(self, Self::Inline)
    }

    /// Whether to stop after `sent` messages: the mode's budget is spent, or
    /// this turn has had its share. A turn holds the socket's gate, so a
    /// worker reads a bounded batch and the socket re-arms for the rest.
    fn enough(self, sent: u32, limit: u32) -> bool {
        sent >= limit
            || match self {
                Self::Worker { bounded: false } => sent >= WORKER_TURN_MESSAGES,
                _ => true,
            }
    }

    fn error(self, packet: PacketMode, error: &std::io::Error) -> ActiveMessage<'_> {
        let reason = if self.inline() {
            ReasonTerm::Binary
        } else {
            ReasonTerm::Atom
        };
        // The inline line-peek path historically reports reset as a binary error.
        ActiveMessage::read_error(error, reason, !self.inline() || packet == PacketMode::Raw)
    }
}

pub(crate) struct Settled {
    pub delivery: Delivery,
    /// The socket is still in an active mode and its readiness stays armed.
    pub active: bool,
}

/// Read under the socket's live mode, charge what was sent to it and send
/// `{tcp_passive, Socket}` after the data when an `{active, N}` count ran out.
///
/// The caller holds the socket's `active_gate`, so the mode, the count and the
/// bytes consumed here belong to one transition.
pub(crate) fn read_active(
    handle: SocketHandle,
    turn: ReadTurn,
    mut send: impl FnMut(ActiveMessage<'_>),
) -> Settled {
    let Some((mode, count, packet)) = super::with_entry_opts(handle, |opts| (opts.active, opts.active_count, opts.packet)) else {
        return Settled { delivery: Delivery::Unavailable, active: false };
    };
    if mode == ActiveMode::Passive {
        return Settled { delivery: Delivery::Pending, active: false };
    }
    let mut sent = 0;
    let delivery = read_packets(handle, packet, super::packet_limit(mode, count), turn, |message| {
        if matches!(message, ActiveMessage::Data(_)) {
            sent += 1;
        }
        send(message);
    });
    if delivery == Delivery::Unavailable {
        return Settled { delivery, active: false };
    }
    let (notice, active) = super::with_entry_opts(handle, |opts| {
        let notice = super::account_delivered(opts, sent);
        if delivery == Delivery::Ended {
            opts.active = ActiveMode::Passive;
            opts.active_count = 0;
        }
        (notice, opts.active != ActiveMode::Passive)
    })
    .unwrap_or((false, false));
    if notice {
        send(ActiveMessage::Passive);
    }
    Settled { delivery, active }
}

fn read_packets(
    handle: SocketHandle,
    packet: PacketMode,
    limit: u32,
    turn: ReadTurn,
    mut send: impl FnMut(ActiveMessage<'_>),
) -> Delivery {
    let Ok(stream) = super::get_stream(handle) else {
        return Delivery::Unavailable;
    };
    if packet == PacketMode::Line {
        let fd = stream.as_raw_fd();
        if turn.inline() {
            read_lines(handle, fd, limit, turn, &mut [0; 4096], send)
        } else {
            read_lines(handle, fd, limit, turn, &mut [0; 8192], send)
        }
    } else {
        let mut chunk = [0; 4096];
        let mut last = Delivery::Pending;
        let mut sent = 0;
        loop {
            match super::recv_into(handle, &mut chunk) {
                Ok(0) => {
                    send(ActiveMessage::Closed);
                    return Delivery::Ended;
                }
                Ok(n) => {
                    send(ActiveMessage::Data(&chunk[..n]));
                    last = Delivery::Packet;
                    sent += 1;
                    if turn.enough(sent, limit) {
                        return last;
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return last,
                Err(error) => {
                    send(turn.error(packet, &error));
                    return Delivery::Ended;
                }
            }
        }
    }
}

fn read_lines(
    handle: SocketHandle,
    fd: std::os::unix::io::RawFd,
    limit: u32,
    turn: ReadTurn,
    peek: &mut [u8],
    mut send: impl FnMut(ActiveMessage<'_>),
) -> Delivery {
    let mut prefix = super::take_line_buffer(handle);
    let mut last = Delivery::Pending;
    let mut sent = 0;
    loop {
        match super::peek_recv_fd(handle, fd, peek) {
            Ok(0) => {
                send(ActiveMessage::Closed);
                return Delivery::Ended;
            }
            Ok(n) => {
                let (end, complete) = line_boundary(&peek[..n]);
                // The worker delivers the bytes it peeked. The inline path
                // uses the bytes it consumed and defers on a consume error.
                if turn.inline() {
                    if super::consume_exact_fd(handle, fd, &mut peek[..end]).is_err() {
                        break;
                    }
                } else {
                    let _ = super::consume_exact_fd(handle, fd, &mut vec![0; end]);
                }
                if !complete {
                    // Drain readable bytes even when no packet can be sent.
                    // Leaving them in the kernel can spin an edge-triggered poll.
                    prefix.extend_from_slice(&peek[..end]);
                    break;
                }
                if prefix.is_empty() {
                    send(ActiveMessage::Data(&peek[..end]));
                } else {
                    prefix.extend_from_slice(&peek[..end]);
                    send(ActiveMessage::Data(&prefix));
                    prefix.clear();
                }
                last = Delivery::Packet;
                sent += 1;
                if turn.enough(sent, limit) {
                    break;
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) => {
                let message = turn.error(PacketMode::Line, &error);
                if matches!(message, ActiveMessage::Closed) {
                    send(message);
                    return Delivery::Ended;
                }
                send(message);
                last = Delivery::Ended;
                break;
            }
        }
    }
    super::set_line_buffer(handle, prefix);
    last
}
