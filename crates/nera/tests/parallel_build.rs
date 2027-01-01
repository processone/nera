//! NERA-390 measured per-module code generation at 93% of a Cowlib build and
//! proposed spreading it over cores. `nera build -j N` must produce exactly the
//! object files a one-thread build produces, whatever N is.

use std::path::{Path, PathBuf};
use std::process::Command;

const NERA: &str = env!("CARGO_BIN_EXE_nera");

/// __nera_metadata.o carries the compile date. Without a pin, builds on either
/// side of 00:00 UTC write different dates and fail the comparison.
const SOURCE_DATE_EPOCH: &str = "1798329599"; // 2026-12-26 23:59:59 UTC
const PINNED_DAY: &[u8] = b"2026-12-26";

/// Modules of very different sizes, listed so that source order is not
/// largest-first: the parallel schedule differs from the one-thread one.
fn write_sources(dir: &Path) -> Vec<PathBuf> {
    let big_clauses: String = (0..120)
        .map(|i| format!("lookup({i}) -> {{ok, <<\"value {i}\">>, [{i}, {i}]}}"))
        .collect::<Vec<_>>()
        .join(";\n")
        + ";\nlookup(_) -> error.\n";
    let sources = [
        ("small_a", "-module(small_a).\n-export([f/1]).\nf(X) -> X + 1.\n".to_string()),
        (
            "big_table",
            format!("-module(big_table).\n-export([lookup/1]).\n{big_clauses}"),
        ),
        ("small_b", "-module(small_b).\n-export([g/1]).\ng(X) -> {X, big_table:lookup(X)}.\n".to_string()),
        (
            "medium",
            "-module(medium).\n-export([run/1]).\nrun(L) -> lists:map(fun(X) -> small_a:f(X) * 2 end, L).\n"
                .to_string(),
        ),
        (
            "app_main",
            "-module(app_main).\n-export([start/0]).\nstart() -> io:format(\"~p~n\", [medium:run([1,2,3])]).\n"
                .to_string(),
        ),
    ];
    sources
        .iter()
        .map(|(name, text)| {
            let path = dir.join(format!("{name}.erl"));
            std::fs::write(&path, text).unwrap();
            path
        })
        .collect()
}

fn build_objects(jobs: &str, files: &[PathBuf]) -> Vec<(String, Vec<u8>)> {
    let work = tempfile::tempdir().unwrap();
    let output = Command::new(NERA)
        .current_dir(work.path())
        .arg("build")
        .args(files)
        .args([
            "-e",
            "app_main:start",
            "--emit-obj",
            "--no-warnings",
            "-j",
            jobs,
        ])
        .env("SOURCE_DATE_EPOCH", SOURCE_DATE_EPOCH)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "-j {jobs} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut objects: Vec<(String, Vec<u8>)> = std::fs::read_dir(work.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "o"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    objects.sort();
    objects
}

#[test]
fn parallel_build_objects_are_byte_identical_to_one_thread() {
    let src = tempfile::tempdir().unwrap();
    let files = write_sources(src.path());

    let one = build_objects("1", &files);
    // Five user modules, the stdlib modules every build adds, and the metadata object.
    assert!(
        one.len() > 5,
        "expected stdlib objects too, got {}",
        one.len()
    );
    assert!(one.iter().any(|(n, _)| n == "big_table.o"));
    let (_, metadata) = one
        .iter()
        .find(|(n, _)| n == "__nera_metadata.o")
        .expect("metadata object");
    assert!(
        metadata.windows(PINNED_DAY.len()).any(|w| w == PINNED_DAY),
        "the metadata object must carry SOURCE_DATE_EPOCH's day, not the clock's"
    );

    for jobs in ["2", "8"] {
        let many = build_objects(jobs, &files);
        let names = |v: &[(String, Vec<u8>)]| v.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
        assert_eq!(names(&one), names(&many), "-j {jobs} object set differs");
        for ((name, a), (_, b)) in one.iter().zip(&many) {
            assert!(a == b, "{name} differs between -j 1 and -j {jobs}");
        }
    }
}
