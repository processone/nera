//! The one read-and-settlement step every backend runs for an active socket.
//!
//! A backend decides when to read and how: it waits for readiness, owns the
//! syscall and says where a message goes. This step owns what must be the same
//! everywhere: it runs under the socket's option lock, takes bytes in order
//! (bytes a passive receive gave back first), frames them, stops at the mode's
//! budget and settles the resulting read state. The mode cannot change
//! between the read and its publication, so a demotion never leaves a message
//! behind that it did not see, and an ownership transfer is ordered with them.

use super::tcp::{
    append_line, line_capacity, message_too_large, ActiveMessage, LineLimit, LineState,
};
#[cfg(any(mio_supported, test))]
use super::ActiveMode;
use super::{drain_recv_buffer, requeue_line_buffer, settle_delivery, PacketMode, SocketOpts};
use crate::process::ProcessId;
use std::io;

/// Where one publication goes, fixed for the whole step by the option lock.
#[derive(Clone, Copy)]
pub(crate) struct Route {
    /// The owner now. Counted messages follow it; the legacy modes keep the
    /// process their backend has always answered.
    pub owner: ProcessId,
    #[cfg(mio_supported)]
    pub counted: bool,
}

pub(crate) struct Outcome {
    #[cfg(mio_supported)]
    pub sent: u32,
    pub ended: bool,
    /// The socket is still in an active mode and its reader stays armed.
    pub active: bool,
    /// The step stopped at its read bound with the source still readable, so
    /// the backend must release its locks and run another turn.
    pub more: bool,
    /// The owner was told `tcp_closed` under `exit_on_close`: the step marked
    /// the socket `closing`, and the backend removes it once it has released
    /// the option lock, which removal must not be taken under.
    pub close: bool,
}

/// Source reads one step makes before it hands the locks back. A peer that
/// keeps an unterminated line readable sends no message, so a message count
/// alone would never end the turn.
pub(crate) const MAX_READS: u32 = 64;

/// `Ok(None)` means nothing is readable now and `Ok(Some(0))` is end of stream.
pub(crate) type Read = io::Result<Option<usize>>;

/// Backend policy for line framing and classifying resets.
#[derive(Clone, Copy)]
pub(crate) struct ReadPolicy {
    pub lines: LineLimit,
    /// The inline `setopts` read reports a reset on a line socket as an error
    /// before `tcp_closed`.
    pub inline: bool,
    /// Stop at the first partial line instead of reading on. The Unix inline
    /// read for `once` and `true` does this, as before the shared step: the
    /// rest of the line is left for the worker, which answers the process that
    /// registered the socket, not a caller that is not its owner.
    pub stop_on_partial: bool,
}

/// Read and publish up to `cap` messages under the mode's own budget. `source`
/// reads what the socket has without blocking; `publish` sends one message.
pub(crate) fn read_step(
    opts: &mut SocketOpts,
    cap: u32,
    policy: ReadPolicy,
    mut source: impl FnMut(&mut [u8]) -> Read,
    mut publish: impl FnMut(Route, ActiveMessage<'_>),
) -> Outcome {
    let route = Route {
        owner: opts.controlling_pid,
        #[cfg(mio_supported)]
        counted: opts.active == ActiveMode::Counted,
    };
    let budget = super::packet_limit(opts.active, opts.active_count).min(cap);
    let (mut sent, mut ended, mut more, mut reads) = (0, false, false, 0u32);
    while sent < budget && opts.active_read_armed() {
        if reads == MAX_READS {
            more = true;
            break;
        }
        reads += 1;
        let mut chunk = [0u8; 4096];
        let line = opts.packet == PacketMode::Line;
        let reset_is_close = !policy.inline || !line;
        let bounded = line && !policy.lines.is_unbounded();
        let amount = if bounded {
            line_capacity(opts.line_buffer.len(), chunk.len())
        } else {
            chunk.len()
        };
        let buffered = drain_recv_buffer(opts, &mut chunk[..amount], opts.packet);
        let read = if buffered > 0 {
            Ok(Some(buffered))
        } else {
            source(&mut chunk[..amount])
        };
        match read {
            Ok(None) => break,
            Ok(Some(0)) => {
                opts.line_buffer.clear();
                close_on_end(opts);
                publish(route, ActiveMessage::Closed);
                ended = true;
            }
            Ok(Some(n)) if !line => {
                publish(route, ActiveMessage::Data(&chunk[..n]));
                sent += 1;
            }
            Ok(Some(n)) => {
                let (state, tail) = append_line(&mut opts.line_buffer, &chunk[..n], policy.lines);
                match state {
                    LineState::Partial if policy.stop_on_partial => break,
                    LineState::Partial => {}
                    LineState::Ready => {
                        super::push_front_recv_buffer(opts, tail);
                        let packet = std::mem::take(&mut opts.line_buffer);
                        publish(route, ActiveMessage::Data(&packet));
                        sent += 1;
                    }
                    LineState::Oversized => {
                        requeue_line_buffer(opts);
                        ended = true;
                        publish(route, ActiveMessage::Error(&message_too_large()));
                    }
                }
            }
            Err(error) => {
                opts.line_buffer.clear();
                let message = ActiveMessage::read_error(&error, reset_is_close);
                // As OTP's driver does, any other read error is followed by
                // `tcp_closed`, and either way the read ends the socket as a
                // FIN does.
                let then_closed = matches!(message, ActiveMessage::Error(..));
                close_on_end(opts);
                publish(route, message);
                if then_closed {
                    publish(route, ActiveMessage::Closed);
                }
                ended = true;
            }
        }
        if ended {
            break;
        }
    }
    let settled = settle_delivery(opts, sent, ended && !opts.active_read_ended);
    if settled.notice {
        publish(route, ActiveMessage::Passive);
    }
    Outcome {
        #[cfg(mio_supported)]
        sent,
        ended,
        active: settled.active,
        more: more && settled.active && !ended,
        close: opts.closing,
    }
}

fn close_on_end(opts: &mut SocketOpts) {
    if opts.exit_on_close {
        opts.closing = true;
    } else {
        opts.active_read_ended = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::socket::{resolve_active, update_options, ActiveRequest};
    use std::collections::VecDeque;

    #[derive(Debug, PartialEq)]
    enum Seen {
        Data(String),
        Closed,
        Passive,
    }

    fn data(text: &str) -> Seen {
        Seen::Data(text.to_string())
    }

    fn style() -> ReadPolicy {
        ReadPolicy {
            lines: LineLimit::Reject,
            inline: false,
            stop_on_partial: false,
        }
    }

    fn counted(count: u16, packet: PacketMode) -> SocketOpts {
        SocketOpts {
            active: ActiveMode::Counted,
            active_count: count,
            packet,
            ..SocketOpts::default()
        }
    }

    /// Run the step over `chunks`, as a nonblocking source would hand them out.
    fn run(opts: &mut SocketOpts, chunks: &[&'static [u8]]) -> (Vec<(u64, Seen)>, Outcome) {
        let mut pending: VecDeque<&[u8]> = chunks.iter().copied().collect();
        let mut seen = Vec::new();
        let outcome = read_step(
            opts,
            u32::MAX,
            style(),
            |buf| match pending.pop_front() {
                None => Ok(None),
                Some(chunk) => {
                    buf[..chunk.len()].copy_from_slice(chunk);
                    Ok(Some(chunk.len()))
                }
            },
            |route, message| {
                let seen_message = match message {
                    ActiveMessage::Data(bytes) => {
                        Seen::Data(String::from_utf8(bytes.to_vec()).unwrap())
                    }
                    ActiveMessage::Closed => Seen::Closed,
                    ActiveMessage::Passive => Seen::Passive,
                    ActiveMessage::Error(..) => unreachable!("no read error in this run"),
                };
                seen.push((route.owner.get(), seen_message));
            },
        );
        (seen, outcome)
    }

    #[test]
    fn a_count_sends_its_lines_then_one_passive_notice_and_keeps_the_rest() {
        let mut opts = counted(2, PacketMode::Line);
        opts.controlling_pid = ProcessId::new(7);
        let (seen, outcome) = run(&mut opts, &[b"a\nb\nc\n"]);
        assert_eq!(
            seen,
            [(7, data("a\n")), (7, data("b\n")), (7, Seen::Passive)],
        );
        assert!(!outcome.active);
        assert_eq!(opts.active, ActiveMode::Passive);
        // The third line stays for the passive receive that follows.
        assert_eq!(
            opts.recv_buffer.lock().iter().copied().collect::<Vec<_>>(),
            b"c\n"
        );
    }

    #[test]
    fn a_partial_line_waits_and_goes_back_to_a_passive_receive_in_front() {
        let mut opts = counted(3, PacketMode::Line);
        let (seen, outcome) = run(&mut opts, &[b"ab"]);
        assert!(seen.is_empty());
        assert!(outcome.active);
        assert_eq!(opts.line_buffer, b"ab");
        // {active, -3} from this count: the partial line leads the next read.
        let state =
            resolve_active(opts.active, opts.active_count, &[ActiveRequest::Count(-3)]).unwrap();
        update_options(&mut opts, None, Some(state), false);
        assert!(opts.line_buffer.is_empty());
        assert_eq!(
            opts.recv_buffer.lock().iter().copied().collect::<Vec<_>>(),
            b"ab"
        );
    }

    #[test]
    fn bytes_a_passive_receive_gave_back_are_read_before_the_socket() {
        let mut opts = counted(1, PacketMode::Raw);
        opts.recv_buffer.lock().extend(b"kept".iter().copied());
        let (seen, _) = run(&mut opts, &[b"fresh"]);
        assert_eq!(seen, [(0, data("kept")), (0, Seen::Passive)]);
    }

    #[test]
    fn end_of_stream_is_not_a_message_and_leaves_the_socket_passive() {
        let mut opts = counted(1, PacketMode::Raw);
        let (seen, outcome) = run(&mut opts, &[b""]);
        assert_eq!(seen, [(0, Seen::Closed)]);
        assert!(outcome.ended && !outcome.active);
        assert_eq!((opts.active, opts.active_count), (ActiveMode::Passive, 0));
    }

    /// Intent: gen_tcp honours exit_on_close as OTP does. The peer's end, or a
    /// reset the owner is told of as `tcp_closed`, marks the socket closing
    /// for its backend to remove, only while the option is on; OTP 29.1 then
    /// answers a send with `{error, closed}`.
    #[test]
    fn the_end_the_owner_is_told_of_closes_the_socket_only_under_exit_on_close() {
        let ends: [fn() -> Read; 2] = [
            || Ok(Some(0)),
            || Err(io::ErrorKind::ConnectionReset.into()),
        ];
        for end in ends {
            for exit_on_close in [true, false] {
                let mut opts = SocketOpts {
                    active: ActiveMode::Active,
                    exit_on_close,
                    ..SocketOpts::default()
                };
                let mut told = 0;
                let outcome = read_step(
                    &mut opts,
                    u32::MAX,
                    style(),
                    |_| end(),
                    |_, message| {
                        assert!(matches!(message, ActiveMessage::Closed));
                        told += 1;
                    },
                );
                assert_eq!(told, 1, "the owner is told tcp_closed once");
                assert!(outcome.ended && !outcome.active);
                assert_eq!(
                    (outcome.close, opts.closing),
                    (exit_on_close, exit_on_close)
                );
            }
        }
    }

    /// The error a read returns when the system timed out the connection.
    fn connection_timed_out() -> io::Error {
        #[cfg(windows)]
        return io::Error::from_raw_os_error(windows_sys::Win32::Networking::WinSock::WSAETIMEDOUT);
        #[cfg(unix)]
        return io::Error::from_raw_os_error(libc::ETIMEDOUT);
        #[cfg(not(any(windows, unix)))]
        io::ErrorKind::TimedOut.into()
    }

    /// Intent: an active read error reaches the owner as OTP's driver sends it
    /// (inet_drv's tcp_recv_error): `{tcp_error, Socket, Reason}` and then
    /// `{tcp_closed, Socket}`, and the socket closes as at the peer's end, only
    /// under exit_on_close.
    #[test]
    fn a_read_error_is_followed_by_tcp_closed_and_closes_only_under_exit_on_close() {
        for exit_on_close in [true, false] {
            let mut opts = SocketOpts {
                active: ActiveMode::Active,
                exit_on_close,
                ..SocketOpts::default()
            };
            let mut told = Vec::new();
            let outcome = read_step(
                &mut opts,
                u32::MAX,
                style(),
                |_| Err(connection_timed_out()),
                |_, message| {
                    told.push(match message {
                        ActiveMessage::Error(error) => format!("tcp_error {:?}", error.kind()),
                        ActiveMessage::Closed => "tcp_closed".to_string(),
                        _ => panic!("a read error sends no data or notice"),
                    });
                },
            );
            assert_eq!(told, ["tcp_error TimedOut", "tcp_closed"]);
            assert!(outcome.ended && !outcome.active);
            assert_eq!(
                (outcome.close, opts.closing),
                (exit_on_close, exit_on_close)
            );
            if !exit_on_close {
                assert_eq!(
                    opts.active,
                    ActiveMode::Active,
                    "OTP leaves the active option set"
                );
                let state = resolve_active(
                    opts.active,
                    opts.active_count,
                    &[ActiveRequest::Mode(ActiveMode::Once)],
                )
                .unwrap();
                update_options(&mut opts, None, Some(state), false);
                assert_eq!(opts.active, ActiveMode::Once);
                let next = read_step(
                    &mut opts,
                    u32::MAX,
                    style(),
                    |_| Ok(Some(0)),
                    |_, _| panic!("a later activation must not send another tcp_closed"),
                );
                assert!(!next.active, "a later activation must not rearm the reader");
            }
        }
    }

    #[test]
    fn a_passive_socket_never_calls_its_source() {
        let mut opts = SocketOpts::default();
        let mut calls = 0;
        let outcome = read_step(
            &mut opts,
            u32::MAX,
            style(),
            |_| {
                calls += 1;
                Ok(Some(1))
            },
            |_, _| panic!("passive publishes nothing"),
        );
        assert_eq!(calls, 0);
        assert!(!outcome.active && !outcome.more);
    }

    #[cfg(mio_supported)]
    #[test]
    fn an_endless_unterminated_line_stops_at_the_read_bound_and_charges_nothing() {
        let mut opts = counted(2, PacketMode::Line);
        let policy = ReadPolicy {
            lines: LineLimit::Unbounded,
            ..style()
        };
        let mut calls = 0;
        let outcome = read_step(
            &mut opts,
            u32::MAX,
            policy,
            |buf| {
                calls += 1;
                buf[..4].copy_from_slice(b"abcd");
                Ok(Some(4))
            },
            |_, _| panic!("an unterminated line is not a message"),
        );
        assert_eq!(calls, MAX_READS);
        assert!(outcome.more && outcome.active);
        assert_eq!((opts.active, opts.active_count), (ActiveMode::Counted, 2));
        assert_eq!(opts.line_buffer.len(), 4 * MAX_READS as usize);
        // The next turn keeps the prefix and finishes the line.
        let mut seen = Vec::new();
        let mut pending = Some(b"\n".as_slice());
        read_step(
            &mut opts,
            u32::MAX,
            policy,
            |buf| match pending.take() {
                Some(c) => {
                    buf[..c.len()].copy_from_slice(c);
                    Ok(Some(c.len()))
                }
                None => Ok(None),
            },
            |_, m| {
                if let ActiveMessage::Data(b) = m {
                    seen.push(b.len())
                }
            },
        );
        assert_eq!(seen, [4 * MAX_READS as usize + 1]);
    }

    #[test]
    fn an_inline_legacy_read_stops_at_the_first_partial_line_and_keeps_it() {
        let mut opts = SocketOpts {
            active: ActiveMode::Active,
            packet: PacketMode::Line,
            ..SocketOpts::default()
        };
        let mut chunks = VecDeque::from([b"ab".as_slice(), b"c\n".as_slice()]);
        let policy = ReadPolicy {
            stop_on_partial: true,
            ..style()
        };
        let outcome = read_step(
            &mut opts,
            1,
            policy,
            |buf| match chunks.pop_front() {
                Some(c) => {
                    buf[..c.len()].copy_from_slice(c);
                    Ok(Some(c.len()))
                }
                None => Ok(None),
            },
            |_, _| panic!("a partial line is not a message"),
        );
        assert!(outcome.active);
        assert_eq!(opts.line_buffer, b"ab");
        assert_eq!(chunks.len(), 1, "the second chunk is left for the worker");
    }
}
