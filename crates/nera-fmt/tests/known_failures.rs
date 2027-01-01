//! Pins for the shapes listed in `support/known.rs`: each minimal case must
//! still fail the way its task describes. When one passes, the task's fix has
//! landed and the entry (and its predicate) must be removed, so the property
//! tests start covering the shape.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

mod support;

use nera_fmt::{config::FormatConfig, format_source};
use support::gen::module_with;
use support::known::GENERATED;
use support::{check_nera_as, expand_macro_d, otp, unfold_defines};

#[test]
fn known_generated_shapes_still_fail() {
    for k in GENERATED {
        let src = module_with(k.body, k.define);
        if k.otp_only {
            if !otp::available() {
                eprintln!(
                    "NOTICE: {} is pinned through OTP only; skipped without erl",
                    k.task
                );
                continue;
            }
            let out = format_source(&src, &FormatConfig::default()).unwrap();
            let verdict = otp::compare(&unfold_defines(&src), &unfold_defines(&out)).unwrap();
            assert!(
                matches!(
                    verdict,
                    otp::Verdict::OutputRejected | otp::Verdict::TreeDiffers
                ),
                "{} ({}) passes OTP's parser now: remove its entry from GENERATED",
                k.task,
                k.shape
            );
        } else {
            match check_nera_as(&src, &expand_macro_d) {
                Err((got, _)) => assert_eq!(got, k.fails_as, "{} fails differently now", k.task),
                Ok(_) => panic!(
                    "{} ({}) passes now: remove its entry from GENERATED",
                    k.task, k.shape
                ),
            }
        }
    }
}
