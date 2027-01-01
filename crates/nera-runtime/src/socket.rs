//! Global socket registry for gen_tcp support.
//!
//! Sockets (TcpListener / TcpStream) are stored in a global thread-safe
//! registry keyed by validated `SocketHandle` values. Compiled Erlang code
//! passes these handles around as small integers — they are GC-safe
//! because integers are immediate values (never heap-allocated).
//!
//! The registry is a slab: a `Vec` of slots, each either free (on a
//! linked freelist) or occupied with an `Arc<SocketEntry>`. Each slot
//! carries a bounded generation counter that bumps on every free→occupied
//! transition. Handles are encoded as `(generation << 32) | slot_index`,
//! so a stale handle to a slot that was freed and later reused safely
//! returns `None` on lookup — the generation check fails.
//!
//! Every `get_entry` becomes a direct `Vec` index plus a generation
//! compare, with no hashing and no probe sequences. The hot path
//! (reactor event dispatch + every worker recv/send) previously spent
//! ~27% of reactor on-CPU and ~10% of worker on-CPU inside
//! `RwLock<HashMap<u64, Arc<SocketEntry>>>` lookups (2026-04-13 samply
//! profile, flagged in `docs/ONECACHED_PERFORMANCE_PLAN.md`); this slab
//! rewrite is the first of the Phase 6-adjacent cleanups that workstream
//! identified. Per-socket options still live behind a per-socket `Mutex`
//! so mutations on different sockets never contend.
//!
//! On platforms with mio support (such as Linux and macOS), sockets use
//! `mio::net` types in non-blocking mode, enabling event-driven I/O via
//! the reactor. On Windows the registry keeps `std::net` types, read and
//! written by the blocking I/O pool and the readiness thread; only parked
//! accepts run on the reactor, through a borrowed view of the listener.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

#[cfg(mio_supported)]
use mio::net::{TcpListener, TcpStream};
#[cfg(windows)]
use std::net::{TcpListener, TcpStream};

pub(crate) mod active_read;
pub(crate) mod connect;
mod kernel_options;
#[cfg(mio_supported)]
pub(crate) mod mio_read;
#[cfg(mio_supported)]
pub(crate) mod passive_read;
pub(crate) mod tcp;
#[cfg(windows)]
pub(crate) mod windows;

/// A socket resource held in the global registry.
///
/// Wrapped in `Arc` so concurrent I/O operations can hold a reference
/// without duplicating the OS file descriptor (`try_clone`/`dup`).
pub enum Socket {
    Listener(Arc<TcpListener>),
    Stream(Arc<TcpStream>),
}

impl Socket {
    /// Extract the raw file descriptor; Linux tests also read the listen queue with it.
    #[cfg(any(mio_supported, all(test, target_os = "linux")))]
    pub(crate) fn raw_fd(&self) -> std::os::unix::io::RawFd {
        use std::os::unix::io::AsRawFd;
        match self {
            Socket::Listener(listener) => listener.as_raw_fd(),
            Socket::Stream(stream) => stream.as_raw_fd(),
        }
    }
}

/// How received data is delivered to the controlling process.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActiveMode {
    #[default]
    Passive = 0,
    Once = 1,
    Active = 2,
    /// `{active, N}`: `SocketOpts::active_count` messages remain.
    Counted = 3,
}

/// What `inet:setopts(S, [{active, X}])` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveRequest {
    Mode(ActiveMode),
    /// An integer `N`, added to the running count.
    Count(i64),
}

impl From<ActiveMode> for ActiveRequest {
    fn from(mode: ActiveMode) -> Self {
        Self::Mode(mode)
    }
}

/// OTP's bounds for an `{active, N}` count and for any sum of them.
pub const ACTIVE_COUNT_RANGE: std::ops::RangeInclusive<i64> = -32768..=32767;

/// The framing modes supported by this runtime.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PacketMode {
    #[default]
    Raw = 0,
    Line = 1,
}

/// Driver-level settings that `getopts` can read without a descriptor.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReadbackOptions {
    pub show_econnreset: bool,
    pub read_ahead: bool,
    pub high_msgq_watermark: i32,
    #[cfg(windows)]
    pub reuseport: bool,
}

impl Default for ReadbackOptions {
    fn default() -> Self {
        Self {
            show_econnreset: false,
            read_ahead: true,
            high_msgq_watermark: 8192,
            #[cfg(windows)]
            reuseport: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct ReadbackChanges {
    pub show_econnreset: Option<bool>,
    pub read_ahead: Option<bool>,
    pub high_msgq_watermark: Option<i32>,
    // OTP records a compatibility bit rather than reading a Winsock option.
    #[cfg(windows)]
    pub reuseport: Option<bool>,
}

pub(crate) struct StoredOptions {
    pub send_timeout: Option<Option<u64>>,
    pub exit_on_close: Option<bool>,
    pub readback: ReadbackChanges,
}

impl StoredOptions {
    pub(crate) fn apply(&self, opts: &mut SocketOpts) {
        if let Some(value) = self.send_timeout {
            opts.send_timeout = value;
        }
        if let Some(value) = self.exit_on_close {
            opts.exit_on_close = value;
        }
        if let Some(value) = self.readback.show_econnreset {
            opts.readback.show_econnreset = value;
        }
        if let Some(value) = self.readback.read_ahead {
            opts.readback.read_ahead = value;
        }
        if let Some(value) = self.readback.high_msgq_watermark {
            opts.readback.high_msgq_watermark = value;
        }
        #[cfg(windows)]
        if let Some(value) = self.readback.reuseport {
            opts.readback.reuseport = value;
        }
    }
}

#[derive(Clone, Debug)]
pub struct SocketOpts {
    pub active: ActiveMode,
    /// Messages left while `active` is `Counted`; zero otherwise.
    pub active_count: u16,
    pub packet: PacketMode,
    pub(crate) readback: ReadbackOptions,
    /// `{send_timeout, Ms}`: how long one `gen_tcp:send` may wait for the peer
    /// to take its bytes. `None` is `infinity`. Accepted sockets inherit it.
    pub send_timeout: Option<u64>,
    /// `{exit_on_close, Bool}`, true unless set: a read that sees the peer's
    /// end closes the socket. Accepted sockets inherit it.
    pub exit_on_close: bool,
    /// An active read told the owner `tcp_closed` (the peer's end or a reset)
    /// under `exit_on_close`, and its backend is removing the socket. Set before
    /// the owner is told, so a send after `tcp_closed` fails even while the
    /// removal is still under way.
    pub closing: bool,
    /// An active read told the owner `tcp_closed` while `exit_on_close` was
    /// off. The write side and active option remain, but reads have ended.
    pub(crate) active_read_ended: bool,
    /// PID of the controlling process (receives active-mode messages).
    pub controlling_pid: crate::process::ProcessId,
    /// Whether a `RegisterActive` command has been sent to the reactor
    /// for this socket. Used to avoid sending spurious `DeregisterActive`
    /// commands (and their associated kevent syscalls) when the fast path
    /// handled the read inline without ever involving the reactor.
    pub reactor_registered: bool,
    /// Partial line data from active-mode reads. When a line-mode read
    /// finds data but no newline, the data is consumed from the kernel
    /// buffer into this buffer so the fd is no longer readable (preventing
    /// edge-triggered kqueue spin). On the next readability event, this
    /// buffer is prepended to newly read data before scanning for newline.
    /// It stays apart from `recv_buffer` while the socket is active: the
    /// reactor dispatches at once for retained bytes, which would spin on a
    /// line that cannot complete yet. `requeue_line_buffer` moves it there
    /// when active line reading stops.
    pub line_buffer: Vec<u8>,
    /// Retained read prefixes are shared across option snapshots, not copied with them.
    pub recv_buffer: Arc<Mutex<VecDeque<u8>>>,
    /// The passive receive reading or parked, the socket's one passive
    /// receiver from its call to its answer, and a newer call waiting for it
    /// to read. A count armed meanwhile neither registers nor reads; reads of
    /// the `once` and `true` modes are not deferred. See `passive_read`.
    #[cfg(mio_supported)]
    pub(crate) receive: Option<passive_read::Slot>,
    /// The readiness thread reads this active socket for its owner. Set when
    /// `setopts` hands the socket to the thread, and cleared, under this lock,
    /// when the thread lets it go.
    #[cfg(windows)]
    windows_watched: bool,
    #[cfg(windows)]
    windows_closed: bool,
    /// A listener's accept was handed to the reactor, which may hold a
    /// borrowed view of it. One that never was has nothing to deregister.
    #[cfg(windows)]
    windows_accept_parked: bool,
    /// The read side was shut down here. Winsock then fails reads with
    /// `WSAESHUTDOWN`, but a poll need not report the socket readable, so
    /// passive receives look at this instead of waiting.
    #[cfg(windows)]
    windows_read_shut: bool,
    /// Passive receives parked on the readiness thread.
    #[cfg(windows)]
    windows_parked: usize,
}

impl SocketOpts {
    pub(crate) fn active_read_armed(&self) -> bool {
        self.active != ActiveMode::Passive && !self.active_read_ended && !self.closing
    }
}

impl Default for SocketOpts {
    fn default() -> Self {
        Self {
            active: ActiveMode::default(),
            active_count: 0,
            packet: PacketMode::default(),
            readback: ReadbackOptions::default(),
            send_timeout: None,
            exit_on_close: true,
            closing: false,
            active_read_ended: false,
            controlling_pid: crate::process::ProcessId::default(),
            reactor_registered: false,
            line_buffer: Vec::new(),
            recv_buffer: Arc::default(),
            #[cfg(mio_supported)]
            receive: None,
            #[cfg(windows)]
            windows_watched: false,
            #[cfg(windows)]
            windows_closed: false,
            #[cfg(windows)]
            windows_accept_parked: false,
            #[cfg(windows)]
            windows_read_shut: false,
            #[cfg(windows)]
            windows_parked: 0,
        }
    }
}

/// A socket entry combining the socket resource and its per-socket options.
/// Options are behind a per-socket `Mutex` so that mutations on different
/// sockets never contend with each other.
pub struct SocketEntry {
    pub socket: Socket,
    pub opts: Mutex<SocketOpts>,
    /// Traffic counters behind `inet:getstat`. Relaxed: they are read for
    /// reporting only and order nothing.
    pub stats: SocketStats,
    /// A peer reset the reactor's send consumed while a receive waited beside
    /// it: a write clears the kernel's pending error, so the receive would
    /// read an end of stream. The receive answers the reset once its queued
    /// bytes are read. See `passive_read::closed_or_reset`.
    ///
    /// `RESET_WRITING` is set before the write and cleared after it, so a
    /// reader that reaches the end of stream between the write and the
    /// publication of its result waits for the verdict (`take_reset`).
    #[cfg(mio_supported)]
    pub(crate) reset_state: std::sync::atomic::AtomicU8,
    /// How many times a reader found a write in progress and waited for it.
    #[cfg(all(test, mio_supported))]
    pub(crate) reset_waits: std::sync::atomic::AtomicUsize,
    // Serializes Winsock reads across the active and passive paths, including
    // handing any bytes won by a cancelled read back to the next reader.
    #[cfg(windows)]
    windows_read: Mutex<()>,
    /// Serializes the socket's writes: a process's own send attempt together
    /// with parking what it could not write, and the write of a parked send's
    /// rest by the Unix reactor or the Windows readiness thread.
    send_turn: Mutex<()>,
    /// Sends parked on the socket, each counted by its `SendPlace`. A
    /// process's send writes only when none is parked ahead of it, so one
    /// send's bytes never land inside another's. Shared with the places, which
    /// keep only this count alive, never the entry and its descriptor.
    parked_sends: Arc<std::sync::atomic::AtomicUsize>,
    /// Orders every change of the active mode with every active read on one
    /// socket: a count moves only between whole reads, so a read never works
    /// from credits another process has since taken or added. Held across a
    /// worker's read and across a whole `setopts` transition: the commit, the
    /// exposure of its caller's queued mail and the inline read. It orders
    /// active read turns and option changes only; a passive receive does not
    /// take it.
    #[cfg(mio_supported)]
    pub active_gate: Mutex<()>,
    /// Messages of this socket queued in an inbox and not yet in a mailbox,
    /// per recipient. A read that finds some for its recipient queues its own
    /// message behind them, whatever other mail the recipient has, to keep the
    /// socket's wire order. A leaf lock: it may be taken under the gate or the
    /// option lock, and nothing else is acquired while it is held.
    /// Shared with the fragments counted in it, which keep only this tally
    /// alive, never the entry and its descriptor.
    #[cfg_attr(windows, allow(dead_code))]
    queued: Arc<Mutex<Vec<(crate::process::ProcessId, usize)>>>,
}

/// Bytes and packets moved through one socket, as `inet:getstat` reports them.
#[derive(Default)]
pub struct SocketStats {
    pub recv_oct: std::sync::atomic::AtomicU64,
    pub recv_cnt: std::sync::atomic::AtomicU64,
    pub send_oct: std::sync::atomic::AtomicU64,
    pub send_cnt: std::sync::atomic::AtomicU64,
}

impl SocketStats {
    fn add(
        octets: &std::sync::atomic::AtomicU64,
        packets: &std::sync::atomic::AtomicU64,
        n: usize,
    ) {
        use std::sync::atomic::Ordering::Relaxed;
        if n > 0 {
            octets.fetch_add(n as u64, Relaxed);
            packets.fetch_add(1, Relaxed);
        }
    }

    pub fn received(&self, n: usize) {
        Self::add(&self.recv_oct, &self.recv_cnt, n);
    }

    pub fn sent(&self, n: usize) {
        Self::add(&self.send_oct, &self.send_cnt, n);
    }

    fn traffic(&self) -> Traffic {
        use std::sync::atomic::Ordering::Relaxed;
        Traffic {
            recv_oct: self.recv_oct.load(Relaxed),
            recv_cnt: self.recv_cnt.load(Relaxed),
            send_oct: self.send_oct.load(Relaxed),
            send_cnt: self.send_cnt.load(Relaxed),
        }
    }
}

/// The totals [`SocketStats`] counted, as `inet:getstat` reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Traffic {
    pub recv_oct: u64,
    pub recv_cnt: u64,
    pub send_oct: u64,
    pub send_cnt: u64,
}

impl SocketEntry {
    pub(crate) fn new(socket: Socket) -> Arc<Self> {
        Self::with_packet(socket, PacketMode::Raw)
    }

    fn with_packet(socket: Socket, packet: PacketMode) -> Arc<Self> {
        Arc::new(Self {
            socket,
            opts: Mutex::new(SocketOpts {
                packet,
                ..SocketOpts::default()
            }),
            stats: SocketStats::default(),
            #[cfg(mio_supported)]
            reset_state: std::sync::atomic::AtomicU8::new(0),
            #[cfg(all(test, mio_supported))]
            reset_waits: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(windows)]
            windows_read: Mutex::new(()),
            send_turn: Mutex::new(()),
            parked_sends: Arc::default(),
            #[cfg(mio_supported)]
            active_gate: Mutex::new(()),
            queued: Arc::new(Mutex::new(Vec::new())),
        })
    }
}

/// Windows streams are nonblocking while open. Closing a nonblocking socket
/// with a nonzero `{linger, {true, Seconds}}` fails with `WSAEWOULDBLOCK` and
/// leaves the socket open with no disconnect started, so the stream goes
/// back to blocking mode before its last owner closes it, and the close
/// lingers as asked.
#[cfg(windows)]
impl Drop for SocketEntry {
    fn drop(&mut self) {
        if let Socket::Stream(stream) = &self.socket {
            let _ = stream.set_nonblocking(false);
        }
    }
}

/// One active-mode message in a recipient's inbox, counted against its socket
/// until dropped. Received, or discarded with the inbox, it stops counting.
/// It holds the socket's tally only, so a queued message never keeps a closed
/// socket's descriptor open.
pub struct QueuedMessage {
    tally: Arc<Mutex<Vec<(crate::process::ProcessId, usize)>>>,
    recipient: crate::process::ProcessId,
}

impl Drop for QueuedMessage {
    fn drop(&mut self) {
        let mut queued = self.tally.lock();
        if let Some(at) = queued.iter().position(|(pid, _)| *pid == self.recipient) {
            queued[at].1 -= 1;
            if queued[at].1 == 0 {
                queued.swap_remove(at);
            }
        }
    }
}

impl SocketEntry {
    /// Wrap `message` for `recipient`'s inbox and count it. Takes only the
    /// entry's own leaf lock, so a publisher holding `opts` never reaches for
    /// the registry.
    #[cfg(mio_supported)]
    pub(crate) fn queue_for(
        &self,
        recipient: crate::process::ProcessId,
        message: crate::message::MessageFragment,
    ) -> crate::message::MessageFragment {
        let mut queued = self.queued.lock();
        match queued.iter_mut().find(|(pid, _)| *pid == recipient) {
            Some((_, count)) => *count += 1,
            None => queued.push((recipient, 1)),
        }
        drop(queued);
        crate::message::MessageFragment::SocketMessage {
            message: Box::new(message),
            queued: QueuedMessage {
                tally: Arc::clone(&self.queued),
                recipient,
            },
        }
    }

    /// Whether a message of this socket is still queued for `recipient`.
    #[cfg(mio_supported)]
    pub(crate) fn has_queued_for(&self, recipient: crate::process::ProcessId) -> bool {
        self.queued.lock().iter().any(|(pid, _)| *pid == recipient)
    }
}

// ── Slab-backed registry ─────────────────────────────────────────────
//
// A slot is vacant or occupied (holding an `Arc<SocketEntry>`). Vacant slots
// below the generation limit join the singly-linked `Registry::free_head` list;
// exhausted slots stay vacant and permanently unlinked.
// Every slot carries a generation counter, bounded to 28 bits, that increments on
// each free → occupied transition, so a stale handle to a slot that
// was freed and later reused fails the generation check and returns
// `None`. Exhausted slots are retired permanently. This preserves the "stale handles are safe" property the old
// monotonic-u64 + HashMap design got for free.
//
// `Registry::slots.len()` is bounded by the high-water mark of
// simultaneously-open sockets, not by the total number of register
// calls. Sentinel: handles of all-zero bits (slot 0, generation 0) are
// not produced — generation starts at 1 for every new slot, so the
// "0 is not a valid handle" convention from the old code is preserved.

const FREE_SENTINEL: u32 = u32::MAX;

/// A generation-tagged socket identity in the positive small-integer domain.
/// Domain validity does not imply that the socket is still registered.
///
/// ```compile_fail
/// use nera_runtime::socket::SocketHandle;
/// let _ = SocketHandle(0);
/// ```
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SocketHandle(u64);

impl SocketHandle {
    pub const MAX_GENERATION: u32 = (crate::term::SMALL_INT_MAX as u64 >> 32) as u32;
    pub const MAX_INDEX: u32 = FREE_SENTINEL - 1;

    #[inline]
    pub const fn try_from_raw(raw: u64) -> Option<Self> {
        if raw <= crate::term::SMALL_INT_MAX as u64 && raw >> 32 != 0 && raw as u32 != FREE_SENTINEL
        {
            Some(Self(raw))
        } else {
            None
        }
    }

    #[inline]
    pub fn from_term(term: crate::term::ErlTerm) -> Option<Self> {
        Self::try_from_raw(term.as_small_int()? as u64)
    }

    #[inline]
    pub const fn as_raw(self) -> u64 {
        self.0
    }

    /// Encoding needs no further range check: construction validates the domain.
    #[inline]
    pub const fn to_term(self) -> crate::term::ErlTerm {
        crate::term::ErlTerm::from_raw(
            (self.0 << crate::term::TAG_BITS) | crate::term::TAG_SMALL_INT,
        )
    }
}

impl std::fmt::Display for SocketHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone)]
enum Slot {
    /// No socket owner. Below MAX_GENERATION it is on the free list;
    /// at MAX_GENERATION it is permanently retired and unlinked.
    Vacant {
        /// Next free-list link, or `FREE_SENTINEL` for end of list.
        next_free: u32,
        /// Generation of the *last* occupied state on this slot. On the
        /// next free → occupied transition we bump this and reuse it as
        /// the new live generation.
        last_generation: u32,
    },
    Occupied {
        generation: u32,
        entry: Arc<SocketEntry>,
    },
}

struct Registry {
    slots: Vec<Slot>,
    free_head: u32,
    /// Sockets a passive read closed at the peer's end, by the handle they
    /// had: see [`close_at_peer_end`]. Kept under the slots' lock, so a socket
    /// leaves the slots and arrives here in one step.
    unconnected: BTreeMap<SocketHandle, Unconnected>,
}

/// What OTP's driver keeps of a socket whose descriptor it closed.
struct Unconnected {
    /// Unread bytes went with the descriptor, as the driver drops its input.
    opts: SocketOpts,
    /// The owner was told `{tcp_closed, Socket}`, which the driver sends once.
    told_closed: bool,
    /// The next send answers `{error, closed}` and every later one
    /// `{error, enotconn}`, as the delayed-close flag the driver sets when the
    /// read sees the end makes them. The driver skips the flag when a send is
    /// waiting then, since that send is answered `closed`; here it is always set.
    send_owes_closed: bool,
    /// The counters at the close, which `inet:getstat` goes on reporting.
    traffic: Traffic,
}

impl Registry {
    const fn new() -> Self {
        Registry {
            slots: Vec::new(),
            free_head: FREE_SENTINEL,
            unconnected: BTreeMap::new(),
        }
    }

    fn insert(&mut self, entry: Arc<SocketEntry>) -> io::Result<SocketHandle> {
        if self.free_head != FREE_SENTINEL {
            let idx = self.free_head as usize;
            let new_generation = match self.slots[idx] {
                Slot::Vacant {
                    next_free,
                    last_generation,
                } => {
                    self.free_head = next_free;
                    // remove() only links slots below the final generation.
                    debug_assert!(last_generation < SocketHandle::MAX_GENERATION);
                    last_generation + 1
                }
                Slot::Occupied { .. } => unreachable!("free_head pointed at non-free slot"),
            };
            self.slots[idx] = Slot::Occupied {
                generation: new_generation,
                entry,
            };
            Ok(encode_handle(idx as u32, new_generation))
        } else {
            let idx = self.slots.len();
            let index = vacant_index(idx)?;
            self.slots.push(Slot::Occupied {
                generation: 1,
                entry,
            });
            Ok(encode_handle(index, 1))
        }
    }

    fn get(&self, handle: SocketHandle) -> Option<&Arc<SocketEntry>> {
        let (idx, gen) = decode_handle(handle);
        let slot = self.slots.get(idx as usize)?;
        match slot {
            Slot::Occupied { generation, entry } if *generation == gen => Some(entry),
            _ => None,
        }
    }

    fn remove(&mut self, handle: SocketHandle) -> Option<Arc<SocketEntry>> {
        let (idx, gen) = decode_handle(handle);
        let slot = self.slots.get_mut(idx as usize)?;
        // Only remove if the generation matches — stale handles silently
        // fail, matching the old "HashMap::remove on stale key" behaviour.
        match slot {
            Slot::Occupied { generation, .. } if *generation == gen => {
                let prev_free_head = self.free_head;
                // Replace the slot with a Free marker, extracting the
                // Arc as we go.
                let old = std::mem::replace(
                    slot,
                    Slot::Vacant {
                        next_free: if gen < SocketHandle::MAX_GENERATION {
                            prev_free_head
                        } else {
                            FREE_SENTINEL
                        },
                        last_generation: gen,
                    },
                );
                if gen < SocketHandle::MAX_GENERATION {
                    self.free_head = idx;
                }
                match old {
                    Slot::Occupied { entry, .. } => Some(entry),
                    Slot::Vacant { .. } => unreachable!(),
                }
            }
            _ => None,
        }
    }

    /// Iterate over all occupied slots. Yields `(handle, &entry)`.
    fn iter(&self) -> impl Iterator<Item = (SocketHandle, &Arc<SocketEntry>)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| match slot {
                Slot::Occupied { generation, entry } => {
                    Some((encode_handle(idx as u32, *generation), entry))
                }
                Slot::Vacant { .. } => None,
            })
    }
}

#[inline]
fn encode_handle(idx: u32, generation: u32) -> SocketHandle {
    SocketHandle::try_from_raw(((generation as u64) << 32) | idx as u64)
        .expect("socket registry preserves handle domain")
}

fn vacant_index(len: usize) -> io::Result<u32> {
    if len > SocketHandle::MAX_INDEX as usize {
        Err(io::Error::other("socket handle space exhausted"))
    } else {
        Ok(len as u32)
    }
}

#[inline]
fn decode_handle(handle: SocketHandle) -> (u32, u32) {
    let idx = handle.as_raw() as u32;
    let generation = (handle.as_raw() >> 32) as u32;
    (idx, generation)
}

/// The global socket table. Writes take an exclusive lock; reads take
/// a shared lock and then do a direct Vec index — no hashing, no probe.
static REGISTRY: RwLock<Registry> = RwLock::new(Registry::new());

/// Get an `Arc<SocketEntry>` for a handle. This is the primary lookup
/// on the hot path — every worker `recv`/`send` and every reactor event
/// dispatch goes through it. Cheap: one RwLock read-acquire, one Vec
/// index, one generation compare, one Arc clone.
/// Report `closed` for an error that only the local close caused.
///
/// Shutdown can wake a parked operation with an error before its close finishes, and the
/// handle is already removed by then. A peer reset is not such an error: it reached the
/// socket first, and BEAM reports it as `econnreset` even when the local close follows
/// at once. Every Unix receive path's error normalization goes through here, and a wait the
/// Windows reactor cannot arm; the readiness thread's own reads report a removed handle as
/// `NotFound` and never map errors to `closed`.
pub(crate) fn report_local_close(
    handle: SocketHandle,
    result: crate::process::IoResult,
) -> crate::process::IoResult {
    use crate::process::IoResult;
    match &result {
        IoResult::Err(error)
            if error.kind() != io::ErrorKind::ConnectionReset
                && !tcp::is_connection_timeout(error)
                && get_entry(handle).is_none() =>
        {
            IoResult::Closed
        }
        _ => result,
    }
}

#[cfg(mio_supported)]
const RESET_WRITING: u8 = 1;
#[cfg(mio_supported)]
const RESET_TAKEN: u8 = 2;

#[cfg(mio_supported)]
impl SocketEntry {
    /// A send is about to write: a reset it consumes is not yet published.
    pub(crate) fn reset_writing(&self) {
        self.reset_state
            .fetch_or(RESET_WRITING, std::sync::atomic::Ordering::AcqRel);
    }

    /// The write ended; `consumed` keeps the reset it cleared for the receive.
    pub(crate) fn reset_written(&self, consumed: bool) {
        use std::sync::atomic::Ordering::AcqRel;
        if consumed {
            self.reset_state.fetch_or(RESET_TAKEN, AcqRel);
        }
        self.reset_state.fetch_and(!RESET_WRITING, AcqRel);
    }

    /// Takes the kept reset once, after any write in progress publishes.
    pub(crate) fn take_reset(&self) -> bool {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        loop {
            let state = self.reset_state.load(Acquire);
            if state & RESET_WRITING != 0 {
                #[cfg(test)]
                self.reset_waits
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::yield_now();
            } else if state & RESET_TAKEN == 0 {
                return false;
            } else if self
                .reset_state
                .compare_exchange(state, state & !RESET_TAKEN, AcqRel, Acquire)
                .is_ok()
            {
                return true;
            }
        }
    }
}

/// The peer reset a closing socket before its parked receive saw it, if any,
/// including one a send beside the receive consumed (`reset_state`).
///
/// A close can reach the reactor ahead of the readiness event for a reset that is already
/// in the kernel, so waking the parked receive with `closed` would hide a reset BEAM reports.
/// The pending socket error is read here, from the entry the reactor still holds.
#[cfg(mio_supported)]
pub(crate) fn pending_peer_reset(entry: &SocketEntry) -> Option<io::Error> {
    if entry.take_reset() {
        return Some(io::ErrorKind::ConnectionReset.into());
    }
    match &entry.socket {
        Socket::Stream(stream) => match stream.take_error() {
            Ok(Some(error)) if error.kind() == io::ErrorKind::ConnectionReset => Some(error),
            _ => None,
        },
        Socket::Listener(_) => None,
    }
}

/// Whether `result` is the end of stream a send's consumed reset left behind
/// (see `reset_state`), taking the flag once. An exact receive reports its end
/// of stream as `UnexpectedEof`; any other error is its own answer.
#[cfg(mio_supported)]
pub(crate) fn consumed_reset(entry: &SocketEntry, result: &crate::process::IoResult) -> bool {
    use crate::process::IoResult;
    let end = matches!(result, IoResult::Closed)
        || matches!(result, IoResult::Err(e) if e.kind() == io::ErrorKind::UnexpectedEof);
    end && entry.take_reset()
}

pub(crate) fn get_entry(handle: SocketHandle) -> Option<Arc<SocketEntry>> {
    REGISTRY.read().get(handle).cloned()
}

/// Convenience: run a closure on a handle's opts (read lock + per-socket lock).
pub(crate) fn with_entry_opts<F, R>(handle: SocketHandle, f: F) -> Option<R>
where
    F: FnOnce(&mut SocketOpts) -> R,
{
    let entry = get_entry(handle)?;
    let mut opts = entry.opts.lock();
    Some(f(&mut opts))
}

/// Register a socket and return its handle.
pub fn register(sock: Socket) -> io::Result<SocketHandle> {
    // A Windows send writes what the stream takes now and parks the rest on
    // the readiness thread, so no writer may block in the kernel.
    #[cfg(windows)]
    if let Socket::Stream(stream) = &sock {
        stream.set_nonblocking(true)?;
    }
    REGISTRY.write().insert(SocketEntry::new(sock))
}

/// Remove the generation before waking I/O. Only the removal winner may
/// shut down the stream or transfer its still-live descriptor to Mio. An
/// unconnected socket is forgotten and answers false: it has no descriptor.
pub fn remove(handle: SocketHandle) -> bool {
    close(handle, false)
}

/// `unconnected` keeps the socket's options under its handle; see
/// [`close_at_peer_end`].
fn close(handle: SocketHandle, unconnected: bool) -> bool {
    close_on_reactor(handle, crate::reactor::global_reactor(), unconnected)
}

/// A passive read saw the peer's end: under `exit_on_close` the socket closes
/// as `gen_tcp:close` closes it, as OTP's inet driver does, so the peer reads
/// the end of the stream and a later send answers `closed`. The driver closes
/// the descriptor but keeps the port, so the socket stays unconnected until
/// `gen_tcp:close`, its owner's exit or `inet:setopts/2` to an active mode:
/// a receive answers `enotconn`, and `setopts` and `getopts` work on the
/// options the driver keeps. The caller must not hold the option lock:
/// removal takes the registry lock, which `remove_all_for_pid` holds while it
/// waits for that lock.
pub(crate) fn close_at_peer_end(handle: SocketHandle) {
    if with_entry_opts(handle, |opts| opts.exit_on_close) == Some(true) {
        close(handle, true);
    }
}

fn close_entry(
    handle: SocketHandle,
    unconnected: bool,
    notify: impl FnOnce(Arc<SocketEntry>),
) -> bool {
    let entry = {
        let mut registry = REGISTRY.write();
        let Some(entry) = registry.remove(handle) else {
            registry.unconnected.remove(&handle);
            return false;
        };
        if unconnected {
            let (opts, told_closed) = {
                let live = entry.opts.lock();
                (kept_options(&live), live.active_read_ended)
            };
            let traffic = entry.stats.traffic();
            registry.unconnected.insert(
                handle,
                Unconnected {
                    opts,
                    told_closed,
                    send_owes_closed: true,
                    traffic,
                },
            );
        }
        entry
    };
    notify(entry);
    true
}

fn kept_options(opts: &SocketOpts) -> SocketOpts {
    SocketOpts {
        active: opts.active,
        active_count: opts.active_count,
        packet: opts.packet,
        readback: opts.readback,
        send_timeout: opts.send_timeout,
        exit_on_close: opts.exit_on_close,
        controlling_pid: opts.controlling_pid,
        ..SocketOpts::default()
    }
}

/// Whether exit_on_close left `handle` unconnected; see [`close_at_peer_end`].
pub(crate) fn is_unconnected(handle: SocketHandle) -> bool {
    REGISTRY.read().unconnected.contains_key(&handle)
}

fn shutdown_stream(entry: &SocketEntry) {
    if let Socket::Stream(stream) = &entry.socket {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(all(reactor_supported, test))]
pub(crate) fn remove_on_reactor(
    handle: SocketHandle,
    reactor: Option<&crate::reactor::ReactorHandle>,
) -> bool {
    close_on_reactor(handle, reactor, false)
}

fn close_on_reactor(
    handle: SocketHandle,
    reactor: Option<&crate::reactor::ReactorHandle>,
    unconnected: bool,
) -> bool {
    close_entry(handle, unconnected, |entry| {
        #[cfg(windows)]
        windows::on_close(&entry);
        shutdown_stream(&entry);
        // Windows has no handle swap like dup2. A listener whose accept may
        // have been submitted keeps its entry through the deregister; one that
        // never was releases its entry below, on return.
        #[cfg(mio_supported)]
        stop_listening(&entry);
        #[cfg(windows)]
        crate::readiness::stream_closed(handle);
        // Keep the descriptor alive until poll no longer uses it. A Windows
        // listener with no submitted accept has no view, so it closes here.
        #[cfg(windows)]
        if matches!(entry.socket, Socket::Listener(_)) && !entry.opts.lock().windows_accept_parked {
            return;
        }
        if let Some(reactor) = reactor {
            reactor.send_command(crate::reactor::ReactorCommand::Deregister { handle, entry });
        }
    })
}

/// Closes a listener's socket before `gen_tcp:close/1` returns, as OTP does,
/// so a connect to its port is refused. Its descriptor waits for the reactor,
/// which may still use the number; a listener left open until then would take
/// such a connect into its queue, and the reactor's close would reset it. A
/// socket that listens nowhere takes the number instead, and the reactor
/// closes that. If none can be opened, the listener waits for the reactor.
#[cfg(mio_supported)]
fn stop_listening(entry: &SocketEntry) {
    use std::os::unix::io::AsRawFd;
    let Socket::Listener(listener) = &entry.socket else {
        return;
    };
    let Ok(placeholder) = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)
    else {
        return;
    };
    // dup2 closes the listener and hands its number over in one step, so no
    // other open can take the number in between. The copy loses close-on-exec.
    let fd = listener.as_raw_fd();
    while unsafe { libc::dup2(placeholder.as_raw_fd(), fd) } == -1 {
        if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return;
        }
    }
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
}

/// Remove all sockets owned by the given process. Called on process exit
/// to prevent file descriptor leaks. Unconnected sockets go too, as OTP
/// closes a port with its owner.
pub fn remove_all_for_pid(pid: crate::process::ProcessId) {
    let (handles, owns_unconnected) = {
        let registry = REGISTRY.read();
        let handles: Vec<SocketHandle> = registry
            .iter()
            .filter(|(_, entry)| entry.opts.lock().controlling_pid == pid)
            .map(|(h, _)| h)
            .collect();
        (
            handles,
            registry
                .unconnected
                .values()
                .any(|socket| socket.opts.controlling_pid == pid),
        )
    };
    for h in handles {
        remove(h);
    }
    if owns_unconnected {
        REGISTRY
            .write()
            .unconnected
            .retain(|_, socket| socket.opts.controlling_pid != pid);
    }
}

/// Shut down and remove ALL sockets in the registry. Called during
/// scheduler shutdown.
pub fn shutdown_all() {
    let handles: Vec<SocketHandle> = REGISTRY.read().iter().map(|(h, _)| h).collect();
    for h in handles {
        remove(h);
    }
    REGISTRY.write().unconnected.clear();
}

/// Get a copy of the socket options for a handle, connected or not.
pub fn get_opts(handle: SocketHandle) -> Option<SocketOpts> {
    read_opts(handle, SocketOpts::clone)
}

/// Read a socket's options, connected or not, where they are: a copy would
/// also copy the bytes of a receive parked in them.
pub(crate) fn read_opts<R>(handle: SocketHandle, read: impl FnOnce(&SocketOpts) -> R) -> Option<R> {
    match get_entry(handle) {
        Some(entry) => Some(read(&entry.opts.lock())),
        None => REGISTRY
            .read()
            .unconnected
            .get(&handle)
            .map(|socket| read(&socket.opts)),
    }
}

/// What `inet:setopts/2` did to an unconnected socket.
pub(crate) struct UnconnectedChange {
    pub owner: crate::process::ProcessId,
    /// `{tcp_passive, Socket}` notices owed, counted as for a connected socket.
    pub notices: u32,
    /// The owner is owed `{tcp_closed, Socket}`, after the notices.
    pub tell_closed: bool,
}

/// `inet:setopts/2` on an unconnected socket, as OTP's driver applies it to a
/// port whose descriptor it closed: only the stored options change. Kernel
/// options whose failed writes OTP reports are refused without a descriptor.
/// Asking for an active mode tells the owner `tcp_closed`, once, and
/// under `exit_on_close` the socket is gone. `None` when `handle` is not
/// unconnected; `Some(Err(()))` is `einval` and changes nothing.
///
/// OTP applies a list last to first, so only an `exit_on_close` after the
/// active mode in the same list decides whether the socket ends; here the new
/// value decides wherever it is.
pub(crate) fn set_unconnected_options(
    handle: SocketHandle,
    caller: crate::process::ProcessId,
    requests: &[ActiveRequest],
    packet: Option<PacketMode>,
    stored: &StoredOptions,
    kernel: &[(KernelOption, i64)],
) -> Option<Result<UnconnectedChange, ()>> {
    // The read lock first: every setopts passes here.
    if !is_unconnected(handle) {
        return None;
    }
    let mut registry = REGISTRY.write();
    let socket = registry.unconnected.get_mut(&handle)?;
    let opts = &mut socket.opts;
    if kernel
        .iter()
        .any(|(option, _)| option.propagates_write_error())
    {
        return Some(Err(()));
    }
    let Ok(state) = resolve_active(opts.active, opts.active_count, requests) else {
        return Some(Err(()));
    };
    publish_active(opts, state);
    if let Some(packet) = packet {
        opts.packet = packet;
    }
    stored.apply(opts);
    let owner = ensure_owner(opts, caller);
    let activated = !requests.is_empty() && opts.active != ActiveMode::Passive;
    let ends = activated && opts.exit_on_close;
    let tell_closed = activated && !std::mem::replace(&mut socket.told_closed, true);
    if ends {
        registry.unconnected.remove(&handle);
    }
    Some(Ok(UnconnectedChange {
        owner,
        notices: state.notices,
        tell_closed,
    }))
}

/// Set the active mode flag locally without sending any reactor command, for
/// a socket the reactor never registered, so there is nothing to deregister.
pub fn set_active_local(handle: SocketHandle, active: ActiveMode) {
    with_entry_opts(handle, |opts| {
        opts.active = active;
    });
}

/// Record whether a later demotion needs to deregister Mio readiness.
pub fn mark_reactor_registered(handle: SocketHandle, registered: bool) {
    with_entry_opts(handle, |opts| {
        opts.reactor_registered = registered;
    });
}

/// The mode and count a request leaves a socket in, and whether its owner is
/// owed `{tcp_passive, Socket}` for getting there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveState {
    pub mode: ActiveMode,
    pub count: u16,
    /// Passive notices owed on the way, one per entry that ran the count out.
    pub notices: u32,
}

/// Work out what a list of `{active, X}` options does to a socket in `mode`
/// with `count` messages left; `Err(())` is OTP's `einval` and leaves the
/// socket unchanged.
///
/// OTP adds an integer to the running count, or to zero when the socket is not
/// counting (`true`, `once` and `false` all start from zero). A sum above zero
/// keeps counting, and any other sum makes the socket passive with a
/// notification, including `0` on a socket that was already passive.
///
/// A list's `active` options apply last to first, as OTP does, so the first
/// one decides the mode, and any notice on the way is kept: from passive,
/// `[{active, 2}, {active, -2}]` leaves 2 credits after a `tcp_passive`,
/// `[{active, true}, {active, 3}]` stays `true` and `[{active, once},
/// {active, true}]` is `once`.
pub(crate) fn resolve_active(
    mode: ActiveMode,
    count: u16,
    requests: &[ActiveRequest],
) -> Result<ActiveState, ()> {
    let mut state = ActiveState {
        mode,
        count,
        notices: 0,
    };
    for request in requests.iter().rev() {
        let next = match *request {
            ActiveRequest::Mode(mode) => ActiveState {
                mode,
                count: 0,
                notices: 0,
            },
            ActiveRequest::Count(n) => {
                // Bound the addend before adding: a boxed integer arrives as i64::MAX.
                if !ACTIVE_COUNT_RANGE.contains(&n) {
                    return Err(());
                }
                let running = if state.mode == ActiveMode::Counted {
                    i64::from(state.count)
                } else {
                    0
                };
                let sum = running + n;
                if !ACTIVE_COUNT_RANGE.contains(&sum) {
                    return Err(());
                }
                match u16::try_from(sum) {
                    Ok(count) if count > 0 => ActiveState {
                        mode: ActiveMode::Counted,
                        count,
                        notices: 0,
                    },
                    _ => ActiveState {
                        mode: ActiveMode::Passive,
                        count: 0,
                        notices: 1,
                    },
                }
            }
        };
        state = ActiveState {
            notices: state.notices + next.notices,
            ..next
        };
    }
    Ok(state)
}

pub(crate) fn publish_active(opts: &mut SocketOpts, state: ActiveState) {
    opts.active = state.mode;
    opts.active_count = state.count;
}

/// How many data messages one read may send in this mode.
pub(crate) fn packet_limit(mode: ActiveMode, count: u16) -> u32 {
    match mode {
        ActiveMode::Once => 1,
        ActiveMode::Counted => u32::from(count),
        _ => u32::MAX,
    }
}

/// Charge `delivered` data messages to the mode. Returns true when a count
/// ran out, so the owner is owed `{tcp_passive, Socket}` after those messages.
/// A mode changed meanwhile by the owner is left as it set it.
pub(crate) fn account_delivered(opts: &mut SocketOpts, delivered: u32) -> bool {
    if delivered == 0 {
        return false;
    }
    match opts.active {
        ActiveMode::Once => {
            opts.active = ActiveMode::Passive;
            false
        }
        ActiveMode::Counted => {
            let left = u32::from(opts.active_count).saturating_sub(delivered);
            opts.active_count = left as u16;
            if left == 0 {
                opts.active = ActiveMode::Passive;
            }
            left == 0
        }
        _ => false,
    }
}

/// What a read step leaves a socket after it sent `delivered` data messages.
#[derive(Clone, Copy)]
pub(crate) struct Settlement {
    /// A count ran out: `{tcp_passive, Socket}` follows the data just sent.
    pub notice: bool,
    /// The socket is still in an active mode, so its reader stays armed.
    pub active: bool,
}

/// Charge delivery before the mode changes. An active read can end without
/// making the socket passive: OTP leaves the active option
/// in place when `exit_on_close` is off. Callers publish under the option lock
/// so an option change cannot get between delivery and its notice.
pub(crate) fn settle_delivery(opts: &mut SocketOpts, delivered: u32, ended: bool) -> Settlement {
    let notice = account_delivered(opts, delivered);
    if ended {
        opts.active = ActiveMode::Passive;
        opts.active_count = 0;
    }
    Settlement {
        notice,
        active: opts.active_read_armed(),
    }
}

/// Commit a transition the caller already resolved against the live socket
/// under this option lock, so nothing here can fail after kernel options
/// changed. Returns the `tcp_passive` notices it owes the owner.
pub(crate) fn update_options(
    opts: &mut SocketOpts,
    packet: Option<PacketMode>,
    active: Option<ActiveState>,
    normalize_passive: bool,
) -> u32 {
    let notices = active.map_or(0, |state| {
        publish_active(opts, state);
        state.notices
    });
    if let Some(packet) = packet {
        opts.packet = packet;
    }
    if opts.active == ActiveMode::Passive && (active.is_some() || normalize_passive)
        || opts.packet == PacketMode::Raw
    {
        requeue_line_buffer(opts);
    }
    notices
}

pub(crate) fn ensure_owner(
    opts: &mut SocketOpts,
    caller: crate::process::ProcessId,
) -> crate::process::ProcessId {
    if opts.controlling_pid.get() == 0 {
        opts.controlling_pid = caller;
    }
    opts.controlling_pid
}

/// The process that owns a socket now, whatever it was when a read was queued.
pub(crate) fn live_owner(handle: SocketHandle) -> Option<crate::process::ProcessId> {
    with_entry_opts(handle, |opts| opts.controlling_pid)
}

/// Set the controlling process PID for a socket.
pub fn set_controlling_pid(handle: SocketHandle, pid: crate::process::ProcessId) {
    let connected = with_entry_opts(handle, |opts| {
        opts.controlling_pid = pid;
    });
    if connected.is_none() {
        if let Some(socket) = REGISTRY.write().unconnected.get_mut(&handle) {
            socket.opts.controlling_pid = pid;
        }
    }
}

pub(crate) fn restore_recv_buffer(handle: SocketHandle, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    with_entry_opts(handle, |opts| push_front_recv_buffer(opts, bytes));
}

fn push_front_recv_buffer(opts: &SocketOpts, bytes: &[u8]) {
    let mut buffer = opts.recv_buffer.lock();
    for &byte in bytes.iter().rev() {
        buffer.push_front(byte);
    }
}

/// Only active line reads consult `line_buffer`. When they stop, its partial
/// line must lead whatever reads next: a passive receive, raw mode or a
/// later activation, as on BEAM.
pub(crate) fn requeue_line_buffer(opts: &mut SocketOpts) {
    let partial = std::mem::take(&mut opts.line_buffer);
    if !partial.is_empty() {
        push_front_recv_buffer(opts, &partial);
    }
}

pub(crate) fn has_recv_buffer(handle: SocketHandle) -> bool {
    with_entry_opts(handle, |opts| !opts.recv_buffer.lock().is_empty()).unwrap_or(false)
}

fn drain_recv_buffer(opts: &SocketOpts, dest: &mut [u8], packet: PacketMode) -> usize {
    let mut buffer = opts.recv_buffer.lock();
    let mut n = dest.len().min(buffer.len());
    // Avoid pulling out and reinserting the queued tail on every line read.
    if packet == PacketMode::Line {
        n = buffer
            .iter()
            .take(n)
            .position(|&b| b == b'\n')
            .map_or(n, |i| i + 1);
    }
    for (dest, byte) in dest.iter_mut().zip(buffer.drain(..n)) {
        *dest = byte;
    }
    n
}

#[cfg(test)]
pub(crate) fn recv_into(handle: SocketHandle, dest: &mut [u8]) -> io::Result<usize> {
    recv_into_with_packet(handle, dest, PacketMode::Raw)
}

#[cfg(any(mio_supported, test))]
fn recv_into_with_packet(
    handle: SocketHandle,
    dest: &mut [u8],
    packet: PacketMode,
) -> io::Result<usize> {
    let (entry, stream) = get_stream_entry(handle)?;
    recv_entry(&entry, &stream, dest, packet)
}

/// One read for a receive: the bytes an earlier receive left in front of the
/// socket's queue, else what the socket holds now, or `WouldBlock`.
fn recv_entry(
    entry: &SocketEntry,
    stream: &TcpStream,
    dest: &mut [u8],
    packet: PacketMode,
) -> io::Result<usize> {
    let buffered = {
        let opts = entry.opts.lock();
        // A local close ends the stream for a reader that still holds it.
        #[cfg(windows)]
        if opts.windows_closed {
            return Ok(0);
        }
        let buffered = drain_recv_buffer(&opts, dest, packet);
        if buffered == 0 && opts.active_read_ended {
            drop(opts);
            // The active reader met the end first, so a reset a send's write
            // consumed is still this receive's answer, before the end.
            #[cfg(mio_supported)]
            if entry.take_reset() {
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            return Ok(0);
        }
        // After a read shutdown the bytes already taken from the kernel are
        // still read, and then the stream ends, as Winsock's `WSAESHUTDOWN`
        // would end a read that a poll need not wake.
        #[cfg(windows)]
        if buffered == 0 && opts.windows_read_shut {
            return Ok(0);
        }
        buffered
    };
    if buffered > 0 {
        return Ok(buffered);
    }
    #[cfg(mio_supported)]
    let read = {
        use std::os::unix::io::AsRawFd;
        consume_fd(stream.as_raw_fd(), dest)
    };
    #[cfg(windows)]
    let read = windows::read_now(stream, dest);
    // The end of the stream a send's write consumed a reset for is that reset,
    // decided on this held entry before any close, so the receive answers it as
    // the kernel's own read would, and the next one finds the closed end.
    #[cfg(mio_supported)]
    if matches!(read, Ok(0)) && entry.take_reset() {
        return Err(io::ErrorKind::ConnectionReset.into());
    }
    if let Ok(n) = read {
        entry.stats.received(n);
    }
    read
}

/// Why a send found no socket to write to, as OTP answers it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SendRefused {
    /// `{error, closed}`: closed by `gen_tcp:close`, by the peer's end under
    /// `exit_on_close`, or the first send since that end left it unconnected.
    Closed,
    /// `{error, enotconn}`: any later send to a socket left unconnected.
    NotConnected,
}

/// When a send that starts now must give up: its socket's `send_timeout`
/// from now, or `None` for `infinity` and for a timeout past the clock's range.
/// `Err` when the socket is gone, unconnected or `closing`.
pub(crate) fn send_deadline(
    handle: SocketHandle,
) -> Result<Option<std::time::Instant>, SendRefused> {
    let ms = match with_entry_opts(handle, |opts| (!opts.closing).then_some(opts.send_timeout)) {
        Some(Some(ms)) => ms,
        Some(None) => return Err(SendRefused::Closed),
        None => return Err(refused_send(handle)),
    };
    Ok(ms
        .and_then(|ms| std::time::Instant::now().checked_add(std::time::Duration::from_millis(ms))))
}

fn refused_send(handle: SocketHandle) -> SendRefused {
    let mut registry = REGISTRY.write();
    let Some(socket) = registry.unconnected.get_mut(&handle) else {
        return SendRefused::Closed;
    };
    if std::mem::take(&mut socket.send_owes_closed) {
        SendRefused::Closed
    } else {
        SendRefused::NotConnected
    }
}

/// The counters `inet:getstat` reads, live or kept by a socket left
/// unconnected; `None` when the socket is closed.
pub(crate) fn traffic(handle: SocketHandle) -> Option<Traffic> {
    match get_entry(handle) {
        Some(entry) => Some(entry.stats.traffic()),
        None => REGISTRY
            .read()
            .unconnected
            .get(&handle)
            .map(|socket| socket.traffic),
    }
}

/// A parked send's place on its socket. While it lives, a newer send on the
/// socket parks behind it instead of writing. The parked send holds it until
/// it has written its last byte or will write no more.
pub struct SendPlace(Arc<std::sync::atomic::AtomicUsize>);

impl SendPlace {
    fn take(entry: &SocketEntry) -> Self {
        entry
            .parked_sends
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        SendPlace(Arc::clone(&entry.parked_sends))
    }

    /// The place of a send parked on `handle`, as one its process parked.
    #[cfg(test)]
    pub(crate) fn reserve(handle: SocketHandle) -> Self {
        Self::take(&get_entry(handle).expect("an open socket"))
    }
}

impl Drop for SendPlace {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// How a send stands once its process has tried it.
pub(crate) enum SendStart<R> {
    /// Written whole, or failed.
    Done(crate::process::IoResult),
    /// Its rest is parked; `R` is what parking it returned.
    Parked(R),
}

/// Starts a send on `handle`'s stream as its process calls it. The send writes
/// at once only when no send is parked on the socket ahead of it. Otherwise,
/// and for what the socket could not take, `park` gets the socket, the bytes,
/// the offset past which none is written yet and the send's place. `park` runs
/// in the socket's turn, so a newer send parks after this one.
pub(crate) fn start_send<R>(
    handle: SocketHandle,
    data: Vec<u8>,
    park: impl FnOnce(Arc<SocketEntry>, Vec<u8>, usize, SendPlace) -> R,
) -> SendStart<R> {
    let (entry, stream) = match get_stream_entry(handle) {
        Ok(found) => found,
        Err(error) => return SendStart::Done(crate::process::IoResult::Err(error)),
    };
    let turn = entry.send_turn.lock();
    let mut offset = 0;
    if entry
        .parked_sends
        .load(std::sync::atomic::Ordering::Acquire)
        == 0
    {
        if let Some(result) = send_on(&entry, &stream, &data, &mut offset, tcp::WritePath::Inline) {
            return SendStart::Done(result);
        }
    }
    let place = SendPlace::take(&entry);
    let parked = park(Arc::clone(&entry), data, offset, place);
    drop(turn);
    SendStart::Parked(parked)
}

/// Writes what the socket takes now of a parked send's rest past `offset`,
/// for the thread that holds the send.
pub(crate) fn resume_send(
    entry: &SocketEntry,
    stream: &TcpStream,
    data: &[u8],
    offset: &mut usize,
) -> Option<crate::process::IoResult> {
    let _turn = entry.send_turn.lock();
    send_on(entry, stream, data, offset, tcp::WritePath::Reactor)
}

/// `resume_send` on `handle`'s stream, for the Unix reactor, which keeps a
/// parked send's socket by its handle.
#[cfg(mio_supported)]
pub(crate) fn drive_send(
    handle: SocketHandle,
    data: &[u8],
    offset: &mut usize,
) -> Option<crate::process::IoResult> {
    let (entry, stream) = match get_stream_entry(handle) {
        Ok(found) => found,
        Err(error) => return Some(crate::process::IoResult::Err(error)),
    };
    resume_send(&entry, &stream, data, offset)
}

/// Writes what the socket takes now of `data` past `offset`, on a stream
/// already looked up, for a writer that keeps its socket's entry.
pub(crate) fn send_on(
    entry: &SocketEntry,
    stream: &TcpStream,
    data: &[u8],
    offset: &mut usize,
    path: tcp::WritePath,
) -> Option<crate::process::IoResult> {
    tcp::write_progress(data, offset, path, |data| {
        let written = std::io::Write::write(&mut &*stream, data);
        if let Ok(n) = &written {
            entry.stats.sent(*n);
        }
        written
    })
}

// ---------------------------------------------------------------------------
// Accepts and passive receives: what a process tries first, and the steps
// the reactor (accepts) and the Unix reactor or Windows readiness thread
// (passive receives) run for those that park
// ---------------------------------------------------------------------------

/// Takes a connection that is already waiting: `WouldBlock` when none is,
/// `Unsupported` where the listener only has a blocking accept.
#[cfg(mio_supported)]
pub(crate) fn try_accept(listener_handle: SocketHandle) -> io::Result<SocketHandle> {
    accept(listener_handle)
}

#[cfg(windows)]
pub(crate) fn try_accept(listener_handle: SocketHandle) -> io::Result<SocketHandle> {
    windows::try_accept(listener_handle)
}

/// Accept a connection that is waiting on a listener socket: `WouldBlock`
/// when none is.
#[cfg(not(windows))]
pub fn accept(listener_handle: SocketHandle) -> io::Result<SocketHandle> {
    accept_if_open(listener_handle)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not a listener"))
}

/// `None` means the listener was removed; a handle of the wrong kind is an I/O error.
#[cfg(not(windows))]
pub(crate) fn accept_if_open(listener_handle: SocketHandle) -> io::Result<Option<SocketHandle>> {
    let Some(entry) = get_entry(listener_handle) else {
        return Ok(None);
    };
    accept_from(&entry, listener_handle)
}

/// As [`accept_if_open`], on the entry it found for `listener_handle`.
#[cfg(not(windows))]
fn accept_from(
    entry: &SocketEntry,
    listener_handle: SocketHandle,
) -> io::Result<Option<SocketHandle>> {
    let Socket::Listener(listener) = &entry.socket else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "not a listener"));
    };
    let (stream, _) = match listener.accept() {
        Ok(accepted) => accepted,
        // A close since the entry was found put a socket that listens nowhere
        // in the listener's place; see `stop_listening`.
        Err(_) if get_entry(listener_handle).is_none() => return Ok(None),
        Err(error) => return Err(error),
    };
    publish_accepted(entry, stream, listener_handle)
}

fn publish_accepted(
    listener: &SocketEntry,
    stream: TcpStream,
    _listener_handle: SocketHandle,
) -> io::Result<Option<SocketHandle>> {
    let (packet, send_timeout, exit_on_close, readback) = {
        let opts = listener.opts.lock();
        (
            opts.packet,
            opts.send_timeout,
            opts.exit_on_close,
            opts.readback,
        )
    };
    let stream = SocketEntry::with_packet(Socket::Stream(Arc::new(stream)), packet);
    {
        let mut opts = stream.opts.lock();
        opts.send_timeout = send_timeout;
        opts.exit_on_close = exit_on_close;
        opts.readback = readback;
    }
    let mut registry = REGISTRY.write();
    registry.insert(stream).map(Some)
}

pub(crate) fn accepted_outcome(
    accepted: io::Result<Option<SocketHandle>>,
    owner: crate::process::ProcessId,
) -> crate::process::IoResult {
    use crate::process::IoResult;
    match accepted {
        Ok(Some(handle)) => {
            set_controlling_pid(handle, owner);
            // An exit closes the sockets its process owns. Taking ownership
            // before looking at the process means that either the exit's
            // cleanup sees the new owner or this sees the exit, so a
            // connection accepted for a process that is gone is not leaked.
            if has_exited(owner) {
                remove(handle);
                return IoResult::Closed;
            }
            IoResult::OkHandle(handle)
        }
        Ok(None) => IoResult::Closed,
        #[cfg(any(mio_supported, windows))]
        Err(error) => accept_error(error),
    }
}

/// One attempt at an accept that parked, for its process `pid`: `None` while
/// no connection is queued, and while `pid` has exited and its exit has yet
/// to cancel the accept, so a connection is not taken for a process that is
/// gone. The reactor serves a listener's parked accepts in order with it.
#[cfg(any(mio_supported, windows))]
pub(crate) fn accept_parked(
    listener: SocketHandle,
    pid: crate::process::ProcessId,
) -> Option<crate::process::IoResult> {
    if has_exited(pid) {
        return None;
    }
    match try_accept(listener) {
        Ok(handle) => Some(accepted_outcome(Ok(Some(handle)), pid)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => None,
        Err(error) => Some(accept_error(error)),
    }
}

/// Whether `pid` has exited. Without a running scheduler, as in unit tests,
/// no process has.
pub(crate) fn has_exited(pid: crate::process::ProcessId) -> bool {
    crate::scheduler::global_scheduler().is_some_and(|sched| {
        sched
            .process_table
            .get(&pid)
            .is_none_or(|entry| entry.published_status() == crate::process::ASTATUS_EXITED)
    })
}

pub(crate) fn accept_error(error: io::Error) -> crate::process::IoResult {
    use crate::process::IoResult;

    if error.kind() == io::ErrorKind::NotFound {
        return IoResult::Closed;
    }
    IoResult::Err(error)
}

/// Get an `Arc` clone of a stream socket for I/O without holding the
/// registry lock.  Returns `NotFound` if the handle is absent or is a
/// listener.
/// The stream with its entry, for readers and writers that also count traffic.
pub(crate) fn get_stream_entry(
    stream_handle: SocketHandle,
) -> io::Result<(Arc<SocketEntry>, Arc<TcpStream>)> {
    let entry = get_entry(stream_handle)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not a stream"))?;
    match &entry.socket {
        Socket::Stream(s) => {
            let stream = Arc::clone(s);
            Ok((entry, stream))
        }
        _ => Err(io::Error::new(io::ErrorKind::NotFound, "not a stream")),
    }
}

/// The raw file descriptor of a socket handle, for tests that poll it directly.
#[cfg(all(test, mio_supported))]
pub(crate) fn get_raw_fd(handle: SocketHandle) -> Option<std::os::unix::io::RawFd> {
    use std::os::unix::io::AsRawFd;
    let entry = get_entry(handle)?;
    match &entry.socket {
        Socket::Stream(s) => Some(s.as_raw_fd()),
        Socket::Listener(l) => Some(l.as_raw_fd()),
    }
}

/// Consume up to `dest.len()` bytes from a raw fd (single recv call).
/// Returns the number of bytes actually consumed, or an error.
/// Use for raw-mode reads where short reads are normal.
#[cfg(mio_supported)]
pub(crate) fn consume_fd(fd: std::os::unix::io::RawFd, dest: &mut [u8]) -> io::Result<usize> {
    let n = unsafe {
        libc::recv(
            fd,
            dest.as_mut_ptr() as *mut libc::c_void,
            dest.len(),
            0, // no flags — consuming read
        )
    };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

#[cfg(mio_supported)]
pub(crate) fn try_receive(
    handle: SocketHandle,
    kind: tcp::ReceiveKind,
    bytes: &mut Vec<u8>,
    deadline: Option<std::time::Instant>,
    poll_only: bool,
    path: tcp::ReadPath,
) -> Option<crate::process::IoResult> {
    tcp::receive(
        handle,
        kind,
        bytes,
        deadline,
        poll_only,
        path,
        |chunk, packet| recv_into_with_packet(handle, chunk, packet),
    )
}

/// Why a socket cannot be read.
pub(crate) enum Unreadable {
    /// Closed, or never a socket.
    Gone,
    /// See [`close_at_peer_end`].
    Unconnected,
}

/// How a receive of `length` bytes reads this socket, whichever backend reads it.
pub(crate) fn receive_kind(
    handle: SocketHandle,
    length: usize,
) -> Result<tcp::ReceiveKind, Unreadable> {
    match with_entry_opts(handle, |opts| opts.packet) {
        Some(packet) => Ok(tcp::ReceiveKind::new(length, packet)),
        None if is_unconnected(handle) => Err(Unreadable::Unconnected),
        None => Err(Unreadable::Gone),
    }
}

/// A passive receive as `gen_tcp:recv/3` starts it: finished at once, or
/// parked on the readiness thread (`None`), which wakes `pid` with its result.
#[cfg(windows)]
pub(crate) fn receive(
    handle: SocketHandle,
    pid: crate::process::ProcessId,
    kind: tcp::ReceiveKind,
    deadline: Option<std::time::Instant>,
    poll_only: bool,
) -> Option<crate::process::IoResult> {
    windows::receive(handle, pid, kind, deadline, poll_only)
}

/// The listen queue `gen_tcp:listen/2` asks for without `{backlog, N}`.
///
/// It is the 128 that `std::net::TcpListener::bind` always passed before the
/// option was honoured, so programs that omit it keep their queue. BEAM's own
/// default is 5; a storm of simultaneous connects overflows a short queue.
pub const DEFAULT_LISTEN_BACKLOG: i32 = 128;

/// Bind and register an IPv4 listener whose kernel queue is `backlog` long.
///
/// Every backend opens its listener here. The kernel caps the queue at its
/// own maximum, such as `net.core.somaxconn` on Linux or `kern.ipc.somaxconn`
/// on macOS.
pub fn listen(ip: std::net::Ipv4Addr, port: u16, backlog: i32) -> io::Result<SocketHandle> {
    listen_with(ip, port, backlog, &[])
}

/// As [`listen`], applying the caller's kernel options before the bind, where
/// `reuseaddr` and the buffer sizes must be set to take effect.
pub fn listen_with(
    ip: std::net::Ipv4Addr,
    port: u16,
    backlog: i32,
    options: &[(KernelOption, i64)],
) -> io::Result<SocketHandle> {
    use socket2::{Domain, Protocol, Type};
    let socket = socket2::Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    // As std's bind does: Berkeley stacks then rebind a port with closed
    // connections still in TIME_WAIT at once, while on Windows the option would
    // let another socket take over a port in use.
    #[cfg(not(windows))]
    socket.set_reuse_address(true)?;
    let bare = socket2::SockRef::from(&socket);
    options
        .iter()
        .try_for_each(|(option, value)| apply_option(&bare, *option, *value))?;
    socket.bind(&std::net::SocketAddr::from((ip, port)).into())?;
    socket.listen(backlog)?;
    let listener = std::net::TcpListener::from(socket);
    #[cfg(any(mio_supported, windows))]
    listener.set_nonblocking(true)?;
    #[cfg(mio_supported)]
    let listener = TcpListener::from_std(listener);
    register(Socket::Listener(Arc::new(listener)))
}

/// A blocking connect, for tests that need a connected socket at once.
/// `gen_tcp:connect` uses [`connect::connect_with_tos`], which waits without a worker.
#[cfg(test)]
pub(crate) fn connect(addr: &str, port: u16) -> io::Result<SocketHandle> {
    let stream = std::net::TcpStream::connect(format!("{addr}:{port}"))?;
    #[cfg(mio_supported)]
    let stream = {
        stream.set_nonblocking(true)?;
        TcpStream::from_std(stream)
    };
    register(Socket::Stream(Arc::new(stream)))
}

/// Get the local port number of a socket (listener or stream).
pub fn local_port(handle: SocketHandle) -> Option<u16> {
    let entry = get_entry(handle)?;
    match &entry.socket {
        Socket::Listener(l) => l.local_addr().ok().map(|a| a.port()),
        Socket::Stream(s) => s.local_addr().ok().map(|a| a.port()),
    }
}

/// The error for a handle with no descriptor: `ENOTCONN` for a socket
/// `exit_on_close` left unconnected, as OTP answers, else `EINVAL`.
fn no_descriptor(handle: SocketHandle) -> io::Error {
    if is_unconnected(handle) {
        io::ErrorKind::NotConnected.into()
    } else {
        io::ErrorKind::InvalidInput.into()
    }
}

/// The remote end of a stream: `ENOTCONN` for a listener, as `inet:peername` reports it.
pub fn peer_addr(handle: SocketHandle) -> io::Result<std::net::SocketAddr> {
    let entry = get_entry(handle).ok_or_else(|| no_descriptor(handle))?;
    match &entry.socket {
        Socket::Stream(s) => s.peer_addr(),
        Socket::Listener(_) => Err(io::ErrorKind::NotConnected.into()),
    }
}

pub fn local_addr(handle: SocketHandle) -> io::Result<std::net::SocketAddr> {
    let entry = get_entry(handle).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    match &entry.socket {
        Socket::Stream(s) => s.local_addr(),
        Socket::Listener(l) => l.local_addr(),
    }
}

/// Half-close or close a stream: `Read`, `Write` or `Both`.
pub fn shutdown(handle: SocketHandle, how: std::net::Shutdown) -> io::Result<()> {
    let Some(entry) = get_entry(handle) else {
        // Unlike peername, shutdown distinguishes explicit close from einval.
        let kind = if is_unconnected(handle) {
            io::ErrorKind::NotConnected
        } else {
            io::ErrorKind::NotFound
        };
        return Err(kind.into());
    };
    match &entry.socket {
        Socket::Stream(s) => {
            s.shutdown(how)?;
            #[cfg(windows)]
            if how != std::net::Shutdown::Write {
                windows::on_read_shutdown(&entry);
            }
            Ok(())
        }
        Socket::Listener(_) => Err(io::ErrorKind::NotConnected.into()),
    }
}

/// A kernel-level option the socket reports for `inet:getopts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelOption {
    NoDelay,
    KeepAlive,
    ReuseAddr,
    SendBuffer,
    RecvBuffer,
    Linger,
    /// `IP_TOS`, the type of service of the packets the socket sends.
    Tos,
    #[cfg(unix)]
    ReusePort,
    DontRoute,
    Broadcast,
    Ttl,
    KeepCount,
    KeepInterval,
}

impl KernelOption {
    fn propagates_write_error(self) -> bool {
        matches!(self, Self::Tos | Self::Ttl)
    }

    pub(crate) fn is_integer(self) -> bool {
        matches!(
            self,
            Self::SendBuffer
                | Self::RecvBuffer
                | Self::Tos
                | Self::Ttl
                | Self::KeepCount
                | Self::KeepInterval
        )
    }
}

/// Reads one kernel option; `Linger` is `(on, seconds)`, the others are
/// numbers with booleans as 0 or 1.
pub fn kernel_option(handle: SocketHandle, option: KernelOption) -> io::Result<(i64, i64)> {
    let entry = get_entry(handle).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let sock: socket2::SockRef<'_> = match &entry.socket {
        Socket::Stream(s) => socket2::SockRef::from(&**s),
        Socket::Listener(l) => socket2::SockRef::from(&**l),
    };
    let flag = |on: bool| (i64::from(on), 0);
    Ok(match option {
        KernelOption::NoDelay => flag(sock.tcp_nodelay()?),
        KernelOption::KeepAlive => flag(sock.keepalive()?),
        KernelOption::ReuseAddr => flag(sock.reuse_address()?),
        KernelOption::SendBuffer => (sock.send_buffer_size()? as i64, 0),
        KernelOption::RecvBuffer => (sock.recv_buffer_size()? as i64, 0),
        KernelOption::Tos => (i64::from(sock.tos_v4()?), 0),
        KernelOption::Broadcast => flag(sock.broadcast()?),
        KernelOption::Ttl => (i64::from(sock.ttl_v4()?), 0),
        KernelOption::Linger => match sock.linger()? {
            Some(seconds) => (1, seconds.as_secs() as i64),
            None => (0, 0),
        },
        extra => (i64::from(kernel_options::read_int(&sock, extra)?), 0),
    })
}

/// Applies one kernel option to a socket, open or not yet bound.
fn apply_option(sock: &socket2::Socket, option: KernelOption, value: i64) -> io::Result<()> {
    let write = match option {
        KernelOption::NoDelay => return sock.set_tcp_nodelay(value != 0),
        KernelOption::KeepAlive => return sock.set_keepalive(value != 0),
        // Winsock's SO_REUSEADDR lets another socket take a port in use.
        #[cfg(windows)]
        KernelOption::ReuseAddr => return Ok(()),
        #[cfg(not(windows))]
        KernelOption::ReuseAddr => return sock.set_reuse_address(value != 0),
        KernelOption::SendBuffer => return sock.set_send_buffer_size(value.max(0) as usize),
        KernelOption::RecvBuffer => return sock.set_recv_buffer_size(value.max(0) as usize),
        KernelOption::Linger => {
            return sock
                .set_linger((value >= 0).then(|| std::time::Duration::from_secs(value as u64)));
        }
        // OTP's driver passes the low 32 bits as the C int `setsockopt` takes.
        KernelOption::Tos => sock.set_tos_v4(value as u32),
        KernelOption::Ttl => sock.set_ttl_v4(value as u32),
        KernelOption::Broadcast => sock.set_broadcast(value != 0),
        extra => kernel_options::write_int(sock, extra, value as i32),
    };
    if option.propagates_write_error() {
        write
    } else {
        Ok(())
    }
}

/// Sets the options `inet:setopts` accepts for the kernel on a registered
/// socket, stopping at the first the system refuses.
pub fn set_kernel_options(handle: SocketHandle, options: &[(KernelOption, i64)]) -> io::Result<()> {
    let entry = get_entry(handle).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    set_entry_kernel_options(&entry, options)
}

/// Apply kernel options to an entry the caller already holds. A caller that
/// holds `entry.opts` must use this, not the handle form: that form takes the
/// registry lock, which `remove_all_for_pid` holds while it waits for `opts`.
pub(crate) fn set_entry_kernel_options(
    entry: &SocketEntry,
    options: &[(KernelOption, i64)],
) -> io::Result<()> {
    let sock: socket2::SockRef<'_> = match &entry.socket {
        Socket::Stream(s) => socket2::SockRef::from(&**s),
        Socket::Listener(l) => socket2::SockRef::from(&**l),
    };
    options
        .iter()
        .try_for_each(|(option, value)| apply_option(&sock, *option, *value))
}

/// Get the local address of a listener. Useful for tests.
pub fn listener_local_addr(handle: SocketHandle) -> Option<std::net::SocketAddr> {
    let entry = get_entry(handle)?;
    match &entry.socket {
        Socket::Listener(l) => l.local_addr().ok(),
        _ => None,
    }
}

/// The scheduler's other tests can shut down the process-global socket registry.
#[cfg(test)]
pub(crate) fn isolate_socket_test(test: &str) -> bool {
    const CHILD: &str = "NERA_TEST_ISOLATED_SOCKET";
    if std::env::var(CHILD).ok().as_deref() == Some(test) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--color=never"])
        .env(CHILD, test)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Libtest exits successfully even when the exact filter matches no tests.
    assert!(
        output.status.success()
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "isolated socket test {test} did not pass exactly one test ({}):\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    true
}

#[cfg(test)]
mod tests {
    /// A message still queued in an inbox never keeps a closed socket's
    /// descriptor open: close releases the entry whatever the inbox holds.
    #[cfg(mio_supported)]
    #[test]
    fn a_queued_message_does_not_keep_a_closed_socket_alive() {
        if isolate_socket_test(
            "socket::tests::a_queued_message_does_not_keep_a_closed_socket_alive",
        ) {
            return;
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let handle = connect("127.0.0.1", listener.local_addr().unwrap().port()).unwrap();
        let entry = get_entry(handle).unwrap();
        let fragment = entry.queue_for(
            crate::process::ProcessId::new(1),
            crate::message::MessageFragment::Immediate(crate::message::ImmediateTerm::new(
                crate::term::ErlTerm::small_int(1),
            )),
        );
        let weak = Arc::downgrade(&entry);
        drop(entry);
        remove(handle);
        assert!(
            weak.upgrade().is_none(),
            "the queued message kept the closed socket's entry alive"
        );
        drop(fragment);
    }

    /// A queued message counts for its recipient alone and only while the
    /// fragment lives: a former owner's backlog does not hold back the new
    /// owner's reads, and an inbox dropped with its process releases the count.
    #[cfg(mio_supported)]
    #[test]
    fn a_queued_message_counts_for_its_recipient_until_the_fragment_is_dropped() {
        use crate::process::ProcessId;
        let entry = SocketEntry::new(Socket::Stream(std::sync::Arc::new(
            mio::net::TcpStream::from_std({
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
                let stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                stream.set_nonblocking(true).unwrap();
                stream
            }),
        )));
        let (former, current) = (ProcessId::new(1), ProcessId::new(2));
        let fragment = entry.queue_for(
            former,
            crate::message::MessageFragment::Immediate(crate::message::ImmediateTerm::new(
                crate::term::ErlTerm::small_int(1),
            )),
        );
        assert!(entry.has_queued_for(former));
        assert!(
            !entry.has_queued_for(current),
            "the new owner is not behind the former owner's backlog"
        );
        drop(fragment);
        assert!(
            !entry.has_queued_for(former),
            "a dropped inbox releases its count"
        );
    }

    use super::*;

    // Goal: an accept that found its listener before another process closed
    // it answers closed, as OTP's does, not the error of the socket that
    // listens nowhere, which the close leaves in the listener's place.
    #[cfg(mio_supported)]
    #[test]
    fn an_accept_overtaken_by_its_listeners_close_answers_closed() {
        if isolate_socket_test(
            "socket::tests::an_accept_overtaken_by_its_listeners_close_answers_closed",
        ) {
            return;
        }
        let listener = listen(std::net::Ipv4Addr::LOCALHOST, 0, DEFAULT_LISTEN_BACKLOG).unwrap();
        let in_flight = get_entry(listener).unwrap();

        assert!(remove_on_reactor(listener, None));
        let accepted = accept_from(&in_flight, listener);

        assert!(
            matches!(accepted, Ok(None)),
            "the accept answered {accepted:?}"
        );
    }

    #[test]
    #[should_panic(expected = "did not pass exactly one test")]
    fn socket_isolation_rejects_unmatched_filter() {
        isolate_socket_test("socket::tests::missing_isolated_socket_test");
    }

    // OTP reports a peer reset or a kernel connection timeout even when the
    // receive closes the socket. An error from the local shutdown is closed.
    #[cfg(not(windows))]
    #[test]
    fn local_close_hides_shutdown_errors_but_not_peer_errors() {
        if isolate_socket_test(
            "socket::tests::local_close_hides_shutdown_errors_but_not_peer_errors",
        ) {
            return;
        }
        use crate::process::IoResult;
        let (_listener, stream, _port) = make_test_pair();
        #[cfg(mio_supported)]
        let stream = {
            stream.set_nonblocking(true).unwrap();
            mio::net::TcpStream::from_std(stream)
        };
        let handle = register(Socket::Stream(Arc::new(stream))).unwrap();
        let error = |kind| IoResult::Err(io::Error::from(kind));

        assert!(matches!(
            report_local_close(handle, error(io::ErrorKind::ConnectionReset)),
            IoResult::Err(_)
        ));
        assert!(matches!(
            report_local_close(handle, error(io::ErrorKind::NotConnected)),
            IoResult::Err(_)
        ));
        assert!(remove(handle));
        assert!(matches!(
            report_local_close(handle, error(io::ErrorKind::ConnectionReset)),
            IoResult::Err(_)
        ));
        assert!(matches!(
            report_local_close(handle, error(io::ErrorKind::NotConnected)),
            IoResult::Closed
        ));
        let kernel_timeout = IoResult::Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
        assert!(matches!(
            report_local_close(handle, kernel_timeout),
            IoResult::Err(err) if err.raw_os_error() == Some(libc::ETIMEDOUT)
        ));
        assert!(matches!(
            report_local_close(handle, error(io::ErrorKind::TimedOut)),
            IoResult::Closed
        ));
    }

    // Helper: create a std::net listener + stream pair for testing.
    fn make_test_pair() -> (std::net::TcpListener, std::net::TcpStream, u16) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stream = std::net::TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        (listener, stream, port)
    }

    // ---------------------------------------------------------------
    // Slab encoding / ABA safety
    // ---------------------------------------------------------------

    fn read_test_stream(handle: SocketHandle, length: usize) -> crate::process::IoResult {
        #[cfg(mio_supported)]
        return tcp::read_raw(
            handle,
            length,
            &mut Vec::new(),
            None,
            false,
            tcp::ReadPath::Resumed,
            |bytes| recv_into(handle, bytes),
        )
        .unwrap();
        #[cfg(windows)]
        receive_waiting(
            handle,
            tcp::ReceiveKind::new(length, PacketMode::Raw),
            None,
            false,
        )
    }

    /// A passive receive as `gen_tcp:recv/3` runs it on Windows: finished at
    /// once, or parked on the readiness thread until it ends.
    #[cfg(windows)]
    fn receive_waiting(
        handle: SocketHandle,
        kind: tcp::ReceiveKind,
        deadline: Option<std::time::Instant>,
        poll_only: bool,
    ) -> crate::process::IoResult {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{Duration, Instant};
        static NEXT_PID: AtomicU64 = AtomicU64::new(70_000);
        let pid = crate::process::ProcessId::new(NEXT_PID.fetch_add(1, Ordering::Relaxed));
        if let Some(result) = receive(handle, pid, kind, deadline, poll_only) {
            return result;
        }
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = crate::readiness::result(pid) {
                return result;
            }
            assert!(Instant::now() < end, "the parked receive never ended");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn exact_reader_stops_at_length_and_rejects_short_input() {
        if isolate_socket_test(
            "socket::tests::exact_reader_stops_at_length_and_rejects_short_input",
        ) {
            return;
        }
        use crate::process::IoResult;
        use std::io::Write;
        let (listener, mut client, _) = make_test_pair();
        let (server, _) = listener.accept().unwrap();
        client.write_all(b"STAT items\r\n").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        #[cfg(mio_supported)]
        let server = TcpStream::from_std(server);
        let handle = register(Socket::Stream(Arc::new(server))).unwrap();
        assert!(
            matches!(read_test_stream(handle, 5), IoResult::OkBytes(bytes) if bytes == b"STAT ")
        );
        assert!(
            matches!(read_test_stream(handle, 5), IoResult::OkBytes(bytes) if bytes == b"items")
        );
        let short = read_test_stream(handle, isize::MAX as usize);
        #[cfg(windows)]
        assert!(matches!(short, IoResult::Closed));
        #[cfg(not(windows))]
        assert!(
            matches!(short, IoResult::Err(error) if error.kind() == io::ErrorKind::UnexpectedEof)
        );
        // exit_on_close is on by default, so the read that met the peer's end
        // closed the socket, as OTP's driver does.
        assert!(!remove(handle), "the peer's end left the socket open");
    }

    /// Intent: after exit_on_close closes a passive socket at the peer's end,
    /// Nera answers as OTP's driver, which keeps the port without its
    /// descriptor until its owner closes it or exits. The Erlang answers are in
    /// tests/tcp_exit_on_close.erl; this checks, on every backend, what the
    /// registry keeps and when it lets go.
    #[test]
    fn a_passive_read_at_the_peer_end_keeps_the_socket_unconnected_until_its_owner_exits() {
        if isolate_socket_test("socket::tests::a_passive_read_at_the_peer_end_keeps_the_socket_unconnected_until_its_owner_exits") {
            return;
        }
        use crate::process::{IoResult, ProcessId};
        use std::io::Write;
        let (listener, mut client, _) = make_test_pair();
        let (server, _) = listener.accept().unwrap();
        client.write_all(b"abc").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        #[cfg(mio_supported)]
        let server = TcpStream::from_std(server);
        let handle = register(Socket::Stream(Arc::new(server))).unwrap();
        let (first, second) = (ProcessId::new(7), ProcessId::new(8));
        set_controlling_pid(handle, first);
        with_entry_opts(handle, |opts| opts.send_timeout = Some(250));

        assert!(matches!(read_test_stream(handle, 3), IoResult::OkBytes(bytes) if bytes == b"abc"));
        assert!(matches!(read_test_stream(handle, 0), IoResult::Closed));
        assert!(
            get_entry(handle).is_none(),
            "the descriptor outlived the peer's end"
        );
        assert!(matches!(
            receive_kind(handle, 0),
            Err(Unreadable::Unconnected)
        ));
        assert_eq!(
            get_opts(handle).map(|opts| opts.send_timeout),
            Some(Some(250))
        );
        assert_eq!(
            traffic(handle),
            Some(Traffic {
                recv_oct: 3,
                recv_cnt: 1,
                send_oct: 0,
                send_cnt: 0
            })
        );
        assert_eq!(
            peer_addr(handle).map_err(|error| error.kind()),
            Err(io::ErrorKind::NotConnected)
        );
        assert_eq!(
            shutdown(handle, std::net::Shutdown::Write).map_err(|error| error.kind()),
            Err(io::ErrorKind::NotConnected)
        );
        assert_eq!(
            send_deadline(handle),
            Err(SendRefused::Closed),
            "the first send after the end"
        );
        assert_eq!(send_deadline(handle), Err(SendRefused::NotConnected));

        set_controlling_pid(handle, second);
        remove_all_for_pid(first);
        assert!(
            is_unconnected(handle),
            "a former owner's exit ended the socket"
        );
        remove_all_for_pid(second);
        assert!(
            !is_unconnected(handle),
            "the owner's exit left the socket behind"
        );
        assert!(get_opts(handle).is_none());
        assert!(matches!(receive_kind(handle, 0), Err(Unreadable::Gone)));
        assert_eq!(traffic(handle), None);
        assert_eq!(
            peer_addr(handle).map_err(|error| error.kind()),
            Err(io::ErrorKind::InvalidInput)
        );
        assert_eq!(send_deadline(handle), Err(SendRefused::Closed));
    }

    #[test]
    fn socket_modes_are_byte_sized_with_passive_raw_defaults() {
        assert_eq!(std::mem::size_of::<ActiveMode>(), 1);
        assert_eq!(std::mem::size_of::<PacketMode>(), 1);
        let opts = SocketOpts::default();
        assert_eq!(opts.active, ActiveMode::Passive);
        assert_eq!(opts.packet, PacketMode::Raw);
    }

    /// Outcomes read from BEAM (OTP 27) running `inet:setopts(S, [{active, N}])`
    /// and `inet:getopts(S, [active])` on a loopback socket.
    #[test]
    fn active_counts_follow_otp_counter_rules() {
        use ActiveMode::{Active, Counted, Once, Passive};
        let counting = |count| (Counted, count);
        // (state before, request, state after and whether {tcp_passive, S} is owed)
        type Outcome = Result<(ActiveMode, u16, bool), ()>;
        let cases: [((ActiveMode, u16), ActiveRequest, Outcome); 16] = [
            (
                (Passive, 0),
                ActiveRequest::Count(3),
                Ok((Counted, 3, false)),
            ),
            (
                counting(3),
                ActiveRequest::Count(2),
                Ok((Counted, 5, false)),
            ),
            (
                counting(5),
                ActiveRequest::Count(-1),
                Ok((Counted, 4, false)),
            ),
            (
                counting(4),
                ActiveRequest::Count(0),
                Ok((Counted, 4, false)),
            ),
            (
                counting(4),
                ActiveRequest::Count(-5),
                Ok((Passive, 0, true)),
            ),
            (
                counting(3),
                ActiveRequest::Count(-3),
                Ok((Passive, 0, true)),
            ),
            (
                (Passive, 0),
                ActiveRequest::Count(0),
                Ok((Passive, 0, true)),
            ),
            (
                (Passive, 0),
                ActiveRequest::Count(-1),
                Ok((Passive, 0, true)),
            ),
            ((Active, 0), ActiveRequest::Count(0), Ok((Passive, 0, true))),
            (
                (Active, 0),
                ActiveRequest::Count(5),
                Ok((Counted, 5, false)),
            ),
            ((Once, 0), ActiveRequest::Count(5), Ok((Counted, 5, false))),
            (counting(32767), ActiveRequest::Count(1), Err(())),
            (
                counting(32767),
                ActiveRequest::Count(-32768),
                Ok((Passive, 0, true)),
            ),
            ((Passive, 0), ActiveRequest::Count(32768), Err(())),
            ((Passive, 0), ActiveRequest::Count(-32769), Err(())),
            (
                counting(3),
                ActiveRequest::Mode(Active),
                Ok((Active, 0, false)),
            ),
        ];
        for ((mode, count), request, expected) in cases {
            let got = resolve_active(mode, count, &[request])
                .map(|state| (state.mode, state.count, state.notices > 0));
            assert_eq!(got, expected, "{mode:?} {count} then {request:?}");
        }
    }

    /// Outcomes read from BEAM (OTP 27 and 29) for lists of `{active, X}`
    /// options set on a passive socket.
    #[test]
    fn a_list_of_active_options_applies_last_to_first() {
        use ActiveMode::{Active, Counted, Once, Passive};
        let count = ActiveRequest::Count;
        let mode = ActiveRequest::Mode;
        // (options, mode, credits, tcp_passive owed)
        let cases = [
            (vec![count(2), count(3)], Ok((Counted, 5, false))),
            (vec![count(2), count(-1), count(5)], Ok((Counted, 6, false))),
            (vec![count(2), count(-2)], Ok((Counted, 2, true))),
            (vec![count(-2), count(2)], Ok((Passive, 0, true))),
            (vec![count(0), count(3)], Ok((Counted, 3, false))),
            (vec![count(4), mode(Active)], Ok((Counted, 4, false))),
            (vec![count(3), mode(Passive)], Ok((Counted, 3, false))),
            (vec![mode(Active), count(3)], Ok((Active, 0, false))),
            (vec![mode(Once), count(3)], Ok((Once, 0, false))),
            (vec![mode(Active), count(100_000)], Err(())),
            (vec![count(32767), count(1)], Err(())),
            (vec![count(i64::MAX)], Err(())),
            (vec![mode(Once), mode(Active)], Ok((Once, 0, false))),
            (vec![mode(Active), mode(Once)], Ok((Active, 0, false))),
            (vec![mode(Active), mode(Passive)], Ok((Active, 0, false))),
            (vec![mode(Passive), mode(Active)], Ok((Passive, 0, false))),
            (
                vec![mode(Passive), mode(Once), mode(Active)],
                Ok((Passive, 0, false)),
            ),
        ];
        for (requests, expected) in cases {
            let got = resolve_active(Passive, 0, &requests)
                .map(|state| (state.mode, state.count, state.notices > 0));
            assert_eq!(got, expected, "{requests:?}");
        }
    }

    /// OTP 29 sends one `{tcp_passive, S}` for each entry that runs a count out.
    #[test]
    fn every_list_entry_that_runs_out_owes_its_own_notice() {
        let zero = ActiveRequest::Count(0);
        let state = resolve_active(ActiveMode::Passive, 0, &[zero, zero]).unwrap();
        assert_eq!(
            (state.mode, state.count, state.notices),
            (ActiveMode::Passive, 0, 2)
        );
        let state = resolve_active(
            ActiveMode::Passive,
            0,
            &[ActiveRequest::Count(2), ActiveRequest::Count(-2)],
        )
        .unwrap();
        assert_eq!(
            (state.mode, state.count, state.notices),
            (ActiveMode::Counted, 2, 1)
        );
    }

    /// A boxed integer reaches the resolver as `i64::MAX`; with credits already
    /// held it must be refused, not overflow the running sum.
    #[test]
    fn a_boxed_count_is_refused_on_a_socket_holding_credits() {
        assert!(resolve_active(ActiveMode::Counted, 5, &[ActiveRequest::Count(i64::MAX)]).is_err());
    }

    #[test]
    fn delivered_messages_use_up_a_count_and_then_notify_once() {
        let mut opts = SocketOpts {
            active: ActiveMode::Counted,
            active_count: 2,
            ..SocketOpts::default()
        };
        assert!(!account_delivered(&mut opts, 1));
        assert_eq!((opts.active, opts.active_count), (ActiveMode::Counted, 1));
        #[cfg(mio_supported)]
        assert_eq!(packet_limit(opts.active, opts.active_count), 1);
        assert!(account_delivered(&mut opts, 1));
        assert_eq!((opts.active, opts.active_count), (ActiveMode::Passive, 0));
        assert!(
            !account_delivered(&mut opts, 1),
            "a passive socket owes no second notice"
        );

        let mut once = SocketOpts {
            active: ActiveMode::Once,
            ..SocketOpts::default()
        };
        assert!(
            !account_delivered(&mut once, 1),
            "once never sends tcp_passive"
        );
        assert_eq!(once.active, ActiveMode::Passive);

        let mut always = SocketOpts {
            active: ActiveMode::Active,
            ..SocketOpts::default()
        };
        assert!(!account_delivered(&mut always, 100));
        assert_eq!(always.active, ActiveMode::Active);
    }

    fn local_test_entry() -> Arc<SocketEntry> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        #[cfg(mio_supported)]
        let listener = TcpListener::from_std(listener);
        SocketEntry::new(Socket::Listener(Arc::new(listener)))
    }

    #[test]
    fn exhausted_socket_generation_never_reenters_free_list() {
        let max_generation = (crate::term::SMALL_INT_MAX as u64 >> 32) as u32;
        let entry = local_test_entry();
        let mut registry = Registry::new();
        registry.slots.push(Slot::Occupied {
            generation: max_generation,
            entry: entry.clone(),
        });
        let old = encode_handle(0, max_generation);
        assert!(registry.remove(old).is_some());
        let new = registry.insert(entry).unwrap();
        assert!(
            new.as_raw() <= crate::term::SMALL_INT_MAX as u64,
            "replacement must fit a positive small integer"
        );
        assert_ne!(decode_handle(new).0, 0, "exhausted slot must be retired");
        assert!(registry.get(old).is_none());
        assert!(registry.remove(old).is_none());
    }

    #[test]
    fn socket_handle_domain_and_term_roundtrip() {
        assert_eq!(
            std::mem::size_of::<SocketHandle>(),
            std::mem::size_of::<u64>()
        );
        assert_eq!(
            std::mem::align_of::<SocketHandle>(),
            std::mem::align_of::<u64>()
        );
        for raw in [
            0,
            1,
            u32::MAX as u64,
            u64::MAX,
            (SocketHandle::MAX_GENERATION as u64 + 1) << 32,
            (1 << 32) | FREE_SENTINEL as u64,
        ] {
            assert!(SocketHandle::try_from_raw(raw).is_none(), "{raw}");
        }
        for (index, generation) in [
            (0, 1),
            (SocketHandle::MAX_INDEX, SocketHandle::MAX_GENERATION),
        ] {
            let handle = encode_handle(index, generation);
            assert!(handle.as_raw() <= crate::term::SMALL_INT_MAX as u64);
            assert_eq!(SocketHandle::from_term(handle.to_term()), Some(handle));
        }
        assert!(SocketHandle::from_term(crate::term::ErlTerm::small_int(-1)).is_none());
        assert!(SocketHandle::from_term(crate::term::ErlTerm::nil()).is_none());
        assert_eq!(
            vacant_index(SocketHandle::MAX_INDEX as usize).unwrap(),
            SocketHandle::MAX_INDEX
        );
        assert!(vacant_index(SocketHandle::MAX_INDEX as usize + 1).is_err());
    }

    #[test]
    fn final_socket_generation_is_usable_once_then_retired() {
        let entry = local_test_entry();
        let mut registry = Registry::new();
        registry.slots.push(Slot::Vacant {
            next_free: FREE_SENTINEL,
            last_generation: SocketHandle::MAX_GENERATION - 1,
        });
        registry.free_head = 0;
        let final_handle = registry.insert(entry.clone()).unwrap();
        assert_eq!(
            decode_handle(final_handle),
            (0, SocketHandle::MAX_GENERATION)
        );
        assert!(registry.get(final_handle).is_some());
        assert!(registry.remove(final_handle).is_some());
        for _ in 0..4 {
            let handle = registry.insert(entry.clone()).unwrap();
            assert_ne!(decode_handle(handle).0, 0);
            assert!(registry.get(final_handle).is_none());
            assert!(registry.remove(final_handle).is_none());
            assert!(registry.remove(handle).is_some());
        }
    }

    #[test]
    fn retiring_socket_preserves_other_free_slots_and_releases_owner() {
        let entry = local_test_entry();
        let weak = Arc::downgrade(&entry);
        let mut registry = Registry::new();
        registry.slots.push(Slot::Occupied {
            generation: SocketHandle::MAX_GENERATION,
            entry,
        });
        registry.slots.push(Slot::Vacant {
            next_free: FREE_SENTINEL,
            last_generation: 2,
        });
        registry.free_head = 1;
        let retired = encode_handle(0, SocketHandle::MAX_GENERATION);
        drop(registry.remove(retired).unwrap());
        assert!(
            weak.upgrade().is_none(),
            "retired slot must not retain the socket owner"
        );
        assert_eq!(registry.free_head, 1);
        let next = registry.insert(local_test_entry()).unwrap();
        assert_eq!(decode_handle(next), (1, 3));
        assert_eq!(
            registry
                .iter()
                .map(|(handle, _)| handle)
                .collect::<Vec<_>>(),
            vec![next]
        );
    }

    #[test]
    fn handle_encoding_roundtrips() {
        for &(idx, gen) in &[
            (0u32, 1u32),
            (1, 1),
            (12345, 42),
            (SocketHandle::MAX_INDEX, SocketHandle::MAX_GENERATION),
        ] {
            let h = encode_handle(idx, gen);
            let (i2, g2) = decode_handle(h);
            assert_eq!((idx, gen), (i2, g2));
        }
    }

    #[test]
    fn valid_handle_is_never_zero() {
        if isolate_socket_test("socket::tests::valid_handle_is_never_zero") {
            return;
        }
        // Slot 0 + generation 0 would encode to the all-zeros sentinel
        // handle, which callers sometimes treat as "no handle". The
        // invariant is that `insert` never yields that encoding — the
        // very first insert starts generation at 1, not 0.
        let (listener, _stream, _port) = make_test_pair();
        #[cfg(mio_supported)]
        let listener = mio::net::TcpListener::from_std(listener);
        let h = register(Socket::Listener(Arc::new(listener))).unwrap();
        assert_ne!(h.as_raw(), 0, "handle 0 must never be valid");
        assert!(remove(h));
    }

    #[test]
    fn stale_handle_after_reuse_returns_none() {
        if isolate_socket_test("socket::tests::stale_handle_after_reuse_returns_none") {
            return;
        }
        let (l1, s1, _p1) = make_test_pair();
        #[cfg(mio_supported)]
        let s1 = {
            s1.set_nonblocking(true).unwrap();
            mio::net::TcpStream::from_std(s1)
        };
        let h_old = register(Socket::Stream(Arc::new(s1))).unwrap();
        drop(l1);
        assert!(remove(h_old));
        assert!(
            get_entry(h_old).is_none(),
            "removed handle must not resolve"
        );

        let (l2, s2, _p2) = make_test_pair();
        #[cfg(mio_supported)]
        let s2 = {
            s2.set_nonblocking(true).unwrap();
            mio::net::TcpStream::from_std(s2)
        };
        let h_new = register(Socket::Stream(Arc::new(s2))).unwrap();
        drop(l2);
        assert_eq!(
            decode_handle(h_old).0,
            decode_handle(h_new).0,
            "expected slot reuse"
        );
        assert_ne!(h_old, h_new, "reused slot must get a fresh generation");
        assert!(get_entry(h_new).is_some());
        assert!(get_entry(h_old).is_none(), "stale handle must still fail");
        assert!(remove(h_new));
    }

    #[test]
    fn passive_line_preserves_binary_body_for_raw_recv() {
        if isolate_socket_test("socket::tests::passive_line_preserves_binary_body_for_raw_recv") {
            return;
        }
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        client
            .write_all(b"VALUE cfg 0 6\r\n\x01\x00\n\xff\x02\x03\r\n")
            .unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();

        #[cfg(mio_supported)]
        let server = mio::net::TcpStream::from_std(server);
        let handle = register(Socket::Stream(Arc::new(server))).unwrap();
        // Line framing must leave the following binary body for a raw exact read.
        #[cfg(mio_supported)]
        let header = try_receive(
            handle,
            tcp::ReceiveKind::Line,
            &mut Vec::new(),
            None,
            false,
            tcp::ReadPath::Inline,
        )
        .unwrap();
        #[cfg(windows)]
        let header = receive_waiting(handle, tcp::ReceiveKind::Line, None, false);
        let body = read_test_stream(handle, 8);
        assert!(remove(handle));

        let crate::process::IoResult::OkBytes(header) = header else {
            panic!("expected a complete header");
        };
        assert_eq!(header, b"VALUE cfg 0 6\r\n");
        assert!(
            matches!(body, crate::process::IoResult::OkBytes(bytes) if bytes == b"\x01\x00\n\xff\x02\x03\r\n")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_passive_line_deadline_is_independent_of_socket_timeout() {
        if isolate_socket_test(
            "socket::tests::windows_passive_line_deadline_is_independent_of_socket_timeout",
        ) {
            return;
        }
        use std::io::Write;
        use std::time::{Duration, Instant};

        let (listener, mut peer, _) = make_test_pair();
        let (stream, _) = listener.accept().unwrap();
        let stream = Arc::new(stream);
        let shared_timeout = Duration::from_millis(40);
        stream.set_read_timeout(Some(shared_timeout)).unwrap();
        let handle = register(Socket::Stream(Arc::clone(&stream))).unwrap();
        let deadline = Instant::now() + Duration::from_millis(250);
        let result = receive_waiting(handle, tcp::ReceiveKind::Line, Some(deadline), false);
        let time_reached = Instant::now() >= deadline;
        let timeout_after_idle = stream.read_timeout().unwrap();

        let command = b"QUIT\r\n";
        peer.write_all(command).unwrap();
        let line = receive_waiting(
            handle,
            tcp::ReceiveKind::Line,
            Some(Instant::now() + Duration::from_secs(2)),
            false,
        );
        let timeout_after_line = stream.read_timeout().unwrap();
        assert!(remove(handle));

        assert!(matches!(result, crate::process::IoResult::Timeout));
        assert!(time_reached, "line read expired before its own deadline");
        assert_eq!(timeout_after_idle, Some(shared_timeout));
        assert!(matches!(line, crate::process::IoResult::OkBytes(bytes) if bytes == command));
        assert_eq!(timeout_after_line, Some(shared_timeout));
    }

    #[cfg(windows)]
    #[test]
    fn windows_passive_deadline_includes_reader_contention() {
        const TEST: &str = "socket::tests::windows_passive_deadline_includes_reader_contention";
        if isolate_socket_test(TEST) {
            return;
        }
        use crate::process::{IoResult, ProcessId};
        use std::time::{Duration, Instant};

        let (listener, _peer, _) = make_test_pair();
        let (stream, _) = listener.accept().unwrap();
        let handle = register(Socket::Stream(Arc::new(stream))).unwrap();
        let entry = get_entry(handle).unwrap();
        let idle = ProcessId::new(69_999);
        let parked = receive(handle, idle, tcp::ReceiveKind::Available, None, false);
        let idle_parked = parked.is_none() && entry.opts.lock().windows_parked == 1;
        let cases = [
            (0, PacketMode::Raw, true),
            (0, PacketMode::Raw, false),
            (8, PacketMode::Raw, false),
            (0, PacketMode::Line, false),
        ];
        // The competing receives end on their own deadlines, before the close
        // that frees the idle one.
        let readings: Vec<_> = cases
            .into_iter()
            .map(|(length, packet, poll)| {
                let deadline = Instant::now() + Duration::from_millis(if poll { 0 } else { 40 });
                let result = receive_waiting(
                    handle,
                    tcp::ReceiveKind::new(length, packet),
                    Some(deadline),
                    poll,
                );
                (
                    result,
                    Instant::now() >= deadline,
                    Instant::now() < deadline + Duration::from_secs(2),
                )
            })
            .collect();
        let removed = remove(handle);
        let end = Instant::now() + Duration::from_secs(5);
        let idle_result = loop {
            if let Some(result) = crate::readiness::result(idle) {
                break result;
            }
            assert!(Instant::now() < end, "close did not end the idle receive");
            std::thread::sleep(Duration::from_millis(1));
        };

        assert!(idle_parked, "the idle receive did not park");
        assert!(removed);
        assert!(matches!(idle_result, IoResult::Closed), "{idle_result:?}");
        for ((length, packet, poll), (result, deadline_reached, in_time)) in
            cases.into_iter().zip(readings)
        {
            assert!(
                matches!(result, IoResult::Timeout),
                "{length} {packet:?} {poll}: {result:?}"
            );
            assert!(
                deadline_reached,
                "{length} {packet:?} {poll} returned early"
            );
            assert!(in_time, "{length} {packet:?} {poll} outlived its deadline");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_passive_poll_reads_active_line_prefix() {
        const TEST: &str = "socket::tests::windows_passive_poll_reads_active_line_prefix";
        if isolate_socket_test(TEST) {
            return;
        }
        use crate::process::{IoResult, ProcessId};
        use std::io::Write;
        use std::os::windows::io::AsRawSocket;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::Networking::WinSock::{ioctlsocket, FIONREAD};

        let (listener, mut peer, _) = make_test_pair();
        let (stream, _) = listener.accept().unwrap();
        let stream = Arc::new(stream);
        let handle = register(Socket::Stream(Arc::clone(&stream))).unwrap();
        let prefix = b"VALUE session";
        peer.write_all(prefix).unwrap();

        // Observe the prefix enter and leave the kernel queue. A poll of
        // bytes still in the kernel would not exercise the active handoff.
        let queued = || {
            let mut available = 0;
            let rc =
                unsafe { ioctlsocket(stream.as_raw_socket() as usize, FIONREAD, &mut available) };
            assert_eq!(rc, 0, "FIONREAD failed");
            available as usize
        };
        let wait_until = |count| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while queued() != count && Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert_eq!(queued(), count, "unexpected kernel receive queue length");
        };
        wait_until(prefix.len());
        let pid = ProcessId::new(1);
        let (tx, rx) = std::sync::mpsc::channel();
        windows::set_options(
            handle,
            pid,
            &[ActiveMode::Active.into()],
            Some(PacketMode::Line),
            &[],
            move |_, _| {
                let _ = tx.send(());
            },
        )
        .unwrap();
        wait_until(0);
        windows::set_options(
            handle,
            pid,
            &[ActiveMode::Passive.into()],
            Some(PacketMode::Raw),
            &[],
            |_, _| {},
        )
        .unwrap();
        let result = receive(
            handle,
            ProcessId::new(69_998),
            tcp::ReceiveKind::Exact(prefix.len()),
            Some(Instant::now()),
            true,
        )
        .expect("a poll finishes at once");
        assert!(remove(handle));
        assert!(
            matches!(&result, IoResult::OkBytes(bytes) if bytes == prefix),
            "first passive poll: {result:?}"
        );
        assert!(
            rx.try_recv().is_err(),
            "the unfinished line was delivered as an active message"
        );
    }

    /// A passive receive's result once it has ended, waiting up to two
    /// seconds for a parked one.
    #[cfg(windows)]
    fn ended(pid: crate::process::ProcessId) -> Option<crate::process::IoResult> {
        use std::time::{Duration, Instant};
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(result) = crate::readiness::result(pid) {
                return Some(result);
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_timed_out_parked_exact_receive_keeps_its_prefix() {
        const TEST: &str = "socket::tests::windows_timed_out_parked_exact_receive_keeps_its_prefix";
        if isolate_socket_test(TEST) {
            return;
        }
        use crate::process::{IoResult, ProcessId};
        use std::io::Write;
        use std::time::{Duration, Instant};

        // An exact receive that times out leaves the bytes it read for the
        // next receive, as the Unix reactor's does: here the parked receive
        // has taken the prefix out of the kernel's queue when it times out.
        let (listener, mut peer, _) = make_test_pair();
        let (stream, _) = listener.accept().unwrap();
        let handle = register(Socket::Stream(Arc::new(stream))).unwrap();
        let received = || {
            get_entry(handle)
                .unwrap()
                .stats
                .recv_oct
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        let expected = b"STATUS\r\n";
        let (prefix, suffix) = expected.split_at(b"STAT".len());
        let pid = ProcessId::new(69_997);
        let deadline = Instant::now() + Duration::from_millis(500);
        let parked = receive(
            handle,
            pid,
            tcp::ReceiveKind::Exact(expected.len()),
            Some(deadline),
            false,
        );
        peer.write_all(prefix).unwrap();
        let taken_by = Instant::now() + Duration::from_secs(2);
        while received() < prefix.len() as u64 && Instant::now() < taken_by {
            std::thread::yield_now();
        }
        let taken_while_parked =
            received() == prefix.len() as u64 && crate::readiness::result(pid).is_none();
        let first = ended(pid);
        peer.write_all(suffix).unwrap();
        let next = receive_waiting(
            handle,
            tcp::ReceiveKind::Exact(expected.len()),
            Some(Instant::now() + Duration::from_secs(2)),
            false,
        );
        assert!(remove(handle));

        assert!(parked.is_none(), "the receive did not park");
        assert!(
            taken_while_parked,
            "the parked receive did not take the prefix before its deadline"
        );
        assert!(matches!(first, Some(IoResult::Timeout)), "{first:?}");
        assert!(
            matches!(&next, IoResult::OkBytes(bytes) if bytes == expected),
            "{next:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_finished_parked_receive_lets_a_zero_timeout_receive_read_at_once() {
        const TEST: &str = "socket::tests::windows_finished_parked_receive_lets_a_zero_timeout_receive_read_at_once";
        if isolate_socket_test(TEST) {
            return;
        }
        use crate::process::{IoResult, ProcessId};
        use std::io::Write;
        use std::time::Instant;

        // A process woken with its parked receive's result can poll the bytes
        // queued behind it at once: the finished receive no longer holds its
        // place in front of them.
        let (listener, mut peer, _) = make_test_pair();
        let (stream, _) = listener.accept().unwrap();
        let handle = register(Socket::Stream(Arc::new(stream))).unwrap();
        let pid = ProcessId::new(69_993);
        let parked = receive(handle, pid, tcp::ReceiveKind::Exact(4), None, false);
        peer.write_all(b"ABCDEFGH").unwrap();
        let first = ended(pid);
        let next = receive(
            handle,
            pid,
            tcp::ReceiveKind::Exact(4),
            Some(Instant::now()),
            true,
        );
        assert!(remove(handle));

        assert!(parked.is_none(), "the receive did not park");
        assert!(
            matches!(&first, Some(IoResult::OkBytes(bytes)) if bytes == b"ABCD"),
            "{first:?}"
        );
        assert!(
            matches!(&next, Some(IoResult::OkBytes(bytes)) if bytes == b"EFGH"),
            "{next:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_large_parked_exact_receive_keeps_every_byte_in_order() {
        const TEST: &str =
            "socket::tests::windows_large_parked_exact_receive_keeps_every_byte_in_order";
        if isolate_socket_test(TEST) {
            return;
        }
        use crate::process::IoResult;
        use std::io::Write;
        use std::time::{Duration, Instant};

        // The readiness thread reads a large exact receive over several of
        // its turns; the receive must still end with every byte in order.
        let (listener, mut peer, _) = make_test_pair();
        let (stream, _) = listener.accept().unwrap();
        let handle = register(Socket::Stream(Arc::new(stream))).unwrap();
        let sent: Vec<u8> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
        let writer = {
            let sent = sent.clone();
            std::thread::spawn(move || peer.write_all(&sent).map(|()| peer))
        };
        let received = receive_waiting(
            handle,
            tcp::ReceiveKind::Exact(sent.len()),
            Some(Instant::now() + Duration::from_secs(5)),
            false,
        );
        let _peer = writer.join().unwrap().unwrap();
        assert!(remove(handle));

        let IoResult::OkBytes(received) = received else {
            panic!("the receive did not finish: {received:?}");
        };
        assert!(
            received == sent,
            "the bytes arrived changed or out of order"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_read_shutdown_closes_parked_and_later_receives() {
        const TEST: &str = "socket::tests::windows_read_shutdown_closes_parked_and_later_receives";
        if isolate_socket_test(TEST) {
            return;
        }
        use crate::process::{IoResult, ProcessId};
        use std::time::{Duration, Instant};

        // A receive after `shutdown(Socket, read)` ends as closed, and so does
        // one already waiting, as when it waited on a worker.
        let (listener, _peer, _) = make_test_pair();
        let (stream, _) = listener.accept().unwrap();
        let handle = register(Socket::Stream(Arc::new(stream))).unwrap();
        // Without exit_on_close the end leaves the socket open, so the later
        // receive meets the shut read side rather than a closed socket.
        with_entry_opts(handle, |opts| opts.exit_on_close = false);
        let pid = ProcessId::new(69_996);
        let parked = receive(handle, pid, tcp::ReceiveKind::Available, None, false);
        shutdown(handle, std::net::Shutdown::Read).unwrap();
        let waiting = ended(pid);
        let later = receive_waiting(
            handle,
            tcp::ReceiveKind::Exact(4),
            Some(Instant::now() + Duration::from_secs(1)),
            false,
        );
        assert!(remove(handle));

        assert!(parked.is_none(), "the receive did not park");
        assert!(matches!(waiting, Some(IoResult::Closed)), "{waiting:?}");
        assert!(matches!(later, IoResult::Closed), "{later:?}");
    }

    // ---------------------------------------------------------------
    // Registry operations
    // ---------------------------------------------------------------

    #[test]
    fn register_and_remove_stream() {
        if isolate_socket_test("socket::tests::register_and_remove_stream") {
            return;
        }
        let (_listener, stream, _port) = make_test_pair();

        #[cfg(mio_supported)]
        let stream = {
            stream.set_nonblocking(true).unwrap();
            mio::net::TcpStream::from_std(stream)
        };

        let handle = register(Socket::Stream(Arc::new(stream))).unwrap();
        assert!(handle.as_raw() > 0, "handle should be non-zero");
        assert!(remove(handle));
        assert!(!remove(handle));
    }

    #[test]
    fn register_listener() {
        // Use std::net directly and register manually to avoid races
        // with concurrent scheduler tests calling shutdown_all().
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();

        #[cfg(mio_supported)]
        let listener = TcpListener::from_std(std_listener);
        #[cfg(windows)]
        let listener = std_listener;

        let handle = register(Socket::Listener(Arc::new(listener))).unwrap();
        assert!(handle.as_raw() > 0);
        // Don't assert remove() returns true — a concurrent scheduler test
        // may call shutdown_all() which removes the handle first.
        let _ = remove(handle);
    }

    #[test]
    fn remove_nonexistent_handle() {
        assert!(!remove(encode_handle(SocketHandle::MAX_INDEX, 1)));
    }

    // ---------------------------------------------------------------
    // listen() on ephemeral port
    // ---------------------------------------------------------------

    #[test]
    fn listen_on_port_zero() {
        if isolate_socket_test("socket::tests::listen_on_port_zero") {
            return;
        }
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();

        #[cfg(mio_supported)]
        let listener = TcpListener::from_std(std_listener);
        #[cfg(windows)]
        let listener = std_listener;

        let handle = register(Socket::Listener(Arc::new(listener))).unwrap();
        assert!(handle.as_raw() > 0);
        assert!(remove(handle));
    }

    // ---------------------------------------------------------------
    // Error cases
    // ---------------------------------------------------------------

    #[test]
    fn recv_invalid_handle() {
        let result = recv_into(encode_handle(SocketHandle::MAX_INDEX, 1), &mut [0; 1]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn send_invalid_handle() {
        let handle = encode_handle(SocketHandle::MAX_INDEX, 1);
        let result = start_send(handle, b"hello".to_vec(), |_, _, _, _| ());
        assert!(
            matches!(result, SendStart::Done(crate::process::IoResult::Err(error)) if error.kind() == io::ErrorKind::NotFound)
        );
    }

    #[test]
    fn accept_invalid_handle() {
        let result = try_accept(encode_handle(SocketHandle::MAX_INDEX, 1));
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn accept_on_stream_handle_fails() {
        let (_listener, stream, _port) = make_test_pair();

        #[cfg(mio_supported)]
        let stream = {
            stream.set_nonblocking(true).unwrap();
            mio::net::TcpStream::from_std(stream)
        };

        let handle = register(Socket::Stream(Arc::new(stream))).unwrap();
        let result = try_accept(handle);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
        remove(handle);
    }

    // ---------------------------------------------------------------
    // Roundtrip: listen → accept → send → recv
    // ---------------------------------------------------------------

    /// Retry a non-blocking operation until it succeeds or a timeout.
    fn retry_until_ok<T, F: FnMut() -> io::Result<T>>(mut f: F) -> io::Result<T> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match f() {
                Ok(v) => return Ok(v),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return Err(e);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => return Err(e),
            }
        }
    }

    #[test]
    fn listen_accept_send_recv_roundtrip() {
        if isolate_socket_test("socket::tests::listen_accept_send_recv_roundtrip") {
            return;
        }
        // Use std::net sockets directly to avoid interference from
        // concurrent scheduler tests calling shutdown_all() on the
        // global socket registry. Tests register/accept/remove via the
        // registry but performs I/O via std::net directly.
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = std_listener.local_addr().unwrap().port();
        std_listener.set_nonblocking(true).unwrap();

        // Connect a client via std (completely outside the registry)
        let mut client_std = std::net::TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();

        // Accept via std (also outside the registry)
        let server_std = retry_until_ok(|| std_listener.accept().map(|(s, _)| s)).unwrap();
        server_std.set_nonblocking(true).unwrap();

        // Send from client, recv on server — all via std::net.
        use std::io::{Read, Write};
        client_std.write_all(b"hello").unwrap();
        let data = retry_until_ok(|| {
            let mut buf = vec![0u8; 4096];
            let n = (&server_std).read(&mut buf)?;
            buf.truncate(n);
            Ok(buf)
        })
        .unwrap();
        assert_eq!(&data, b"hello");

        // Verify registry functions work by registering then removing.
        #[cfg(mio_supported)]
        let listener = TcpListener::from_std(std_listener);
        #[cfg(windows)]
        let listener = std_listener;
        let listener_handle = register(Socket::Listener(Arc::new(listener))).unwrap();
        assert!(listener_handle.as_raw() > 0);
        assert!(remove(listener_handle));
    }

    // ---------------------------------------------------------------
    // remove_all_for_pid
    // ---------------------------------------------------------------

    #[test]
    fn remove_all_for_pid_cleans_owned_sockets() {
        if isolate_socket_test("socket::tests::remove_all_for_pid_cleans_owned_sockets") {
            return;
        }
        let pid = 42u64;
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = std_listener.local_addr().unwrap().port();
        std_listener.set_nonblocking(true).unwrap();

        // Create 3 client connections + accept them via std::net
        let _c1 = std::net::TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        let (a1, _) = retry_until_ok(|| std_listener.accept()).unwrap();
        let _c2 = std::net::TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        let (a2, _) = retry_until_ok(|| std_listener.accept()).unwrap();
        let _c3 = std::net::TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        let (a3, _) = retry_until_ok(|| std_listener.accept()).unwrap();

        // Register the listener and accepted streams in the registry.
        #[cfg(mio_supported)]
        let listener = TcpListener::from_std(std_listener);
        #[cfg(windows)]
        let listener = std_listener;
        let listener_handle = register(Socket::Listener(Arc::new(listener))).unwrap();
        set_controlling_pid(listener_handle, crate::process::ProcessId::new(pid));

        #[cfg(mio_supported)]
        let a1 = {
            a1.set_nonblocking(true).unwrap();
            mio::net::TcpStream::from_std(a1)
        };
        let h1 = register(Socket::Stream(Arc::new(a1))).unwrap();
        set_controlling_pid(h1, crate::process::ProcessId::new(pid));

        #[cfg(mio_supported)]
        let a2 = {
            a2.set_nonblocking(true).unwrap();
            mio::net::TcpStream::from_std(a2)
        };
        let h2 = register(Socket::Stream(Arc::new(a2))).unwrap();
        set_controlling_pid(h2, crate::process::ProcessId::new(pid));

        #[cfg(mio_supported)]
        let a3 = {
            a3.set_nonblocking(true).unwrap();
            mio::net::TcpStream::from_std(a3)
        };
        let h3 = register(Socket::Stream(Arc::new(a3))).unwrap();
        set_controlling_pid(h3, crate::process::ProcessId::new(99)); // Different pid — should survive

        // Remove all sockets owned by pid 42
        remove_all_for_pid(crate::process::ProcessId::new(pid));

        // pid 42 sockets should be gone
        assert!(get_opts(listener_handle).is_none());
        assert!(get_opts(h1).is_none());
        assert!(get_opts(h2).is_none());
        // pid 99 socket should survive
        assert!(get_opts(h3).is_some());

        remove(h3);
    }

    #[test]
    fn remove_all_for_pid_noop_when_no_sockets() {
        remove_all_for_pid(crate::process::ProcessId::new(999_999));
    }

    // ---------------------------------------------------------------
    // Regression: remove() must send TCP FIN even with outstanding Arc refs
    // ---------------------------------------------------------------

    #[test]
    fn remove_sends_fin_with_outstanding_arc_ref() {
        if isolate_socket_test("socket::tests::remove_sends_fin_with_outstanding_arc_ref") {
            return;
        }
        use std::io::Read;

        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = std_listener.local_addr().unwrap().port();
        std_listener.set_nonblocking(true).unwrap();

        // Client connects
        let mut client = std::net::TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        client.set_nonblocking(false).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();

        // Server accepts
        let (server, _) = retry_until_ok(|| std_listener.accept()).unwrap();
        server.set_nonblocking(true).unwrap();

        // Register the server-side stream
        #[cfg(mio_supported)]
        let mio_stream = mio::net::TcpStream::from_std(server);
        #[cfg(windows)]
        let mio_stream = server;

        let handle = register(Socket::Stream(Arc::new(mio_stream))).unwrap();

        // Keep the entry alive so dropping the last Arc cannot send the FIN.
        let _extra_ref = get_entry(handle).expect("registered stream must still exist");
        assert!(remove(handle));

        // The client should see the connection close (read returns 0 bytes or error)
        let mut buf = [0u8; 64];
        let result = client.read(&mut buf);
        match result {
            Ok(0) => {} // EOF — connection closed, this is the expected case
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {} // Also acceptable
            other => panic!("expected EOF or ConnectionReset, got {:?}", other),
        }
    }
}
