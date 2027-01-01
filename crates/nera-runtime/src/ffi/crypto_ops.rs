//! crypto:hash/2 and crypto:strong_rand_bytes/1, with OTP 29's results.
use super::helpers::binary_data_bits;
use super::helpers::{flatten_iolist, raise_badarg, with_ctx_heap};
use crate::atom_table::{global_atom_table, ATOM_ERROR, ATOM_FALSE, ATOM_TRUE};
use crate::process::ProcessContext;
use crate::term::ErlTerm;
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};

/// Digest of data for an OTP digest type name, or None for unsupported types.
fn digest(kind: &str, data: &[u8]) -> Option<Vec<u8>> {
    Some(match kind {
        "md5" => Md5::digest(data).to_vec(),
        "sha" => Sha1::digest(data).to_vec(),
        "sha224" => Sha224::digest(data).to_vec(),
        "sha256" => Sha256::digest(data).to_vec(),
        "sha384" => Sha384::digest(data).to_vec(),
        "sha512" => Sha512::digest(data).to_vec(),
        _ => return None,
    })
}

/// crypto:hash/2 — digest of an iodata for md5, sha, sha224, sha256, sha384
/// and sha512. Other types, and data that is not iodata, raise badarg.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_crypto_hash(
    ctx: *mut ProcessContext,
    type_term: u64,
    data_term: u64,
) -> u64 {
    let Some(kind) = ErlTerm(type_term)
        .as_atom_id()
        .and_then(|id| global_atom_table().resolve(id))
    else {
        return raise_badarg(ctx);
    };
    let mut buf = Vec::new();
    if !unsafe { flatten_iolist(ErlTerm(data_term), &mut buf) } {
        return raise_badarg(ctx);
    }
    match digest(&kind, &buf) {
        Some(out) => with_ctx_heap(ctx, |heap| heap.alloc_binary_auto(&out).0),
        None => raise_badarg(ctx),
    }
}

/// crypto:strong_rand_bytes/1 — N bytes from the operating system's
/// cryptographically secure generator. N must be a non-negative integer.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_crypto_strong_rand_bytes(
    ctx: *mut ProcessContext,
    n_term: u64,
) -> u64 {
    let n = match ErlTerm(n_term).as_small_int() {
        Some(n) if n >= 0 => n as usize,
        _ => return raise_badarg(ctx),
    };
    let mut buf = Vec::new();
    if buf.try_reserve_exact(n).is_err() {
        return raise_badarg(ctx);
    }
    buf.resize(n, 0);
    if getrandom::getrandom(&mut buf).is_err() {
        return raise_badarg(ctx);
    }
    with_ctx_heap(ctx, |heap| heap.alloc_binary_auto(&buf).0)
}

/// crypto:nera_native/2 — the primitives behind `crypto.erl`. The first
/// argument is an operation atom, the second a flat list of binaries, atoms
/// and small integers. A failure answers `{nera_fail, Description}` and
/// `crypto.erl` turns it into OTP's error term.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_crypto_native(
    ctx: *mut ProcessContext,
    op_term: u64,
    args_term: u64,
) -> u64 {
    use super::crypto_native::{run, Arg, Out};
    let atoms = global_atom_table();
    let Some(op) = ErlTerm(op_term)
        .as_atom_id()
        .and_then(|id| atoms.resolve(id))
    else {
        return raise_badarg(ctx);
    };
    let mut args = Vec::new();
    let mut cursor = ErlTerm(args_term);
    while let Some(cell) = cursor.as_cons_ptr() {
        let head = (*cell).head;
        cursor = (*cell).tail;
        if let Some(n) = head.as_small_int() {
            args.push(Arg::Int(n));
        } else if let Some(name) = head.as_atom_id().and_then(|id| atoms.resolve(id)) {
            args.push(Arg::Atom(name));
        } else if let Some((ptr, bits)) = binary_data_bits(head) {
            // A bitstring that is not whole bytes is not a binary here.
            if bits % 8 != 0 {
                return raise_badarg(ctx);
            }
            args.push(Arg::Bin(std::slice::from_raw_parts(ptr, bits / 8)));
        } else {
            return raise_badarg(ctx);
        }
    }
    if !cursor.is_nil() {
        return raise_badarg(ctx);
    }
    let out = run(&op, &args);
    with_ctx_heap(ctx, |heap| match out {
        Out::Bin(b) => heap.alloc_binary_auto(&b).0,
        Out::Bins(list) => {
            let mut result = ErlTerm::nil();
            for b in list.iter().rev() {
                let bin = heap.alloc_binary_auto(b);
                result = heap.alloc_cons(bin, result);
            }
            result.0
        }
        Out::Bool(v) => ErlTerm::atom(if v { ATOM_TRUE } else { ATOM_FALSE }).0,
        Out::ErrorAtom => ErlTerm::atom(ATOM_ERROR).0,
        Out::Fail(desc) => {
            let tag = ErlTerm::atom(atoms.intern("nera_fail"));
            let text = heap.alloc_binary_auto(desc.as_bytes());
            heap.alloc_tuple(&[tag, text]).0
        }
    })
}

#[cfg(test)]
mod tests {
    use super::digest;

    // Published test vectors for "abc" (FIPS 180, RFC 1321).
    #[test]
    fn digests_match_published_vectors() {
        let hex = |k: &str| {
            digest(k, b"abc")
                .unwrap()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        assert_eq!(hex("md5"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex("sha"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(hex("sha256").starts_with("ba7816bf8f01cfea"));
        assert!(digest("sha3_256", b"").is_none());
    }
}
