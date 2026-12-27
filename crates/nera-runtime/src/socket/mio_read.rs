//! The Unix reactor's adapter for the shared active read step: a nonblocking
//! `recv` on the socket's descriptor, run inline by `setopts` or on the worker
//! that owns the owner's mailbox.

use super::active_read::{read_step, ReadPolicy, Route};
use super::tcp::{ActiveMessage, LineLimit, ReasonTerm};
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
        return Settled { delivery: Delivery::Unavailable, active: false };
    };
    let fd = stream.as_raw_fd();
    let inline = matches!(turn, ReadTurn::Inline);
    let cap = match turn {
        ReadTurn::Worker { bounded: false } => WORKER_TURN_MESSAGES,
        _ => 1,
    };
    let style = ReadPolicy { lines: LineLimit::Unbounded, reason: if inline { ReasonTerm::Binary } else { ReasonTerm::Atom }, inline };
    let outcome = super::with_entry_opts(handle, |opts| {
        if opts.active == super::ActiveMode::Passive {
            return None;
        }
        Some(read_step(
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
        None => Settled { delivery: Delivery::Unavailable, active: false },
        Some(None) => Settled { delivery: Delivery::Pending, active: false },
        Some(Some(outcome)) => {
            let delivery = if outcome.ended {
                Delivery::Ended
            } else if outcome.sent > 0 {
                Delivery::Packet
            } else {
                Delivery::Pending
            };
            // A read-bound stop keeps the socket armed, so the worker re-arms and the
            // reactor sends the next readiness.
            Settled { delivery, active: outcome.active || outcome.more }
        }
    }
}
