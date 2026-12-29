# Shared Binaries (Refc Binaries) — Implementation Plan

Large binaries (>64 bytes) should use reference-counted shared backing
storage instead of deep copy, matching BEAM's refc binary design.  Binaries
are immutable in Erlang, making them natural candidates for cross-process
sharing (equivalent to Pony's `val` reference capability).

This document describes the phased plan, starting with prerequisites that
harden the current binary path before introducing shared storage.

---

## Phase 0 — Prerequisites ✅ DONE

### 0.1  Cross-process binary message tests ✅

Tests added in `tests/`.

### 0.2  Unify `binary_data()` accessor ✅

`binary_bytes_raw()` and `refc_binary_bytes()` in `term.rs` handle both
heap and refc binaries.  All FFI functions use the unified accessor.

---

## Phase 1 — Backing storage & refcount system ✅ DONE

**Implementation note:** The plan originally specified `AtomicU64` in a raw
`RefcBinaryBacking` struct.  The actual implementation uses `Arc<BinaryData>`
— Rust's `Arc` provides the same atomic reference counting with less
unsafe code.  On-heap descriptors store `Arc::as_ptr()` as the raw pointer
word. Each process heap and allocation-only message fragment keeps one
`Arc<BinaryData>` per backing address. Descriptors with equal byte contents
but different backing allocations have separate owners. The bump arena does
not run `Drop` on descriptors, so backing ownership lives outside the arena.

**2026-10-11 layout update:** `BinaryData` owns the Vec and adds a
`#[repr(C)]` data-pointer prefix. Generated code reads this explicit prefix
instead of assuming a field offset inside Vec. Moving in a buffer does not
copy its bytes; Arc sharing and three-word heap descriptors are unchanged.
The allocator rejects invalid offset/length windows before writing a descriptor.

### 1.1  Backing storage type ✅

`Arc<BinaryData>` allocated outside process heaps.  Raw pointer stored as
`refc_ptr` (word 1) in the 3-word heap descriptor.

### 1.2  Allocation threshold ✅

```rust
pub const REFC_BINARY_THRESHOLD: usize = 64; // bytes — matches BEAM
```

`alloc_binary_auto()` routes to inline heap binary (≤64) or refc (>64).

### 1.3  Construction flow ✅

`alloc_binary_auto()` and `alloc_refc_binary_from_arc()` handle the
promote path.  I/O results and message receive use
`alloc_refc_binary_from_arc()` directly.

---

## Phase 2 — Refcount integration points ✅ DONE

### 2.1  Message passing (`message.rs`) ✅

Copying a refc descriptor shares its backing without copying the bytes. A
heap-backed message retains those backings while in flight. Adoption moves
its storage, merges owners and legacy counts by address, and transfers the
fragment's descriptor pressure. Inline and simple tuple delivery instead
register their refc descriptors with the receiving process heap.

### 2.2  Garbage collection (`heap.rs`) ✅

Minor GC retains backings seen in newly promoted descriptors and backings
already associated with the old generation, since it skips old containers.
Major GC traces both generations and drops owners absent from that trace.
If it copies a binary projected from a borrowed ETS snapshot, it retains any
missing backing and counts one legacy entry before releasing the snapshot.
It does not add a legacy entry for a backing the process already owns.

### 2.3  Process exit cleanup ✅

Dropping the process heap releases its retained handles. The last handle
across heaps, fragments and other owners frees the backing.

---

## Phase 2.5 — Binary virtual heap for GC triggering ✅ DONE

Binary pressure is a descriptor accounting estimate, not the byte size of
binary data. The descriptor charge is 80 bytes and the threshold starts at
256 KiB. One charge applies to each descriptor allocation or copy, even when
its backing already has an owner. Fragment adoption adds the fragment's
accumulated pressure to the receiving heap.

GC triggers when `binary_vheap_size >= binary_vheap_threshold`, in addition
to the other heap triggers. Binary vheap pressure alone does not choose a major GC. Separately, a major GC
is due once the total length of old-generation backings the process owns (major-GC
survivors plus backings promoted by minor GCs since) reaches the limit: 256 KiB
at first, and after every major GC the greater of 256 KiB and twice the surviving
backing bytes. This is not the 80-byte descriptor accounting, which is unchanged.
At a receive or I/O wait, 16 KiB of distinct young backing bytes triggers
a collection independently of both thresholds. When the old generation is under
16 KiB, this is a full collection; otherwise normal GC selection applies.
After a collection:

- Live pressure is 80 bytes per retained backing address.
- The next threshold is the greater of 256 KiB and twice the 80-byte charge
  for the sum of the survivors' legacy entries.

The legacy multiplicity counts how many handles the previous owner list would
have retained for a backing. It includes entries for unreachable descriptors
as long as that backing survives. This preserves the threshold without
keeping those redundant handles or scanning them during collection.

The runtime tests cover exact pressure boundaries, promoted slices, fragment
adoption and binary projections from released ETS snapshots.

---

## Phase 3 — Sub-binaries ✅ DONE

A sub-binary is a view into an existing binary without copying data.
`binary_get_binary` (extracting `Rest/binary` from a match) is the primary
producer.

### 3.1  Sub-binary from heap binary

If the source is a heap binary and `Rest` is >64 bytes:
- Promote the source to refc (allocate backing, copy bytes once).
- Return a refc descriptor with `byte_offset` pointing into the backing.

If ≤64 bytes: just copy the bytes into a new heap binary (current behavior,
keep it).

### 3.2  Sub-binary from refc binary

Create a new 3-word descriptor with:
- Same `refc_ptr` as the source.
- `byte_offset = source.offset + extraction_offset`.
- `byte_len` (in header) = sub-range length.
- Register the raw backing pointer with the heap, charging one descriptor
  without retaining an extra Arc when that backing already has an owner.

No data bytes are copied, regardless of binary size.

### 3.3  `binary_bytes_raw()` for sub-binaries

```rust
fn binary_bytes_raw(term: ErlTerm) -> Option<(*const u8, usize)> {
    if term.is_heap_binary() {
        // existing inline path
    } else if term.is_refc_binary() {
        let backing = *header_ptr.add(REFC_BINARY_PTR_WORD_INDEX) as *const RefcBinaryBacking;
        let offset  = *header_ptr.add(REFC_BINARY_OFFSET_WORD_INDEX) as usize;
        let len     = arity; // from header
        Some((backing.data_ptr().add(offset), len))
    }
}
```

All FFI functions that read binary data (get_integer, get_float,
get_binary, binary_size) automatically gain sub-binary support through this
single accessor.

---

## Phase 4 — I/O integration

The async I/O pool (`io_pool.rs`) is the main producer of large binaries
(file reads, TCP receives).  Currently, `wake_process_with_result()`
allocates the result as a heap binary.

**Change:** when the I/O result exceeds 64 bytes, allocate a
`RefcBinaryBacking` directly and write a 3-word descriptor onto the
process heap.  This avoids the promote-after-build copy for I/O results.

For sends/writes, data is already extracted into owned `Vec<u8>` before
submission — no change needed.

---

## Phase 5 — Tests

### Unit tests (Rust)

| Test                                 | Location          | What it validates                          |
|--------------------------------------|-------------------|--------------------------------------------|
| `alloc_refc_binary`                  | `heap.rs`         | >64 byte alloc creates refc descriptor     |
| `refc_binary_bytes_raw`              | `term.rs`         | accessor follows ptr + offset correctly    |
| `refc_binary_refcount_inc`           | `message.rs`      | deep_copy increments refcount              |
| `refc_binary_gc_preserves`           | `heap.rs`         | refc survives GC, refcount unchanged       |
| `refc_binary_gc_decrements`          | `heap.rs`         | unreachable refc decrements on GC          |
| `refc_binary_dealloc_on_zero`        | `heap.rs`         | backing freed when refcount hits 0         |
| `subbinary_from_refc`                | `heap.rs`         | sub-binary shares backing, offset correct  |
| `refc_binary_process_exit_cleanup`   | `scheduler test`  | process exit decrements all refcounts      |

### End-to-end tests (Erlang)

| Test file                   | What it validates                                  |
|-----------------------------|----------------------------------------------------|
| `binary_message.erl`        | Small binary survives cross-process send           |
| `binary_message_large.erl`  | 4 KiB binary survives cross-process send           |
| `binary_message_nested.erl` | Binary inside tuple/list survives send             |
| `binary_message_shared.erl` | `{B, B}` — both copies identical after send        |
| `binary_subbinary.erl`      | `<<_:N/binary, Rest/binary>>` works for large bins |
| `binary_refc_gc.erl`        | Force GC after receiving large binary, data intact |

---

## Ordering & Dependencies

```
Phase 0.1 (tests)               ✅ done
      │
Phase 0.2 (unified accessor)    ✅ done
      │
Phase 1 (backing + alloc)       ✅ done (Arc<BinaryData> instead of AtomicU64)
      │
Phase 2 (refcount in msg/GC/exit) ✅ done
      │
Phase 2.5 (binary virtual heap) ✅ done — GC triggers on off-heap binary pressure
      │
Phase 3 (sub-binaries)          ✅ done (alloc_refc_binary_from_arc with offset)
      │
Phase 4 (I/O integration)       ← optimization, avoids extra copy for I/O results
      │
Phase 5 (full test suite)       ← runs throughout, but final validation here
      │
Phase 6 (idle heap compaction)  ← shrink long-idle process heaps to reclaim RSS
```

Phases 0-3 and 2.5 are implemented.  Phases 4-6 can follow independently.

---

## Phase 6 — Idle heap compaction

**Status:** not started.

**Why:** After a traffic burst, processes that grew large heaps during peak
load keep their oversized arenas indefinitely.  Even with jemalloc's
background page decay (~10 s), the Bump arena itself is never shrunk — it
only grows.  GC replaces the arena with a fresh one sized to live data, but
GC only triggers when the process allocates past its threshold.  An idle
process never allocates, so it never GCs, and its oversized arena persists.

BEAM solves this with `fullsweep_after` — after N minor GCs without a full
sweep, the next GC does a full collection.  For nera's single-generation
collector, the analogous mechanism is: if a process has been idle (no
reductions consumed) for N scheduler ticks, force a `collect()` to replace
the oversized arena with a minimal one.

### 6.1  Idle detection

Add an `idle_ticks: u32` counter to `Process`.  Each scheduler tick (or
each time the worker picks up the process and finds no work), increment
`idle_ticks`.  Reset to 0 whenever the process runs reductions.

### 6.2  Compaction trigger

When `idle_ticks >= IDLE_COMPACT_THRESHOLD` (e.g., 10 ticks) **and**
`heap.bytes_allocated > DEFAULT_GC_THRESHOLD`:
- Run `heap.collect()` with the process's current roots.
- The new arena is sized to live data (typically small for an idle
  process).
- The old oversized arena is dropped, freeing memory back through
  jemalloc.
- Reset `idle_ticks` to 0 and set a flag to avoid re-compacting until
  the process becomes active again.

### 6.3  Safety considerations

- Compaction must only run when the process is not executing (i.e., in
  the `Waiting` or `Ready` state with no active stack frames).
- The root set for an idle process is: mailbox terms, process dictionary,
  registered name, and any terms stored in `ctx.result`.
- Must not interfere with receive timeout deadlines or pending I/O.

### 6.4  Files

| File            | Change                                              |
|-----------------|-----------------------------------------------------|
| `process.rs`    | Add `idle_ticks` counter                            |
| `scheduler.rs`  | Increment/reset counter, trigger compaction         |
| `heap.rs`       | No changes — existing `collect()` suffices          |

---

## Design Decisions Summary

| Decision                  | Choice                           | Rationale                                                   |
|---------------------------|----------------------------------|-------------------------------------------------------------|
| Threshold                 | 64 bytes                         | Matches BEAM, avoids atomic overhead for small bins         |
| Refcount type             | `Arc<BinaryData>` (was `AtomicU64`) | Same atomic refcount; less unsafe code, Rust-idiomatic      |
| Backing allocation        | `Arc::new(BinaryData::new(bytes))`              | Simple, correct; custom allocator can come later            |
| Build buffer              | Promote-after-build              | Simpler than mutable refc during construction               |
| GC tracking               | One `Arc<BinaryData>` per backing address | Sweeps visit distinct backings, not duplicate handles |
| Sub-binary representation | Same 3-word descriptor + offset  | Reuses existing reserved layout                             |
| Mutability                | Backing immutable after creation | Erlang binaries are immutable; `put_*` only on build buffer |
| Binary virtual heap       | Descriptor charges, distinct live pressure and legacy multiplicities | Preserves trigger policy independently of owner count |
