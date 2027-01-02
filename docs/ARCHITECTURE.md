# nera — Architecture

## Vision

**nera** is an Erlang-to-native compiler written entirely in Rust. Both the compiler itself and the programs it produces are **standalone single binaries**:

- **The compiler** (`nera`) — a single Rust binary with no dependency on LLVM, GCC toolchain, or the Erlang VM. Built with `cargo build`, it only requires the system linker (`cc`) at compile time.
- **Compiled programs** — each `.erl` file becomes a self-contained native executable with the runtime statically linked in. No Erlang VM, no BEAM files, no shared libraries needed at run time.

It works like Go: one source file in, one native executable out.

The compiler embeds a lightweight Erlang runtime written in Rust, providing:
- Erlang-style lightweight processes with per-process heap isolation
- Work-stealing scheduler with reduction counting and back-edge yield checks
- Per-process garbage collection (no global stop-the-world pauses)
- Lock-free deep-copy message passing between process heaps
- Event-driven I/O via mio reactor (epoll/kqueue)
- ETS tables with mmap-backed region pools
- Timer wheel for `receive...after` and `timer:send_after`

---

## Current Status

**Working compiler** — compiles multi-module Erlang programs to native binaries with full concurrency support.

```
$ nera examples/ping_pong.erl -o ping_pong
$ ./ping_pong
```

- **600 unit tests** across 5 crates + **220 end-to-end tests** in `tests/`
- Benchmarked against BEAM OTP 28 (see Benchmarks section)
- Tested on macOS arm64 (Apple Silicon) and Linux x86_64
- Standard library: 7 Erlang modules auto-compiled with user code

---

## Architecture Overview

```
                    ┌─────────────┐
                    │  .erl files │
                    └──────┬──────┘
                           │
                    ┌──────▼──────┐
                    │   Parser    │  nera-syntax
                    │ (logos +    │  Lexer → AST with atom interning
                    │  Pratt RD)  │  Preprocessor (-define, -ifdef, -include)
                    └──────┬──────┘
                           │ AST
                    ┌──────▼──────┐
                    │  IR Lowering│  nera-ir
                    │  + Pattern  │  AST → mutable-register IR
                    │  Compiler   │  Pattern match decision trees (Maranget)
                    │  + Warnings │  Static analysis passes
                    └──────┬──────┘
                           │ IR (BasicBlocks + Terminators)
                    ┌──────▼──────┐
                    │  Cranelift  │  nera-codegen
                    │  Code Gen   │  IR → native object files
                    │  + Linker   │  Static link with runtime
                    └──────┬──────┘
                           │
              ┌────────────▼────────────┐
              │   Standalone Binary     │
              │  ┌────────────────────┐ │
              │  │  Compiled Erlang   │ │
              │  │  (native code)     │ │
              │  ├────────────────────┤ │
              │  │  nera-runtime      │ │  nera-runtime
              │  │  (statically linked│ │  Scheduler, processes,
              │  │   Rust runtime)    │ │  GC, message passing,
              │  │                    │ │  I/O reactor, ETS
              │  └────────────────────┘ │
              └─────────────────────────┘
```

The precise current representation and its verification limits are documented in
[the IR contract](IR_CONTRACT.md). Nera IR is not strict SSA; the Cranelift
frontend constructs SSA during native translation.

### Compilation Pipeline

```
nera file1.erl [file2.erl ...] -o binary [-e module:function] [--emit-ir] [--no-stdlib]

1. Discover   → Find stdlib .erl files, prepend to compilation list
2. Preprocess → Expand macros, -define, -ifdef, -include
3. Parse      → Source to AST with atom interning
4. Lower      → AST to mutable-register IR with pattern match compilation
5. Warnings   → Static analysis (unused vars/funs, shadowed vars, unreachable clauses)
6. Codegen    → IR to Cranelift IR → native object files (.o)
7. Link       → Static link objects + libnera_runtime.a → single binary
```

Entry point defaults to `main:start` and can be overridden with `-e module:function`.

---

## Crate Structure

```
nera/
├── Cargo.toml                         # Workspace root
├── crates/
│   ├── nera-lexer/                   # Shared tokens, literal escapes and lexing
│   ├── nera-syntax/                  # Parser + AST + Preprocessor
│   ├── nera-ir/                      # AST → IR lowering + pattern compiler + warnings
│   ├── nera-codegen/                 # IR → Cranelift → object files + linker
│   ├── nera-runtime/                 # Embedded runtime: terms, scheduler, GC, I/O, ETS
│   └── nera/                         # CLI driver binary
├── erlang/stdlib/                     # Standard library (Erlang source, auto-compiled)
├── examples/                          # Example .erl programs
├── tests/                             # End-to-end integration tests
├── benchmarks/                        # Performance benchmarks (nera vs BEAM)
├── scripts/                           # Distribution and install scripts
└── docs/                              # Documentation
```

| Crate          | Purpose                                                                                           | Key Dependencies                                                                           |
|----------------|---------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------|
| `nera-lexer`   | Shared Erlang tokens, literal escapes and lexing                                                | `logos`, `num-bigint`                                                                      |
| `nera-syntax`  | Lexer + recursive descent parser with Pratt operator precedence + preprocessor                    | `nera-lexer`, `logos`, `string-interner`                                                   |
| `nera-ir`      | AST-to-IR lowering, pattern match compilation (Maranget decision trees), static analysis warnings | `nera-syntax`                                                                              |
| `nera-codegen` | Cranelift code generation (x86_64 + arm64), object emission, static linking                       | `cranelift-*` (v0.116), `nera-ir`, `nera-runtime`                                          |
| `nera-runtime` | Lightweight Erlang runtime: tagged terms, scheduler, GC, BIFs, I/O reactor, ETS                   | `bumpalo`, `crossbeam-deque`, `crossbeam-queue`, `mio`, `parking_lot`, `tikv-jemallocator` |
| `nera`         | CLI driver: discover stdlib → parse → lower → codegen → link                                      | `clap`, `toml`, `serde`                                                                    |

### Crate Details

#### nera-lexer

```
src/
├── token.rs          # Shared token definitions
├── escape.rs         # Literal escape handling
└── lib.rs            # Shared lexer entry point
```

#### nera-syntax

```
src/
├── lib.rs
├── lexer.rs          # logos-based lexer
├── ast.rs            # AST node types (Expr, Pattern, Module, etc.)
├── parser.rs         # Recursive-descent parser with Pratt precedence
├── preproc.rs        # Preprocessor (-define, -ifdef, -include, macros)
├── span.rs           # Source span types
├── error.rs          # Parse/lex error types
└── source_map.rs     # Source file tracking
```

#### nera-ir

```
src/
├── lib.rs
├── ir.rs             # IR instruction set (IrModule, IrFunction, BasicBlock, Terminator)
├── pattern.rs        # Pattern compilation data structures (decision trees)
├── bif_table.rs      # Native BIF capability, FFI symbols and editor metadata
├── otp_auto_imports.rs # Versioned OTP language-name catalogue
├── resolution.rs     # Per-module import, local and suppression policy
├── display.rs        # IR pretty-printer
├── validate.rs       # Cross-module call resolution
├── verify/           # Read-only structural verifier
├── verify.rs         # Verifier API
├── passes/           # Ordered IR transformations (see IR_PASSES.md)
├── lower/
│   ├── mod.rs            # IrBuilder, lower_module, source-function pipeline handoff
│   ├── expr.rs           # Expression lowering
│   ├── closure.rs        # Closure capture/lowering
│   ├── exception.rs      # try/catch/raise lowering
│   ├── list_comp.rs      # List comprehension lowering (tail-recursive accumulator)
│   ├── pattern_lower.rs  # Pattern compilation to IR instructions
│   ├── record.rs         # Record desugaring to tuple operations
│   └── tests.rs
└── warnings/
    ├── mod.rs
    ├── ast_walkers.rs    # Generic AST traversal helpers
    ├── shadowed.rs       # Shadowed variable warnings
    ├── unreachable.rs    # Unreachable clause detection
    ├── unused_funcs.rs   # Unused function warnings
    ├── unused_vars.rs    # Unused variable warnings
    └── tests.rs
```

#### nera-codegen

```
src/
├── lib.rs
├── compiler.rs           # Module compiler (atom/function batch init, data sections)
├── builtins.rs           # BIF lowering dispatch
├── linker.rs             # Object file linking → native binary
├── term_layout.rs        # ErlTerm bit layout constants
└── func_translator/
    ├── mod.rs            # FuncTranslator entry point
    ├── atoms.rs          # Atom value emission
    ├── calls.rs          # call/tail-call/return_call emission
    ├── ffi_emit.rs       # FFI call emission helpers
    ├── instructions.rs   # Instruction-by-instruction codegen
    ├── liveness.rs       # Variable liveness analysis
    ├── resume.rs         # Yield/resume point codegen (YieldCheck, receive suspend)
    ├── signatures.rs     # Cranelift signature construction (Tail vs SystemV)
    ├── terminators.rs    # Block terminator codegen
    └── tests.rs
```

#### nera-runtime

Built as both a Rust library and a C static library (`staticlib`) for linking into compiled binaries. Uses jemalloc as the global allocator (non-Windows).

```
src/
├── lib.rs
├── term.rs           # 64-bit tagged pointer ErlTerm, BOXED_* tags
├── atom_table.rs     # Global interned atom table
├── heap.rs           # Per-process bumpalo arena, copying GC, binary vheap tracking
├── process.rs        # Process struct, ProcessEntry (lock-free inbox), ASTATUS_* constants
├── message.rs        # Deep-copy message passing (MessageFragment enum)
├── scheduler.rs      # Work-stealing N:M scheduler, timer wake, exit propagation
├── bif.rs            # Public BIF dispatch entry points
├── bigint.rs         # Arbitrary-precision integer support (num-bigint)
├── timer.rs          # Receive and message timers, nera-timer thread
├── entry.rs          # C-ABI entry point, function table, process setup
├── socket.rs         # Socket registry, retained bytes, the send turn, and accept/close lifecycle
├── socket/
│   ├── tcp.rs        # Shared TCP framing, receive/write progress, and active messages
│   ├── passive_read.rs # Unix passive receives the reactor signals and the woken worker reads
│   ├── connect.rs    # Shared TCP connect: nonblocking start, fail-over to the next address, deadline
│   ├── mio_read.rs   # Unix inline and worker active reads
│   └── windows.rs    # Winsock reads and sends, overlapped I/O, and active reads on the readiness thread
├── readiness.rs      # Readiness thread for idle UDP waits, and Windows TCP passive receives, sends, connects and active reads
├── io_pool.rs        # Lazy-started pool for blocking I/O (file I/O and name lookups)
├── reactor.rs        # mio event-driven reactor (epoll/kqueue; the completion port on Windows, parked accepts only)
├── reactor/
│   ├── accept_waiters.rs # Ordered accept requests, cancelled by process
│   ├── connects.rs   # TCP connects the reactor holds until they answer or their deadline passes
│   └── sends_behind.rs # Sends parked behind the one holding their descriptor's registration
├── ets.rs            # ETS table implementation (HashMap-backed)
├── ets_pool.rs       # mmap-backed bump allocator for ETS word buffers
└── ffi/
    ├── mod.rs
    ├── alloc.rs          # Term allocation FFI
    ├── apply.rs          # nera_rt_apply (dynamic dispatch + BIF fallback)
    ├── arith.rs          # Arithmetic operations
    ├── binary_ops.rs     # Binary construction/matching/iteration, match context
    ├── closure.rs        # Closure allocation, call_closure, spawn_closure
    ├── compare.rs        # Term comparison
    ├── convert.rs        # Term conversion (integer_to_list, etc.)
    ├── ets.rs            # ETS FFI (insert, lookup, delete, select, etc.)
    ├── exception.rs      # nera_rt_raise, halt/0,1
    ├── file_io.rs        # File read/write FFI
    ├── gen_tcp.rs        # TCP socket FFI (connect, accept, send, recv, active mode)
    ├── inet_ops.rs       # socket addresses, options, counters, resolver (nera_inet primitives)
    ├── udp_ops.rs        # passive datagram sockets (nera_udp primitives)
    ├── file_ops.rs       # raw file handles and path operations (nera_file primitives)
    ├── helpers.rs        # Shared FFI helpers
    ├── io_format.rs      # io:format, io_lib:format
    ├── list_ops.rs       # List BIFs (reverse, member, keyfind, nth, etc.)
    ├── map_ops.rs        # Map BIFs (new, get, put, remove, keys, values, etc.)
    ├── misc.rs           # Miscellaneous BIFs (memory_stats, atom_to_list, etc.)
    ├── native_exports.rs # Native-only Erlang module exports for dynamic dispatch
    ├── process.rs        # Process BIFs (spawn, send, link, monitor, register)
    ├── socket_exports.rs # Native-only socket exports for dynamic dispatch
    ├── receive.rs        # Selective receive protocol (peek, next, accept)
    ├── timer.rs          # Timer BIFs (send_after, cancel_timer)
    ├── tuple_ops.rs      # Tuple BIFs (make_tuple, tuple_to_list, etc.)
    └── type_check.rs     # Type-test BIFs
```

---

## Runtime Design

### Term Representation (64-bit Tagged Pointers)

Every Erlang value is a 64-bit word. The low 3 bits encode the type:

```
  Bits [63:3]          [2:0]
  ┌──────────────────┬───────┐
  │   payload        │  tag  │
  └──────────────────┴───────┘

  000  Boxed pointer  → header word at address (tuple, float, bigint, binary, closure, map, match ctx)
  001  Cons cell      → [head | tail] at address
  010  Small integer  → 61-bit signed integer (arithmetic shift)
  011  Atom           → index into global atom table
  100  PID            → process identifier
  101  Nil            → empty list (immediate)
```

Boxed subtypes (distinguished by header word): `BOXED_TUPLE`, `BOXED_FLOAT`, `BOXED_BIGINT`, `BOXED_BINARY`, `BOXED_REFC_BINARY`, `BOXED_CLOSURE`, `BOXED_MAP`, `BOXED_REF`, `BOXED_MATCH_CTX`.

### Per-Process Heap & Garbage Collection

Each process owns a **bumpalo arena** — a contiguous memory region where allocation is a simple pointer bump (O(1)).

- **Allocation**: `alloc_cons()`, `alloc_tuple()`, `alloc_float()`, `alloc_binary()` — just bump a pointer
- **GC trigger**: When arena exceeds threshold OR binary virtual heap exceeds threshold
- **GC algorithm**: Copying collector — allocate fresh arena, trace roots (stack + mailbox), copy live data with forwarding pointers, drop old arena
- **Binary vheap**: Tracks large binary allocations separately; threshold adapts (grows to twice the 80-byte-per-descriptor charge of retained backings after GC, floor 256 KiB). Separately from that descriptor accounting, a major GC is forced when the total length of old-generation backings the process owns (major-GC survivors plus minor-GC promotions) reaches 256 KiB, then, after every major GC, the greater of 256 KiB and twice the surviving backing bytes
- **Wait-boundary binary pressure**: At a receive or I/O wait, 16 KiB of distinct young binary backings triggers collection, independently of the descriptor and old-backing thresholds; this is a full collection if the old generation is under 16 KiB.
- **No global pause**: Only the process being GC'd is affected
- **Process exit**: `drop(process)` frees the entire arena instantly
- **Large binaries**: Binaries > 64 bytes auto-promote to reference-counted (`BOXED_REFC_BINARY`), matching BEAM semantics

### Work-Stealing Scheduler

```
Thread 0          Thread 1          Thread 2          Thread N
┌──────────┐      ┌──────────┐      ┌──────────┐      ┌──────────┐
│ Worker   │      │ Worker   │      │ Worker   │      │ Worker   │
│ deque    │ ◄──► │ deque    │ ◄──► │ deque    │ ◄──► │ deque    │
└────┬─────┘      └────┬─────┘      └────┬─────┘      └────┬─────┘
     │                 │                 │                 │
     └────────────┬────┘────────────┬────┘────────────┬────┘
                  │                                   │
            ┌─────▼───────────────────────────────────▼─────┐
            │              Global Injector Queue             │
            └───────────────────────────────────────────────┘
```

- **N threads** (one per CPU core), each with a local `crossbeam_deque::Worker`
- **Strategy**: pop local → steal from global injector → steal from random peer → park
- **Cross-worker messages**: publishing a previously scheduled recipient to the injector wakes one sleeper after the push. Any worker can take it, even while the sender stays in a native call. Same-worker messages and new processes published by a worker to the injector do not add a wake
- **Idle workers**: a worker with nothing to take sleeps until a producer wakes it, unless more processes are runnable than the other awake workers can be running; then one may wait behind a busy worker's process, and the idle worker polls every 2 ms to steal it. A worker whose process used its whole slice wakes one sleeper when more processes are runnable than workers are awake and no idle worker is polling. When every process looks blocked, a worker confirms it across a 2 ms and a 1 ms park and stops the runtime; the timer thread and the reactor ask a sleeper to check again when their last pending timer or registration ends without queuing a process
- **Reduction counting**: Each function entry decrements reductions; yield after 4,000
- **Back-edge yield checks**: CFG back-edges get `YieldCheck` instructions — full suspend/resume points that prevent infinite loops from starving the scheduler
- **Process states**: Ready → Running → Waiting (receive/I/O) → Exited
- **Atomic status** (`ASTATUS_*`): `READY`, `RUNNING`, `WAITING` (receive), `IO_WAIT` (I/O), separate CAS transitions to prevent double-wake races

### True Tail Call Optimization

Erlang functions use Cranelift's `CallConv::Tail` calling convention:

- **Self-tail-calls**: Lowered to loops (jump back to function entry) — zero overhead
- **Non-self tail calls**: Emit `return_call` (Cranelift instruction) which reuses the caller's stack frame
- **FFI/wrapper functions**: Use `SystemV` convention; cross-convention calls are handled by Cranelift

### Lock-Free Message Passing

Messages are deep-copied between process heaps, maintaining complete process isolation (like BEAM).

```
Sender Process                          Receiver ProcessEntry
┌─────────────┐                         ┌──────────────────┐
│ deep_copy   │  MessageFragment        │ inbox: SegQueue  │
│ to fragment │ ─────────────────────►  │ (lock-free MPSC) │
│ heap        │                         │                  │
└─────────────┘                         │ atomic_status    │
                                        │ (CAS wake)       │
                                        │                  │
                                        │ proc: Mutex      │
                                        │ (worker access)  │
                                        └──────────────────┘
```

- `ProcessEntry` wraps `inbox: SegQueue<MessageFragment>`, `atomic_status: AtomicU32`, `proc: Mutex<Process>`
- **Direct-to-heap send** (fast path): `try_lock()` the target when WAITING/READY and its inbox is empty, copy directly to receiver's heap using `direct_copy_message` (skips HashMap forwarding for simple tuples). Falls back to SegQueue on contention, and while the inbox holds messages so a later message never overtakes an earlier one from the same sender
- **Lock-free send** (fallback): deep-copy to fragment → `inbox.push()` → CAS `WAITING→READY` → inject into scheduler + notify workers
- **Send built-ins**: `erlang:send/2,3` share the plain `!` send path. `send/3` validates all options before resolving the destination and can return `noconnect` for a nonlocal `{Name, Node}` without attempting delivery
- **Fragment types**: `Immediate(ErlTerm)` for atoms/ints/PIDs/nil, `InlineTuple` (arity ≤ 2, zero alloc), `SimpleTuple` (Vec-backed), `Heap { heap, root }` for complex terms
- **SendDirect fusion**: IR pass `fuse_make_tuple_send` detects `MakeTuple(msg, elems) + Send(result, pid, msg)` where `msg` is single-use, fuses into `SendDirect(result, pid, elems)`. Codegen emits `nera_rt_send_tuple` which constructs the tuple directly on the receiver's heap without sender heap allocation
- **Worker drain**: Before running a process, the worker drains the lock-free inbox into the process mailbox
- **Self-send safety**: Detects `self_pid == target_pid` and pushes directly via `ctx.mailbox_ptr`, avoiding deadlock
- **Local alias send**: an ordinary reference can name a live `monitor(process, Pid, [{alias, demonitor}])` route. `!` and `erlang:send/2,3` share a checked inbox append serialized with route removal; copying and waking happen outside the gate. Inactive references drop sends without changing their return values.
- **Final call poll**: after removing the alias, the caller transfers a marked inbox prefix in FIFO order. Exit signals keep their mailbox provenance and remain hidden until scheduler processing; active TCP work in this prefix is bounded to one read step per notification.
- **Ordering guarantee**: the direct-to-heap path cannot overtake the same sender's earlier inbox push. Alias sends and `DOWN` use the inbox, so a server's accepted reply reaches the caller ahead of its subsequent `DOWN`.

### Selective Receive

Three-BIF protocol with O(1) tombstone-based removal:

1. `receive_peek` — reset scan cursor, get first visible candidate (skipping tombstones and unresolved exit signals); this is the suspend point
2. `receive_next` — advance scan cursor past non-matching message (skipping tombstones)
3. `receive_accept` — write a tombstone sentinel at the matched slot (O(1), no shifting)

The IR lowering emits a scan loop: fail_block calls `receive_next`, updates the message variable via `Move`, and branches back to the pattern match entry. Both `receive_peek` and `receive_next` have Cranelift-inlined fast paths that include tombstone-skip loops. Leading tombstones are trimmed immediately (advancing `head`); interior tombstones are compacted lazily when the ratio exceeds 50%.

### Timer Wheel

- Min-heap (`BinaryHeap`) of `TimerEntry` with lazy cancellation via `pid_to_timer` map
- Dedicated `nera-timer` thread sleeps until the next deadline, pops expired entries, wakes processes
- A batch wakes one sleeping worker per process it queued, all at once, never more than have marked themselves parked. A second mask holds the workers a batch has unparked that have not left their park, and a batch skips them, so that batches close together reach different workers: waking the same ones again got fewer workers up than processes were queued, and the rest waited behind long native calls. It claims one of them, as any other single wake does, and claims one a batch already woke when no other sleeps; the others keep their parked bits until they leave their park, so a wake passed along the worker chain while they are still waking lands on one of them instead of on a worker still asleep. The chain's wake and a lone wake, such as for a message or an I/O pool result, ignore the second mask. Waking one worker and leaving the rest to the chain made a batch of 16 wait on five wakes in a row, since each woken worker takes about half of what is left in the injector. A batch that fired the last pending timer and queued nothing, such as a `send_after` to a name whose process has exited, asks a sleeping worker to check for termination
- Its wait keeps wakes pending, so a timer inserted while it computes its sleep is not missed. On macOS it is a kqueue whose receive-deadline timer is marked `NOTE_CRITICAL`, so it fires on time even when macOS coalesces the timers of a utility- or background-priority process. On Windows it waits on an event and a high-resolution waitable timer, which fires on time instead of on the next 15.625 ms clock tick; elsewhere it is a condvar
- `send_message` and `propagate_exit_signals` cancel timers when waking processes before their timeout fires
- Scheduler termination checks `timer_wheel.has_pending_timers()`

### I/O Architecture

**mio reactor** (`reactor.rs`): Event-driven I/O using mio (epoll/kqueue/poll). Built and started with the scheduler on every Unix and Windows target (`#[cfg(reactor_supported)]`; any other target stops the build). Unix (`#[cfg(mio_supported)]`) keeps its sockets in Mio's types and runs every TCP wait on it. Windows keeps Winsock sockets in the registry and parks only TCP accepts on the reactor, through `reactor/source.rs`, which lends each socket to the poll with one borrowed `mio::net` view that never closes it and arms the wait again after each event; its passive receives, sends, connects, active reads and UDP stay on the readiness thread and the I/O pool.

- Single `nera-reactor` thread runs `mio::Poll`, dispatches readiness events
- The processes a pass finished (receives, accepts, sends and connects, and their timeouts and closes) are woken together after it, and every `WAKE_FLUSH_INTERVAL` completions or commands within it, as a timer batch is: one sleeping worker per process, one of them claimed, so a wake a woken worker passes along the chain lands on a worker already waking instead of on a further sleeper. Claiming a worker per process cost 16 passive receives made ready together 1.76 context switches each on macOS instead of 1.44, and 1.72 instead of 1.31 on Linux
- Reactor does NOT own sockets — they live in a global socket registry, as `Arc<mio::net::TcpStream/TcpListener>` on Unix and as Winsock sockets on Windows, where the reactor registers each through a borrowed view
- FFI functions try non-blocking I/O first (fast path), fall back to the reactor on `WouldBlock`: on every target for accepts, on Unix also for sends, receives and connects, which Windows leaves to the readiness thread
- Parked accepts, on every target, and sends on Unix are finished by the reactor, which does the I/O and wakes the process. The rest of this entry describes the Unix reactor; Windows parks only accepts there. A passive `gen_tcp:recv` that finds no data parks its receive in the socket's receive slot instead (`socket::passive_read`), the receive's one owner until its answer: the reactor only waits for readiness or the deadline, sets the process's `io_ready` flag and queues it, and the worker that picks it up takes the receive out of the slot and reads with the shared receive (`ReadPath::Resumed`, the same mapping of data, end of stream and errors the reactor's own read uses). Each step changes the slot under the socket's option lock. The flag store and the wake are sequentially consistent against the worker's publish of its I/O wait and its flag check, so a signal that lands first is not lost. At the deadline the reactor decides from the slot: bytes, an end of stream or a reset already waiting make the receive ready and are its answer (the probe is a zero-timeout `poll`, which leaves a pending reset for the read); otherwise the prefix goes back to the socket's buffer and the answer is the timeout, which a later read, close or exit does not change. A worker that picks up a signalled receive after its deadline still reads the bytes queued at its first read after the deadline, across yields, and an end of stream or error behind them; bytes the peer sends after that are left on the socket, and the answer is the timeout. A reset that reached the socket before a close by the socket's owner is still reported. An end of stream a read meets is its answer, `{error, closed}` as in OTP, although `exit_on_close` then closes the socket and a reset may follow it; an end of stream behind a reset a send consumed is that reset instead, decided on the entry the read holds before any close, so it answers like a kernel reset and the next receive meets the end. A large exact receive reads at most 64 times per turn and then yields its worker, keeping its prefix. A receive reads only while it holds the slot, from its first read at its call to its answer, so the bytes taken from the socket and not yet answered are, in stream order, the slot's prefix, then the socket's buffer, then the descriptor. A newer receive claims the slot before its first read, and takes it from a parked receive by putting that prefix at the front of the socket's buffer, where its own first read finds it. Its `ReactorCommand::Interrupt` then ends the parked receive's readiness wait and wakes it, and that receive's worker answers `{error, eintr}`, which also ends its hold on the socket. A call that finds a receive reading, at its call or on a worker, does not block its thread: a zero timeout, or a call whose deadline has already passed, answers `{error, timeout}` and leaves a call waiting there in its place, and any other call waits in the slot behind that read with its process suspended, taking the place, and the `{error, eintr}` answer, of a call that waited there before. The read's end gives it the slot, with the unfinished receive's bytes at the front of the buffer and that receive answering `{error, eintr}`, and it parks there as at its call: woken at once when bytes wait in the socket's buffer, otherwise registered for readiness and its deadline, since the handoff alone is not readiness. When a close removed the handle before the read ended, by the owner or by the end of stream the read met under `exit_on_close`, the call does not take the slot: it answers `{error, closed}`, as at the reactor's close, whatever its deadline, and reads nothing, and the read ahead of it goes on as if no call had come. A call's wait ends when whoever takes it out of the slot, under the option lock, decides its answer, which a late wake does not change. Otherwise a worker or a call decides by the clock: the timeout once the deadline has passed, else the turn at the read's end, or `{error, eintr}` for a newer call taking its place. The reactor decides in its own order, as for a parked receive: the call's timer answers the timeout, and a close the reactor handles before that timer answers `{error, closed}`, however late, leaving the pending reset to the receive reading. A call past its deadline does not take the turn, and the read ahead of it goes on as if no call had come. The reactor keeps one timer per socket, for the finite call waiting (`ReactorCommand::TurnDeadline`, sent under the option lock by whoever changes that call, so the changes arrive in order), and a call that left sets no bound; the worker answers from the process's `TIMED_OUT` or `CLOSED` flag. The reactor answers a parked receive itself, at a close, its deadline or a registration that finds the handle gone, only while the receive still holds the slot, taken under the option lock; a receive displaced first is woken instead and answers `{error, eintr}`, and only an answered receive reads the socket's pending reset, which is its answer after a close at deregistration and at a late registration alike. A receive and a parked send on one socket wait side by side, as on OTP: the receive stays in `pending` beside the send that holds the descriptor's registration (`reactor::sends_behind`), the registration listens for reads and writes, a read edge signals the receive before the send retries (a write can clear a peer reset, which the receive then answers once its queued bytes are read, `SocketEntry::reset_state`, which a reader at the end of the stream reads only after a write in progress publishes it), and the receive becomes the holder when no send is left. A holder that leaves while another wait or an active read survives keeps the descriptor in the poll and changes only what it listens for; the registration leaves the poll when nothing waits on the descriptor. A receive the reactor reads itself, made only for a call with no process entry to park, waits beside a parked send the same way, and gets the same answer when a newer receive takes its place and gives its prefix back; a readiness-only receive that takes the registration from it is signalled at once, as the prefix waits in the socket's own buffer. The descriptor registers with the poll under one token for as long as its socket lives, whichever wait holds it; the holder, a receive beside it and an active read attached beside it (for a count while a send is parked, for `once` and `true` beside any holder) are reached from that token, so no wait takes the token from another. The registration's interest follows the waits: reads while a receive waits beside the send or an armed active reader shares it, and a refused registration ends the wait that needed it with the error. While the slot holds a receive, also during the worker's read, an `{active, N}` count neither registers nor reads, so the receive gets the bytes; whoever empties the slot gives the count its registration back (`ReactorCommand::ResumeActive`). The slot orders passive receives only: reads of `{active, once}` and `{active, true}` are not deferred.
- A TCP send writes at once only while no earlier send is parked on its socket; otherwise all of it parks (`socket::start_send`, which the Windows readiness thread's sends share). On Unix the reactor keeps each socket's parked sends in the order they parked: the first holds the descriptor's one registration and the others wait behind it, unregistered, in an index by token, process and deadline that keeps arrival order (`reactor::sends_behind`), each taking the registration in turn; an exit or a deadline takes a queued send out directly, and an exit cancels it without an answer, so the peer gets every send whole and in order
- Active mode (`{active, once|true|N}`) is read by one shared step, `socket::active_read::read_step`, for the Unix reactor and the Windows readiness thread. A backend decides when to read and supplies a nonblocking read; the step runs under the socket's option lock, takes retained bytes first, frames them, stops at the mode's budget (`{active, N}` keeps its count in `SocketOpts`), charges the count through `settle_delivery`, and publishes each message with the route it was read under. A peer FIN or terminal read error closes the socket under `exit_on_close`; otherwise it stops the reader while leaving the active option and write side in place. If a later passive close leaves the socket unconnected, that state remembers that the active reader sent `tcp_closed`. An oversized line on Windows remains recoverable: the step reports `emsgsize`, switches to passive mode, and preserves the line for a later receive. Because mode, bytes and publication share that lock, a demotion or an ownership transfer cannot fall between a read and its publication. On the Unix reactor a worker turn also holds the socket's gate, which `setopts` and `controlling_process/2` take, and sends at most 64 messages; counted messages go through the live owner's inbox, while `once` and `true` answer the process that registered them; the read `setopts` runs inline answers its caller the same way. A read that reaches its bound of 64 source reads with data still queued hands the locks back and is armed again. A notification the reactor cannot deliver is released and, for a count whose owner has moved, re-armed (`reactor::abandon_read`); while a send is parked beside an armed active reader (the active option is set and the reader has not met the end or a terminal error), the descriptor's one registration listens for reads and writes; a demotion to passive mode stops the reader until a later `setopts` arms it again, but a reader that met the end or a terminal error stays stopped for good, even while the option is set, and neither a send leaving nor `setopts` re-arms it; a read edge on it is passed to the armed reader, a count or a `once` or `true` reader, and a write edge to the send, and when the send leaves the reader is re-armed on that same registration. Any other parked operation keeps a count waiting until it leaves, while `{active, once}` and `{active, true}` attach beside it and are not deferred. Recipient and order: counted data and notices always go through the owner's inbox; the inline read of a one-shot `setopts` answers its caller's mailbox. Each message queued for a recipient is counted on its socket for that recipient until the fragment is received or discarded with the inbox; a worker read in `once` or `true` mode answers the process that registered it, directly unless a message of the same socket is still queued for that process, in which case it queues behind it (the worker checks under the gate that every publisher holds, and the check takes only the socket's own leaf lock, never the registry under the option lock). In a whole drain and in a bounded exposure alike, mail of other sockets does not hold a read back. `setopts` commits the new mode first and keeps the gate. When the mode is `once` or `true` and the caller has a message of this socket queued for it (the owner after a count, a former owner, or a notice this call queued), it exposes its own inbox; a caller with none exposes nothing, so unrelated mail stays where it is, as on main: the counted data and notices queued for it become visible, in order, but readiness notifications in that prefix do not read; they go back to the inbox behind it. The line a notification would take is the inline read's, as on main, and because the gate is held no other process's worker turn can take it either. The inline read then runs and the message goes straight to the mailbox unless a message of the socket is still queued for the caller, which only happens when no mailbox was available to expose into; then it queues behind it. A demotion exposes nothing and reads nothing, so a notification queued before it finds the socket passive. A message waiting in an inbox holds only the socket's per-recipient tally, not its entry, so it never delays a close; the reactor still keeps the descriptor until it has deregistered it, as before.
- Commands sent via `crossbeam-channel` + `mio::Waker`
- `ASTATUS_IO_WAIT (=4)`: Distinct from receive-waiting; `try_wake_io()` CAS `IO_WAIT→READY`

**I/O pool** (`io_pool.rs`): 2 threads on Unix and up to 4 on Windows, for file I/O and name lookups; no TCP wait holds one. A TCP connect starts nonblocking (`socket/connect.rs`, shared by both systems); one still in progress waits with the Unix reactor or the Windows readiness thread, which tries the next address when one fails and answers `{error, timeout}` at the deadline. A connect to a name is looked up on the pool and then hands its wait over the same way, so no waiting connect holds a worker. Lazy-started with double-checked locking — threads only spawned on first I/O submission.

### ETS

- HashMap-backed ETS tables with per-table `RwLock`
- **mmap region pool** (`ets_pool.rs`): Each `EtsTable` owns an `EtsRegionPool` (list of 2MB mmap'd regions). Allocation cursors remain private to the pool; each `CompactHeap` retains an `Arc<EtsRegion>` owning its mapping. Clearing or deleting a table releases its entries, while zero-copy lookup results keep their mappings alive across worker migration and GC. Reclamation releases regions owned only by the pool; the final owner unmaps the memory directly, bypassing jemalloc fragmentation. The Arc count replaces the former separate live-entry counter.
- `CompactHeap` stores the word buffer pointer and an owning region handle for each entry

### Process Features

- **spawn/1,3**: `spawn_closure` deep-copies the complete fun to the child heap, then invokes the checked closure dispatcher there to handle external funs and validate invocation arity
- **Links**: Bidirectional, with `trap_exit` flag for converting exit signals to messages
- **Monitors**: Unidirectional, delivering `{'DOWN', Ref, process, Pid, Reason}` on exit
- **Registered processes**: `registered_names: Arc<RwLock<HashMap<u32, ProcessId>>>` — `register/2`, `whereis/1`, `unregister/1`, send-by-name via atom or `{Name, Node}` resolution
- **Exit code**: Only the initial process (PID 1) determines the scheduler's program exit code. An uncaught `exit(Reason)` there reports the reason on stderr and produces a non-zero status unless `Reason` is `normal`. Uncaught `exit/1` calls in child processes remain quiet; uncaught errors and throws in children still report on stderr without directly affecting the program exit code.

---

## Erlang Feature Support

### Types

| Type       | Status | Notes                                                        |
|------------|--------|--------------------------------------------------------------|
| Atoms      | Done   | Global atom table, batch interning at startup                |
| Integers   | Done   | 61-bit small ints + arbitrary precision bigints (num-bigint) |
| Floats     | Done   | 64-bit IEEE 754                                              |
| Lists      | Done   | Cons cells, proper/improper lists, strings as lists          |
| Tuples     | Done   | Heap-allocated, element access, make_tuple                   |
| Binaries   | Done   | Byte-aligned + bit-level segments, refc for >64 bytes        |
| Maps       | Done   | Heap-allocated, pattern matching, create/update              |
| PIDs       | Done   | Tagged immediate                                             |
| References | Done   | Unique refs for monitors                                     |
| Closures   | Done   | Captured environment, inter-process deep copy                |

### Language Features

| Feature                 | Status | Notes                                                                                          |
|-------------------------|--------|------------------------------------------------------------------------------------------------|
| Pattern matching        | Done   | Wildcards, variables, literals, tuples, cons, binaries, maps, records, aliases, nested, guards |
| Guards                  | Done   | Comparison ops, type tests, arithmetic, conjunction `,`, disjunction `;`                       |
| Case/if expressions     | Done   | Full pattern matching with guards                                                              |
| Receive...after         | Done   | Selective receive with timeout, timer wheel integration                                        |
| Try/catch/throw         | Done   | Exception propagation, `try...of...catch...after...end`                                        |
| List comprehensions     | Done   | Nested generators, filters, tail-recursive accumulator (O(1) stack)                            |
| Binary comprehensions   | Done   | `<< <<X>> \|\| X <- List >>`                                                                   |
| Anonymous functions     | Done   | `fun(X) -> X end`, closures with captured env                                                  |
| Fun references          | Done   | `fun F/A`, `fun M:F/A` (local and remote)                                                      |
| Records                 | Done   | Desugared to tuples at IR level                                                                |
| Map create/update       | Done   | `#{k => v}`, `M#{k := v}`, `M#{k => v}`                                                        |
| Preprocessor            | Done   | `-define`, `-ifdef`/`-ifndef`/`-else`/`-endif`, `-include`, macros with args                   |
| Send `!`                | Done   | With registered name and local `{Name, Node}` resolution                                       |
| Spawn                   | Done   | `spawn/1` (closures), `spawn/3` (M:F:A)                                                        |
| Links & monitors        | Done   | `link/1`, `monitor/2`, `process_flag(trap_exit, true)`                                         |
| Process hardening       | Done   | `process_flag(fullsweep_after/max_heap_size)`, `hibernate/3`, `spawn_opt/2,4`                  |
| Multiple modules        | Done   | Cross-module calls, stdlib auto-discovery                                                      |
| Tail call optimization  | Done   | Self-recursion to loop + `return_call` for non-self tail calls                                 |
| Binary pattern matching | Done   | Bit-level segments, match contexts, integer/binary/bitstring/utf8 types                        |
| ETS                     | Done   | `new`, `insert`, `lookup`, `delete`, `select`, `match`, `update_counter`, etc.                 |
| Timers                  | Done   | `erlang:send_after/3`, `timer:send_after/2,3`, `timer:cancel/1`                                |
| TCP sockets             | Done   | `gen_tcp:listen/connect/accept/send/recv/close`, active mode                                   |
| File I/O                | Done   | `file:read_file/1`, `file:write_file/2`, raw handles, path operations, `consult` (see FEATURES.md) |
| halt/0,1                | Done   | Immediate process exit                                                                         |

### BIFs

Native BIF capability, FFI symbols and editor metadata live in `nera-ir/src/bif_table.rs`. Adding an implementation there does not auto-import its name. The separate, reproducibly derived OTP 29.0.4 catalogue (`otp_auto_imports.rs`) defines language names; `resolution.rs` applies module declarations and suppression consistently during diagnostics and lowering. Codegen continues to use `lookup_ffi_symbol` independently.

**Inlined BIFs** (Cranelift IR, no FFI call overhead): `hd/1`, `tl/1`, `is_atom/1`, `is_list/1`, `is_pid/1`.

### Standard Library

Erlang modules in `erlang/stdlib/` are auto-compiled with user code (disable with `--no-stdlib`). The main ones:

| Module        | Description                                                                                                                |
|---------------|----------------------------------------------------------------------------------------------------------------------------|
| `lists`       | Higher-order functions (map, filter, foldl, sort, etc.) — hot-path functions (reverse, member, keyfind, nth) are Rust BIFs |
| `maps`        | Higher-order functions (map, filter, fold, etc.) — hot-path functions (get, put, remove, keys, values) are Rust BIFs       |
| `gen_server`  | OTP gen_server behaviour                                                                                                   |
| `supervisor`  | OTP supervisor behaviour                                                                                                   |
| `application` | OTP application behaviour stub                                                                                             |
| `proc_lib`    | Process library helpers                                                                                                    |
| `timer`       | Timer module (send_after, cancel, etc.)                                                                                    |
| `json`        | JSON decoding (`decode/1,3`)                                                                                               |
| `filelib`     | `wildcard/1` over `file:list_dir/1`                                                                                        |

Stdlib discovery: checks installed layout (`<exe>/../lib/nera/erlang/stdlib/`), workspace layout (`<exe>/../../erlang/stdlib/`), and CWD fallback. User modules shadow stdlib by name.

### Optimizations Implemented

| Optimization                       | Impact                                                                    |
|------------------------------------|---------------------------------------------------------------------------|
| Batch atom interning               | Single FFI call for all atoms at startup                                  |
| Batch function registration        | Single FFI call for all functions at startup                              |
| Lazy I/O pool                      | Threads only spawned on first I/O submission                              |
| Binary match contexts              | Reuse match state across pattern segments (avoids sub-binary allocation)  |
| Binary virtual heap                | GC triggers account for large binary allocations                          |
| Lock-free MPSC mailbox             | No target Mutex acquisition on send                                       |
| Back-edge yield checks             | Full suspend/resume at CFG back-edges                                     |
| Tail-recursive list comprehensions | O(1) stack instead of O(N)                                                |
| Inline BIF calls                   | `hd/1`, `tl/1`, type checks avoid FFI overhead                            |
| True TCO via `return_call`         | Cranelift `CallConv::Tail` for non-self tail calls                        |
| Refc binaries                      | Large binaries (>64B) shared via reference counting                       |
| ETS mmap pools                     | Instant OS memory return on table clear, bypasses allocator fragmentation |

---

## Benchmarks

6 benchmarks comparing nera vs BEAM OTP 28 (`benchmarks/compare_benchmarks.sh`):

| Benchmark                       | nera   | BEAM   | nera RSS | BEAM RSS |
|---------------------------------|--------|--------|----------|----------|
| binary_send (100K x 10KB)       | 31ms   | 13ms   | 41MB     | 56MB     |
| binary_fanout (1000 x 100KB)    | 1ms    | 1ms    | 11MB     | 59MB     |
| binary_subbinary (100K x 100KB) | 20ms   | 0ms    | 5MB      | 55MB     |
| tcp_ping_pong (50K x 1KB)       | 1546ms | 1432ms | 8MB      | 56MB     |
| tcp_throughput (100MB bulk)     | 54ms   | 37ms   | 11MB     | 55MB     |
| tcp_connections (100 conns)     | 8ms    | 6ms    | 6MB      | 57MB     |

nera RSS: 5-41MB vs BEAM 55-59MB (5-8x less memory).

---

## Design Decisions & Trade-offs

### Why Cranelift instead of LLVM?

- **Pure Rust** — no C++ dependency, simpler build
- **Fast compilation** — Cranelift compiles much faster than LLVM
- **JIT-ready** — same backend can be used for JIT compilation later
- **Trade-off**: Generated code is ~20-30% slower than LLVM at -O2

### Why deep-copy messages instead of shared-nothing?

This matches BEAM semantics exactly. Each process can GC independently without coordinating with others. The cost of copying is offset by:
- No synchronization overhead on reads
- Instant process cleanup (drop entire arena)
- Reference-counted binaries for large data (>64 bytes)

### Why reduction counting instead of preemptive interrupts?

- **Simpler implementation** — no signal handlers or stack switching
- **Deterministic** — same program yields at same points
- **Portable** — works on all platforms without OS-specific tricks
- **Back-edge yield checks** prevent infinite loops from starving the scheduler

### Why Erlang-first for new stdlib functions?

- **Scheduler fairness by default** — Erlang code is reduction-accounted naturally
- **Maintainability** — standard library behavior stays visible in Erlang modules
- **BIFs are exceptions** — use BIFs only for runtime-internal access, semantics Erlang cannot express, or measured material wins

### Why jemalloc?

- Better multi-threaded allocation performance than system malloc
- `tikv-jemalloc-ctl` provides memory statistics (`nera:memory_stats/0`)
- Non-Windows defaults use `tcache_max:4096,narenas:2,calloc_madvise_threshold:65536` through the prefixed
  `_rjem_malloc_conf` C symbol; macOS additionally uses `retain:false`
- Linux keeps jemalloc's retain default: the [5.4 manual](https://github.com/jemalloc/jemalloc/blob/7a34f18502e7b222724097cdcd499b437d189acc/doc/jemalloc.xml.in#L1032-L1058)
  explains that discarding mappings on 64-bit Linux can leave semi-permanent
  holes in the virtual memory map and harm performance
- `_RJEM_MALLOC_CONF` can override startup options; Windows owns its jemalloc
  configuration symbol, so Nera does not export a competing strong definition
- Dirty/muzzy decay stays at 10000/0 ms. The scheduler enables jemalloc's
  background workers when available; otherwise its timer thread advances decay
  while cached dirty or muzzy pages remain, including on macOS
- Two automatic arenas reduce memory overhead but may increase contention

### Why static linking?

- **Single binary deployment** — like Go
- **No runtime dependencies** — ships everything needed
- **Trade-off**: Larger binaries (~2-5MB baseline), acceptable for server/CLI tools

---

## Testing

### Unit Tests

548 tests across 5 crates, run with:
```bash
cargo test --workspace
```

### End-to-End Tests

182 tests in `tests/`, run with:
```bash
./tests/run_tests.sh
```

Convention: each `.erl` file exports `test/0 -> ok`; badmatch = failure. `id(I) -> I` prevents constant folding. `%% SKIP: reason` on first line to skip tests.

Test categories: arithmetic, binaries, control flow, closures, processes (spawn/link/monitor), ETS, TCP, maps, records, preprocessor, gen_server, supervisor, and more.

### Benchmarks

```bash
./benchmarks/compare_benchmarks.sh    # nera vs BEAM side-by-side
./benchmarks/run_benchmarks.sh        # nera-only
```

---

## Distribution

```bash
./scripts/dist.sh [--version X.Y.Z]
```

Builds a tarball containing `bin/nera` + `lib/` + `lib/nera/erlang/stdlib/`.

---

## Contributing

- **Adding a BIF**: Add one entry to `nera-ir/src/bif_table.rs` — both IR lowering and codegen consume it automatically. Implement the FFI function in the appropriate `nera-runtime/src/ffi/*.rs` file.
- **Adding syntax**: Extend `nera-lexer/src/token.rs` and `parser.rs` + `ast.rs` in `nera-syntax`, add preprocessor support in `preproc.rs` if needed.
- **Adding an IR instruction**: Extend `ir.rs` definitions, handle in `lower/*.rs`, translate in `func_translator/instructions.rs`.
- **Adding a runtime feature**: Implement in appropriate runtime module, expose via `ffi/` C-ABI.
- **Adding a stdlib module**: Create `.erl` file in `erlang/stdlib/`; it will be auto-discovered and compiled.
- **Adding a warning pass**: Create new file in `nera-ir/src/warnings/`, register in `warnings/mod.rs`.
