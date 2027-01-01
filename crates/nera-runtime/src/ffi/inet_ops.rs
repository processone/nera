//! Native primitives behind `inet` and `gen_tcp`: socket addresses, options,
//! counters, half-close, unread data and name resolution.
//!
//! `erlang/stdlib/inet.erl` shapes OTP's arguments and results around these
//! `nera_inet` calls. Every backend shares them; only interface listing and
//! the host name read the platform directly.

#![allow(unused_unsafe)]

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};

use super::gen_tcp::{kernel_option_named, term_to_string};
use super::helpers::*;
use crate::io_value::IoValue;
use crate::process::{IoResult, ProcessContext};
use crate::socket::{ActiveMode, PacketMode, SocketHandle};
use crate::term::ErlTerm;

unsafe fn reply(ctx: *mut ProcessContext, value: IoValue) -> u64 {
    with_ctx_heap(ctx, |heap| value.into_term(heap).0)
}

unsafe fn handle_arg(term: u64) -> Option<SocketHandle> {
    SocketHandle::from_term(ErlTerm(term))
}

unsafe fn atom_arg(term: u64) -> Option<String> {
    ErlTerm(term)
        .as_atom_id()
        .and_then(|id| crate::atom_table::global_atom_table().resolve(id))
}

fn address(addr: SocketAddr) -> io::Result<IoValue> {
    let IpAddr::V4(ip) = addr.ip() else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    Ok(IoValue::Tuple(vec![
        ip_value(ip),
        IoValue::Int(i64::from(addr.port())),
    ]))
}

fn ip_value(ip: Ipv4Addr) -> IoValue {
    IoValue::Tuple(
        ip.octets()
            .iter()
            .map(|o| IoValue::Int(i64::from(*o)))
            .collect(),
    )
}

/// An unknown or closed socket is `einval`, as on BEAM.
fn answer(result: io::Result<IoValue>) -> IoValue {
    IoValue::from_result(result.map(IoValue::ok))
}

/// `nera_inet:peername(Sock)` -> `{ok, {Ip, Port}} | {error, Posix}`;
/// `enotconn` for a socket `exit_on_close` left unconnected, as OTP answers.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_peername(ctx: *mut ProcessContext, sock: u64) -> u64 {
    let Some(handle) = handle_arg(sock) else {
        return reply(ctx, IoValue::error("einval"));
    };
    reply(
        ctx,
        answer(crate::socket::peer_addr(handle).and_then(address)),
    )
}

/// `nera_inet:sockname(Sock)` -> `{ok, {Ip, Port}} | {error, Posix}`; `ebadf`
/// for a socket `exit_on_close` left unconnected, as OTP answers.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_sockname(ctx: *mut ProcessContext, sock: u64) -> u64 {
    let Some(handle) = handle_arg(sock) else {
        return reply(ctx, IoValue::error("einval"));
    };
    let local = crate::socket::local_addr(handle);
    if local.is_err() && crate::socket::is_unconnected(handle) {
        return reply(ctx, IoValue::error("ebadf"));
    }
    reply(ctx, answer(local.and_then(address)))
}

/// `nera_inet:getopt(Sock, Name)` returns `{ok, Value}` for an option it
/// reads or retains, `{error, einval}` for a refused option or closed socket,
/// and `omitted` when the kernel cannot read the option, including after
/// `exit_on_close` discards the descriptor but keeps the socket.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_getopt(
    ctx: *mut ProcessContext,
    sock: u64,
    name: u64,
) -> u64 {
    let (Some(handle), Some(name)) = (handle_arg(sock), atom_arg(name)) else {
        return reply(ctx, IoValue::error("einval"));
    };
    let boolean = |on: i64| IoValue::atom(if on != 0 { "true" } else { "false" });
    let kernel = |option| match crate::socket::kernel_option(handle, option) {
        Ok(read) => Ok(Some(read)),
        // OTP drops a kernel option when getsockopt fails, not the whole request.
        Err(_)
            if crate::socket::get_entry(handle).is_some()
                || crate::socket::is_unconnected(handle) =>
        {
            Err(())
        }
        Err(_) => Ok(None),
    };
    let value = match name.as_str() {
        "active" => crate::socket::read_opts(handle, |opts| match opts.active {
            ActiveMode::Passive => IoValue::atom("false"),
            ActiveMode::Once => IoValue::atom("once"),
            ActiveMode::Active => IoValue::atom("true"),
            ActiveMode::Counted => IoValue::Int(i64::from(opts.active_count)),
        }),
        "packet" => crate::socket::read_opts(handle, |opts| match opts.packet {
            PacketMode::Raw => IoValue::Int(0),
            PacketMode::Line => IoValue::atom("line"),
        }),
        "send_timeout" => crate::socket::read_opts(handle, |opts| match opts.send_timeout {
            None => IoValue::atom("infinity"),
            Some(ms) => IoValue::Int(i64::try_from(ms).expect("parsed from a small integer")),
        }),
        "exit_on_close" => {
            crate::socket::read_opts(handle, |opts| boolean(i64::from(opts.exit_on_close)))
        }
        "show_econnreset" => crate::socket::read_opts(handle, |opts| {
            boolean(i64::from(opts.readback.show_econnreset))
        }),
        "read_ahead" => {
            crate::socket::read_opts(handle, |opts| boolean(i64::from(opts.readback.read_ahead)))
        }
        "high_msgq_watermark" => crate::socket::read_opts(handle, |opts| {
            IoValue::Int(i64::from(opts.readback.high_msgq_watermark))
        }),
        #[cfg(windows)]
        "reuseport" => {
            crate::socket::read_opts(handle, |opts| boolean(i64::from(opts.readback.reuseport)))
        }
        "linger" => match kernel(crate::socket::KernelOption::Linger) {
            Ok(read) => {
                read.map(|(on, seconds)| IoValue::Tuple(vec![boolean(on), IoValue::Int(seconds)]))
            }
            Err(()) => return reply(ctx, IoValue::atom("omitted")),
        },
        other => match kernel_option_named(other) {
            Some(option) => match kernel(option) {
                Ok(read) => read.map(|(value, _)| {
                    if option.is_integer() {
                        IoValue::Int(value)
                    } else {
                        boolean(value)
                    }
                }),
                Err(()) => return reply(ctx, IoValue::atom("omitted")),
            },
            None => None,
        },
    };
    reply(
        ctx,
        value.map_or_else(|| IoValue::error("einval"), IoValue::ok),
    )
}

/// `nera_inet:stat(Sock, Name)` -> `{ok, Count} | {error, einval}`. A socket
/// `exit_on_close` left unconnected reports the counts it had, as in OTP.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_stat(ctx: *mut ProcessContext, sock: u64, name: u64) -> u64 {
    let (Some(handle), Some(name)) = (handle_arg(sock), atom_arg(name)) else {
        return reply(ctx, IoValue::error("einval"));
    };
    let Some(traffic) = crate::socket::traffic(handle) else {
        return reply(ctx, IoValue::error("einval"));
    };
    let count = match name.as_str() {
        "recv_oct" => traffic.recv_oct,
        "recv_cnt" => traffic.recv_cnt,
        "send_oct" => traffic.send_oct,
        "send_cnt" => traffic.send_cnt,
        _ => return reply(ctx, IoValue::error("einval")),
    };
    reply(ctx, IoValue::ok(IoValue::Int(count as i64)))
}

/// `gen_tcp:shutdown(Sock, How)` with `How` = `read`, `write` or `read_write`;
/// `{error, enotconn}` for a socket `exit_on_close` left unconnected, as OTP
/// answers.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_shutdown(
    ctx: *mut ProcessContext,
    sock: u64,
    how: u64,
) -> u64 {
    let how = match atom_arg(how).as_deref() {
        Some("read") => std::net::Shutdown::Read,
        Some("write") => std::net::Shutdown::Write,
        Some("read_write") => std::net::Shutdown::Both,
        _ => return raise_badarg(ctx),
    };
    let Some(handle) = handle_arg(sock) else {
        return reply(ctx, IoValue::error("closed"));
    };
    reply(
        ctx,
        match crate::socket::shutdown(handle, how) {
            Ok(()) => IoValue::ok_atom(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => IoValue::error("closed"),
            Err(error) => IoValue::from_error(&error),
        },
    )
}

/// `gen_tcp:unrecv(Sock, Data)` puts bytes back in front of the unread data;
/// a socket `exit_on_close` left unconnected answers `{error, enotconn}`, as
/// in OTP.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_unrecv(
    ctx: *mut ProcessContext,
    sock: u64,
    data: u64,
) -> u64 {
    let Some(bytes) = iodata_to_bytes(ErlTerm(data)) else {
        return raise_badarg(ctx);
    };
    let Some(handle) = handle_arg(sock) else {
        return reply(ctx, IoValue::error("closed"));
    };
    if crate::socket::get_entry(handle).is_none() {
        let reason = if crate::socket::is_unconnected(handle) {
            "enotconn"
        } else {
            "closed"
        };
        return reply(ctx, IoValue::error(reason));
    }
    crate::socket::restore_recv_buffer(handle, &bytes);
    reply(ctx, IoValue::ok_atom())
}

/// `nera_inet:resolve(Name)` -> `{ok, [Ip]} | {error, nxdomain}`, IPv4 only.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_resolve(ctx: *mut ProcessContext, name: u64) -> u64 {
    resolve(ctx, name, None)
}

/// `nera_inet:resolve(Name, DeadlineMs)`: as `resolve/1`, but a request that
/// reaches a worker after the absolute deadline, in
/// `erlang:monotonic_time(millisecond)`, answers `{error, timeout}` without
/// starting the system lookup. A lookup already running is not
/// interrupted.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_resolve_within(
    ctx: *mut ProcessContext,
    name: u64,
    deadline: u64,
) -> u64 {
    let Some(ms) = ErlTerm(deadline)
        .as_small_int()
        .and_then(|ms| u64::try_from(ms).ok())
    else {
        return raise_badarg(ctx);
    };
    resolve(ctx, name, Some(ms))
}

unsafe fn resolve(ctx: *mut ProcessContext, name: u64, deadline_ms: Option<u64>) -> u64 {
    let Some(name) = term_to_string(ErlTerm(name)) else {
        return raise_badarg(ctx);
    };
    submit_io_and_wait(ctx, lookup_job(name, deadline_ms))
}

/// The work a lookup queues: the deadline is turned into an instant only when
/// a worker takes the request, so time spent queued counts against it.
fn lookup_job(name: String, deadline_ms: Option<u64>) -> crate::io_pool::IoWork {
    Box::new(move || {
        lookup_ipv4(
            &name,
            deadline_ms.map(super::helpers::instant_at_monotonic_ms),
        )
    })
}

/// The worker's lookup: an expired request is answered without starting the
/// system call, which cannot be interrupted once running.
fn lookup_ipv4(name: &str, deadline: Option<std::time::Instant>) -> IoResult {
    if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
        return IoResult::Value(IoValue::error("timeout"));
    }
    let found = (name, 0).to_socket_addrs().map(|addrs| {
        let mut ips: Vec<Ipv4Addr> = addrs
            .filter_map(|a| match a.ip() {
                IpAddr::V4(ip) => Some(ip),
                IpAddr::V6(_) => None,
            })
            .collect();
        ips.dedup();
        ips
    });
    IoResult::Value(match found {
        Ok(ips) if !ips.is_empty() => {
            IoValue::ok(IoValue::List(ips.into_iter().map(ip_value).collect()))
        }
        _ => IoValue::error("nxdomain"),
    })
}

/// `nera_inet:hostname()` -> `{ok, String}`
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_hostname(ctx: *mut ProcessContext) -> u64 {
    reply(ctx, IoValue::ok(IoValue::Text(host_name())))
}

#[cfg(unix)]
fn host_name() -> String {
    let mut buffer = [0u8; 256];
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len() - 1) };
    if status != 0 {
        return "localhost".to_owned();
    }
    let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

#[cfg(not(unix))]
fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".to_owned())
}

/// `nera_inet:ifaddrs()` -> `{ok, [{Name, Flags, Addr, Netmask}]} | {error, Posix}`
/// listing IPv4 interface addresses; flags are a list of atoms.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_ifaddrs(ctx: *mut ProcessContext) -> u64 {
    reply(ctx, interface_addresses())
}

#[cfg(unix)]
fn interface_addresses() -> IoValue {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return IoValue::from_error(&io::Error::last_os_error());
    }
    let mut entries = Vec::new();
    let mut cursor = list;
    while !cursor.is_null() {
        let interface = unsafe { &*cursor };
        cursor = interface.ifa_next;
        let (Some(addr), Some(mask)) = (v4(interface.ifa_addr), v4(interface.ifa_netmask)) else {
            continue;
        };
        let name = unsafe { std::ffi::CStr::from_ptr(interface.ifa_name) }
            .to_string_lossy()
            .into_owned();
        let bits = interface.ifa_flags as libc::c_int;
        let flags = [
            libc::IFF_UP,
            libc::IFF_BROADCAST,
            libc::IFF_LOOPBACK,
            libc::IFF_POINTOPOINT,
            libc::IFF_RUNNING,
            libc::IFF_MULTICAST,
        ]
        .map(|bit| bits & bit != 0);
        entries.push(interface_entry(name, flags, addr, mask));
    }
    unsafe { libc::freeifaddrs(list) };
    IoValue::ok(IoValue::List(entries))
}

#[cfg(unix)]
fn v4(address: *const libc::sockaddr) -> Option<Ipv4Addr> {
    if address.is_null() || unsafe { (*address).sa_family } as libc::c_int != libc::AF_INET {
        return None;
    }
    let inet = unsafe { &*(address as *const libc::sockaddr_in) };
    Some(Ipv4Addr::from(u32::from_be(inet.sin_addr.s_addr)))
}

/// One `{Name, Flags, Addr, Netmask}` entry. `flags` says whether the interface
/// is up, broadcast, loopback, pointtopoint, running and multicast, the order
/// OTP lists them in.
fn interface_entry(name: String, flags: [bool; 6], addr: Ipv4Addr, mask: Ipv4Addr) -> IoValue {
    const NAMES: [&str; 6] = [
        "up",
        "broadcast",
        "loopback",
        "pointtopoint",
        "running",
        "multicast",
    ];
    let flags = NAMES
        .iter()
        .zip(flags)
        .filter(|(_, set)| *set)
        .map(|(flag, _)| IoValue::atom(flag))
        .collect();
    IoValue::Tuple(vec![
        IoValue::Text(name),
        IoValue::List(flags),
        ip_value(addr),
        ip_value(mask),
    ])
}

/// Windows keeps no Unix interface flags. As in OTP's Windows driver, names
/// and flags come from GetIfEntry: broadcast and multicast from an Ethernet
/// type, up from the administrative status and running and pointtopoint from
/// the operational one.
#[cfg(windows)]
fn interface_addresses() -> IoValue {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetIfEntry, GetIpAddrTable, IF_OPER_STATUS_CONNECTED, IF_OPER_STATUS_CONNECTING,
        IF_OPER_STATUS_OPERATIONAL, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IFROW,
        MIB_IPADDRTABLE,
    };
    // u32 words keep the table's alignment; the size asked for can grow between calls.
    let mut table: Vec<u32> = vec![0; 1];
    loop {
        let mut size = (table.len() * 4) as u32;
        let status = unsafe { GetIpAddrTable(table.as_mut_ptr().cast(), &mut size, 0) };
        match status {
            NO_ERROR => break,
            ERROR_INSUFFICIENT_BUFFER => table = vec![0; (size as usize).div_ceil(4)],
            code => return IoValue::from_error(&io::Error::from_raw_os_error(code as i32)),
        }
    }
    let table = unsafe { &*table.as_ptr().cast::<MIB_IPADDRTABLE>() };
    let rows =
        unsafe { std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize) };
    let mut entries = Vec::new();
    for row in rows {
        let mut interface = MIB_IFROW {
            dwIndex: row.dwIndex,
            ..Default::default()
        };
        if unsafe { GetIfEntry(&mut interface) } != NO_ERROR {
            continue;
        }
        let end = interface
            .wszName
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(interface.wszName.len());
        let name = if end > 0 {
            String::from_utf16_lossy(&interface.wszName[..end])
        } else {
            let description =
                &interface.bDescr[..(interface.dwDescrLen as usize).min(interface.bDescr.len())];
            let description = String::from_utf8_lossy(description);
            format!(
                "{}: {}",
                interface.dwIndex,
                description.trim_end_matches('\0')
            )
        };
        let ethernet = interface.dwType == IF_TYPE_ETHERNET_CSMACD;
        let up = interface.dwAdminStatus != 0;
        let status = interface.dwOperStatus;
        let flags = [
            up,
            ethernet,
            interface.dwType == IF_TYPE_SOFTWARE_LOOPBACK,
            up && (status == IF_OPER_STATUS_CONNECTING || status == IF_OPER_STATUS_CONNECTED),
            up && (status == IF_OPER_STATUS_CONNECTED || status == IF_OPER_STATUS_OPERATIONAL),
            ethernet,
        ];
        let addr = Ipv4Addr::from(u32::from_be(row.dwAddr));
        let mask = Ipv4Addr::from(u32::from_be(row.dwMask));
        entries.push(interface_entry(name, flags, addr, mask));
    }
    IoValue::ok(IoValue::List(entries))
}

/// `nera_inet:service(Name, Protocol)` -> `{ok, Port} | {error, service}` from
/// the system's service database (`/etc/services` on Unix) for `"tcp"` or
/// `"udp"`. Windows has no lookup here: every name is `{error, service}`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_service(
    ctx: *mut ProcessContext,
    name: u64,
    protocol: u64,
) -> u64 {
    let (Some(name), Some(protocol)) = (
        term_to_string(ErlTerm(name)),
        term_to_string(ErlTerm(protocol)),
    ) else {
        return raise_badarg(ctx);
    };
    submit_io_and_wait(
        ctx,
        Box::new(move || {
            IoResult::Value(match service_port(&name, &protocol) {
                Some(port) => IoValue::ok(IoValue::Int(i64::from(port))),
                None => IoValue::error("service"),
            })
        }),
    )
}

#[cfg(unix)]
fn service_port(name: &str, protocol: &str) -> Option<u16> {
    // getservbyname returns static storage, so lookups take turns.
    static LOOKUP: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let name = std::ffi::CString::new(name).ok()?;
    let protocol = std::ffi::CString::new(protocol).ok()?;
    let _turn = LOOKUP.lock();
    // SAFETY: name is NUL-terminated; the result is read before the lock drops.
    let entry = unsafe { libc::getservbyname(name.as_ptr(), protocol.as_ptr()) };
    if entry.is_null() {
        return None;
    }
    Some(u16::from_be(unsafe { (*entry).s_port } as u16))
}

#[cfg(not(unix))]
fn service_port(_name: &str, _protocol: &str) -> Option<u16> {
    None
}

#[cfg(test)]
mod lookup_tests {
    use super::*;
    use crate::io_pool::IoPool;
    use crate::io_value::IoValue;
    use crate::process::ProcessId;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    fn value(result: IoResult) -> IoValue {
        match result {
            IoResult::Value(v) => v,
            _ => panic!("lookup answers a value"),
        }
    }

    fn now_ms() -> u64 {
        (super::super::helpers::monotonic_nanos() / 1_000_000) as u64
    }

    /// Queues a lookup with `budget` left behind a busy single worker, checks
    /// it is still waiting there with time left, and returns what it answers
    /// once the worker is released: after the budget is spent if `expire`.
    fn queued_lookup(budget: Duration, expire: bool) -> IoValue {
        let pool = IoPool::new(1);
        let (release, held) = channel::<()>();
        let (started_tx, started) = channel::<()>();
        pool.submit(
            ProcessId::new(9201),
            Box::new(move || {
                started_tx.send(()).unwrap();
                held.recv().unwrap();
                IoResult::Ok
            }),
        );
        started.recv().unwrap();
        let deadline_ms = now_ms() + budget.as_millis() as u64;
        let (answer_tx, answer) = channel();
        let job = lookup_job("localhost".to_owned(), Some(deadline_ms));
        pool.submit(
            ProcessId::new(9202),
            Box::new(move || {
                let result = job();
                if let IoResult::Value(v) = &result {
                    answer_tx.send(v.clone()).unwrap();
                }
                result
            }),
        );
        assert!(
            now_ms() < deadline_ms,
            "the request is queued with time left"
        );
        assert!(
            answer.try_recv().is_err(),
            "the only worker is busy, so the request is queued"
        );
        if expire {
            while now_ms() <= deadline_ms {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        release.send(()).unwrap();
        let found = answer.recv_timeout(Duration::from_secs(5)).unwrap();
        pool.shutdown();
        found
    }

    // A request with time left when it was queued, whose deadline passes
    // while the only worker is busy, must not start the system lookup.
    #[test]
    fn deadline_that_passes_in_the_queue_answers_timeout() {
        assert_eq!(
            queued_lookup(Duration::from_millis(300), true),
            IoValue::error("timeout")
        );
    }

    #[test]
    fn deadline_with_time_left_after_the_queue_resolves_localhost() {
        let found = queued_lookup(Duration::from_secs(30), false);
        assert_eq!(
            found,
            IoValue::ok(IoValue::List(vec![ip_value(Ipv4Addr::LOCALHOST)]))
        );
    }

    #[test]
    fn expired_request_does_not_resolve() {
        let deadline = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(
            value(lookup_ipv4("localhost", Some(deadline))),
            IoValue::error("timeout")
        );
    }
}
