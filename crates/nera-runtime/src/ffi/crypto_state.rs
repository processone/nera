//! `crypto:crypto_init/4` and `crypto:crypto_update/2` state: one opaque native
//! resource that owns the key, the chaining block and the buffered bytes. The
//! reference is not an atomics array or any other readable term, so Erlang code
//! cannot reach the key through a public API.
//!
//! The allocation is released with its last handle: every heap, message
//! fragment and ETS table that holds a descriptor retains the `Arc`
//! (`resource::owner_by_id`), and dropping the last one zeroes the key.

use super::crypto_native::{block_cipher, Out};
use super::helpers::{binary_data_bits, iodata_to_bytes, raise_badarg, with_ctx_heap};
use crate::atom_table::{global_atom_table, ATOM_FALSE, ATOM_TRUE};
use crate::process::ProcessContext;
use crate::resource::{self, owned_from_term, ReferenceResource};
use crate::term::ErlTerm;
use std::sync::{Arc, Mutex};

const BLOCK: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Ctr,
    Cbc,
    Ecb,
}

#[derive(Clone)]
struct Inner {
    /// CTR counter, or the CBC chaining block.
    block: [u8; BLOCK],
    /// Bytes of a partial block carried to the next update (CBC and ECB).
    pending: Vec<u8>,
    /// Bytes already used of the current CTR block.
    offset: usize,
}

pub(crate) struct CryptoState {
    mode: Mode,
    encrypt: bool,
    key: Vec<u8>,
    inner: Mutex<Inner>,
    /// Registry id carried by every handle; see `resource::new_owned`.
    id: u64,
}

// SAFETY: this is the sole native type associated with this resource kind.
unsafe impl ReferenceResource for CryptoState {
    const KIND: crate::term::ReferenceKind = crate::term::ReferenceKind::Crypto;
    const OWNED: bool = true;
    fn owned_id(&self) -> u64 {
        self.id
    }
}

impl CryptoState {
    fn wipe_secrets(&mut self) {
        #[cfg(test)]
        WIPES.with(|count| count.set(count.get() + 1));
        wipe(&mut self.key);
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        wipe(&mut inner.block);
        wipe(&mut inner.pending);
    }
}

impl Drop for CryptoState {
    fn drop(&mut self) {
        resource::release(self.id);
        self.wipe_secrets();
    }
}

/// Overwrite secret bytes in a way the optimizer may not remove.
fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` is a valid, exclusive reference.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
thread_local! {
    /// Destructor runs of `wipe_secrets` on this thread, for the Drop test.
    static WIPES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl CryptoState {
    /// A new owned state, registered under a fresh handle id.
    pub(crate) fn create(mode: Mode, key: &[u8], iv: &[u8; BLOCK], encrypt: bool) -> Arc<Self> {
        resource::new_owned(|id| Self::new(mode, key, iv, encrypt, id))
    }

    fn new(mode: Mode, key: &[u8], iv: &[u8; BLOCK], encrypt: bool, id: u64) -> Self {
        CryptoState {
            id,
            mode,
            encrypt,
            key: key.to_vec(),
            inner: Mutex::new(Inner {
                block: *iv,
                pending: Vec::new(),
                offset: 0,
            }),
        }
    }

    /// Process `data` and advance the state. The state is replaced only after
    /// the cipher succeeded, so a failed call leaves it as it was.
    pub(crate) fn update(&self, data: &[u8]) -> Result<Vec<u8>, Out> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = guard.clone();
        let out = match self.mode {
            Mode::Ctr => {
                let mut input = vec![0u8; next.offset];
                input.extend_from_slice(data);
                let full = block_cipher("ctr", &self.key, &next.block, &input, true, "none")?;
                let total = next.offset + data.len();
                let counter = u128::from_be_bytes(next.block).wrapping_add((total / BLOCK) as u128);
                next.block = counter.to_be_bytes();
                next.offset = total % BLOCK;
                full[input.len() - data.len()..].to_vec()
            }
            Mode::Cbc | Mode::Ecb => {
                let mut all = std::mem::take(&mut next.pending);
                all.extend_from_slice(data);
                let whole = all.len() / BLOCK * BLOCK;
                let rest = all.split_off(whole);
                let name = if self.mode == Mode::Cbc { "cbc" } else { "ecb" };
                let out = if all.is_empty() {
                    Vec::new()
                } else {
                    block_cipher(name, &self.key, &next.block, &all, self.encrypt, "none")?
                };
                if self.mode == Mode::Cbc && !all.is_empty() {
                    let chain = if self.encrypt { &out } else { &all };
                    next.block.copy_from_slice(&chain[chain.len() - BLOCK..]);
                }
                next.pending = rest;
                out
            }
        };
        *guard = next;
        Ok(out)
    }
}

/// crypto:nera_state_new(Mode, Key, IV, Encrypt) -> state reference. `crypto.erl`
/// has already checked the key and IV sizes, so a wrong size here is badarg.
///
/// # Safety
/// `ctx` must be the live process context and the terms its live arguments.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_crypto_state_new(
    ctx: *mut ProcessContext,
    mode_term: u64,
    key_term: u64,
    iv_term: u64,
    encrypt_term: u64,
) -> u64 {
    let atoms = global_atom_table();
    let mode = match ErlTerm(mode_term)
        .as_atom_id()
        .and_then(|id| atoms.resolve(id))
        .as_deref()
    {
        Some("ctr") => Mode::Ctr,
        Some("cbc") => Mode::Cbc,
        Some("ecb") => Mode::Ecb,
        _ => return raise_badarg(ctx),
    };
    let encrypt = match ErlTerm(encrypt_term).as_atom_id() {
        Some(id) if id == ATOM_TRUE => true,
        Some(id) if id == ATOM_FALSE => false,
        _ => return raise_badarg(ctx),
    };
    let (Some((kp, kb)), Some((ip, ib))) = (
        binary_data_bits(ErlTerm(key_term)),
        binary_data_bits(ErlTerm(iv_term)),
    ) else {
        return raise_badarg(ctx);
    };
    if kb % 8 != 0 || ![128, 192, 256].contains(&kb) || ib != BLOCK * 8 {
        return raise_badarg(ctx);
    }
    let key = std::slice::from_raw_parts(kp, kb / 8);
    let mut iv = [0u8; BLOCK];
    iv.copy_from_slice(std::slice::from_raw_parts(ip, BLOCK));
    let state = CryptoState::create(mode, key, &iv, encrypt);
    with_ctx_heap(ctx, |heap| heap.alloc_resource(state).0)
}

/// crypto:nera_state_update(State, Data) -> binary, or the atom `bad_data` when
/// Data is not iodata, or `bad_state` when State is not a crypto state. Data is
/// checked first, as OTP does. A bare byte is not iodata at the root.
///
/// # Safety
/// `ctx` must be the live process context and the terms its live arguments.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_crypto_state_update(
    ctx: *mut ProcessContext,
    state_term: u64,
    data_term: u64,
) -> u64 {
    let atoms = global_atom_table();
    let Some(data) = iodata_to_bytes(ErlTerm(data_term)) else {
        return ErlTerm::atom(atoms.intern("bad_data")).0;
    };
    let Some(state) = owned_from_term::<CryptoState>(ErlTerm(state_term)) else {
        return ErlTerm::atom(atoms.intern("bad_state")).0;
    };
    match state.update(&data) {
        Ok(out) => with_ctx_heap(ctx, |heap| heap.alloc_binary_auto(&out).0),
        Err(Out::Fail(desc)) => with_ctx_heap(ctx, |heap| {
            let tag = ErlTerm::atom(atoms.intern("nera_fail"));
            let text = heap.alloc_binary_auto(desc.as_bytes());
            heap.alloc_tuple(&[tag, text]).0
        }),
        Err(_) => raise_badarg(ctx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::ResourceRef;

    // NIST SP 800-38A F.5.1 (CTR-AES128), F.2.1 (CBC-AES128), F.1.1 (ECB-AES128).
    const KEY: [u8; 16] = [
        0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f,
        0x3c,
    ];
    const PLAIN: [u8; 32] = [
        0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17,
        0x2a, 0xae, 0x2d, 0x8a, 0x57, 0x1e, 0x03, 0xac, 0x9c, 0x9e, 0xb7, 0x6f, 0xac, 0x45, 0xaf,
        0x8e, 0x51,
    ];
    const CTR_IV: [u8; 16] = [
        0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe,
        0xff,
    ];
    const CTR_CIPHER: [u8; 32] = [
        0x87, 0x4d, 0x61, 0x91, 0xb6, 0x20, 0xe3, 0x26, 0x1b, 0xef, 0x68, 0x64, 0x99, 0x0d, 0xb6,
        0xce, 0x98, 0x06, 0xf6, 0x6b, 0x79, 0x70, 0xfd, 0xff, 0x86, 0x17, 0x18, 0x7b, 0xb9, 0xff,
        0xfd, 0xff,
    ];
    const CBC_IV: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    const CBC_CIPHER: [u8; 32] = [
        0x76, 0x49, 0xab, 0xac, 0x81, 0x19, 0xb2, 0x46, 0xce, 0xe9, 0x8e, 0x9b, 0x12, 0xe9, 0x19,
        0x7d, 0x50, 0x86, 0xcb, 0x9b, 0x50, 0x72, 0x19, 0xee, 0x95, 0xdb, 0x11, 0x3a, 0x91, 0x76,
        0x78, 0xb2,
    ];

    fn run_pieces(state: &CryptoState, data: &[u8], cuts: &[usize]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut at = 0;
        for &cut in cuts.iter().chain(std::iter::once(&data.len())) {
            out.extend(state.update(&data[at..cut]).unwrap());
            at = cut;
        }
        out
    }

    #[test]
    fn ctr_stream_matches_sp800_38a_for_any_split() {
        for cuts in [&[][..], &[5], &[16], &[3, 20], &[1, 2, 3, 31]] {
            let state = CryptoState::create(Mode::Ctr, &KEY, &CTR_IV, true);
            assert_eq!(run_pieces(&state, &PLAIN, cuts), CTR_CIPHER, "{cuts:?}");
        }
    }

    #[test]
    fn cbc_stream_matches_sp800_38a_for_any_split_both_ways() {
        for cuts in [&[][..], &[5], &[16], &[15, 17], &[1, 2, 3, 31]] {
            let enc = CryptoState::create(Mode::Cbc, &KEY, &CBC_IV, true);
            assert_eq!(run_pieces(&enc, &PLAIN, cuts), CBC_CIPHER, "{cuts:?}");
            let dec = CryptoState::create(Mode::Cbc, &KEY, &CBC_IV, false);
            assert_eq!(run_pieces(&dec, &CBC_CIPHER, cuts), PLAIN, "{cuts:?}");
        }
    }

    /// NIST SP 800-38A F.1.1, ECB-AES128: all four blocks, from the standard.
    #[test]
    fn ecb_stream_matches_sp800_38a_and_buffers_a_partial_block() {
        let plain: Vec<u8> = [
            "6bc1bee22e409f96e93d7e117393172a",
            "ae2d8a571e03ac9c9eb76fac45af8e51",
            "30c81c46a35ce411e5fbc1191a0a52ef",
            "f69f2445df4f9b17ad2b417be66c3710",
        ]
        .iter()
        .flat_map(|h| unhex(h))
        .collect();
        let cipher: Vec<u8> = [
            "3ad77bb40d7a3660a89ecaf32466ef97",
            "f5d3d58503b9699de785895a96fdbaaf",
            "43b1cd7f598ece23881b00e3ed030688",
            "7b0c785e27e8ad3f8223207104725dd4",
        ]
        .iter()
        .flat_map(|h| unhex(h))
        .collect();
        for cuts in [&[][..], &[7], &[16], &[15, 17], &[1, 2, 3, 40]] {
            let enc = CryptoState::create(Mode::Ecb, &KEY, &[0; 16], true);
            assert_eq!(run_pieces(&enc, &plain, cuts), cipher, "{cuts:?}");
            let dec = CryptoState::create(Mode::Ecb, &KEY, &[0; 16], false);
            assert_eq!(run_pieces(&dec, &cipher, cuts), plain, "{cuts:?}");
        }
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn a_failed_update_leaves_the_state_as_it_was() {
        // A 5-byte key is refused by the cipher; the counter must not move.
        let bad = CryptoState::create(Mode::Ctr, &KEY[..5], &CTR_IV, true);
        assert!(bad.update(b"abc").is_err());
        let inner = bad.inner.lock().unwrap();
        assert_eq!(
            (inner.block, inner.offset, inner.pending.len()),
            (CTR_IV, 0, 0)
        );
    }

    fn handle(heap: &mut crate::heap::ProcessHeap) -> (ErlTerm, std::sync::Weak<CryptoState>) {
        let state = CryptoState::create(Mode::Ctr, &KEY, &CTR_IV, true);
        let weak = Arc::downgrade(&state);
        (heap.alloc_resource(state), weak)
    }

    #[test]
    fn resource_header_is_not_an_atomics_array() {
        let mut heap = crate::heap::ProcessHeap::new();
        let (term, _) = handle(&mut heap);
        // SAFETY: the term was just built on a live heap.
        unsafe {
            assert!(term.is_reference());
            assert!(owned_from_term::<CryptoState>(term).is_some());
            // The id word is not an address: the node-retained reader refuses it.
            assert!(ResourceRef::<CryptoState>::from_term(term).is_none());
            assert!(ResourceRef::<crate::atomics_module::AtomicArray>::from_term(term).is_none());
            assert!(ResourceRef::<crate::zlib_module::ZStream>::from_term(term).is_none());
            let atomic = crate::atomics_module::atomics_new(14, false).to_term(&mut heap);
            assert!(owned_from_term::<CryptoState>(atomic).is_none());
        }
    }

    #[test]
    fn release_waits_for_the_last_handle_in_a_heap() {
        let mut heap = crate::heap::ProcessHeap::new();
        let (mut term, weak) = handle(&mut heap);
        assert!(weak.upgrade().is_some());
        // SAFETY: term is the only root.
        unsafe { heap.collect_full(std::slice::from_mut(&mut term)) };
        assert!(
            weak.upgrade().is_some(),
            "a rooted handle survives a full GC"
        );
        assert_eq!(heap.resource_count(), 1);
        // SAFETY: no roots remain.
        unsafe { heap.collect_full(&mut []) };
        assert!(
            weak.upgrade().is_none(),
            "the last handle was dropped by GC"
        );
        assert_eq!(heap.resource_count(), 0);
    }

    #[test]
    fn minor_gc_keeps_a_handle_in_a_promoted_container() {
        let mut heap = crate::heap::ProcessHeap::new();
        let (handle, weak) = handle(&mut heap);
        let mut tuple = heap.alloc_tuple(&[handle, ErlTerm::small_int(1)]);
        // SAFETY: tuple is the only root; a second minor GC walks promoted data.
        unsafe {
            heap.collect_minor_for_test(std::slice::from_mut(&mut tuple));
            heap.collect_minor_for_test(std::slice::from_mut(&mut tuple));
        }
        assert!(weak.upgrade().is_some());
        drop(heap);
        assert!(
            weak.upgrade().is_none(),
            "dropping the heap releases the handle"
        );
    }

    #[test]
    fn identity_and_lifetime_follow_every_copy() {
        let mut heap = crate::heap::ProcessHeap::new();
        let (term, weak) = handle(&mut heap);
        let before = weak.strong_count();
        // SAFETY: term is a live root on `heap`.
        let fragment = unsafe { crate::message::MessageFragment::from_term(term) };
        let mut receiver = crate::heap::ProcessHeap::new();
        let copy = fragment.copy_to_heap(&mut receiver);
        assert_eq!(
            weak.strong_count(),
            before + 1,
            "the receiver owns the copy"
        );
        drop(heap);
        assert!(weak.upgrade().is_some(), "the copy outlives the sender");
        // SAFETY: the receiver heap owns the copied descriptor.
        let resource = unsafe { owned_from_term::<CryptoState>(copy) }.unwrap();
        assert_eq!(resource.update(&PLAIN).unwrap(), CTR_CIPHER);
        drop(resource);
        drop(receiver);
        assert!(weak.upgrade().is_none(), "the last heap released the state");
    }

    #[test]
    fn an_unreceived_message_keeps_the_state_until_it_is_dropped() {
        let mut heap = crate::heap::ProcessHeap::new();
        let (term, weak) = handle(&mut heap);
        // SAFETY: term is a live root on `heap`.
        let fragment = unsafe { crate::message::MessageFragment::from_term(term) };
        drop(heap);
        assert!(
            weak.upgrade().is_some(),
            "the queued message holds the handle"
        );
        drop(fragment);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn ets_rows_hold_the_state_and_release_it_with_the_row() {
        let mut heap = crate::heap::ProcessHeap::new();
        let (term, weak) = handle(&mut heap);
        let mut pool = crate::ets_pool::EtsRegionPool::new();
        // SAFETY: term is a live root on `heap`.
        let words = unsafe { crate::ets::count_heap_words(term) };
        let mut compact = crate::ets::CompactHeap::from_pool(Some(pool.alloc(words)));
        // SAFETY: term is a live root on `heap`.
        let stored = unsafe { crate::ets::deep_copy_into_compact(term, &mut compact) };
        drop(heap);
        assert!(weak.upgrade().is_some(), "the table row holds the handle");
        let mut reader = crate::heap::ProcessHeap::new();
        // SAFETY: stored lives in `compact`.
        let copy = unsafe { crate::ets::deep_copy_into_heap(stored, &mut reader) };
        drop(compact);
        assert!(
            weak.upgrade().is_some(),
            "a copy read from the row holds it too"
        );
        // SAFETY: the reader heap owns the copied descriptor.
        assert!(unsafe { owned_from_term::<CryptoState>(copy) }.is_some());
        drop(reader);
        assert!(weak.upgrade().is_none());
    }

    /// A row stored as `{1, {Handle, Big}}`, inserted into a fresh table and read
    /// back with `ets_lookup`, which borrows the table's storage.
    fn looked_up_row(
        table_name: &str,
        source: &mut crate::heap::ProcessHeap,
        reader: &mut crate::heap::ProcessHeap,
    ) -> (ErlTerm, std::sync::Weak<CryptoState>, ErlTerm) {
        let name = crate::atom_table::global_atom_table().intern(table_name);
        let table_id = crate::ets::ets_new(
            name,
            &[("set".into(), ErlTerm::nil())],
            crate::process::ProcessId::new(0),
        )
        .unwrap();
        let table = ErlTerm::small_int(table_id as i64);
        let (handle, weak) = handle(source);
        let big = source.alloc_binary_auto(&[7u8; 200]);
        let nested = source.alloc_tuple(&[handle, big]);
        let row = source.alloc_tuple(&[ErlTerm::small_int(1), nested]);
        // SAFETY: row and the key are live on their heaps for these calls.
        let found = unsafe {
            crate::ets::ets_insert(table, row).unwrap();
            crate::ets::ets_lookup(table, ErlTerm::small_int(1), reader)
        };
        assert!(crate::ets::ets_delete_table(table));
        (found, weak, table)
    }

    /// The handle and binary inside a looked-up row, as unmarked terms in the
    /// table's storage, the shape a process projects them to.
    ///
    /// # Safety
    /// `found` is a live `ets_lookup` result whose snapshot is retained.
    unsafe fn projected_pair(found: ErlTerm) -> (ErlTerm, ErlTerm) {
        let row = (*found.as_cons_ptr().unwrap()).head.as_boxed_ptr().unwrap();
        let wrapper = ErlTerm(*row.add(2));
        assert!(wrapper.is_external());
        let nested = wrapper.as_boxed_ptr().unwrap();
        (ErlTerm(*nested.add(1)), ErlTerm(*nested.add(2)))
    }

    /// A major GC that roots the whole looked-up row keeps its snapshot, and
    /// with it the handle, until the reader's heap goes away.
    #[test]
    fn a_rooted_lookup_snapshot_holds_the_handle_until_the_reader_is_dropped() {
        let mut source = crate::heap::ProcessHeap::new();
        let mut reader = crate::heap::ProcessHeap::new();
        let (mut found, weak, _) =
            looked_up_row("crypto_state_rooted_row", &mut source, &mut reader);
        drop(source);
        assert!(
            weak.upgrade().is_some(),
            "the row's snapshot still holds the handle"
        );
        // SAFETY: found is the only root; the borrowed snapshot is retained.
        unsafe { reader.collect_full(std::slice::from_mut(&mut found)) };
        assert_eq!(
            reader.borrowed_heap_count(),
            1,
            "the marked snapshot is kept"
        );
        assert!(weak.upgrade().is_some());
        drop(reader);
        assert!(
            weak.upgrade().is_none(),
            "dropping the reader released the snapshot"
        );
    }

    /// Roots projected out of the snapshot are traced: the handle and the
    /// binary backing move to the reader, the snapshot goes, and the last root
    /// releases them.
    #[test]
    fn projected_row_values_keep_their_handle_and_binary_after_the_table_is_deleted() {
        let mut source = crate::heap::ProcessHeap::new();
        let mut reader = crate::heap::ProcessHeap::new();
        let (found, weak, _) =
            looked_up_row("crypto_state_projected_row", &mut source, &mut reader);
        drop(source);
        // SAFETY: found's snapshot is retained by the reader until the collection.
        let mut roots = unsafe {
            let (handle, big) = projected_pair(found);
            [handle, big]
        };
        // SAFETY: both roots are live terms in the retained snapshot.
        unsafe { reader.collect_full(&mut roots) };
        assert_eq!(reader.borrowed_heap_count(), 0, "the snapshot is gone");
        assert_eq!(reader.resource_count(), 1);
        assert_eq!(reader.refc_binary_count(), 1);
        // SAFETY: the collection rewrote the roots into the reader's own heap.
        unsafe {
            let state = owned_from_term::<CryptoState>(roots[0]).unwrap();
            assert_eq!(
                state.update(&PLAIN).unwrap(),
                CTR_CIPHER,
                "the recovered state is usable"
            );
            drop(state);
            assert_eq!(roots[1].binary_bytes_any().unwrap(), &[7u8; 200][..]);
        }
        assert!(weak.upgrade().is_some());
        // SAFETY: no roots remain.
        unsafe { reader.collect_full(&mut []) };
        assert!(weak.upgrade().is_none(), "the last root released the state");
        assert_eq!(reader.resource_count(), 0);
        assert_eq!(reader.refc_binary_count(), 0);
    }

    /// A handle stored as a persistent_term value outlives its first heap, stays
    /// usable through every read, and is released by the erase and the last read.
    #[test]
    fn a_persistent_term_value_keeps_the_state_until_it_is_erased() {
        let key =
            ErlTerm::atom(crate::atom_table::global_atom_table().intern("crypto_state_pt_value"));
        let mut heap = crate::heap::ProcessHeap::new();
        let (value, weak) = handle(&mut heap);
        // SAFETY: key and value are live terms on `heap`.
        unsafe { crate::persistent_term::persistent_term_put(key, value) };
        drop(heap);
        assert!(
            weak.upgrade().is_some(),
            "the stored value holds the handle"
        );

        let mut reader = crate::heap::ProcessHeap::new();
        // SAFETY: the key is an atom and `reader` is live.
        let got = unsafe { crate::persistent_term::persistent_term_get(key, &mut reader) }.unwrap();
        // SAFETY: the reader heap owns the copied descriptor.
        let state = unsafe { owned_from_term::<CryptoState>(got) }.unwrap();
        assert_eq!(
            state.update(&PLAIN).unwrap(),
            CTR_CIPHER,
            "the stored state is usable"
        );
        drop(state);

        // SAFETY: the key is an atom.
        assert!(unsafe { crate::persistent_term::persistent_term_erase(key) });
        assert!(
            weak.upgrade().is_some(),
            "the reader's copy still holds the handle"
        );
        drop(reader);
        assert!(
            weak.upgrade().is_none(),
            "the erase and the last read released the state"
        );
    }

    /// A persistent_term key retains its handle until erase, and a distinct
    /// handle cannot read the entry.
    #[test]
    fn a_persistent_term_key_never_matches_a_later_handle() {
        let mut heap = crate::heap::ProcessHeap::new();
        let (key, weak) = handle(&mut heap);
        // SAFETY: key is a live root on `heap`.
        unsafe {
            crate::persistent_term::persistent_term_put(key, ErlTerm::small_int(1));
            let got = crate::persistent_term::persistent_term_get(key, &mut heap);
            assert_eq!(got.and_then(|t| t.as_small_int()), Some(1));
        }
        let id = unsafe {
            key.as_boxed_ptr()
                .unwrap()
                .add(crate::term::REFERENCE_ID_WORD_INDEX)
                .read()
        };
        drop(heap);
        assert!(
            weak.upgrade().is_some(),
            "the stored key retains its handle"
        );

        let mut later = crate::heap::ProcessHeap::new();
        let (fresh, _weak) = handle(&mut later);
        let fresh_id = unsafe {
            fresh
                .as_boxed_ptr()
                .unwrap()
                .add(crate::term::REFERENCE_ID_WORD_INDEX)
                .read()
        };
        assert_ne!(fresh_id, id, "an id is never reused");
        // SAFETY: both terms are live on `later`.
        unsafe {
            assert!(crate::persistent_term::persistent_term_get(fresh, &mut later).is_none());
            // Clean up the global entry through a descriptor with the old id.
            let words = later.alloc_words(crate::term::REFERENCE_TOTAL_WORDS);
            words.write(fresh.as_boxed_ptr().unwrap().read());
            words.add(crate::term::REFERENCE_ID_WORD_INDEX).write(id);
            let old = ErlTerm::boxed_unchecked(words);
            assert!(crate::persistent_term::persistent_term_erase(old));
        }
        assert!(
            weak.upgrade().is_none(),
            "erasing the key releases its handle"
        );
    }

    #[test]
    fn wipe_secrets_zeroes_the_key_and_buffered_bytes() {
        let state = CryptoState::new(Mode::Cbc, &KEY, &CTR_IV, true, 0);
        state.update(&PLAIN[..5]).unwrap();
        let mut state = std::mem::ManuallyDrop::new(state);
        assert!(state.key.iter().any(|b| *b != 0));
        assert_eq!(state.inner.get_mut().unwrap().pending, PLAIN[..5]);
        state.wipe_secrets();
        assert!(state.key.iter().all(|b| *b == 0));
        let inner = state.inner.get_mut().unwrap();
        assert!(inner.block.iter().all(|b| *b == 0));
        assert_eq!(
            inner.pending, [0u8; 5],
            "the five buffered bytes are zeroed in place"
        );
        // SAFETY: dropped exactly once here.
        unsafe { std::mem::ManuallyDrop::drop(&mut state) };
    }

    /// Dropping the last owner runs the destructor, which wipes and forgets
    /// the id; a heap that merely goes out of scope reaches it the same way.
    #[test]
    fn dropping_the_last_owner_wipes_and_forgets_the_state() {
        let before = WIPES.with(|count| count.get());
        let state = CryptoState::create(Mode::Ctr, &KEY, &CTR_IV, true);
        let id = state.owned_id();
        assert!(resource::is_registered(id));
        drop(state);
        assert_eq!(WIPES.with(|count| count.get()), before + 1);
        assert!(
            !resource::is_registered(id),
            "the destructor removed the registry entry"
        );
    }
}
