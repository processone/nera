//! Failures the formatter has today, each tied to the open task that fixes
//! it. A known shape is tolerated by the properties so CI stays green; its
//! pin in `known_failures.rs` fails once the shape is fixed, and the fix
//! removes the entry here.

use super::gen::Case;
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

pub const GENERATED: &[Known] = &[];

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
