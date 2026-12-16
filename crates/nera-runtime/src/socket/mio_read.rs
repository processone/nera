//! Mio stream reads that can run inline or on the worker owning the mailbox.

use super::tcp::{line_boundary, ActiveMessage, ReasonTerm};
use super::{ActiveMode, PacketMode, SocketHandle};
use std::io::ErrorKind;
use std::os::unix::io::AsRawFd;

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

    fn one_packet(self, active: ActiveMode) -> bool {
        active == ActiveMode::Once || !matches!(self, Self::Worker { bounded: false })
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

pub(crate) fn read_active(
    handle: SocketHandle,
    packet: PacketMode,
    active: ActiveMode,
    turn: ReadTurn,
    mut send: impl FnMut(ActiveMessage<'_>),
) -> Delivery {
    let Ok(stream) = super::get_stream(handle) else {
        return Delivery::Unavailable;
    };
    if packet == PacketMode::Line {
        let fd = stream.as_raw_fd();
        if turn.inline() {
            read_lines(handle, fd, active, turn, &mut [0; 4096], send)
        } else {
            read_lines(handle, fd, active, turn, &mut [0; 8192], send)
        }
    } else {
        let mut chunk = [0; 4096];
        let mut last = Delivery::Pending;
        loop {
            match super::recv_into(handle, &mut chunk) {
                Ok(0) => {
                    send(ActiveMessage::Closed);
                    return Delivery::Ended;
                }
                Ok(n) => {
                    send(ActiveMessage::Data(&chunk[..n]));
                    last = Delivery::Packet;
                    if turn.one_packet(active) {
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
    active: ActiveMode,
    turn: ReadTurn,
    peek: &mut [u8],
    mut send: impl FnMut(ActiveMessage<'_>),
) -> Delivery {
    let mut prefix = super::take_line_buffer(handle);
    let mut last = Delivery::Pending;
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
                if turn.one_packet(active) {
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
