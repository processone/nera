//! Failures the formatter has today, each tied to the open task that fixes
//! it. A known shape is tolerated by the properties so CI stays green; its
//! pin in `known_failures.rs` fails once the shape is fixed, and the fix
//! removes the entry here.

use super::gen::{Case, E, COMPARISONS};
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

fn is_cmp(e: &E) -> bool {
    matches!(e, E::Bin(op, ..) if COMPARISONS.contains(op))
}

fn is_append(e: &E) -> bool {
    matches!(e, E::Bin(op, ..) if *op == "++" || *op == "--")
}

fn record_op_base(e: &E) -> Option<&E> {
    match e {
        E::RecAcc(b) | E::RecUpd(b, _) | E::MapUpd(b, _) => Some(b),
        _ => None,
    }
}

fn char_literal_leaf(c: &Case, _: Fail) -> bool {
    has(c, &|e| matches!(e, E::Leaf(l) if ["$\"", "$'", "$%", "$."].contains(l)))
}

fn catch_operand(c: &Case, _: Fail) -> bool {
    has(c, &|e| match e {
        E::Send(l, _) => matches!(**l, E::Catch(_)),
        _ => record_op_base(e).is_some_and(|b| matches!(b, E::Catch(_))),
    })
}

fn update_base_or_target(c: &Case, _: Fail) -> bool {
    has(c, &|e| match e {
        E::Send(l, _) => matches!(**l, E::Match(..) | E::Send(..)),
        _ => record_op_base(e)
            .is_some_and(|b| !b.is_record_base() && !matches!(b, E::Call(_) | E::Remote(_) | E::MacroCall(_))),
    })
}

fn comparison_chain_or_call_base(c: &Case, _: Fail) -> bool {
    has(c, &|e| match e {
        E::Bin(_, l, r) if is_cmp(e) => is_cmp(l) || is_cmp(r),
        _ => record_op_base(e)
            .is_some_and(|b| matches!(b, E::Call(_) | E::Remote(_) | E::MacroCall(_))),
    })
}

fn append_grouping(c: &Case, _: Fail) -> bool {
    has(c, &|e| matches!(e, E::Bin(_, l, _) if is_append(e) && is_append(l)))
}

fn define_parentheses(c: &Case, _: Fail) -> bool {
    c.body.any(&|e| matches!(e, E::Leaf("?D")))
        && !matches!(
            c.define,
            E::Leaf(_) | E::Tuple(_) | E::List(_) | E::Cons(..) | E::Begin(_) | E::Fun(_)
                | E::NamedFun(_) | E::Case(..) | E::Map(_) | E::BinComp(_) | E::ListComp(_)
                | E::Call(_) | E::Remote(_) | E::MacroCall(_)
        )
}

fn signed_number_base(c: &Case, _: Fail) -> bool {
    has(c, &|e| match e {
        E::Un(op, a) => {
            (*op == "-" || *op == "+")
                && record_op_base(a)
                    .is_some_and(|b| matches!(b, E::Leaf(l) if l.starts_with('$')))
        }
        _ => false,
    })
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
        task: "NERA-394",
        shape: "a $\", $', $% or $. character literal makes a second format differ",
        applies: char_literal_leaf,
        body: "$\"",
        define: "ok",
        fails_as: Fail::NotIdempotent,
        otp_only: false,
    },
    Known {
        task: "NERA-346",
        shape: "parentheses dropped around a catch used as `!` target or record/map base",
        applies: catch_operand,
        body: "(catch A) ! A",
        define: "ok",
        fails_as: Fail::MeaningChanged,
        otp_only: false,
    },
    Known {
        task: "NERA-401",
        shape: "parentheses dropped around an operator, match or send used as `!` target or record/map base",
        applies: update_base_or_target,
        body: "(A + 1)#r.a",
        define: "ok",
        fails_as: Fail::OutputUnparsable,
        otp_only: false,
    },
    Known {
        task: "NERA-298",
        shape: "parentheses dropped around comparison operands and around a call used as record/map base",
        applies: comparison_chain_or_call_base,
        body: "(A < B) < C",
        define: "ok",
        fails_as: Fail::MeaningChanged,
        otp_only: true,
    },
    Known {
        task: "NERA-399",
        shape: "parentheses dropped around the left operand of `++` and `--`, which are right-associative",
        applies: append_grouping,
        body: "(A -- B) -- C",
        define: "ok",
        fails_as: Fail::MeaningChanged,
        otp_only: true,
    },
    Known {
        task: "NERA-296",
        shape: "parentheses dropped from a -define body",
        applies: define_parentheses,
        body: "A * ?D",
        define: "(A + 1)",
        fails_as: Fail::MeaningChanged,
        otp_only: false,
    },
    Known {
        task: "NERA-406",
        shape: "a sign in front of a character literal used as record/map base, as in -($a#{k => A}), reprints as -$a#{k => A}, which Nera's parser rejects",
        applies: signed_number_base,
        body: "- ($a#{k => A})",
        define: "ok",
        fails_as: Fail::OutputUnparsable,
        otp_only: false,
    },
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
pub const FILES: &[(&str, &str, Fail)] = &[
    ("erlang/stdlib/json.erl", "NERA-394", Fail::NotIdempotent),
    ("tests/list_append.erl", "NERA-399", Fail::MeaningChanged),
];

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
