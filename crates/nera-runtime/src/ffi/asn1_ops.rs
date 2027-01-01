//! Term conversion for `asn1rt_nif:decode_ber_tlv/1` and `encode_ber_tlv/1`.
use super::asn1_ber::{decode, encode, Tlv, Value};
use super::helpers::{binary_data_bits, raise_error, with_ctx_heap};
use crate::atom_table::global_atom_table;
use crate::heap::ProcessHeap;
use crate::process::ProcessContext;
use crate::term::*;

/// OTP raises `{error, {asn1, {invalid_value, N}}}`; callers only match
/// `{error, {asn1, _}}`.
unsafe fn raise_asn1(ctx: *mut ProcessContext, position: usize) -> u64 {
    let reason = with_ctx_heap(ctx, |heap| {
        let atoms = global_atom_table();
        let detail = heap.alloc_tuple(&[
            ErlTerm::atom(atoms.intern("invalid_value")),
            ErlTerm::small_int(position as i64),
        ]);
        let asn1 = heap.alloc_tuple(&[ErlTerm::atom(atoms.intern("asn1")), detail]);
        heap.alloc_tuple(&[ErlTerm::atom(atoms.intern("error")), asn1])
    });
    raise_error(ctx, reason.0)
}

fn to_term(heap: &mut ProcessHeap, tlv: &Tlv) -> ErlTerm {
    let value = match &tlv.value {
        Value::Primitive(bytes) | Value::Raw(bytes) => heap.alloc_binary_auto(bytes),
        Value::Constructed(children) => {
            let terms: Vec<ErlTerm> = children.iter().map(|c| to_term(heap, c)).collect();
            let mut list = ErlTerm::nil();
            for t in terms.iter().rev() {
                list = heap.alloc_cons(*t, list);
            }
            list
        }
    };
    heap.alloc_tuple(&[ErlTerm::small_int(tlv.tag as i64), value])
}

/// asn1rt_nif:decode_ber_tlv/1 — `{Tlv, Rest}` for the first TLV of a binary.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_asn1_decode_ber_tlv(ctx: *mut ProcessContext, data: u64) -> u64 {
    let Some((ptr, bits)) = binary_data_bits(ErlTerm(data)) else {
        return super::helpers::raise_badarg(ctx);
    };
    if bits % 8 != 0 {
        return super::helpers::raise_badarg(ctx);
    }
    let input = std::slice::from_raw_parts(ptr, bits / 8);
    match decode(input) {
        Ok((tlv, used)) => with_ctx_heap(ctx, |heap| {
            let term = to_term(heap, &tlv);
            let rest = heap.alloc_binary_auto(&input[used..]);
            heap.alloc_tuple(&[term, rest]).0
        }),
        Err(invalid) => raise_asn1(ctx, invalid.0),
    }
}

const MAX_DEPTH: usize = 128;

unsafe fn from_term(term: ErlTerm, depth: usize) -> Option<Tlv> {
    if depth > MAX_DEPTH {
        return None;
    }
    let ptr = term.as_boxed_ptr()?;
    let header = BoxedHeader(*ptr);
    if header.subtype() != BOXED_TUPLE || header.arity() != 2 {
        return None;
    }
    let tag = ErlTerm(*ptr.add(1)).as_small_int()?;
    if !(0..=0x3_ffff).contains(&tag) {
        return None;
    }
    let value = ErlTerm(*ptr.add(2));
    if let Some((bytes, bits)) = binary_data_bits(value) {
        if bits % 8 != 0 {
            return None;
        }
        let content = std::slice::from_raw_parts(bytes, bits / 8).to_vec();
        return Some(Tlv {
            tag: tag as u32,
            value: Value::Primitive(content),
        });
    }
    let mut children = Vec::new();
    let mut cursor = value;
    while let Some(cell) = cursor.as_cons_ptr() {
        let head = (*cell).head;
        cursor = (*cell).tail;
        if let Some((bytes, bits)) = binary_data_bits(head) {
            if bits % 8 != 0 {
                return None;
            }
            let raw = std::slice::from_raw_parts(bytes, bits / 8).to_vec();
            children.push(Tlv {
                tag: 0,
                value: Value::Raw(raw),
            });
        } else {
            children.push(from_term(head, depth + 1)?);
        }
    }
    if !cursor.is_nil() {
        return None;
    }
    Some(Tlv {
        tag: tag as u32,
        value: Value::Constructed(children),
    })
}

/// asn1rt_nif:encode_ber_tlv/1 — the encoding of a `{Tag, Value}` TLV.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_asn1_encode_ber_tlv(ctx: *mut ProcessContext, tlv: u64) -> u64 {
    let Some(parsed) = from_term(ErlTerm(tlv), 0) else {
        return super::helpers::raise_badarg(ctx);
    };
    match encode(&parsed) {
        Ok(bytes) => with_ctx_heap(ctx, |heap| heap.alloc_binary_auto(&bytes).0),
        Err(invalid) => raise_asn1(ctx, invalid.0),
    }
}
