//! Failures the formatter has today, each tied to the open task that fixes
//! it. A known shape is tolerated by the properties so CI stays green; its
//! pin in `known_failures.rs` fails once the shape is fixed, and the fix
//! removes the entry here.

use super::gen::{Case, E};
use super::Fail;

pub struct Known {
    pub task: &'static str,
    pub shape: &'static str,
    /// Does the generated case contain this shape, failing this way?
    pub applies: fn(&Case, Fail) -> bool,
    /// Minimal function body and `-define(D, ...)` body that fail.
    pub body: &'static str,
    pub define: &'static str,
    pub fails_as: Fail,
    /// Only OTP's parser sees the failure: Nera's own groups the same way.
    pub otp_only: bool,
}

fn has(c: &Case, f: &dyn Fn(&E) -> bool) -> bool {
    c.body.any(f) || c.define.any(f)
}

fn short_circuit_grouping(c: &Case, _: Fail) -> bool {
    has(c, &|e| match e {
        E::Bin(op, l, _) if *op == "andalso" || *op == "orelse" => {
            matches!(&**l, E::Bin(lop, ..) if lop == op)
        }
        _ => false,
    })
}

pub const GENERATED: &[Known] = &[
    Known {
        task: "NERA-407",
        shape: "parentheses dropped around the left operand of andalso or orelse, which are right-associative",
        applies: short_circuit_grouping,
        body: "(A andalso B) andalso C",
        define: "ok",
        fails_as: Fail::MeaningChanged,
        otp_only: true,
    },
];

/// Tracked files that fail the sweep today: (path, task, failure).
pub const FILES: &[(&str, &str, Fail)] = &[];

pub fn strict() -> bool {
    std::env::var_os("NERA_FMT_STRICT").is_some()
}

/// The known shape that explains this failure, if any.
pub fn explain(c: &Case, kind: Fail) -> Option<&'static Known> {
    if strict() {
        return None;
    }
    GENERATED.iter().find(|k| (k.applies)(c, kind))
}
