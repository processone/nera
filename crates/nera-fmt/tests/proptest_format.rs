//! Meaning-preservation sweep: every `.erl` file tracked in the repository
//! must come out of `nera fmt` parsing, with the same tree, and stable on a
//! second format. Deterministic: no random sampling, so a failure names a file.
//! Files that fail today are listed in `support/known.rs`.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

mod support;

use support::known::{strict, FILES};
use support::{check_nera, par_map, tracked_erl_files};

#[test]
fn every_tracked_erl_file_keeps_its_meaning() {
    let files = tracked_erl_files();
    let results = par_map(&files, |(path, src)| (path.clone(), check_nera(src)));
    let mut checked = 0;
    let mut failures = Vec::new();
    for (path, result) in results {
        match result {
            Ok(true) => checked += 1,
            Ok(false) => {}
            Err((kind, detail)) => {
                let known = FILES.iter().any(|(p, _, k)| p == &path && *k == kind);
                if strict() || !known {
                    let first = detail.lines().next().unwrap_or("").to_string();
                    failures.push(format!("{path}: {kind:?}: {first}"));
                }
            }
        }
    }
    eprintln!("swept {checked} of {} tracked .erl files", files.len());
    assert!(checked > 500, "only {checked} files were parseable");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Each listed file must still fail the way its task says; a file that now
/// passes is fixed, and its entry in `support/known.rs` must go.
#[test]
fn known_failing_files_still_fail() {
    for (path, task, kind) in FILES {
        let src = std::fs::read_to_string(support::repo_root().join(path))
            .unwrap_or_else(|e| panic!("{path} ({task}) is listed but unreadable: {e}"));
        match support::check_nera(&src) {
            Err((got, _)) if got == *kind => {}
            Err((got, _)) => panic!("{path} ({task}) now fails as {got:?}, listed as {kind:?}"),
            Ok(_) => panic!("{path} passes now: {task} is fixed, remove its entry from FILES"),
        }
    }
}
