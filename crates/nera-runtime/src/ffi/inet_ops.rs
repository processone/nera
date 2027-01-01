//! Native primitives behind `inet` and `gen_tcp`: socket addresses, options,
//! counters, half-close, unread data and name resolution.
//!
//! `erlang/stdlib/inet.erl` shapes OTP's arguments and results around these
//! `nera_inet` calls. Every backend shares them; only interface listing and
//! the host name read the platform directly.

#![allow(unused_unsafe)]

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};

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

/// `nera_inet:ifaddrs()` -> `{ok, [{Name, Flags, Opts}]} | {error, Posix}`,
/// one entry per address the system lists, in its order: flags are a list of
/// atoms and `Opts` OTP's `addr`, `netmask`, `broadaddr`, `dstaddr` and
/// `hwaddr` options. `inet:getifaddrs/0` groups the entries by name.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_ifaddrs(ctx: *mut ProcessContext) -> u64 {
    reply(ctx, interface_addresses())
}

/// The interface flags OTP reports, in the order it lists them.
#[derive(Clone, Copy)]
struct InterfaceFlags {
    up: bool,
    broadcast: bool,
    loopback: bool,
    pointtopoint: bool,
    running: bool,
    multicast: bool,
}

impl InterfaceFlags {
    fn into_value(self) -> IoValue {
        let flags = [
            (self.up, "up"),
            (self.broadcast, "broadcast"),
            (self.loopback, "loopback"),
            (self.pointtopoint, "pointtopoint"),
            (self.running, "running"),
            (self.multicast, "multicast"),
        ];
        IoValue::List(
            flags
                .into_iter()
                .filter(|(set, _)| *set)
                .map(|(_, flag)| IoValue::atom(flag))
                .collect(),
        )
    }
}

/// One option of an interface entry, as OTP names it.
#[derive(Debug, PartialEq)]
enum InterfaceOption {
    Addr(IpAddr),
    Netmask(IpAddr),
    Broadaddr(IpAddr),
    /// Windows lists no peer address.
    #[cfg(unix)]
    Dstaddr(IpAddr),
    Hwaddr(Vec<u8>),
}

impl InterfaceOption {
    fn into_value(self) -> IoValue {
        let (option, value) = match self {
            Self::Addr(ip) => ("addr", ip_address(ip)),
            Self::Netmask(ip) => ("netmask", ip_address(ip)),
            Self::Broadaddr(ip) => ("broadaddr", ip_address(ip)),
            #[cfg(unix)]
            Self::Dstaddr(ip) => ("dstaddr", ip_address(ip)),
            Self::Hwaddr(bytes) => (
                "hwaddr",
                IoValue::List(
                    bytes
                        .into_iter()
                        .map(|b| IoValue::Int(i64::from(b)))
                        .collect(),
                ),
            ),
        };
        IoValue::Tuple(vec![IoValue::atom(option), value])
    }
}

/// OTP's IPv4 tuple of four bytes or IPv6 tuple of eight 16-bit words.
fn ip_address(ip: IpAddr) -> IoValue {
    match ip {
        IpAddr::V4(ip) => ip_value(ip),
        IpAddr::V6(ip) => IoValue::Tuple(
            ip.segments()
                .iter()
                .map(|word| IoValue::Int(i64::from(*word)))
                .collect(),
        ),
    }
}

/// One `{Name, Flags, Opts}` entry.
fn interface_entry(name: String, flags: InterfaceFlags, options: Vec<InterfaceOption>) -> IoValue {
    IoValue::Tuple(vec![
        IoValue::Text(name),
        flags.into_value(),
        IoValue::List(
            options
                .into_iter()
                .map(InterfaceOption::into_value)
                .collect(),
        ),
    ])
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
        // OTP reads each byte of the name as one character.
        let name = unsafe { std::ffi::CStr::from_ptr(interface.ifa_name) }
            .to_bytes()
            .iter()
            .map(|b| char::from(*b))
            .collect();
        let bits = interface.ifa_flags as libc::c_int;
        let set = |bit: libc::c_int| bits & bit != 0;
        let flags = InterfaceFlags {
            up: set(libc::IFF_UP),
            broadcast: set(libc::IFF_BROADCAST),
            loopback: set(libc::IFF_LOOPBACK),
            pointtopoint: set(libc::IFF_POINTOPOINT),
            // OTP reports an interface that is up as running, whatever IFF_RUNNING says.
            running: set(libc::IFF_UP),
            multicast: set(libc::IFF_MULTICAST),
        };
        let options = unsafe { unix_options(interface, flags) };
        entries.push(interface_entry(name, flags, options));
    }
    unsafe { libc::freeifaddrs(list) };
    IoValue::ok(IoValue::List(entries))
}

/// What OTP lists for one getifaddrs entry: an IP entry's address, netmask and
/// peer or broadcast address, or a link entry's hardware address when it is
/// longer than one byte.
#[cfg(unix)]
unsafe fn unix_options(interface: &libc::ifaddrs, flags: InterfaceFlags) -> Vec<InterfaceOption> {
    let addr = interface.ifa_addr;
    if addr.is_null() {
        return Vec::new();
    }
    let family = unsafe { (*addr).sa_family } as libc::c_int;
    if family != libc::AF_INET && family != libc::AF_INET6 {
        return match unsafe { link_address(addr) } {
            Some(bytes) if bytes.len() > 1 => vec![InterfaceOption::Hwaddr(bytes)],
            _ => Vec::new(),
        };
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let peer = interface.ifa_ifu;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let peer = interface.ifa_dstaddr;
    let mut options: Vec<InterfaceOption> = unsafe { socket_ip(addr) }
        .map(InterfaceOption::Addr)
        .into_iter()
        .collect();
    options.extend(unsafe { socket_ip(interface.ifa_netmask) }.map(InterfaceOption::Netmask));
    if flags.pointtopoint && !peer.is_null() {
        options.extend(unsafe { socket_ip(peer) }.map(InterfaceOption::Dstaddr));
    } else if flags.broadcast && !peer.is_null() {
        options.extend(unsafe { socket_ip(peer) }.map(InterfaceOption::Broadaddr));
    }
    options
}

/// The address `address` holds, read as OTP reads it: IPv4 for the IPv4
/// family and for none, which some netmasks carry, IPv6 for IPv6.
#[cfg(unix)]
unsafe fn socket_ip(address: *const libc::sockaddr) -> Option<IpAddr> {
    if address.is_null() {
        return None;
    }
    match unsafe { (*address).sa_family } as libc::c_int {
        libc::AF_INET | libc::AF_UNSPEC => {
            let inet = address.cast::<libc::sockaddr_in>();
            let ip = unsafe { (&raw const (*inet).sin_addr).read_unaligned() };
            Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(ip.s_addr))))
        }
        libc::AF_INET6 => {
            let inet6 = address.cast::<libc::sockaddr_in6>();
            let ip = unsafe { (&raw const (*inet6).sin6_addr).read_unaligned() };
            Some(IpAddr::V6(Ipv6Addr::from(ip.s6_addr)))
        }
        _ => None,
    }
}

/// A Linux link entry's hardware address. As in OTP, `sll_halen` bytes are
/// read: the C library's entry has room past the declared eight.
#[cfg(any(target_os = "linux", target_os = "android"))]
unsafe fn link_address(address: *const libc::sockaddr) -> Option<Vec<u8>> {
    if unsafe { (*address).sa_family } as libc::c_int != libc::AF_PACKET {
        return None;
    }
    let link = address.cast::<libc::sockaddr_ll>();
    let length = usize::from(unsafe { (*link).sll_halen });
    let bytes =
        unsafe { std::slice::from_raw_parts((&raw const (*link).sll_addr).cast::<u8>(), length) };
    Some(bytes.to_vec())
}

/// A BSD link entry's hardware address, which follows the interface name in
/// `sdl_data` and can run past its declared twelve bytes.
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
unsafe fn link_address(address: *const libc::sockaddr) -> Option<Vec<u8>> {
    if unsafe { (*address).sa_family } as libc::c_int != libc::AF_LINK {
        return None;
    }
    let link = address.cast::<libc::sockaddr_dl>();
    let (name, length) = unsafe { (usize::from((*link).sdl_nlen), usize::from((*link).sdl_alen)) };
    let start = unsafe { (&raw const (*link).sdl_data).cast::<u8>().add(name) };
    Some(unsafe { std::slice::from_raw_parts(start, length) }.to_vec())
}

#[cfg(all(
    unix,
    not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd"
    ))
))]
unsafe fn link_address(_address: *const libc::sockaddr) -> Option<Vec<u8>> {
    None
}

/// What OTP's Windows driver lists after a unicast address: the netmask of the
/// shortest adapter prefix holding the address and, on a broadcast interface,
/// the IPv4 broadcast address of that prefix. An address no prefix holds gets
/// a /128 netmask for IPv6 and, for IPv4, the length OTP's class test gives.
#[cfg(any(windows, test))]
fn prefix_options(
    addr: IpAddr,
    prefixes: &[(IpAddr, u32)],
    broadcast: bool,
) -> Vec<InterfaceOption> {
    let mut shortest: Option<(IpAddr, u32)> = None;
    for &(prefix, length) in prefixes {
        if prefix_holds(prefix, length, addr) && shortest.is_none_or(|(_, best)| length < best) {
            shortest = Some((prefix, length));
        }
    }
    match addr {
        IpAddr::V4(ip) => {
            let (base, length) = match shortest {
                Some((IpAddr::V4(prefix), length)) => (prefix, length),
                _ => (ip, class_length(ip)),
            };
            let mask = ipv4_mask(length);
            let mut options = vec![InterfaceOption::Netmask(IpAddr::V4(mask.into()))];
            if broadcast {
                let broadcast = u32::from(base) | !mask;
                options.push(InterfaceOption::Broadaddr(IpAddr::V4(broadcast.into())));
            }
            options
        }
        IpAddr::V6(_) => {
            let length = shortest.map_or(128, |(_, length)| length);
            vec![InterfaceOption::Netmask(IpAddr::V6(
                ipv6_mask(length).into(),
            ))]
        }
    }
}

#[cfg(any(windows, test))]
fn prefix_holds(prefix: IpAddr, length: u32, addr: IpAddr) -> bool {
    match (prefix, addr) {
        (IpAddr::V4(prefix), IpAddr::V4(addr)) => {
            let mask = ipv4_mask(length);
            u32::from(prefix) & mask == u32::from(addr) & mask
        }
        (IpAddr::V6(prefix), IpAddr::V6(addr)) => {
            let mask = ipv6_mask(length);
            u128::from(prefix) & mask == u128::from(addr) & mask
        }
        _ => false,
    }
}

/// Shifts as OTP's C does on x86, by the length's complement modulo 32, so a
/// zero length gives a full mask.
#[cfg(any(windows, test))]
fn ipv4_mask(length: u32) -> u32 {
    u32::MAX.wrapping_shl(32u32.wrapping_sub(length))
}

#[cfg(any(windows, test))]
fn ipv6_mask(length: u32) -> u128 {
    u128::MAX.checked_shl(128 - length.min(128)).unwrap_or(0)
}

/// OTP tests bits 23, 22 and 21, in the second byte, where address classes
/// are told apart by the top bits of the first.
#[cfg(any(windows, test))]
fn class_length(ip: Ipv4Addr) -> u32 {
    let bits = u32::from(ip);
    if bits & 0x0080_0000 == 0 {
        8
    } else if bits & 0x0040_0000 == 0 {
        16
    } else if bits & 0x0020_0000 == 0 {
        24
    } else {
        32
    }
}

#[cfg(windows)]
use windows_interfaces::interface_addresses;

/// Windows keeps no Unix interface flags or link entries. As in OTP's Windows
/// driver, each adapter GetAdaptersAddresses lists is one entry with its
/// unicast addresses and hardware address, named and flagged from GetIfEntry:
/// broadcast from an Ethernet type, multicast from an Ethernet type the
/// adapter does not mark as without multicast, up from the administrative
/// status and running and pointtopoint from the operational one. When
/// GetAdaptersAddresses fails, GetIpAddrTable's IPv4 addresses stand in.
#[cfg(windows)]
mod windows_interfaces {
    use super::{
        interface_entry, prefix_options, InterfaceFlags, InterfaceOption, IoValue, IpAddr,
        Ipv4Addr, Ipv6Addr,
    };
    use windows_sys::Win32::Foundation::{
        ERROR_BUFFER_OVERFLOW, ERROR_INSUFFICIENT_BUFFER, NO_ERROR,
    };
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GetIfEntry, GetInterfaceInfo, GetIpAddrTable,
        GAA_FLAG_INCLUDE_PREFIX, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_FRIENDLY_NAME, GAA_FLAG_SKIP_MULTICAST, IF_OPER_STATUS_CONNECTED,
        IF_OPER_STATUS_CONNECTING, IF_OPER_STATUS_OPERATIONAL, IF_TYPE_ETHERNET_CSMACD,
        IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_INDEX_MAP,
        IP_ADAPTER_NO_MULTICAST, IP_ADAPTER_PREFIX_XP, IP_INTERFACE_INFO, MIB_IFROW,
        MIB_IPADDRTABLE,
    };
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6,
    };

    /// OTP answers an empty list when neither table can be read.
    pub(super) fn interface_addresses() -> IoValue {
        let flags = GAA_FLAG_INCLUDE_PREFIX
            | GAA_FLAG_SKIP_ANYCAST
            | GAA_FLAG_SKIP_DNS_SERVER
            | GAA_FLAG_SKIP_FRIENDLY_NAME
            | GAA_FLAG_SKIP_MULTICAST;
        let adapters = ip_helper_table(ERROR_BUFFER_OVERFLOW, |buffer, size| unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                std::ptr::null(),
                buffer.cast(),
                size,
            )
        });
        let entries = if let Some(adapters) = adapters {
            unsafe { adapter_entries(adapters.as_ptr().cast()) }
        } else if let Some(table) =
            ip_helper_table(ERROR_INSUFFICIENT_BUFFER, |buffer, size| unsafe {
                GetIpAddrTable(buffer.cast(), size, 0)
            })
        {
            unsafe { address_table_entries(table.as_ptr().cast()) }
        } else {
            Vec::new()
        };
        IoValue::ok(IoValue::List(entries))
    }

    /// Calls `fill` until the table fits, at most 17 times as OTP does, since
    /// the size asked for can grow between calls. u64 words keep the alignment
    /// the tables need.
    fn ip_helper_table(
        too_small: u32,
        mut fill: impl FnMut(*mut u64, &mut u32) -> u32,
    ) -> Option<Vec<u64>> {
        let mut size: u32 = 16 * 1024;
        for _ in 0..17 {
            let mut table = vec![0u64; (size as usize).div_ceil(8).max(1)];
            size = (table.len() * 8) as u32;
            match fill(table.as_mut_ptr(), &mut size) {
                NO_ERROR => return Some(table),
                status if status == too_small => {}
                _ => return None,
            }
        }
        None
    }

    unsafe fn adapter_entries(mut adapter: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<IoValue> {
        let mut entries = Vec::new();
        while let Some(current) = unsafe { adapter.as_ref() } {
            adapter = current.Next;
            let ipv4_index = unsafe { current.Anonymous1.Anonymous.IfIndex };
            let multicast = unsafe { current.Anonymous2.Flags } & IP_ADAPTER_NO_MULTICAST == 0;
            let prefixes = unsafe { adapter_prefixes(current.FirstPrefix) };
            // OTP lists the adapter again under its IPv6 index when that differs.
            let ipv6_index = Some(current.Ipv6IfIndex).filter(|index| *index != ipv4_index);
            for index in [Some(ipv4_index), ipv6_index]
                .into_iter()
                .flatten()
                .filter(|index| *index != 0)
            {
                // OTP stops listing at an interface GetIfEntry cannot read.
                let Some(row) = interface_row(index) else {
                    return entries;
                };
                let flags = row_flags(&row, multicast);
                let mut options = Vec::new();
                let mut unicast = current.FirstUnicastAddress;
                while let Some(address) = unsafe { unicast.as_ref() } {
                    unicast = address.Next;
                    if let Some(ip) = unsafe { socket_ip(address.Address.lpSockaddr) } {
                        options.push(InterfaceOption::Addr(ip));
                        options.extend(prefix_options(ip, &prefixes, flags.broadcast));
                    }
                }
                options.extend(hardware_address(&row));
                entries.push(interface_entry(row_name(&row), flags, options));
            }
        }
        entries
    }

    unsafe fn adapter_prefixes(mut prefix: *const IP_ADAPTER_PREFIX_XP) -> Vec<(IpAddr, u32)> {
        let mut prefixes = Vec::new();
        while let Some(current) = unsafe { prefix.as_ref() } {
            prefix = current.Next;
            if let Some(ip) = unsafe { socket_ip(current.Address.lpSockaddr) } {
                prefixes.push((ip, current.PrefixLength));
            }
        }
        prefixes
    }

    /// OTP's fallback: each IPv4 address with its netmask and, on a broadcast
    /// interface, a broadcast address made from both.
    unsafe fn address_table_entries(table: *const MIB_IPADDRTABLE) -> Vec<IoValue> {
        let rows = unsafe {
            std::slice::from_raw_parts((*table).table.as_ptr(), (*table).dwNumEntries as usize)
        };
        let mut entries = Vec::new();
        for row in rows.iter().filter(|row| row.dwIndex != 0) {
            let Some(interface) = interface_row(row.dwIndex) else {
                break;
            };
            let flags = row_flags(&interface, true);
            let addr = u32::from_be(row.dwAddr);
            let mask = u32::from_be(row.dwMask);
            let mut options = vec![
                InterfaceOption::Addr(IpAddr::V4(addr.into())),
                InterfaceOption::Netmask(IpAddr::V4(mask.into())),
            ];
            if flags.broadcast {
                options.push(InterfaceOption::Broadaddr(IpAddr::V4(
                    (addr | !mask).into(),
                )));
            }
            options.extend(hardware_address(&interface));
            entries.push(interface_entry(row_name(&interface), flags, options));
        }
        entries
    }

    fn interface_row(index: u32) -> Option<MIB_IFROW> {
        let mut row = MIB_IFROW {
            dwIndex: index,
            ..Default::default()
        };
        (unsafe { GetIfEntry(&mut row) } == NO_ERROR).then_some(row)
    }

    fn row_flags(row: &MIB_IFROW, multicast: bool) -> InterfaceFlags {
        let ethernet = row.dwType == IF_TYPE_ETHERNET_CSMACD;
        let up = row.dwAdminStatus != 0;
        let status = row.dwOperStatus;
        InterfaceFlags {
            up,
            broadcast: ethernet,
            loopback: row.dwType == IF_TYPE_SOFTWARE_LOOPBACK,
            pointtopoint: up
                && (status == IF_OPER_STATUS_CONNECTING || status == IF_OPER_STATUS_CONNECTED),
            running: up
                && (status == IF_OPER_STATUS_CONNECTED || status == IF_OPER_STATUS_OPERATIONAL),
            multicast: ethernet && multicast,
        }
    }

    fn hardware_address(row: &MIB_IFROW) -> Option<InterfaceOption> {
        let length = (row.dwPhysAddrLen as usize).min(row.bPhysAddr.len());
        (length > 0).then(|| InterfaceOption::Hwaddr(row.bPhysAddr[..length].to_vec()))
    }

    /// The name GetIfEntry gives, else the one GetInterfaceInfo gives the
    /// index, else `Index: Description` with each description byte read as
    /// one character, as OTP names it.
    fn row_name(row: &MIB_IFROW) -> String {
        if let Some(name) = wide_name(&row.wszName).or_else(|| index_map_name(row.dwIndex)) {
            return name;
        }
        let length = (row.dwDescrLen as usize).min(row.bDescr.len());
        let description: String = row.bDescr[..length]
            .iter()
            .take_while(|b| **b != 0)
            .map(|b| char::from(*b))
            .collect();
        format!("{}: {}", row.dwIndex, description)
    }

    fn wide_name(name: &[u16]) -> Option<String> {
        let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        (end > 0).then(|| String::from_utf16_lossy(&name[..end]))
    }

    fn index_map_name(index: u32) -> Option<String> {
        let table = ip_helper_table(ERROR_INSUFFICIENT_BUFFER, |buffer, size| unsafe {
            GetInterfaceInfo(buffer.cast(), size)
        })?;
        let info = table.as_ptr().cast::<IP_INTERFACE_INFO>();
        let count = usize::try_from(unsafe { (*info).NumAdapters }).unwrap_or(0);
        let adapters: &[IP_ADAPTER_INDEX_MAP] =
            unsafe { std::slice::from_raw_parts((*info).Adapter.as_ptr(), count) };
        adapters
            .iter()
            .find(|adapter| adapter.Index == index)
            .and_then(|adapter| wide_name(&adapter.Name))
    }

    unsafe fn socket_ip(address: *const SOCKADDR) -> Option<IpAddr> {
        if address.is_null() {
            return None;
        }
        match unsafe { (*address).sa_family } {
            AF_INET => {
                let inet = address.cast::<SOCKADDR_IN>();
                let ip = unsafe { (&raw const (*inet).sin_addr).read_unaligned() };
                Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(unsafe {
                    ip.S_un.S_addr
                }))))
            }
            AF_INET6 => {
                let inet6 = address.cast::<SOCKADDR_IN6>();
                let ip = unsafe { (&raw const (*inet6).sin6_addr).read_unaligned() };
                Some(IpAddr::V6(Ipv6Addr::from(unsafe { ip.u.Byte })))
            }
            _ => None,
        }
    }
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

#[cfg(test)]
mod interface_tests {
    use super::InterfaceOption::{Broadaddr, Netmask};
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    // OTP's Windows driver takes the netmask, and on a broadcast interface the
    // broadcast address, from the shortest prefix holding the address.
    #[test]
    fn windows_netmask_comes_from_the_shortest_prefix_holding_the_address() {
        let prefixes = [
            (ip("192.168.1.10"), 32),
            (ip("192.168.1.0"), 24),
            (ip("10.0.0.0"), 8),
            (ip("fe80::1"), 128),
            (ip("fe80::"), 64),
        ];
        assert_eq!(
            prefix_options(ip("192.168.1.10"), &prefixes, true),
            vec![Netmask(ip("255.255.255.0")), Broadaddr(ip("192.168.1.255"))]
        );
        assert_eq!(
            prefix_options(ip("fe80::1"), &prefixes, true),
            vec![Netmask(ip("ffff:ffff:ffff:ffff::"))]
        );
        assert_eq!(
            prefix_options(ip("192.168.0.1"), &[], true),
            vec![Netmask(ip("255.255.0.0")), Broadaddr(ip("192.168.255.255"))]
        );
        assert_eq!(
            prefix_options(ip("2001:db8::1"), &[], false),
            vec![Netmask(ip("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"))]
        );
    }
}
