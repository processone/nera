//! A macro body is pasted token by token where the macro is used, so a
//! parenthesis the formatter drops from a `-define` can change the value the
//! macro gives. These defines must come out of the formatter as written.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};

fn format(source: &str) -> String {
    format_source(source, &FormatConfig::default()).unwrap()
}

fn assert_kept(define: &str) {
    let source = format!("-module(t).\n{define}\n");
    let formatted = format(&source);
    assert_eq!(formatted, source, "the define changed");
    assert_eq!(format(&formatted), formatted, "a second format changed it");
}

// Without them, `?TWICE(1 + 1)` expands to `1 + 1 * 2`, which is 3, not 4.
#[test]
fn parentheses_around_a_macro_argument_stay() {
    assert_kept("-define(TWICE(X), ((X) * 2)).");
}

// Without them, `?SUM(1, 2) * 3` expands to `1 + 2 * 3`, which is 7, not 9.
#[test]
fn parentheses_around_a_whole_macro_body_stay() {
    assert_kept("-define(SUM(A, B), (A + B)).");
}

// Defines from OTP's rand module, as erlang/stdlib/rand.erl carries them.
#[test]
fn rand_defines_keep_their_parentheses() {
    assert_kept("-define(MASK(Bits, X), ((X) band ?MASK(Bits))).");
    assert_kept("-define(BC(V, N), bc((V), ?BIT((N) - 1), N)).");
    assert_kept(
        "-define(\n   mwc59_value(CX0, CX1),\n   begin\n       \
         CX1 = (CX0) bxor ?BSL(59, (CX0), ?MWC59_XS1),\n       \
         CX1 bxor ?BSL(59, CX1, ?MWC59_XS2)\n   end).",
    );
}

// Parentheses the formatter prints itself do not stop it from laying out
// the rest of the define.
#[test]
fn a_body_reprinted_with_the_same_tokens_is_still_formatted() {
    let formatted = format("-module(t).\n-define(F(X),(X+1)*2).\n");
    assert_eq!(formatted, "-module(t).\n-define(F(X), (X + 1) * 2).\n");
}
