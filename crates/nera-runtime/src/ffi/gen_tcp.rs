//! TCP socket operations: listen, accept, recv, send, close.

#![allow(unused_unsafe)]

use super::helpers::*;
use crate::atom_table::*;
use crate::process::ProcessContext;
use crate::socket::{
    ActiveMode, ActiveRequest, KernelOption, PacketMode, ReadbackChanges, StoredOptions,
};
use crate::term::*;
use std::net::Ipv4Addr;

/// Queue an active-mode message in a process's inbox, from any thread. The
/// process may be the caller: the message then waits behind everything already
/// queued for it, which is what keeps counted data, its `tcp_passive` and later
/// reads in wire order. A Unix reactor target counts the message on `entry`
/// until its recipient receives it.
fn push_active_fragment(
    entry: Option<&std::sync::Arc<crate::socket::SocketEntry>>,
    handle: crate::socket::SocketHandle,
    dest_pid: crate::process::ProcessId,
    message: crate::socket::tcp::ActiveMessage<'_>,
) {
    let Some(sched) = crate::scheduler::global_scheduler() else {
        return;
    };
    let Some(dest) = sched.process_table.get(&dest_pid).map(|r| r.clone()) else {
        return;
    };
    let mut heap = crate::heap::FragmentHeap::new();
    let term = message.into_term(handle, &mut heap);
    // The tuple and its bytes are owned entirely by this fragment.
    let fragment = unsafe { crate::message::MessageFragment::from_owned_heap(heap, term) };
    #[cfg(mio_supported)]
    let fragment = match entry {
        Some(entry) => entry.queue_for(dest_pid, fragment),
        None => fragment,
    };
    #[cfg(windows)]
    let _ = entry;
    dest.inbox.push(fragment);
    // The worker cancels the receive timer; see nera_rt_send_message.
    if dest.try_wake() {
        sched
            .runnable_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        sched.injector.push(dest);
        sched.wake_workers(1);
    }
}

/// For callers without a socket entry in hand: the blocking backends, which
/// keep no queued count.
#[cfg(windows)]
pub(crate) fn deliver_fragment(
    handle: crate::socket::SocketHandle,
    dest_pid: crate::process::ProcessId,
    message: crate::socket::tcp::ActiveMessage<'_>,
) {
    push_active_fragment(None, handle, dest_pid, message);
}

/// `entry` is the socket's own entry, which the caller already holds: looking
/// it up here would take the registry while the caller may hold the option lock.
#[cfg(mio_supported)]
pub(crate) fn deliver_fragment_for(
    entry: &std::sync::Arc<crate::socket::SocketEntry>,
    handle: crate::socket::SocketHandle,
    dest_pid: crate::process::ProcessId,
    message: crate::socket::tcp::ActiveMessage<'_>,
) {
    push_active_fragment(Some(entry), handle, dest_pid, message);
}

// Validate numeric arguments once at the FFI boundary, before network I/O.
#[inline]
pub(super) fn tcp_port(term: ErlTerm) -> Option<u16> {
    u16::try_from(term.as_small_int()?).ok()
}

#[inline]
fn recv_length(term: ErlTerm) -> Option<usize> {
    let length = usize::try_from(term.as_small_int()?).ok()?;
    // A byte Vec cannot represent a length above isize::MAX.
    (length <= isize::MAX as usize).then_some(length)
}

/// gen_tcp:listen(Port, Options) -> {ok, Handle} | {error, Reason}
///
/// The accepted socket inherits the listener's packet mode and stored
/// driver options; the kernel supplies its inherited `tos`. `{ip, Address}`
/// selects an IPv4 tuple, `loopback`, or `any` (the default). `{port, P}`
/// overrides the port argument. `{backlog, N}`
/// sets the kernel's listen queue; see [`listen_backlog`].
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_listen(
    ctx: *mut ProcessContext,
    port_term: u64,
    opts_term: u64,
) -> u64 {
    let opts = parse_socket_opts(ErlTerm(opts_term), false);
    // As in OTP, the last `{port, P}` option replaces the port argument. The
    // argument must still be an integer, but only the port that wins has to be
    // in the port range.
    let argument = ErlTerm(port_term);
    if argument.as_small_int().is_none() && !argument.is_bigint() {
        return raise_badarg(ctx);
    }
    let port = match opts.port {
        Some(option) => option,
        None => tcp_port(argument),
    };
    let (Some(port), Ok(ip), Ok(backlog), Ok(send_timeout), Ok(exit_on_close)) = (
        port,
        opts.bind_ip,
        opts.backlog,
        opts.send_timeout.transpose(),
        opts.exit_on_close.transpose(),
    ) else {
        return raise_badarg(ctx);
    };
    if opts.refused {
        return raise_badarg(ctx);
    }
    let opened = crate::socket::listen_with(ip, port, backlog, &opts.kernel);
    let stored = StoredOptions {
        send_timeout,
        exit_on_close,
        readback: opts.readback,
    };
    let result = socket_opened(opened, context_pid(ctx), opts.packet, stored);
    direct_result(ctx, result)
}

fn socket_opened(
    opened: std::io::Result<crate::socket::SocketHandle>,
    owner: crate::process::ProcessId,
    packet: Option<PacketMode>,
    stored: StoredOptions,
) -> crate::process::IoResult {
    opened.map_or_else(crate::process::IoResult::Err, |handle| {
        crate::socket::with_entry_opts(handle, |options| {
            options.controlling_pid = owner;
            if let Some(packet) = packet {
                options.packet = packet;
            }
            stored.apply(options);
        });
        crate::process::IoResult::OkHandle(handle)
    })
}

unsafe fn context_pid(ctx: *mut ProcessContext) -> crate::process::ProcessId {
    if ctx.is_null() {
        crate::process::ProcessId::new(0)
    } else {
        (*ctx).pid
    }
}

unsafe fn direct_result(ctx: *mut ProcessContext, result: crate::process::IoResult) -> u64 {
    match result {
        crate::process::IoResult::Ok => ErlTerm::atom(ATOM_OK).0,
        crate::process::IoResult::Err(error) => socket_error(ctx, io_error_to_atom_id(&error)),
        other => with_ctx_heap(ctx, |heap| crate::io_pool::io_result_to_term(heap, other).0),
    }
}

/// The FFI caller guarantees a live context and exclusive non-reentrant heap access.
unsafe fn socket_error(ctx: *mut ProcessContext, reason: u32) -> u64 {
    with_ctx_heap(ctx, |heap| {
        heap.alloc_tuple(&[ErlTerm::atom(ATOM_ERROR), ErlTerm::atom(reason)])
            .0
    })
}

/// gen_tcp:accept(LSock) -> {ok, Handle} | {error, Reason}
///
/// Takes a connection that is already queued. Otherwise the process parks
/// until one is: with the reactor on Unix, on the socket readiness thread on
/// Windows. Neither holds a worker while it waits.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_accept(ctx: *mut ProcessContext, lsock_term: u64) -> u64 {
    let Some(handle) = crate::socket::SocketHandle::from_term(ErlTerm(lsock_term)) else {
        return socket_error(ctx, crate::atom_table::ATOM_CLOSED);
    };
    let self_pid = context_pid(ctx);
    let result = match crate::socket::try_accept(handle) {
        Ok(stream_handle) => crate::socket::accepted_outcome(Ok(Some(stream_handle)), self_pid),
        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
            #[cfg(mio_supported)]
            return submit_to_reactor_and_wait(
                ctx,
                crate::reactor::PendingOp::Accept {
                    pid: self_pid,
                    listener_handle: handle,
                },
            );
            #[cfg(windows)]
            match crate::readiness::accept(handle, self_pid) {
                Ok(()) => {
                    (*ctx).status = crate::process::STATUS_IO_WAIT;
                    return ErlTerm::nil().0;
                }
                Err(result) => result,
            }
        }
        Err(e) => crate::socket::accept_error(e),
    };
    with_ctx_heap(ctx, |heap| {
        crate::io_pool::io_result_to_term(heap, result).0
    })
}

/// `nera_tcp:try_accept(LSock)` -> `{ok, Handle} | {error, eagain} | {error, Reason}`
///
/// Takes a connection that is already waiting and never blocks, so
/// `gen_tcp:accept/2` can check the queue first and then wait in Erlang
/// against its own deadline.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_tcp_try_accept(ctx: *mut ProcessContext, lsock_term: u64) -> u64 {
    let Some(handle) = crate::socket::SocketHandle::from_term(ErlTerm(lsock_term)) else {
        return socket_error(ctx, crate::atom_table::ATOM_CLOSED);
    };
    let self_pid = context_pid(ctx);
    let result = match crate::socket::try_accept(handle) {
        Ok(stream_handle) => crate::socket::accepted_outcome(Ok(Some(stream_handle)), self_pid),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
            return socket_error(ctx, global_atom_table().intern("eagain"));
        }
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
            return socket_error(ctx, global_atom_table().intern("enotsup"));
        }
        Err(e) => crate::socket::accept_error(e),
    };
    with_ctx_heap(ctx, |heap| {
        crate::io_pool::io_result_to_term(heap, result).0
    })
}

/// gen_tcp:recv/2 is recv/3 with an infinite timeout.
///
/// # Safety
/// Requires the context and live-term invariants of nera_rt_gen_tcp_recv_3.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_recv(
    ctx: *mut ProcessContext,
    sock_term: u64,
    length_term: u64,
) -> u64 {
    nera_rt_gen_tcp_recv_3(
        ctx,
        sock_term,
        length_term,
        ErlTerm::atom(global_atom_table().intern("infinity")).0,
    )
}

/// gen_tcp:send(Sock, Data) -> ok | {error, Reason}
///
/// Extracts bytes from the process heap first (the threads that finish a send
/// can't access the heap), then writes what the socket takes at once, unless
/// an earlier send on the socket is still parked: then all of it waits behind
/// that send, so the peer gets each send whole and in order. The rest waits
/// for room with the Unix reactor or on the Windows readiness thread, neither
/// of which holds a worker. A send still waiting for the peer
/// when the socket's `send_timeout` runs out, as counted from this call,
/// returns `{error, timeout}`. A socket closed by
/// `gen_tcp:close` or by the peer's end under `exit_on_close` answers
/// `{error, closed}`; see [`crate::socket::SendRefused`] for one left
/// unconnected.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_send(
    ctx: *mut ProcessContext,
    sock_term: u64,
    data_term: u64,
) -> u64 {
    let handle = crate::socket::SocketHandle::from_term(ErlTerm(sock_term));
    let data = ErlTerm(data_term);

    let Some(bytes) = iodata_to_bytes(data) else {
        return socket_error(ctx, crate::atom_table::ATOM_BADARG);
    };

    let Some(handle) = handle else {
        return socket_error(ctx, crate::atom_table::ATOM_ENOENT);
    };
    let deadline = match crate::socket::send_deadline(handle) {
        Ok(deadline) => deadline,
        Err(crate::socket::SendRefused::Closed) => {
            return socket_error(ctx, crate::atom_table::ATOM_CLOSED)
        }
        Err(crate::socket::SendRefused::NotConnected) => return socket_error(ctx, ATOM_ENOTCONN),
    };

    #[cfg(mio_supported)]
    match crate::socket::start_send(handle, bytes, |_, buf, offset, place| {
        submit_to_reactor_and_wait(
            ctx,
            crate::reactor::PendingOp::Send {
                pid: context_pid(ctx),
                stream_handle: handle,
                buf,
                offset,
                deadline,
                place,
            },
        )
    }) {
        crate::socket::SendStart::Done(result) => direct_result(ctx, result),
        crate::socket::SendStart::Parked(waiting) => waiting,
    }
    #[cfg(windows)]
    match crate::socket::windows::send(handle, context_pid(ctx), bytes, deadline) {
        Some(result) => direct_result(ctx, result),
        None => {
            (*ctx).status = crate::process::STATUS_IO_WAIT;
            ErlTerm::nil().0
        }
    }
}

/// # Safety
/// The tuple, if present, must remain live and unmoved by GC during this call.
pub(super) unsafe fn ipv4_tuple(term: ErlTerm) -> Option<Ipv4Addr> {
    let tuple = term.as_boxed_ptr()?;
    let header = BoxedHeader(*tuple);
    if header.subtype() != BOXED_TUPLE || header.arity() != 4 {
        return None;
    }
    let mut octets = [0; 4];
    for (i, octet) in octets.iter_mut().enumerate() {
        *octet = u8::try_from(ErlTerm(*tuple.add(i + 1)).as_small_int()?).ok()?;
    }
    Some(Ipv4Addr::from(octets))
}

/// Extract a Rust String from an Erlang term.
///
/// Handles:
/// - Erlang strings (list of character codes)
/// - Atoms (e.g., `localhost`)
/// - Binaries (e.g., <<"127.0.0.1">>)
/// # Safety
/// All input terms and reachable objects must remain live and unmoved by GC
/// for this call. Binary backing bytes must not be concurrently mutated.
pub(super) unsafe fn term_to_string(term: ErlTerm) -> Option<String> {
    // Atom (e.g., localhost)
    if let Some(atom_id) = term.as_atom_id() {
        return global_atom_table().resolve(atom_id);
    }
    // Binary
    if term.is_binary() {
        if let Some((ptr, len)) = unsafe { binary_data(term) } {
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
            return String::from_utf8(bytes.to_vec()).ok();
        }
    }
    if let Some(ip) = ipv4_tuple(term) {
        return Some(ip.to_string());
    }
    // Erlang string (list of character codes)
    if term.is_nil() {
        return Some(String::new());
    }
    if term.is_cons() {
        let mut result = String::new();
        let mut cursor = term;
        while cursor.is_cons() {
            {
                let ptr = cursor.as_cons_ptr()?;
                let (head, tail) = unsafe { ((*ptr).head, (*ptr).tail) };
                {
                    let ch = head.as_small_int()?;
                    if (0..=127).contains(&ch) {
                        result.push(ch as u8 as char);
                    } else {
                        return None;
                    }
                }
                cursor = tail;
            }
        }
        if cursor.is_nil() {
            return Some(result);
        }
    }
    None
}

struct SocketOptions {
    /// Every `{active, X}` option, in order; OTP applies them one by one.
    active: Vec<ActiveRequest>,
    /// The last `{port, P}`: `Some(None)` when it is not a port number.
    port: Option<Option<u16>>,
    packet: Option<PacketMode>,
    bind_ip: Result<Ipv4Addr, ()>,
    backlog: Result<i32, ()>,
    /// Kernel options in the order they will be applied.
    kernel: Vec<(KernelOption, i64)>,
    /// `Some(Ok(None))` for `infinity`. Any
    /// malformed one is kept as `Err`, even when a later one is valid.
    send_timeout: Option<Result<Option<u64>, ()>>,
    /// Kept as `Err` like `send_timeout`
    /// once one is not a boolean.
    exit_on_close: Option<Result<bool, ()>>,
    readback: ReadbackChanges,
    refused: bool,
    tail: ErlTerm,
}

/// Check the encoding before applying anything. Options Nera does not yet
/// implement can still be accepted if they have the shape OTP encodes.
unsafe fn setopts_takes(
    name: Option<&str>,
    element: ErlTerm,
    arity: Option<u32>,
    value: Option<ErlTerm>,
    atom: Option<&str>,
) -> bool {
    match (name, arity, value) {
        (Some("binary" | "list"), None, None) => true,
        (Some("raw"), Some(4), _) => {
            let [_, protocol, option, bytes] =
                option_tuple(element).expect("checked raw tuple arity");
            integer(protocol) && integer(option) && bytes.is_binary()
        }
        (Some(name), Some(2), Some(value)) => match name {
            "active" => {
                matches!(atom, Some("once" | "multi"))
                    || boolean(value).is_some()
                    || value
                        .as_small_int()
                        .is_some_and(|n| crate::socket::ACTIVE_COUNT_RANGE.contains(&n))
            }
            "packet" => {
                matches!(value.as_small_int(), Some(0 | 1 | 2 | 4))
                    || matches!(
                        atom,
                        Some(
                            "raw"
                                | "sunrm"
                                | "asn1"
                                | "cdr"
                                | "fcgi"
                                | "line"
                                | "tpkt"
                                | "http"
                                | "httph"
                                | "http_bin"
                                | "httph_bin"
                                | "ssl"
                                | "ssl_tls"
                        )
                    )
            }
            "mode" => matches!(atom, Some("list" | "binary")),
            "deliver" => matches!(atom, Some("port" | "term")),
            "send_timeout" => send_timeout_value(value).is_ok(),
            "exit_on_close" | "send_timeout_close" | "delay_send" | "show_econnreset"
            | "read_ahead" | "non_block_send" | "debug" | "reuseaddr" | "reuseport"
            | "reuseport_lb" | "exclusiveaddruse" | "keepalive" | "dontroute" | "broadcast"
            | "recvtos" | "recvttl" | "nodelay" | "nopush" | "multicast_loop" => {
                boolean(value).is_some()
            }
            "buffer" | "low_watermark" | "high_watermark" | "line_delimiter" | "sndbuf"
            | "recbuf" | "priority" | "tos" | "ttl" | "keepcnt" | "keepidle" | "keepintvl"
            | "multicast_ttl" => integer(value),
            "high_msgq_watermark" | "low_msgq_watermark" => {
                option_int32(value).is_some_and(|n| n > 0)
            }
            "header" | "packet_size" | "read_packets" | "user_timeout" => {
                value.as_small_int().map_or_else(
                    || {
                        crate::bigint::term_to_bigint(value)
                            .is_some_and(|n| n.sign() != num_bigint::Sign::Minus)
                    },
                    |n| n >= 0,
                )
            }
            "linger" => option_tuple(value)
                .is_some_and(|[on, seconds]| boolean(on).is_some() && integer(seconds)),
            "netns" => {
                value.is_binary()
                    || term_to_string(value).is_some() && (value.is_cons() || value.is_nil())
            }
            "bind_to_device" => value.is_binary(),
            "multicast_if" => integer(value) || ipv4_tuple(value).is_some(),
            "add_membership" | "drop_membership" => multicast_membership(value),
            _ => false,
        },
        _ => false,
    }
}

fn boolean(value: ErlTerm) -> Option<bool> {
    match value.as_atom_id()? {
        ATOM_TRUE => Some(true),
        ATOM_FALSE => Some(false),
        _ => None,
    }
}

unsafe fn integer(value: ErlTerm) -> bool {
    value.as_small_int().is_some() || value.is_bigint()
}

unsafe fn option_tuple<const N: usize>(value: ErlTerm) -> Option<[ErlTerm; N]> {
    let p = value.as_boxed_ptr()?;
    let header = BoxedHeader(*p);
    (header.subtype() == BOXED_TUPLE && header.arity() == N as u64)
        .then(|| std::array::from_fn(|i| ErlTerm(*p.add(i + 1))))
}

unsafe fn multicast_membership(value: ErlTerm) -> bool {
    let interface = |term| {
        term == ErlTerm::atom(global_atom_table().intern("any")) || ipv4_tuple(term).is_some()
    };
    if let Some([group, local, index]) = option_tuple(value) {
        return ipv4_tuple(group).is_some() && interface(local) && integer(index);
    }
    let Some([group, local]) = option_tuple(value) else {
        return false;
    };
    ipv4_tuple(group).is_some() && interface(local)
        || integer(local)
            && option_tuple::<8>(group).is_some_and(|octets| {
                octets
                    .into_iter()
                    .all(|n| n.as_small_int().is_some_and(|n| u16::try_from(n).is_ok()))
            })
}

/// Options encoded as a C int take the low 32 bits of any Erlang integer.
unsafe fn option_int32(value: ErlTerm) -> Option<i32> {
    if let Some(n) = value.as_small_int() {
        return Some(n as i32);
    }
    let low = crate::bigint::term_to_bigint(value)? & num_bigint::BigInt::from(u32::MAX);
    u32::try_from(&low).ok().map(|n| n as i32)
}

/// `{send_timeout, T}` takes `infinity` or a non-negative integer of
/// milliseconds. OTP keeps only the low 32 bits of a larger one; Nera keeps the
/// value, and one too large for the clock waits like `infinity`.
fn send_timeout_value(value: ErlTerm) -> Result<Option<u64>, ()> {
    if value == ErlTerm::atom(global_atom_table().intern("infinity")) {
        return Ok(None);
    }
    value
        .as_small_int()
        .and_then(|ms| u64::try_from(ms).ok())
        .map(Some)
        .ok_or(())
}

/// The listen queue for `{backlog, N}`: any integer, held to the C `int` that
/// `listen` takes, with negative values as 0.
///
/// BEAM documents a non-negative integer but accepts any: its inet driver
/// sends the low 16 bits, so `-1` asks for 65,535. Nera does not copy that
/// wrap; the kernel caps a large request at its own maximum.
///
/// # Safety
/// `value` must be live and unmoved by GC.
unsafe fn listen_backlog(value: ErlTerm) -> Option<i32> {
    let requested = crate::bigint::term_to_bigint(value)?;
    let fallback = if requested.sign() == num_bigint::Sign::Minus {
        0
    } else {
        i32::MAX
    };
    Some(i32::try_from(&requested).unwrap_or(fallback).max(0))
}

pub(super) fn kernel_option_named(name: &str) -> Option<KernelOption> {
    Some(match name {
        "nodelay" => KernelOption::NoDelay,
        "keepalive" => KernelOption::KeepAlive,
        "reuseaddr" => KernelOption::ReuseAddr,
        "sndbuf" => KernelOption::SendBuffer,
        "recbuf" => KernelOption::RecvBuffer,
        "tos" => KernelOption::Tos,
        #[cfg(unix)]
        "reuseport" => KernelOption::ReusePort,
        "dontroute" => KernelOption::DontRoute,
        "broadcast" => KernelOption::Broadcast,
        "ttl" => KernelOption::Ttl,
        "keepcnt" => KernelOption::KeepCount,
        "keepintvl" => KernelOption::KeepInterval,
        _ => return None,
    })
}

/// # Safety
/// The input list and its elements must be live and unmoved by GC during the parse.
unsafe fn parse_socket_opts(opts_term: ErlTerm, setting: bool) -> SocketOptions {
    // Creation uses the last occurrence. The driver applies a setopts list
    // right-to-left, so keep its first occurrence for each stored scalar.
    fn save<T>(slot: &mut Option<T>, value: T, first_wins: bool) {
        if !first_wins || slot.is_none() {
            *slot = Some(value);
        }
    }
    let mut opts = SocketOptions {
        active: Vec::new(),
        port: None,
        packet: None,
        bind_ip: Ok(Ipv4Addr::UNSPECIFIED),
        backlog: Ok(crate::socket::DEFAULT_LISTEN_BACKLOG),
        kernel: Vec::new(),
        send_timeout: None,
        exit_on_close: None,
        readback: ReadbackChanges::default(),
        refused: false,
        tail: ErlTerm::nil(),
    };
    let atoms = global_atom_table();
    let mut cursor = opts_term;
    while let Some(cell) = cursor.as_cons_ptr() {
        let element = (*cell).head;
        cursor = (*cell).tail;
        let (key, value, arity) = if let Some(tuple) = element.as_boxed_ptr() {
            let header = BoxedHeader(*tuple);
            if header.subtype() != BOXED_TUPLE || header.arity() == 0 {
                opts.refused |= setting;
                continue;
            }
            let arity = header.arity() as u32;
            (
                ErlTerm(*tuple.add(1)),
                (arity == 2).then(|| ErlTerm(*tuple.add(2))),
                Some(arity),
            )
        } else {
            (element, None, None)
        };
        let key = key.as_atom_id().and_then(|id| atoms.resolve(id));
        let atom = value
            .and_then(|v| v.as_atom_id())
            .and_then(|id| atoms.resolve(id));
        if setting && !setopts_takes(key.as_deref(), element, arity, value, atom.as_deref()) {
            opts.refused = true;
            continue;
        }
        if key.as_deref() == Some("ip") {
            // Even a later valid address must not hide a malformed bind option.
            opts.bind_ip = opts.bind_ip.and_then(|_| {
                let address = value.ok_or(())?;
                match address
                    .as_atom_id()
                    .and_then(|id| atoms.resolve(id))
                    .as_deref()
                {
                    Some("any") => Ok(Ipv4Addr::UNSPECIFIED),
                    Some("loopback") => Ok(Ipv4Addr::LOCALHOST),
                    _ => ipv4_tuple(address).ok_or(()),
                }
            });
            continue;
        }
        if key.as_deref() == Some("port") {
            opts.port = Some(value.and_then(tcp_port));
            continue;
        }
        if key.as_deref() == Some("send_timeout") {
            let parsed = value.ok_or(()).and_then(send_timeout_value);
            if !matches!(opts.send_timeout, Some(Err(()))) {
                save(&mut opts.send_timeout, parsed, setting);
            }
            continue;
        }
        if key.as_deref() == Some("exit_on_close") {
            let parsed = value.and_then(boolean).ok_or(());
            if !matches!(opts.exit_on_close, Some(Err(()))) {
                save(&mut opts.exit_on_close, parsed, setting);
            }
            continue;
        }
        if key.as_deref() == Some("backlog") {
            // As on BEAM, the last backlog option wins and only its value must
            // be an integer.
            opts.backlog = value.and_then(|n| listen_backlog(n)).ok_or(());
            continue;
        }
        let Some(value) = value else { continue };
        if let Some(option) = key.as_deref().and_then(kernel_option_named) {
            let number = if option.is_integer() {
                option_int32(value).map(i64::from)
            } else {
                boolean(value)
                    .map(i64::from)
                    .or_else(|| (!setting).then(|| value.as_small_int()).flatten())
            };
            if let Some(number) = number {
                opts.kernel.push((option, number));
            } else if option == KernelOption::Tos {
                opts.refused = true;
            }
            continue;
        }
        match (key.as_deref(), atom.as_deref(), value.as_small_int()) {
            (Some("show_econnreset"), _, _) => {
                if let Some(on) = boolean(value) {
                    save(&mut opts.readback.show_econnreset, on, setting)
                }
            }
            (Some("read_ahead"), _, _) => {
                if let Some(on) = boolean(value) {
                    save(&mut opts.readback.read_ahead, on, setting)
                }
            }
            (Some("high_msgq_watermark"), _, _) => {
                if let Some(high) = option_int32(value).filter(|n| *n > 0) {
                    save(&mut opts.readback.high_msgq_watermark, high, setting)
                }
            }
            #[cfg(windows)]
            (Some("reuseport"), _, _) => {
                if let Some(on) = boolean(value) {
                    save(&mut opts.readback.reuseport, on, setting)
                }
            }
            (Some("packet"), Some("line"), _) => save(&mut opts.packet, PacketMode::Line, setting),
            (Some("packet"), Some("raw"), _) | (Some("packet"), _, Some(0)) => {
                save(&mut opts.packet, PacketMode::Raw, setting);
            }
            (Some("active"), Some("once"), _) => opts.active.push(ActiveMode::Once.into()),
            (Some("active"), Some("true"), _) => opts.active.push(ActiveMode::Active.into()),
            (Some("active"), Some("false"), _) => opts.active.push(ActiveMode::Passive.into()),
            (Some("active"), None, Some(n)) => opts.active.push(ActiveRequest::Count(n)),
            // A boxed integer is beyond OTP's -32768..32767 either way.
            (Some("active"), None, None) if value.is_bigint() => {
                opts.active.push(ActiveRequest::Count(i64::MAX));
            }
            _ => {}
        }
    }
    if !cursor.is_nil() {
        // A dropped list tail can hide the intended bind address.
        opts.bind_ip = Err(());
    }
    opts.tail = cursor;
    if setting {
        opts.kernel.reverse();
    }
    opts
}

/// gen_tcp:connect(Address, Port, Options) -> {ok, Handle} | {error, Reason}
///
/// Connects to a remote TCP endpoint. The address can be an Erlang string
/// (list of char codes), a binary, an atom, or an IPv4 tuple. Options include
/// `[{active, false}, {packet, raw|line}]`.
///
/// The connect does not block the scheduler thread. A literal address starts
/// connecting at once and a name is looked up on the I/O pool; a connect
/// still in progress then waits with the Unix reactor or on the Windows
/// readiness thread, neither of which holds a worker.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_connect(
    ctx: *mut ProcessContext,
    addr_term: u64,
    port_term: u64,
    opts_term: u64,
) -> u64 {
    connect_within(ctx, addr_term, port_term, opts_term, None)
}

/// `nera_tcp:connect(Address, Port, Options, DeadlineMs)`: as connect/3 before
/// the absolute deadline, in `erlang:monotonic_time(millisecond)`. No address
/// is tried once the deadline has passed, as after a slow name lookup, and a
/// connect still in progress at the deadline answers `{error, timeout}`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_tcp_connect_until(
    ctx: *mut ProcessContext,
    addr_term: u64,
    port_term: u64,
    opts_term: u64,
    deadline_term: u64,
) -> u64 {
    let Some(ms) = ErlTerm(deadline_term)
        .as_small_int()
        .and_then(|ms| u64::try_from(ms).ok())
    else {
        return raise_badarg(ctx);
    };
    let deadline = super::helpers::instant_at_monotonic_ms(ms);
    connect_within(ctx, addr_term, port_term, opts_term, Some(deadline))
}

unsafe fn connect_within(
    ctx: *mut ProcessContext,
    addr_term: u64,
    port_term: u64,
    opts_term: u64,
    deadline: Option<std::time::Instant>,
) -> u64 {
    let Some(port) = tcp_port(ErlTerm(port_term)) else {
        return raise_badarg(ctx);
    };
    let self_pid = context_pid(ctx);

    let addr_str = match term_to_string(ErlTerm(addr_term)) {
        Some(s) => s,
        None => return raise_badarg(ctx),
    };

    let SocketOptions {
        packet: packet_mode,
        mut kernel,
        send_timeout,
        exit_on_close,
        readback,
        refused,
        ..
    } = parse_socket_opts(ErlTerm(opts_term), false);
    if refused {
        return raise_badarg(ctx);
    }
    let tos = kernel
        .iter()
        .rev()
        .find(|(option, _)| *option == KernelOption::Tos)
        .map(|(_, value)| *value);
    kernel.retain(|(option, _)| *option != KernelOption::Tos);
    let (Ok(send_timeout), Ok(exit_on_close)) =
        (send_timeout.transpose(), exit_on_close.transpose())
    else {
        return raise_badarg(ctx);
    };

    let stored = StoredOptions {
        send_timeout,
        exit_on_close,
        readback,
    };
    let opened = move |opened: std::io::Result<crate::socket::SocketHandle>| {
        let opened = opened.and_then(|handle| {
            crate::socket::set_kernel_options(handle, &kernel).inspect_err(|_| {
                crate::socket::remove(handle);
            })?;
            Ok(handle)
        });
        match opened {
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut && e.raw_os_error().is_none() => {
                crate::process::IoResult::Value(crate::io_value::IoValue::error("timeout"))
            }
            opened => socket_opened(opened, self_pid, packet_mode, stored),
        }
    };
    use crate::socket::connect::{connect_after_lookup, connect_with_tos, park, Connecting};
    let Ok(ip) = addr_str.parse::<std::net::IpAddr>() else {
        return submit_io_and_wait(
            ctx,
            Box::new(move || {
                connect_after_lookup(self_pid, &addr_str, port, deadline, tos, Box::new(opened))
            }),
        );
    };
    let result = match connect_with_tos(
        self_pid,
        vec![std::net::SocketAddr::new(ip, port)],
        deadline,
        tos,
        Box::new(opened),
    ) {
        Connecting::Done(result) => result,
        Connecting::Pending(parked) => match park(self_pid, parked, deadline) {
            Ok(()) => {
                (*ctx).status = crate::process::STATUS_IO_WAIT;
                return ErlTerm::nil().0;
            }
            Err(result) => result,
        },
    };
    direct_result(ctx, result)
}

/// inet:port(Socket) -> {ok, Port} | {error, Reason}
///
/// Returns the local port number bound to the socket. A socket that
/// `exit_on_close` left unconnected answers `{error, ebadf}`, as in OTP.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_port(ctx: *mut ProcessContext, sock_term: u64) -> u64 {
    let Some(handle) = crate::socket::SocketHandle::from_term(ErlTerm(sock_term)) else {
        return socket_error(ctx, crate::atom_table::ATOM_BADARG);
    };
    if crate::socket::is_unconnected(handle) {
        return socket_error(ctx, global_atom_table().intern("ebadf"));
    }

    match crate::socket::local_port(handle) {
        Some(port) => with_ctx_heap(ctx, |heap| {
            let ok_atom = ErlTerm::atom(ATOM_OK);
            let port_term = ErlTerm::small_int(port as i64);
            heap.alloc_tuple(&[ok_atom, port_term]).0
        }),
        None => socket_error(ctx, ATOM_EINVAL),
    }
}

/// gen_tcp:close(Sock) -> ok
///
/// Closes a socket and removes it from the registry.
/// Always returns the atom `ok`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_close(_ctx: *mut ProcessContext, sock_term: u64) -> u64 {
    let Some(handle) = crate::socket::SocketHandle::from_term(ErlTerm(sock_term)) else {
        return ErlTerm::atom(ATOM_OK).0;
    };
    crate::socket::remove(handle);
    ErlTerm::atom(ATOM_OK).0
}

/// gen_tcp:recv/3 — receive data from a socket with timeout (ms).
/// Finite timeouts use a monotonic deadline shared by all partial reads.
/// A zero-length read returns one complete line in line mode, or whatever
/// data is available in raw mode. A positive length requests an exact read.
/// A socket that `exit_on_close` left unconnected answers `{error, enotconn}`,
/// and one that is closed answers `{error, closed}`, as a closed port does.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_recv_3(
    ctx: *mut ProcessContext,
    sock_term: u64,
    length_term: u64,
    timeout_term: u64,
) -> u64 {
    let Some(handle) = crate::socket::SocketHandle::from_term(ErlTerm(sock_term)) else {
        return socket_error(ctx, crate::atom_table::ATOM_ENOENT);
    };
    let Some(length) = recv_length(ErlTerm(length_term)) else {
        return raise_badarg(ctx);
    };
    let timeout = ErlTerm(timeout_term);
    let deadline = if timeout == ErlTerm::atom(global_atom_table().intern("infinity")) {
        None
    } else {
        let Some(ms) = timeout.as_small_int().and_then(|ms| u32::try_from(ms).ok()) else {
            return raise_badarg(ctx);
        };
        Some(std::time::Instant::now() + std::time::Duration::from_millis(u64::from(ms)))
    };
    let poll_only = timeout.as_small_int() == Some(0);
    let kind = match crate::socket::receive_kind(handle, length) {
        Ok(kind) => kind,
        Err(crate::socket::Unreadable::Unconnected) => return socket_error(ctx, ATOM_ENOTCONN),
        Err(crate::socket::Unreadable::Gone) => return socket_error(ctx, ATOM_CLOSED),
    };
    #[cfg(windows)]
    {
        match crate::socket::receive(handle, context_pid(ctx), kind, deadline, poll_only) {
            Some(result) => with_ctx_heap(ctx, |heap| {
                crate::io_pool::io_result_to_term(heap, result).0
            }),
            None => {
                (*ctx).status = crate::process::STATUS_IO_WAIT;
                ErlTerm::nil().0
            }
        }
    }
    #[cfg(mio_supported)]
    {
        use crate::socket::tcp::{ReadPath, ReceiveKind};
        let answer = |result| {
            if kind == ReceiveKind::Line {
                with_ctx_heap(ctx, |heap| {
                    crate::io_pool::io_result_to_term(heap, result).0
                })
            } else {
                direct_result(ctx, result)
            }
        };
        // A receive reads only while it holds the socket's slot, so its bytes
        // follow those of any receive before it.
        let claim = match take_receive_turn(ctx, handle, kind, deadline, poll_only) {
            ReceiveTurn::Read(claim) => claim,
            ReceiveTurn::Answer(result) => return answer(result),
            ReceiveTurn::Suspended => return ErlTerm::nil().0,
        };
        let mut buf = Vec::with_capacity(length.min(4096));
        if let Some(result) = crate::socket::try_receive(
            handle,
            kind,
            &mut buf,
            deadline,
            poll_only,
            ReadPath::Inline,
        ) {
            drop(claim);
            return answer(result);
        }
        let parked = match claim {
            Some(claim) => park_passive_receive(ctx, claim, kind, buf, deadline),
            None => Err(buf),
        };
        match parked {
            Ok(None) => ErlTerm::nil().0,
            Ok(Some(result)) => answer(result),
            // No process entry to park: the reactor's own read answers.
            Err(buf) => submit_to_reactor_and_wait(
                ctx,
                crate::reactor::PendingOp::Recv {
                    pid: context_pid(ctx),
                    stream_handle: handle,
                    kind,
                    buf,
                    deadline,
                },
            ),
        }
    }
}

/// What a passive receive does once it has met the socket's slot.
#[cfg(mio_supported)]
enum ReceiveTurn {
    /// Read now: holding the slot, or, with no process to suspend, without it.
    Read(Option<crate::socket::passive_read::Claim>),
    Answer(crate::process::IoResult),
    /// The process waits, in IO_WAIT, for its answer.
    Suspended,
}

/// Claim the slot. While another receive reads, a zero timeout, or a call
/// whose deadline has passed, answers the timeout, as when nothing waits, and
/// any other call suspends its process, and its worker thread goes on to
/// other processes. The call is woken for the turn when that read ends, or
/// answered before then by its deadline, a close or a newer call taking its
/// place.
#[cfg(mio_supported)]
unsafe fn take_receive_turn(
    ctx: *mut ProcessContext,
    handle: crate::socket::SocketHandle,
    kind: crate::socket::tcp::ReceiveKind,
    deadline: Option<std::time::Instant>,
    poll_only: bool,
) -> ReceiveTurn {
    use crate::socket::passive_read::{claim, Turn, Waiter};
    if ctx.is_null() {
        return ReceiveTurn::Read(None);
    }
    let pid = context_pid(ctx);
    let turn = match claim(handle, pid, None) {
        Some(Turn::Busy) if poll_only => {
            return ReceiveTurn::Answer(crate::process::IoResult::Timeout)
        }
        Some(Turn::Busy) => match caller_process(ctx) {
            Some((process, otp)) => claim(
                handle,
                pid,
                Some(Waiter {
                    process: &process,
                    otp,
                    kind,
                    deadline,
                }),
            ),
            None => return ReceiveTurn::Read(None),
        },
        turn => turn,
    };
    match turn {
        Some(Turn::Read(claim)) => ReceiveTurn::Read(Some(claim)),
        Some(Turn::Queued) => {
            (*ctx).status = crate::process::STATUS_IO_WAIT;
            ReceiveTurn::Suspended
        }
        Some(Turn::Busy) => ReceiveTurn::Answer(crate::process::IoResult::Timeout),
        // A close removed the handle: the read reports it.
        None => ReceiveTurn::Read(None),
    }
}

/// The calling process's entry, to suspend it, and its runtime state.
#[cfg(mio_supported)]
unsafe fn caller_process<'a>(
    ctx: *mut ProcessContext,
) -> Option<(
    std::sync::Arc<crate::process::ProcessEntry>,
    &'a mut crate::process::OtpProcessState,
)> {
    if (*ctx).otp_ptr.is_null() {
        return None;
    }
    let pid = context_pid(ctx);
    let process = crate::scheduler::global_scheduler().and_then(|scheduler| {
        scheduler
            .process_table
            .get(&pid)
            .map(|r| std::sync::Arc::clone(&r))
    })?;
    Some((process, &mut *(*ctx).otp_ptr))
}

/// Park a passive receive for a readiness signal; the worker that resumes the
/// process reads. `Some` answers at once: a newer call came during this
/// call's read and took the slot. Gives the bytes back, and the slot up, if
/// the process entry is gone.
#[cfg(mio_supported)]
unsafe fn park_passive_receive(
    ctx: *mut ProcessContext,
    claim: crate::socket::passive_read::Claim,
    kind: crate::socket::tcp::ReceiveKind,
    bytes: Vec<u8>,
    deadline: Option<std::time::Instant>,
) -> Result<Option<crate::process::IoResult>, Vec<u8>> {
    let Some((process, otp)) = caller_process(ctx) else {
        return Err(bytes);
    };
    let pid = context_pid(ctx);
    let answer = claim.park(
        &process,
        otp,
        crate::socket::passive_read::Receive::new(pid, kind, bytes, deadline),
    );
    if answer.is_none() {
        (*ctx).status = crate::process::STATUS_IO_WAIT;
    }
    Ok(answer)
}

/// gen_tcp:controlling_process/2 — change the controlling process of a socket.
/// Updates the socket's controlling_pid so active-mode messages are
/// delivered to the new owner.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_gen_tcp_controlling_process(
    _ctx: *mut ProcessContext,
    sock_term: u64,
    pid_term: u64,
) -> u64 {
    let Some(handle) = crate::socket::SocketHandle::from_term(ErlTerm(sock_term)) else {
        return ErlTerm::atom(ATOM_OK).0;
    };
    let pid = ErlTerm(pid_term)
        .as_pid_id()
        .unwrap_or(crate::process::ProcessId::new(0));
    // Counted data already published went to the old owner; what follows goes
    // to the new one. A read turn holds the gate while it publishes.
    #[cfg(mio_supported)]
    let entry = crate::socket::get_entry(handle);
    #[cfg(mio_supported)]
    let _gate = entry.as_ref().map(|entry| entry.active_gate.lock());
    crate::socket::set_controlling_pid(handle, pid);
    ErlTerm::atom(ATOM_OK).0
}

#[cfg(mio_supported)]
unsafe fn deliver_active_inline(
    ctx: *mut ProcessContext,
    handle: crate::socket::SocketHandle,
    message: crate::socket::tcp::ActiveMessage<'_>,
) {
    if ctx.is_null() {
        return;
    }
    with_ctx_heap(ctx, |heap| {
        let term = message.into_term(handle, heap);
        let mailbox = (*ctx).mailbox_ptr;
        if !mailbox.is_null() {
            (*mailbox).send(term);
        }
    });
}

/// inet:setopts/2 — set socket options.
/// The entire list is validated before application: malformed entries
/// return `{error, einval}`, and a malformed list tail raises `bad_generator`.
/// Kernel options recognized by [`kernel_option_named`] are applied in
/// reverse order, like OTP's. Local driver options are kept for readback;
/// other recognized and well-typed entries may be accepted without effect.
/// Active reads deliver `{tcp, Socket, Data}` to the controlling process.
/// `{active, N}` delivers N messages and then `{tcp_passive, Socket}`; see
/// [`crate::socket::resolve_active`] for the counter rules.
/// The Unix reactor and the Windows readiness thread both keep receiving in
/// `true` mode. A socket that `exit_on_close` left unconnected takes the
/// options OTP's driver keeps; see [`crate::socket::set_unconnected_options`].
#[no_mangle]
pub unsafe extern "C" fn nera_rt_inet_setopts(
    ctx: *mut ProcessContext,
    sock_term: u64,
    opts_term: u64,
) -> u64 {
    let SocketOptions {
        active,
        packet,
        kernel,
        send_timeout,
        exit_on_close,
        readback,
        refused,
        tail,
        ..
    } = parse_socket_opts(ErlTerm(opts_term), true);
    if !tail.is_nil() {
        let reason = with_ctx_heap(ctx, |heap| {
            let tag = ErlTerm::atom(global_atom_table().intern("bad_generator"));
            heap.alloc_tuple(&[tag, tail]).0
        });
        return raise_error(ctx, reason);
    }
    let Some(handle) = crate::socket::SocketHandle::from_term(ErlTerm(sock_term)) else {
        return ErlTerm::atom(ATOM_OK).0;
    };
    let (false, Ok(send_timeout), Ok(exit_on_close)) =
        (refused, send_timeout.transpose(), exit_on_close.transpose())
    else {
        return socket_error(ctx, ATOM_EINVAL);
    };

    let stored = StoredOptions {
        send_timeout,
        exit_on_close,
        readback,
    };
    let unconnected = crate::socket::set_unconnected_options(
        handle,
        context_pid(ctx),
        &active,
        packet,
        &stored,
        &kernel,
    );
    if let Some(changed) = unconnected {
        let Ok(change) = changed else {
            return socket_error(ctx, ATOM_EINVAL);
        };
        for _ in 0..change.notices {
            push_active_fragment(
                None,
                handle,
                change.owner,
                crate::socket::tcp::ActiveMessage::Passive,
            );
        }
        if change.tell_closed {
            push_active_fragment(
                None,
                handle,
                change.owner,
                crate::socket::tcp::ActiveMessage::Closed,
            );
        }
        return ErlTerm::atom(ATOM_OK).0;
    }

    #[cfg(windows)]
    let answer = {
        let pid = context_pid(ctx);
        let applied = crate::socket::windows::set_options(
            handle,
            pid,
            &active,
            packet,
            &kernel,
            move |dest, message| {
                deliver_fragment(handle, dest, message);
            },
        );
        match applied {
            Ok(()) => ErlTerm::atom(ATOM_OK).0,
            Err(error) => socket_error(ctx, io_error_to_atom_id(&error)),
        }
    };

    #[cfg(not(windows))]
    let answer = apply_socket_options(ctx, handle, &active, packet, &kernel);

    // Set last, so an option the socket refuses leaves these as they were.
    // A send already waiting keeps the deadline it started with.
    if answer == ErlTerm::atom(ATOM_OK).0 {
        crate::socket::with_entry_opts(handle, |opts| stored.apply(opts));
    }
    answer
}

#[cfg(not(windows))]
enum OptionsFailure {
    Invalid,
    Kernel(std::io::Error),
}

#[cfg(not(windows))]
unsafe fn apply_socket_options(
    ctx: *mut ProcessContext,
    handle: crate::socket::SocketHandle,
    requests: &[ActiveRequest],
    new_packet: Option<PacketMode>,
    kernel: &[(KernelOption, i64)],
) -> u64 {
    let self_pid = context_pid(ctx);
    let Some(entry) = crate::socket::get_entry(handle) else {
        // A closed socket answers as before: the kernel-option step refuses it.
        return match crate::socket::set_kernel_options(handle, kernel) {
            Ok(()) => ErlTerm::atom(ATOM_OK).0,
            Err(error) => socket_error(ctx, io_error_to_atom_id(&error)),
        };
    };
    // One transition under the option lock: the count is resolved once against
    // the live socket, then the kernel options are applied, then the mode,
    // count and packet are committed, with no read or top-up in between. A
    // refused count changes nothing; a kernel failure after an earlier option
    // succeeded leaves that option applied.
    #[cfg(mio_supported)]
    let gate = entry.active_gate.lock();
    let activating = !requests.is_empty();
    let committed = crate::socket::with_entry_opts(handle, |opts| {
        let resolved = if activating {
            Some(
                crate::socket::resolve_active(opts.active, opts.active_count, requests)
                    .map_err(|()| OptionsFailure::Invalid)?,
            )
        } else {
            None
        };
        crate::socket::set_entry_kernel_options(&entry, kernel).map_err(OptionsFailure::Kernel)?;
        if new_packet.is_none() && !activating {
            return Ok(None);
        }
        let notices = crate::socket::update_options(opts, new_packet, resolved, false);
        let mode = opts.active;
        // A packet change under a running count may hand a held partial line
        // back to the socket's reads, so the count reads once more; the legacy
        // modes keep reading only when they are activated.
        let repacked = new_packet.is_some() && mode == ActiveMode::Counted;
        let owner = (notices > 0 || ((activating || repacked) && mode != ActiveMode::Passive))
            .then(|| crate::socket::ensure_owner(opts, self_pid));
        // Published under the option lock, so the notices are ordered with an
        // ownership transfer and with the reads that follow.
        if let Some(owner) = owner {
            for _ in 0..notices {
                #[cfg(mio_supported)]
                deliver_fragment_for(
                    &entry,
                    handle,
                    owner,
                    crate::socket::tcp::ActiveMessage::Passive,
                );
                #[cfg(windows)]
                deliver_fragment(handle, owner, crate::socket::tcp::ActiveMessage::Passive);
            }
        }
        let deregister = activating
            && mode == ActiveMode::Passive
            && std::mem::take(&mut opts.reactor_registered);
        Ok(Some((mode, owner, deregister, opts.packet)))
    });
    let (mode, owner, deregister, packet_mode) = match committed {
        Some(Ok(Some(committed))) => committed,
        Some(Ok(None)) | None => return ErlTerm::atom(ATOM_OK).0,
        Some(Err(OptionsFailure::Invalid)) => return socket_error(ctx, ATOM_EINVAL),
        Some(Err(OptionsFailure::Kernel(error))) => {
            return socket_error(ctx, io_error_to_atom_id(&error))
        }
    };
    #[cfg(mio_supported)]
    if deregister {
        if let Some(reactor) = crate::reactor::global_reactor() {
            reactor.send_command(crate::reactor::ReactorCommand::DeregisterActive { handle });
        }
    }
    #[cfg(windows)]
    let _ = deregister;

    if let (true, Some(controlling_pid)) = (
        matches!(
            mode,
            ActiveMode::Once | ActiveMode::Active | ActiveMode::Counted
        ),
        owner,
    ) {
        #[cfg(mio_supported)]
        {
            use crate::socket::mio_read::{read_active, ReadTurn};
            // A one-shot message the inline read writes straight to the mailbox
            // must follow every earlier message of this socket still queued
            // for the caller: counted data and `tcp_passive` from earlier
            // calls and from this call's own notices. Only then is the inbox
            // exposed; with none queued the inline read answers alone, and
            // unrelated mail stays where it is, as on main. The caller may be
            // the owner or a former owner. Readiness notifications in the
            // exposed prefix do not read and go back to the inbox's tail: the
            // new mode is committed, and the line they would take belongs to
            // this call's own read. The gate stays held through the exposure
            // and the read, so no worker turn can take that line either.
            if matches!(mode, ActiveMode::Once | ActiveMode::Active)
                && !ctx.is_null()
                && entry.has_queued_for(self_pid)
            {
                #[cfg(test)]
                DURING_EXPOSURE.with(|hook| {
                    if let Some(hook) = hook.take() {
                        hook(handle)
                    }
                });
                if let Some(me) = crate::scheduler::global_scheduler()
                    .and_then(|sched| sched.process_table.get(&self_pid).map(|e| e.clone()))
                {
                    super::process::expose_current_inbox_without_reads(ctx, &me);
                }
            }
            let live_owner = controlling_pid;
            {
                let settled = read_active(handle, ReadTurn::Inline, |route, message| {
                    if matches!(message, crate::socket::tcp::ActiveMessage::Data(_)) {
                        crate::reactor::COUNTER_SETOPTS_FASTPATH
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    // A count routes to the owner; `once` and `true` keep
                    // answering the process that called `setopts`.
                    if route.counted
                        || matches!(message, crate::socket::tcp::ActiveMessage::Passive)
                    {
                        deliver_fragment_for(&entry, handle, route.owner, message);
                    } else if entry.has_queued_for(self_pid) {
                        // An earlier message of this socket still waits for the
                        // caller, so this one follows it.
                        deliver_fragment_for(&entry, handle, self_pid, message);
                    } else {
                        deliver_active_inline(ctx, handle, message);
                    }
                });
                if settled.active {
                    crate::socket::mark_reactor_registered(handle, true);
                    if let Some(reactor) = crate::reactor::global_reactor() {
                        reactor.send_command(crate::reactor::ReactorCommand::RegisterActive {
                            stream_handle: handle,
                            controlling_pid: live_owner,
                        });
                    }
                }
            }
        }
    }
    let _ = packet_mode;
    #[cfg(mio_supported)]
    drop(gate);

    ErlTerm::atom(ATOM_OK).0
}

// Runs once while `setopts` holds the gate and is about to expose the caller's
// inbox, so a test can start another process's worker against the socket.
#[cfg(all(test, mio_supported))]
thread_local! {
    static DURING_EXPOSURE: std::cell::Cell<Option<fn(crate::socket::SocketHandle)>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod listener_tests {
    use super::*;
    use crate::heap::ProcessHeap;
    use std::{net::IpAddr, ptr};

    fn listen(options: ErlTerm) -> crate::socket::SocketHandle {
        let port = ErlTerm::small_int(0);
        let result = ErlTerm(unsafe { nera_rt_gen_tcp_listen(ptr::null_mut(), port.0, options.0) });
        let tuple = result.as_boxed_ptr().expect("listen must return a tuple");
        assert_eq!(unsafe { *tuple.add(1) }, ErlTerm::atom(ATOM_OK).0);
        crate::socket::SocketHandle::from_term(ErlTerm(unsafe { *tuple.add(2) }))
            .expect("listen must return a socket handle")
    }

    fn bound_ip(options: ErlTerm) -> IpAddr {
        let handle = listen(options);
        let address = crate::socket::listener_local_addr(handle).unwrap();
        crate::socket::remove(handle);
        address.ip()
    }

    fn option(heap: &mut ProcessHeap, key: &str, value: ErlTerm) -> ErlTerm {
        let pair = heap.alloc_tuple(&[ErlTerm::atom(global_atom_table().intern(key)), value]);
        heap.alloc_list_from_slice(&[pair])
    }

    fn ip_options(heap: &mut ProcessHeap, address: ErlTerm) -> ErlTerm {
        option(heap, "ip", address)
    }

    /// The accept queue limit the kernel holds for a listener. For a socket in
    /// LISTEN state, Linux reports it in TCP_INFO's `tcpi_sacked` field.
    #[cfg(target_os = "linux")]
    fn listen_queue(options: ErlTerm) -> u32 {
        let handle = listen(options);
        let fd = crate::socket::get_entry(handle).unwrap().socket.raw_fd();
        let mut info: libc::tcp_info = unsafe { std::mem::zeroed() };
        let mut length = std::mem::size_of::<libc::tcp_info>() as libc::socklen_t;
        let status = unsafe {
            libc::getsockopt(
                fd,
                libc::IPPROTO_TCP,
                libc::TCP_INFO,
                (&raw mut info).cast(),
                &mut length,
            )
        };
        assert_eq!(status, 0, "TCP_INFO: {}", std::io::Error::last_os_error());
        crate::socket::remove(handle);
        info.tcpi_sacked
    }

    // Intent: NERA-713, gen_tcp:listen applies {backlog, N}. Gate 2's echo_server
    // asks for 1,024; on main the kernel held 128 for it whatever N was.
    #[cfg(target_os = "linux")]
    #[test]
    fn backlog_option_sets_the_kernel_listen_queue() {
        if crate::socket::isolate_socket_test(
            "ffi::gen_tcp::listener_tests::backlog_option_sets_the_kernel_listen_queue",
        ) {
            return;
        }
        let somaxconn: u32 = std::fs::read_to_string("/proc/sys/net/core/somaxconn")
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            somaxconn >= 1024,
            "net.core.somaxconn {somaxconn} caps the queue below the requested 1,024"
        );
        let mut heap = ProcessHeap::new();
        let requested = option(&mut heap, "backlog", ErlTerm::small_int(1024));
        assert_eq!(listen_queue(requested), 1024);
        assert_eq!(
            listen_queue(ErlTerm::nil()),
            128,
            "an omitted backlog keeps the queue it had before"
        );
    }

    #[test]
    fn explicit_ip_binds_only_loopback() {
        if crate::socket::isolate_socket_test(
            "ffi::gen_tcp::listener_tests::explicit_ip_binds_only_loopback",
        ) {
            return;
        }
        // Reading the bound address distinguishes loopback from wildcard even
        // though both accept a successful connection from a loopback client.
        let mut heap = ProcessHeap::new();
        let loopback = heap.alloc_tuple(&[127, 0, 0, 1].map(ErlTerm::small_int));
        let alias = ErlTerm::atom(global_atom_table().intern("loopback"));
        for address in [loopback, alias] {
            let options = ip_options(&mut heap, address);
            assert_eq!(bound_ip(options), IpAddr::V4(Ipv4Addr::LOCALHOST));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn omitted_ip_preserves_wildcard() {
        if crate::socket::isolate_socket_test(
            "ffi::gen_tcp::listener_tests::omitted_ip_preserves_wildcard",
        ) {
            return;
        }
        let mut heap = ProcessHeap::new();
        let any = ip_options(&mut heap, ErlTerm::atom(global_atom_table().intern("any")));
        for options in [ErlTerm::nil(), any] {
            assert_eq!(bound_ip(options), IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        }
    }
}

#[cfg(test)]
mod argument_tests {
    use super::*;

    #[test]
    fn ports_require_an_integer_in_the_u16_domain() {
        for value in [0, 1, 65535] {
            assert_eq!(tcp_port(ErlTerm::small_int(value)), Some(value as u16));
        }
        for value in [-1, 65536, crate::term::SMALL_INT_MAX] {
            assert_eq!(tcp_port(ErlTerm::small_int(value)), None);
        }
        assert_eq!(tcp_port(ErlTerm::nil()), None);
    }

    // Intent: NERA-713, every integer {backlog, N} reaches listen as a C int.
    #[test]
    fn backlogs_take_any_integer_within_the_c_int_range() {
        let backlog = |n| unsafe { listen_backlog(ErlTerm::small_int(n)) };
        for value in [0, 5, 1024] {
            assert_eq!(backlog(value), Some(value as i32));
        }
        assert_eq!(backlog(-1), Some(0));
        assert_eq!(backlog(i64::from(i32::MAX) + 1), Some(i32::MAX));
        assert_eq!(backlog(crate::term::SMALL_INT_MAX), Some(i32::MAX));
    }

    #[test]
    fn receive_lengths_require_nonnegative_representable_integers() {
        for value in [0, 1, 4096] {
            assert_eq!(recv_length(ErlTerm::small_int(value)), Some(value as usize));
        }
        assert_eq!(recv_length(ErlTerm::small_int(-1)), None);
        assert_eq!(recv_length(ErlTerm::nil()), None);
        let maximum = usize::try_from(crate::term::SMALL_INT_MAX)
            .ok()
            .filter(|&n| n <= isize::MAX as usize);
        assert_eq!(
            recv_length(ErlTerm::small_int(crate::term::SMALL_INT_MAX)),
            maximum
        );
    }
}

/// `setopts` called through its production entry point, with the caller's
/// inbox, a retained or ready line and mail already queued for the caller.
#[cfg(all(test, mio_supported))]
mod setopts_boundary_tests {
    use super::*;
    use crate::message::MessageFragment;
    use crate::process::{Process, ProcessEntry, ProcessId};
    use crate::socket::tcp::ActiveMessage;
    use crate::socket::{ActiveMode, ActiveRequest, PacketMode};
    use std::sync::{atomic::AtomicBool, Arc};

    const CALLER: ProcessId = ProcessId::new(1);
    const OTHER: ProcessId = ProcessId::new(2);

    struct Harness {
        handle: crate::socket::SocketHandle,
        entry: Arc<crate::socket::SocketEntry>,
        _peer: std::net::TcpStream,
        caller: Arc<ProcessEntry>,
        other: Arc<ProcessEntry>,
    }

    /// A loopback socket owned by `owner`, and two processes the scheduler knows.
    fn harness(owner: ProcessId) -> Harness {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let handle =
            crate::socket::connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let entry = crate::socket::get_entry(handle).unwrap();
        crate::socket::with_entry_opts(handle, |opts| {
            opts.packet = PacketMode::Line;
            opts.controlling_pid = owner;
        });
        let (reactor, _) = crate::reactor::spawn_reactor();
        let table = Arc::new(crate::scheduler::ProcessRegistry::default());
        let caller = Arc::new(ProcessEntry::new(Process::new(CALLER)));
        let other = Arc::new(ProcessEntry::new(Process::new(OTHER)));
        table.insert(CALLER, Arc::clone(&caller));
        table.insert(OTHER, Arc::clone(&other));
        crate::scheduler::set_global_scheduler(Arc::new(crate::scheduler::SchedulerHandle {
            injector: Arc::new(crossbeam_deque::Injector::new()),
            process_table: table,
            next_pid: Arc::new(crate::process::ProcessIdAllocator::starting_at(3)),
            runnable_count: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            alive_count: Arc::new(std::sync::atomic::AtomicI64::new(2)),
            registered_names: Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            timer_wheel: Arc::new(crate::timer::TimerWheel::new()),
            worker_notify: Arc::new((parking_lot::Mutex::new(()), parking_lot::Condvar::new())),
            io_pool: Arc::new(crate::io_pool::IoPool::new(1)),
            reactor,
            worker_inboxes: Arc::new(Vec::new()),
            num_workers: 0,
            worker_threads: Arc::new(Vec::new()),
            dispatch_rr: std::sync::atomic::AtomicU32::new(0),
            parked: std::sync::Arc::new(crate::scheduler::ParkedWorkers::new(1)),
        }));
        Harness {
            handle,
            entry,
            _peer: peer,
            caller,
            other,
        }
    }

    impl Harness {
        /// A line already received and retained on the socket, as after an
        /// earlier read that stopped at the count: no timing involved.
        fn retain(&self, line: &[u8]) {
            crate::socket::with_entry_opts(self.handle, |opts| {
                opts.recv_buffer.lock().extend(line.iter().copied())
            });
        }

        /// The passive receive `gen_tcp:recv/2` starts for a line-framed socket.
        fn recv(&self) -> Option<crate::process::IoResult> {
            let mut buf = Vec::new();
            crate::socket::try_receive(
                self.handle,
                crate::socket::tcp::ReceiveKind::Line,
                &mut buf,
                None,
                true,
                crate::socket::tcp::ReadPath::Inline,
            )
        }

        /// What a counted read or earlier `setopts` left in `pid`'s inbox.
        fn queue(&self, pid: ProcessId, message: ActiveMessage<'_>) {
            deliver_fragment_for(&self.entry, self.handle, pid, message);
        }

        fn ready(&self, pid: ProcessId) {
            let to = if pid == CALLER {
                &self.caller
            } else {
                &self.other
            };
            to.inbox.push(MessageFragment::ActiveReadReady {
                stream_handle: self.handle,
                in_flight: Arc::new(AtomicBool::new(true)),
            });
        }

        /// `inet:setopts(Socket, [Request])` as the caller; its mailbox follows.
        fn setopts(&self, request: ActiveRequest) -> Vec<Message> {
            let mut guard = self.caller.lock_for_runtime();
            let proc = &mut *guard;
            let mut ctx = crate::process::ProcessContext::new(CALLER);
            ctx.heap_ptr = &mut proc.heap;
            ctx.mailbox_ptr = &mut proc.mailbox;
            // SAFETY: the context points at the guarded heap and mailbox, which outlive the call.
            let result =
                unsafe { apply_socket_options(&mut ctx, self.handle, &[request], None, &[]) };
            assert_eq!(result, ErlTerm::atom(ATOM_OK).0);
            let handle_term = self.handle;
            let heap = &proc.heap;
            proc.mailbox
                .messages()
                .map(|message| Message::of(message, heap, handle_term))
                .collect()
        }
    }

    #[derive(Debug, PartialEq)]
    enum Message {
        Data(Vec<u8>),
        Passive,
        /// Any other shape, with what was found.
        Unexpected(String),
    }

    impl Message {
        /// Reads `{tcp, Socket, Data}` or `{tcp_passive, Socket}` for `handle`,
        /// looking only at elements the tuple's arity says exist.
        fn of(
            term: ErlTerm,
            heap: &crate::heap::ProcessHeap,
            handle: crate::socket::SocketHandle,
        ) -> Message {
            let atoms = crate::atom_table::global_atom_table();
            // SAFETY: `is_tuple` is checked first; a tuple's header is word 0 and
            // the elements it counts follow, so no word past the arity is read.
            unsafe {
                if !term.is_tuple() {
                    return Message::Unexpected(format!("not a tuple: {:#x}", term.0));
                }
                let ptr = term.as_boxed_ptr().expect("a tuple is boxed");
                let arity = crate::term::BoxedHeader(*ptr).arity();
                if !(2..=3).contains(&arity) {
                    return Message::Unexpected(format!("a tuple of arity {arity}"));
                }
                let element = |n: usize| ErlTerm(*ptr.add(n));
                if element(2) != handle.to_term() {
                    return Message::Unexpected(format!(
                        "arity {arity}, socket word {:#x}",
                        element(2).0
                    ));
                }
                match (arity, element(1)) {
                    (3, tag) if tag == ErlTerm::atom(atoms.intern("tcp")) => {
                        match element(3).borrow(heap).binary_bytes() {
                            Some(bytes) => Message::Data(bytes.to_vec()),
                            None => Message::Unexpected("data is not a binary".into()),
                        }
                    }
                    (2, tag) if tag == ErlTerm::atom(atoms.intern("tcp_passive")) => {
                        Message::Passive
                    }
                    (_, tag) => Message::Unexpected(format!("tag word {:#x}", tag.0)),
                }
            }
        }
    }

    fn data(bytes: &[u8]) -> Message {
        Message::Data(bytes.to_vec())
    }

    /// A counted line and its `tcp_passive` wait in the owner's inbox while the
    /// next line is ready: `{active, once}` returns all three at once, in wire order.
    #[test]
    fn once_returns_queued_counted_messages_and_the_ready_line_in_order() {
        if crate::socket::isolate_socket_test("ffi::gen_tcp::setopts_boundary_tests::once_returns_queued_counted_messages_and_the_ready_line_in_order") {
            return;
        }
        let socket = harness(CALLER);
        // The readiness notification precedes the counted messages in the inbox.
        socket.ready(CALLER);
        socket.queue(CALLER, ActiveMessage::Data(b"a\n"));
        socket.queue(CALLER, ActiveMessage::Passive);
        socket.retain(b"b\n");
        assert_eq!(
            socket.setopts(ActiveMode::Once.into()),
            [data(b"a\n"), Message::Passive, data(b"b\n")]
        );
        assert_eq!(
            socket.caller.inbox.len(),
            1,
            "the notification waits for its normal turn"
        );
    }

    /// The same mail, after the socket moved to another process: the former
    /// owner's one-shot read still answers it, behind its own queued messages.
    #[test]
    fn a_former_owner_gets_its_queued_messages_and_the_ready_line_in_order() {
        if crate::socket::isolate_socket_test("ffi::gen_tcp::setopts_boundary_tests::a_former_owner_gets_its_queued_messages_and_the_ready_line_in_order") {
            return;
        }
        let socket = harness(OTHER);
        socket.ready(CALLER);
        socket.queue(CALLER, ActiveMessage::Data(b"a\n"));
        socket.queue(CALLER, ActiveMessage::Passive);
        socket.retain(b"b\n");
        assert_eq!(
            socket.setopts(ActiveMode::Once.into()),
            [data(b"a\n"), Message::Passive, data(b"b\n")]
        );
        assert_eq!(
            socket.caller.inbox.len(),
            1,
            "the notification waits for its normal turn"
        );
    }

    /// A readiness notification is queued ahead of the demotion. The line it
    /// would read stays on the socket for the receive that follows.
    #[test]
    fn a_demotion_leaves_the_ready_line_to_the_next_passive_receive() {
        if crate::socket::isolate_socket_test("ffi::gen_tcp::setopts_boundary_tests::a_demotion_leaves_the_ready_line_to_the_next_passive_receive") {
            return;
        }
        let socket = harness(CALLER);
        crate::socket::set_active_local(socket.handle, ActiveMode::Active);
        socket.ready(CALLER);
        socket.retain(b"b\n");
        assert_eq!(socket.setopts(ActiveMode::Passive.into()), []);
        assert!(
            matches!(socket.recv(), Some(crate::process::IoResult::OkBytes(bytes)) if bytes == b"b\n"),
            "the next passive receive gets the line the demotion left"
        );
    }

    /// The socket's gate, which active read turns and option changes take, stays
    /// held while `setopts` exposes the caller's inbox after committing `once`.
    /// The caller's own read takes the line; a worker turn run afterwards finds
    /// the socket passive and publishes nothing.
    #[test]
    fn the_gate_stays_held_through_the_exposure_and_a_later_worker_turn_finds_nothing() {
        if crate::socket::isolate_socket_test("ffi::gen_tcp::setopts_boundary_tests::the_gate_stays_held_through_the_exposure_and_a_later_worker_turn_finds_nothing") {
            return;
        }
        let socket = harness(CALLER);
        socket.queue(CALLER, ActiveMessage::Passive);
        socket.retain(b"b\n");
        // An active read turn takes this gate before it reads, so it must be
        // held while the exposure runs.
        DURING_EXPOSURE.with(|hook| {
            hook.set(Some(|handle| {
                let entry = crate::socket::get_entry(handle).unwrap();
                assert!(
                    entry.active_gate.try_lock().is_none(),
                    "the gate must stay held through the exposure"
                );
            }))
        });
        assert_eq!(
            socket.setopts(ActiveMode::Once.into()),
            [Message::Passive, data(b"b\n")]
        );
        let mut published = Vec::new();
        crate::process::run_worker_read_turn(
            socket.handle,
            &AtomicBool::new(true),
            false,
            |_, _, message| {
                if let ActiveMessage::Data(bytes) = message {
                    published.push(bytes.to_vec())
                }
            },
            || (),
        );
        assert_eq!(
            published,
            Vec::<Vec<u8>>::new(),
            "the worker must find nothing left to read"
        );
    }

    /// A passive receive waits in the socket's slot when the owner sets
    /// `{active, N}`: neither the inline read nor a worker turn already queued
    /// takes the line, and the receive gets it.
    #[test]
    fn a_count_set_while_a_receive_waits_leaves_it_the_bytes() {
        if crate::socket::isolate_socket_test("ffi::gen_tcp::setopts_boundary_tests::a_count_set_while_a_receive_waits_leaves_it_the_bytes") {
            return;
        }
        let socket = harness(CALLER);
        let mut otp = crate::process::OtpProcessState::default();
        let receive = crate::socket::passive_read::Receive::new(
            OTHER,
            crate::socket::tcp::ReceiveKind::Line,
            Vec::new(),
            None,
        );
        crate::socket::passive_read::start(&socket.other, &mut otp, socket.handle, receive);
        socket.retain(b"b\n");
        let retained = || {
            crate::socket::with_entry_opts(socket.handle, |opts| opts.recv_buffer.lock().len())
                .unwrap()
        };
        assert_eq!(socket.setopts(ActiveRequest::Count(3)), []);
        assert_eq!(
            (socket.caller.inbox.len(), retained()),
            (0, 2),
            "the inline read leaves the line"
        );
        let mut published = Vec::new();
        let mut rearmed = false;
        crate::process::run_worker_read_turn(
            socket.handle,
            &AtomicBool::new(true),
            false,
            |_, _, message| {
                if let ActiveMessage::Data(bytes) = message {
                    published.push(bytes.to_vec())
                }
            },
            || rearmed = true,
        );
        assert_eq!(
            (published, rearmed, retained()),
            (Vec::<Vec<u8>>::new(), false, 2),
            "the queued turn leaves it too"
        );
        let result = crate::socket::passive_read::resume(&socket.other, &mut otp, OTHER);
        assert!(
            matches!(result, Some(crate::process::IoResult::OkBytes(bytes)) if bytes == b"b\n")
        );
    }

    /// A newer `gen_tcp:recv` takes the socket from the receive waiting in its
    /// slot before its first read: the waiting prefix leads its answer, and
    /// the reactor ends the waiting receive's wait, though no byte comes, for
    /// its worker to answer `{error, eintr}`.
    #[test]
    fn a_newer_recv_reads_the_waiting_prefix_first_and_ends_the_wait() {
        if crate::socket::isolate_socket_test("ffi::gen_tcp::setopts_boundary_tests::a_newer_recv_reads_the_waiting_prefix_first_and_ends_the_wait") {
            return;
        }
        let socket = harness(CALLER);
        crate::socket::with_entry_opts(socket.handle, |opts| opts.packet = PacketMode::Raw);
        let mut otp = crate::process::OtpProcessState::default();
        let waiting = crate::socket::passive_read::Receive::new(
            OTHER,
            crate::socket::tcp::ReceiveKind::Exact(4),
            b"ab".to_vec(),
            None,
        );
        crate::socket::passive_read::start(&socket.other, &mut otp, socket.handle, waiting);
        let answer = {
            let mut guard = socket.caller.lock_for_runtime();
            let proc = &mut *guard;
            let mut ctx = crate::process::ProcessContext::new(CALLER);
            ctx.heap_ptr = &mut proc.heap;
            ctx.otp_ptr = &mut proc.otp;
            let infinity = ErlTerm::atom(global_atom_table().intern("infinity")).0;
            // SAFETY: the context points at the guarded heap and process state, which outlive the call.
            let term = ErlTerm(unsafe {
                nera_rt_gen_tcp_recv_3(
                    &mut ctx,
                    socket.handle.to_term().0,
                    ErlTerm::small_int(2).0,
                    infinity,
                )
            });
            // SAFETY: `is_tuple` is checked first, and the arity bounds the elements read.
            unsafe {
                let ptr = term
                    .as_boxed_ptr()
                    .filter(|_| term.is_tuple())
                    .expect("{ok, Data}");
                assert_eq!(crate::term::BoxedHeader(*ptr).arity(), 2);
                assert_eq!(ErlTerm(*ptr.add(1)), ErlTerm::atom(ATOM_OK));
                ErlTerm(*ptr.add(2))
                    .borrow(&proc.heap)
                    .binary_bytes()
                    .map(<[u8]>::to_vec)
            }
        };
        assert_eq!(answer.as_deref(), Some(&b"ab"[..]));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while socket
            .other
            .io_ready
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
            && std::time::Instant::now() < until
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            socket
                .other
                .io_ready
                .load(std::sync::atomic::Ordering::SeqCst),
            crate::socket::passive_read::READY,
            "the reactor ended the waiting receive's wait"
        );
        let result = crate::socket::passive_read::resume(&socket.other, &mut otp, OTHER);
        assert!(matches!(
            result,
            Some(crate::process::IoResult::Interrupted)
        ));
    }

    /// An owner with no message of this socket queued gets only the ready line:
    /// ordinary mail ahead of it in the inbox is not exposed, as on main.
    #[test]
    fn an_owner_with_nothing_queued_exposes_no_unrelated_mail() {
        if crate::socket::isolate_socket_test("ffi::gen_tcp::setopts_boundary_tests::an_owner_with_nothing_queued_exposes_no_unrelated_mail") {
            return;
        }
        let socket = harness(CALLER);
        socket.caller.inbox.push(MessageFragment::Immediate(
            crate::message::ImmediateTerm::new(ErlTerm::small_int(7)),
        ));
        socket.retain(b"b\n");
        assert_eq!(socket.setopts(ActiveMode::Once.into()), [data(b"b\n")]);
        assert_eq!(
            socket.caller.inbox.len(),
            1,
            "the unrelated mail stays in the inbox"
        );
    }
}
