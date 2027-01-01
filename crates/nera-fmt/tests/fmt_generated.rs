//! Generated expressions, printed fully parenthesised, must keep their
//! meaning through `nera fmt`: the output parses, the tree is unchanged and a
//! second format changes nothing. Checked against Nera's parser and against
//! OTP's `erl_parse`, whose grammar Nera's own parser may share mistakes with.
//!
//! Shapes that fail today are listed in `support/known.rs`.
//! `NERA_FMT_STRICT=1` ignores that list; `NERA_FMT_CASES` sets the case count.
//! A failing case is saved to `fmt_generated.proptest-regressions` and
//! replayed first on every run; changing the generator invalidates old seeds.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

mod support;

use nera_fmt::{config::FormatConfig, format_source};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use support::gen::{case, module_source};
use support::known::explain;
use support::{check_nera_as, expand_macro_d, otp, unfold_defines, Fail};

fn cases(default: u32) -> u32 {
    std::env::var("NERA_FMT_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(600)))]

    #[test]
    fn nera_parser_sees_the_same_tree(c in case()) {
        let src = module_source(&c);
        if let Err((kind, detail)) = check_nera_as(&src, &expand_macro_d) {
            if explain(&c, kind).is_none() {
                prop_assert!(false, "{kind:?} on\n{src}\n{detail}");
            }
        }
    }

    #[test]
    fn otp_parser_sees_the_same_tree(c in case()) {
        if !otp::available() {
            return Ok(());
        }
        let src = module_source(&c);
        let Ok(out) = format_source(&src, &FormatConfig::default()) else {
            return Ok(()); // reported by the Nera test
        };
        let verdict = otp::compare(&unfold_defines(&src), &unfold_defines(&out)).unwrap();
        let kind = match verdict {
            otp::Verdict::Same | otp::Verdict::InputRejected => return Ok(()),
            otp::Verdict::OutputRejected => Fail::OutputUnparsable,
            otp::Verdict::TreeDiffers => Fail::MeaningChanged,
        };
        if explain(&c, kind).is_none() {
            prop_assert!(false, "OTP: {verdict:?} on\n{src}\n--- output ---\n{out}");
        }
    }
}

/// A generator that mostly yields unparseable modules would make the
/// properties pass by skipping; fix the sample and require it to parse.
#[test]
fn generator_yields_parseable_modules() {
    let mut runner = TestRunner::new_with_rng(
        Config::default(),
        TestRng::from_seed(RngAlgorithm::ChaCha, &[7u8; 32]),
    );
    let strat = case();
    let total = 200;
    let parsed = (0..total)
        .filter(|_| {
            let c = strat.new_tree(&mut runner).unwrap().current();
            support::normalized(&expand_macro_d(&module_source(&c))).is_ok()
        })
        .count();
    assert!(
        parsed * 10 >= total * 8,
        "only {parsed} of {total} generated modules parse"
    );
}
