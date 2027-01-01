//! Native primitives behind `gen_udp`, called by `erlang/stdlib/gen_udp.erl`.
//!
//! The Erlang layer owns option parsing, result shapes and every wait. A
//! socket is nonblocking, so receive and send answer at once and never hold a
//! scheduler or pool thread; the caller retries from Erlang, where a killed
//! process or a closed socket ends the wait.

#![allow(unused_unsafe)]

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use super::helpers::*;
use crate::io_value::IoValue;
use crate::process::ProcessContext;
use crate::term::ErlTerm;
use crate::udp_handle;

/// The largest payload a UDP datagram carries.
const MAX_DATAGRAM: usize = 65_535;

unsafe fn reply(ctx: *mut ProcessContext, value: IoValue) -> u64 {
    with_ctx_heap(ctx, |heap| value.into_term(heap).0)
}

unsafe fn handle_arg(term: u64) -> Option<u64> {
    ErlTerm(term)
        .as_small_int()
        .and_then(|n| u64::try_from(n).ok())
}

unsafe fn ip_arg(term: u64) -> Option<Ipv4Addr> {
    super::gen_tcp::ipv4_tuple(ErlTerm(term))
}

fn closed() -> io::Error {
    io::Error::from(io::ErrorKind::NotConnected)
}

fn ip_value(ip: Ipv4Addr) -> IoValue {
    IoValue::Tuple(
        ip.octets()
            .iter()
            .map(|o| IoValue::Int(i64::from(*o)))
            .collect(),
    )
}

/// `nera_udp:open(Ip, Port)` -> `{ok, Handle} | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_open(ctx: *mut ProcessContext, ip: u64, port: u64) -> u64 {
    let (Some(ip), Some(port)) = (
        ip_arg(ip),
        ErlTerm(port)
            .as_small_int()
            .and_then(|p| u16::try_from(p).ok()),
    ) else {
        return raise_badarg(ctx);
    };
    let owner = (*ctx).pid;
    reply(
        ctx,
        IoValue::from_result(
            std::net::UdpSocket::bind(SocketAddr::from((ip, port)))
                .and_then(|socket| socket.set_nonblocking(true).map(|()| socket))
                .map(|socket| {
                    IoValue::ok(IoValue::Int(udp_handle::register(socket, owner) as i64))
                }),
        ),
    )
}

/// `nera_udp:close(Handle)` -> `ok`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_close(_ctx: *mut ProcessContext, handle: u64) -> u64 {
    if let Some(handle) = handle_arg(handle) {
        udp_handle::close(handle);
    }
    ErlTerm::atom(crate::atom_table::ATOM_OK).0
}

/// `nera_udp:controlling_process(Handle, Pid)` -> `ok | {error, closed | not_owner | einval}`.
/// Only the owner may hand the socket over, and only to a live process.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_controlling_process(
    ctx: *mut ProcessContext,
    handle: u64,
    pid: u64,
) -> u64 {
    let Some(handle) = handle_arg(handle) else {
        return reply(ctx, IoValue::error("closed"));
    };
    let Some(target) = ErlTerm(pid).as_pid_id() else {
        return raise_badarg(ctx);
    };
    let caller = (*ctx).pid;
    let result = with_sched_from_ctx(ctx, |sched| {
        udp_handle::transfer(handle, caller, target, || {
            sched
                .and_then(|s| s.process_table.get(&target))
                .is_some_and(|entry| entry.published_status() != crate::process::ASTATUS_EXITED)
        })
    });
    reply(
        ctx,
        match result {
            Ok(()) => IoValue::ok_atom(),
            Err(udp_handle::Transfer::Closed) => IoValue::error("closed"),
            Err(udp_handle::Transfer::NotOwner) => IoValue::error("not_owner"),
            Err(udp_handle::Transfer::TargetGone) => IoValue::error("einval"),
        },
    )
}

/// `nera_udp:sockname(Handle)` -> `{ok, {Ip, Port}} | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_sockname(ctx: *mut ProcessContext, handle: u64) -> u64 {
    let result = handle_arg(handle)
        .and_then(udp_handle::get)
        .ok_or_else(closed)
        .and_then(|entry| entry.socket.local_addr())
        .and_then(|addr| match addr.ip() {
            IpAddr::V4(ip) => Ok(IoValue::ok(IoValue::Tuple(vec![
                ip_value(ip),
                IoValue::Int(i64::from(addr.port())),
            ]))),
            IpAddr::V6(_) => Err(io::ErrorKind::Unsupported.into()),
        });
    reply(ctx, IoValue::from_result(result))
}

/// `nera_udp:peername(Handle)` -> `{ok, {Ip, Port}} | {error, enotconn | closed}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_peername(ctx: *mut ProcessContext, handle: u64) -> u64 {
    let result = handle_arg(handle)
        .and_then(udp_handle::get)
        .ok_or_else(closed)
        .and_then(|entry| entry.socket.peer_addr())
        .and_then(|addr| match addr.ip() {
            IpAddr::V4(ip) => Ok(IoValue::ok(IoValue::Tuple(vec![
                ip_value(ip),
                IoValue::Int(i64::from(addr.port())),
            ]))),
            IpAddr::V6(_) => Err(io::ErrorKind::Unsupported.into()),
        });
    reply(ctx, IoValue::from_result(result))
}

/// `nera_udp:connect(Handle, Ip, Port)` -> `ok | {error, Posix}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_connect(
    ctx: *mut ProcessContext,
    handle: u64,
    ip: u64,
    port: u64,
) -> u64 {
    let (Some(ip), Some(port)) = (
        ip_arg(ip),
        ErlTerm(port)
            .as_small_int()
            .and_then(|p| u16::try_from(p).ok()),
    ) else {
        return raise_badarg(ctx);
    };
    let result = handle_arg(handle)
        .and_then(udp_handle::get)
        .ok_or_else(closed)
        .and_then(|entry| entry.socket.connect(SocketAddr::from((ip, port))))
        .map(|()| IoValue::ok_atom());
    reply(ctx, IoValue::from_result(result))
}

/// `nera_udp:send(Handle, Ip, Port, Data)` sends to `Ip:Port`, or on the
/// connected peer when `Ip` is `undefined`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_send(
    ctx: *mut ProcessContext,
    handle: u64,
    ip: u64,
    port: u64,
    data: u64,
) -> u64 {
    let Some(bytes) = iodata_to_bytes(ErlTerm(data)) else {
        return raise_badarg(ctx);
    };
    let target = match (
        ip_arg(ip),
        ErlTerm(port)
            .as_small_int()
            .and_then(|p| u16::try_from(p).ok()),
    ) {
        (Some(ip), Some(port)) => Some(SocketAddr::from((ip, port))),
        _ if ErlTerm(ip).as_atom_id().is_some() => None,
        _ => return raise_badarg(ctx),
    };
    let result = handle_arg(handle)
        .and_then(udp_handle::get)
        .ok_or_else(closed)
        .and_then(|entry| match target {
            Some(target) => entry.socket.send_to(&bytes, target),
            None => entry.socket.send(&bytes),
        })
        .map(|_| IoValue::ok_atom());
    match result {
        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => reply(ctx, IoValue::error("eagain")),
        result => reply(ctx, IoValue::from_result(result)),
    }
}

/// `nera_udp:recv(Handle, Length)` -> `{ok, {Ip, Port, Data}}`, `{error, eagain}`
/// when no datagram is queued, or `{error, closed}`. `Length` 0 takes a whole
/// datagram; a longer datagram is cut to `Length`. The receive buffer never
/// exceeds the largest UDP payload, whatever `Length`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_recv(
    ctx: *mut ProcessContext,
    handle: u64,
    length: u64,
) -> u64 {
    let (Some(handle), Some(length)) = (
        handle_arg(handle),
        ErlTerm(length)
            .as_small_int()
            .and_then(|n| usize::try_from(n).ok()),
    ) else {
        return raise_badarg(ctx);
    };
    let Some(entry) = udp_handle::get(handle) else {
        return reply(ctx, IoValue::error("closed"));
    };
    let mut buffer = vec![0u8; MAX_DATAGRAM];
    loop {
        return match entry.socket.recv_from(&mut buffer) {
            Ok((n, from)) => {
                let IpAddr::V4(ip) = from.ip() else { continue };
                reply(
                    ctx,
                    IoValue::ok(IoValue::Tuple(vec![
                        ip_value(ip),
                        IoValue::Int(i64::from(from.port())),
                        IoValue::Bytes(
                            buffer[..if length == 0 { n } else { n.min(length) }].to_vec(),
                        ),
                    ])),
                )
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => reply(ctx, IoValue::error("eagain")),
            Err(e) => reply(ctx, IoValue::from_error(&e)),
        };
    }
}

/// `nera_udp:wait(Handle, Direction, TimeoutMs)` -> `ready | timeout | closed | nap`.
///
/// Parks the caller until the socket can be read (`Direction` 0) or written
/// (1), the timeout passes (negative waits forever) or the socket closes,
/// without holding a worker or a timer. `nap` is the answer on a platform
/// with no descriptor poll: the caller sleeps briefly and tries again.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_wait(
    ctx: *mut ProcessContext,
    handle: u64,
    direction: u64,
    timeout: u64,
) -> u64 {
    let (Some(handle), Some(direction), Some(timeout)) = (
        handle_arg(handle),
        ErlTerm(direction).as_small_int(),
        ErlTerm(timeout).as_small_int(),
    ) else {
        return raise_badarg(ctx);
    };
    if udp_handle::get(handle).is_none() {
        return reply(ctx, IoValue::atom("closed"));
    }
    #[cfg(any(unix, windows))]
    {
        let deadline = u64::try_from(timeout)
            .ok()
            .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
        if crate::readiness::wait(handle, (*ctx).pid, direction != 0, deadline).is_err() {
            return reply(ctx, IoValue::atom("error"));
        }
        (*ctx).status = crate::process::STATUS_IO_WAIT;
        ErlTerm::nil().0
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (direction, timeout);
        reply(ctx, IoValue::atom("nap"))
    }
}

/// `nera_udp:waiting()` -> the number of waits the readiness thread holds, for
/// tests that must see a parked wait appear and a cancelled one go.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_udp_waiting(_ctx: *mut ProcessContext) -> u64 {
    #[cfg(any(unix, windows))]
    let held = crate::readiness::waiting();
    #[cfg(not(any(unix, windows)))]
    let held = 0;
    ErlTerm::small_int(held as i64).0
}
