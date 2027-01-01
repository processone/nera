//! FFI entry points for `io` and `io_lib`.

#![allow(unused_unsafe)]

use super::helpers::*;
use crate::bif;
use crate::process::ProcessContext;
use crate::term::*;

/// io:format/2 - formatted output.
/// fmt_term is an ErlTerm list (string), args_term is an ErlTerm list.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_io_format(
    ctx: *mut ProcessContext,
    fmt_term: u64,
    args_term: u64,
) -> u64 {
    let result = with_ctx_heap(ctx, |heap| {
        bif::bif_io_format_2(heap, &[ErlTerm(fmt_term), ErlTerm(args_term)])
    });
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// io_lib:format/2 — format a string and return it as an iolist (binary).
/// Unlike io:format/2 which prints to stdout, this returns the formatted string.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_io_lib_format(
    ctx: *mut ProcessContext,
    fmt_term: u64,
    args_term: u64,
) -> u64 {
    let output = match crate::io_format::format_output(ErlTerm(fmt_term), ErlTerm(args_term)) {
        Ok(output) => output,
        Err(()) => return raise_badarg(ctx),
    };

    // Return as a list of character codes (standard iolist representation)
    with_ctx_heap(ctx, |heap| {
        let codepoints: Vec<ErlTerm> = output
            .chars()
            .map(|c| ErlTerm::small_int(c as i64))
            .collect();
        heap.alloc_list_from_slice(&codepoints).0
    })
}

/// io:format/1 - simple output.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_io_format_1(ctx: *mut ProcessContext, fmt_term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| bif::bif_io_format_1(heap, &[ErlTerm(fmt_term)]));
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

/// Render a single bounded diagnostic field as UTF-8 for the bundled server.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_format_crash_term(ctx: *mut ProcessContext, term: u64) -> u64 {
    let rendered = bif::format_crash_term(ErlTerm(term), true);
    with_ctx_heap(ctx, |heap| heap.alloc_binary_auto(rendered.as_bytes()).0)
}

/// Write Unicode chardata to the default standard output.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_io_put_chars(ctx: *mut ProcessContext, chars: u64) -> u64 {
    let converted = super::unicode::nera_rt_unicode_characters_to_binary(ctx, chars);
    let Some((ptr, len)) = binary_data(ErlTerm(converted)) else {
        return raise_badarg(ctx);
    };
    let bytes = std::slice::from_raw_parts(ptr, len);
    if crate::io_format::write_stdout(bytes).is_err() {
        return raise_badarg(ctx);
    }
    ErlTerm::atom(crate::atom_table::ATOM_OK).0
}

/// nera_internal:write_stderr/1 — write Unicode chardata to standard error,
/// for logger's `standard_error` handlers and its own failure reports.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_write_stderr(ctx: *mut ProcessContext, chars: u64) -> u64 {
    let converted = super::unicode::nera_rt_unicode_characters_to_binary(ctx, chars);
    let Some((ptr, len)) = binary_data(ErlTerm(converted)) else {
        return raise_badarg(ctx);
    };
    let bytes = std::slice::from_raw_parts(ptr, len);
    crate::diagnostic_stderr::write_diagnostic(|stderr| {
        use std::io::Write;
        stderr.write_all(bytes)?;
        stderr.flush()
    });
    ErlTerm::atom(crate::atom_table::ATOM_OK).0
}

#[cfg(test)]
mod integer_format_tests {
    use super::*;
    use crate::heap::ProcessHeap;

    fn format(fmt: &str, values: &[i64]) -> String {
        let mut heap = ProcessHeap::new();
        let mut ctx = ProcessContext::new(crate::process::ProcessId::new(1));
        ctx.heap_ptr = &mut heap;
        let chars: Vec<_> = fmt.chars().map(|c| ErlTerm::small_int(c as i64)).collect();
        let fmt = heap.alloc_list_from_slice(&chars);
        let values: Vec<_> = values.iter().copied().map(ErlTerm::small_int).collect();
        let args = heap.alloc_list_from_slice(&values);
        // All terms and the context remain live on this exclusively owned heap.
        let result = unsafe { nera_rt_io_lib_format(&mut ctx, fmt.0, args.0) };
        unsafe { bif::term_to_string(ErlTerm(result)) }.unwrap()
    }

    #[test]
    fn integer_width_radix_and_padding_match_beam() {
        for (fmt, value, expected) in [
            ("~4..0b", 0, "0000"),
            ("~0b", 7, ""),
            ("~2..0b", 99, "99"),
            ("~2..0b", 123, "**"),
            ("~4..0b", -7, "00-7"),
            ("~-4..0B", -7, "-700"),
            ("~4..xb", 7, "xxx7"),
            ("~4.16.0B", 255, "00FF"),
            ("~4.16.0b", 255, "00ff"),
            ("~.2b", 10, "1010"),
            ("~4b", 7, "   7"),
            ("~4..λb", 7, "λλλ7"),
            ("~4...b", 7, "...7"),
        ] {
            assert_eq!(format(fmt, &[value]), expected, "{fmt}");
        }
    }

    #[test]
    fn dynamic_integer_fields_consume_arguments_in_order() {
        assert_eq!(format("~*.*.*B|~2..0b", &[4, 16, 48, 255, 7]), "00FF|07");
    }

    #[test]
    fn date_fields_are_zero_padded() {
        assert_eq!(
            format(
                "~4..0b-~2..0b-~2..0bT~2..0b:~2..0b:~2..0b.~6..0bZ",
                &[2023, 8, 7, 19, 2, 24, 65432]
            ),
            "2023-08-07T19:02:24.065432Z"
        );
    }
}
