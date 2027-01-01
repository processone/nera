//! Type conversion BIFs: atom_to_list, integer_to_list, etc.

#![allow(unused_unsafe)]

use super::helpers::*;
use crate::bif;
use crate::process::ProcessContext;
use crate::term::*;

/// erlang:atom_to_list/1
#[no_mangle]
pub unsafe extern "C" fn nera_rt_atom_to_list(ctx: *mut ProcessContext, term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| bif::bif_atom_to_list(heap, &[ErlTerm(term)]));
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:list_to_atom/1
#[no_mangle]
pub unsafe extern "C" fn nera_rt_list_to_atom(ctx: *mut ProcessContext, term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| bif::bif_list_to_atom(heap, &[ErlTerm(term)]));
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:integer_to_list/1
#[no_mangle]
pub unsafe extern "C" fn nera_rt_integer_to_list(ctx: *mut ProcessContext, term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| bif::bif_integer_to_list(heap, &[ErlTerm(term)]));
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:integer_to_list/2 — convert integer to list of digit codepoints in given base.
/// Base must be 2..36.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_integer_to_list_2(
    ctx: *mut ProcessContext,
    term: u64,
    base_term: u64,
) -> u64 {
    use crate::term::ErlTerm;
    let base = match ErlTerm(base_term).as_small_int() {
        Some(b) if (2..=36).contains(&b) => b as u32,
        _ => return raise_badarg(ctx),
    };
    let t = ErlTerm(term);
    let s = if let Some(v) = t.as_small_int() {
        if v < 0 {
            let mag = (-(v as i128)) as u128;
            format!("-{}", super::binary_ops::radix_fmt(mag, base))
        } else {
            super::binary_ops::radix_fmt(v as u128, base)
        }
    } else if let Some(big) = crate::bigint::term_to_bigint(t) {
        use num_traits::Signed;
        if big.is_negative() {
            let mag = (-&big).to_biguint().unwrap();
            format!("-{}", mag.to_str_radix(base))
        } else {
            big.to_biguint().unwrap().to_str_radix(base)
        }
    } else {
        return raise_badarg(ctx);
    };
    // Erlang uses uppercase hex digits
    let s = s.to_ascii_uppercase();
    with_ctx_heap(ctx, |heap| {
        let codepoints: Vec<ErlTerm> = s.chars().map(|c| ErlTerm::small_int(c as i64)).collect();
        heap.alloc_list_from_slice(&codepoints).0
    })
}

/// erlang:list_to_integer/1
#[no_mangle]
pub unsafe extern "C" fn nera_rt_list_to_integer(ctx: *mut ProcessContext, term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| bif::bif_list_to_integer(heap, &[ErlTerm(term)]));
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:list_to_float/1 — every element must be a byte, as BEAM copies the
/// whole list into a C string before parsing it with `parse_float_text`.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_list_to_float(ctx: *mut ProcessContext, term: u64) -> u64 {
    let mut bytes = Vec::new();
    let mut cursor = ErlTerm(term);
    while let Some(ptr) = cursor.as_cons_ptr() {
        match unsafe { (*ptr).head.as_small_int() } {
            Some(byte @ 0..=255) => bytes.push(byte as u8),
            _ => return raise_badarg(ctx),
        }
        cursor = unsafe { (*ptr).tail };
    }
    if !cursor.is_nil() {
        return raise_badarg(ctx);
    }
    match parse_float_text(&bytes) {
        Some(value) => with_ctx_heap(ctx, |heap| heap.alloc_float(value).0),
        None => raise_badarg(ctx),
    }
}

/// Reads text with the grammar of BEAM's `sys_chars_to_double`: an optional
/// sign, digits, a `.` or `,` radix, digits and an optional exponent, with
/// nothing around them. BEAM reads the text as a C string, so it ends at the
/// first NUL byte. A value beyond the float range is `None`; one below it
/// becomes a subnormal or a zero of its sign, as `strtod` returns it.
pub(crate) fn parse_float_text(text: &[u8]) -> Option<f64> {
    let end = text
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(text.len());
    let text = &text[..end];
    let mut at = 0;
    let negative = text.first() == Some(&b'-');
    if matches!(text.first(), Some(b'+' | b'-')) {
        at += 1;
    }
    let whole = ascii_digits(text, &mut at);
    let radix = text.get(at).copied();
    if whole.is_empty() || !matches!(radix, Some(b'.' | b',')) {
        return None;
    }
    at += 1;
    let fraction = ascii_digits(text, &mut at);
    if fraction.is_empty() {
        return None;
    }
    let mut exponent = 0i64;
    if matches!(text.get(at), Some(b'e' | b'E')) {
        at += 1;
        let exponent_negative = text.get(at) == Some(&b'-');
        if matches!(text.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        let digits = ascii_digits(text, &mut at);
        if digits.is_empty() {
            return None;
        }
        // Past this bound every nonzero value is beyond the float range or
        // rounds to zero, since no list in memory has as many digits.
        const BOUND: i64 = 1 << 50;
        exponent = digits.iter().fold(0, |sum, &digit| {
            (sum * 10 + i64::from(digit - b'0')).min(BOUND)
        });
        if exponent_negative {
            exponent = -exponent;
        }
    }
    if at != text.len() {
        return None;
    }
    // BEAM's strtod stops at a `,` radix first, and BEAM rejects the text
    // when the digits before it are already beyond the float range.
    if radix == Some(b',') {
        decimal_magnitude(whole, whole.len() as i64)?;
    }
    let digits = [whole, fraction].concat();
    let magnitude = decimal_magnitude(&digits, whole.len() as i64 + exponent)?;
    Some(if negative { -magnitude } else { magnitude })
}

fn ascii_digits<'a>(text: &'a [u8], at: &mut usize) -> &'a [u8] {
    let start = *at;
    while text.get(*at).is_some_and(u8::is_ascii_digit) {
        *at += 1;
    }
    &text[start..*at]
}

/// The float nearest to 0.`digits` × 10^`point`, or `None` beyond the float
/// range. Rust's parser rounds like `strtod`, but stops growing an exponent
/// near 65536 without counting the mantissa's zeros, so `0.` followed by
/// 100000 zeros, `1` and `e1000000` would read as 0.1. It gets only the
/// significant digits and an exponent near the float range.
fn decimal_magnitude(digits: &[u8], point: i64) -> Option<f64> {
    let zeros = digits.iter().take_while(|&&digit| digit == b'0').count();
    let digits = &digits[zeros..];
    let point = point - zeros as i64;
    // 0.d × 10^point lies in [10^(point-1), 10^point): from 10^309 it is
    // beyond the largest float, and below 10^-330 it rounds to zero.
    if digits.is_empty() || point < -330 {
        return Some(0.0);
    }
    if point > 309 {
        return None;
    }
    let text = format!("0.{}e{point}", std::str::from_utf8(digits).ok()?);
    let value: f64 = text.parse().ok()?;
    value.is_finite().then_some(value)
}

/// erlang:float_to_list/1
#[no_mangle]
pub unsafe extern "C" fn nera_rt_float_to_list(ctx: *mut ProcessContext, term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| bif::bif_float_to_list(heap, &[ErlTerm(term)]));
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:float_to_list/2
#[no_mangle]
pub unsafe extern "C" fn nera_rt_float_to_list_2(
    ctx: *mut ProcessContext,
    term: u64,
    options: u64,
) -> u64 {
    let result = with_ctx_heap(ctx, |heap| {
        bif::bif_float_to_list(heap, &[ErlTerm(term), ErlTerm(options)])
    });
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:list_to_tuple/1
#[no_mangle]
pub unsafe extern "C" fn nera_rt_list_to_tuple(ctx: *mut ProcessContext, term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| bif::bif_list_to_tuple(heap, &[ErlTerm(term)]));
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:tuple_to_list/1
#[no_mangle]
pub unsafe extern "C" fn nera_rt_tuple_to_list(ctx: *mut ProcessContext, term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| bif::bif_tuple_to_list(heap, &[ErlTerm(term)]));
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:setelement/3
#[no_mangle]
pub unsafe extern "C" fn nera_rt_setelement(
    ctx: *mut ProcessContext,
    index: u64,
    tuple: u64,
    value: u64,
) -> u64 {
    let result = with_ctx_heap(ctx, |heap| {
        bif::bif_setelement(heap, &[ErlTerm(index), ErlTerm(tuple), ErlTerm(value)])
    });
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:make_tuple/2
#[no_mangle]
pub unsafe extern "C" fn nera_rt_make_tuple_2(
    ctx: *mut ProcessContext,
    arity: u64,
    init_value: u64,
) -> u64 {
    let result = with_ctx_heap(ctx, |heap| {
        bif::bif_make_tuple_2(heap, &[ErlTerm(arity), ErlTerm(init_value)])
    });
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:make_tuple/3
#[no_mangle]
pub unsafe extern "C" fn nera_rt_make_tuple_3(
    ctx: *mut ProcessContext,
    arity: u64,
    default_value: u64,
    init_list: u64,
) -> u64 {
    let result = with_ctx_heap(ctx, |heap| {
        bif::bif_make_tuple_3(
            heap,
            &[ErlTerm(arity), ErlTerm(default_value), ErlTerm(init_list)],
        )
    });
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// erlang:append_element/2
#[no_mangle]
pub unsafe extern "C" fn nera_rt_append_element(
    ctx: *mut ProcessContext,
    tuple: u64,
    element: u64,
) -> u64 {
    let result = with_ctx_heap(ctx, |heap| {
        bif::bif_append_element(heap, &[ErlTerm(tuple), ErlTerm(element)])
    });
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}
