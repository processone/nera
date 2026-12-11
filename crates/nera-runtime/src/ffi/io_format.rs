//! FFI entry points for `io`, `io_lib`, and `error_logger`.

#![allow(unused_unsafe)]

use crate::bif;
use crate::process::ProcessContext;
use crate::term::*;
use super::helpers::*;

/// Get a formatted wall-clock timestamp: "HH:MM:SS".
fn format_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // Convert to HH:MM:SS (UTC)
    let time_of_day = secs % 86400;
    let hours = time_of_day / 3600;
    let minutes = (time_of_day % 3600) / 60;
    let seconds = time_of_day % 60;
    format!("{:02}:{:02}:{:02}", hours, minutes, seconds)
}

/// Check if stderr is a TTY (for color support).
fn is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal()
}

/// io:format/2 - formatted output.
/// fmt_term is an ErlTerm list (string), args_term is an ErlTerm list.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_io_format(ctx: *mut ProcessContext, fmt_term: u64, args_term: u64) -> u64 {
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
pub unsafe extern "C" fn nera_rt_io_lib_format(ctx: *mut ProcessContext, fmt_term: u64, args_term: u64) -> u64 {
    let output = match crate::io_format::format_output(ErlTerm(fmt_term), ErlTerm(args_term)) {
        Ok(output) => output,
        Err(()) => return raise_badarg(ctx),
    };

    // Return as a list of character codes (standard iolist representation)
    with_ctx_heap(ctx, |heap| {
        let codepoints: Vec<ErlTerm> = output.chars().map(|c| ErlTerm::small_int(c as i64)).collect();
        heap.alloc_list_from_slice(&codepoints).0
    })
}

/// io:format/1 - simple output.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_io_format_1(ctx: *mut ProcessContext, fmt_term: u64) -> u64 {
    let result = with_ctx_heap(ctx, |heap| {
        bif::bif_io_format_1(heap, &[ErlTerm(fmt_term)])
    });
    match result {
        Ok(val) => val.0,
        Err(_) => raise_badarg(ctx),
    }
}

// ANSI color escape sequences for log output.
const ANSI_RESET: &str  = "\x1b[0m";
const ANSI_BOLD: &str   = "\x1b[1m";
const ANSI_DIM: &str    = "\x1b[2m";
const ANSI_RED: &str    = "\x1b[31m";
const ANSI_YELLOW: &str = "\x1b[33m";
const ANSI_CYAN: &str   = "\x1b[36m";

/// Core error_logger output function.
///
/// Prints a formatted log line to stderr with optional ANSI colors:
///
///   12:34:56 [info]  <0.42.0> Connection accepted on port 11211
///   12:34:56 [error] <0.42.0> TCP error on #Port<5>: econnreset
///
/// Level: 0=info, 1=warning, 2=error
#[no_mangle]
pub unsafe extern "C" fn nera_rt_error_logger_msg(
    ctx: *mut ProcessContext,
    level_term: u64,
    fmt_term: u64,
    args_term: u64,
) -> u64 {
    let level = ErlTerm(level_term).as_small_int().unwrap_or(0);

    let fmt = ErlTerm(fmt_term);
    let args = ErlTerm(args_term);
    let body = crate::io_format::format_output(fmt, args).unwrap_or_else(|()| {
        // A bad log format must not raise in the process reporting the error.
        format!(
            "FORMAT ERROR: {} - {}",
            bif::format_term_with_strings(fmt, true),
            bif::format_term_with_strings(args, true),
        )
    });

    // Get metadata
    let timestamp = format_timestamp();
    let pid = if !ctx.is_null() {
        unsafe { (*ctx).pid }
    } else {
        crate::process::ProcessId::new(0)
    };

    let use_color = is_tty();

    // Build the log line
    let (level_tag, level_color) = match level {
        0 => ("info ", ANSI_CYAN),
        1 => ("warn ", ANSI_YELLOW),
        _ => ("error", ANSI_RED),
    };

    // Trim trailing newlines from body (we add our own)
    let body = body.trim_end_matches('\n');

    use std::io::Write;
    crate::diagnostic_stderr::write_diagnostic(|stderr| {
        if use_color {
            writeln!(
                stderr,
                "{dim}{ts}{reset} {color}{bold}[{tag}]{reset} {dim}<0.{pid}.0>{reset} {body}",
                dim = ANSI_DIM,
                ts = timestamp,
                reset = ANSI_RESET,
                color = level_color,
                bold = ANSI_BOLD,
                tag = level_tag,
                pid = pid,
                body = body,
            )
        } else {
            writeln!(stderr, "{timestamp} [{level_tag}] <0.{pid}.0> {body}")
        }
    });

    ErlTerm::atom(crate::atom_table::ATOM_OK).0
}

/// Render a single bounded diagnostic field as UTF-8 for the bundled server.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_format_crash_term(ctx: *mut ProcessContext, term: u64) -> u64 {
    let rendered = bif::format_crash_term(ErlTerm(term), true);
    with_ctx_heap(ctx, |heap| heap.alloc_binary_auto(rendered.as_bytes()).0)
}

/// error_logger:info_msg/2
#[no_mangle]
pub unsafe extern "C" fn nera_rt_error_logger_info_msg(ctx: *mut ProcessContext, fmt: u64, args: u64) -> u64 {
    nera_rt_error_logger_msg(ctx, ErlTerm::small_int(0).0, fmt, args)
}

/// error_logger:warning_msg/2
#[no_mangle]
pub unsafe extern "C" fn nera_rt_error_logger_warning_msg(ctx: *mut ProcessContext, fmt: u64, args: u64) -> u64 {
    nera_rt_error_logger_msg(ctx, ErlTerm::small_int(1).0, fmt, args)
}

/// error_logger:error_msg/2
#[no_mangle]
pub unsafe extern "C" fn nera_rt_error_logger_error_msg(ctx: *mut ProcessContext, fmt: u64, args: u64) -> u64 {
    nera_rt_error_logger_msg(ctx, ErlTerm::small_int(2).0, fmt, args)
}

/// Write Unicode chardata to the default standard output.
#[no_mangle]
pub unsafe extern "C" fn nera_rt_io_put_chars(ctx: *mut ProcessContext, chars: u64) -> u64 {
    let converted = super::unicode::nera_rt_unicode_characters_to_binary(ctx, chars);
    let Some((ptr, len)) = binary_data(ErlTerm(converted)) else { return raise_badarg(ctx); };
    let bytes = std::slice::from_raw_parts(ptr, len);
    use std::io::Write;
    let mut output = std::io::stdout().lock();
    if output.write_all(bytes).and_then(|_| output.flush()).is_err() { return raise_badarg(ctx); }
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
