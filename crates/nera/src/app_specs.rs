//! Application specifications compiled into a program.
//!
//! A native program has no code path to find `.app` files at run time, so the
//! build reads each application's specification and generates the module
//! `nera_app_specs`, whose `specs/0` returns them. The `application` module
//! loads that list when its controller starts.

use std::path::{Path, PathBuf};

use nera_syntax::lexer::Lexer;
use nera_syntax::parser::Parser;
use nera_syntax::token::Token;

/// Name of the generated module the `application` module looks for.
pub(crate) const MODULE: &str = "nera_app_specs";

/// Specification files of the applications the build compiles, in the order
/// they are registered: each `--src` directory's own application first, then
/// each `--deps-dir` application. An application's `src/*.app.src` wins over
/// its `ebin/*.app`, which a release step generates from it.
pub(crate) fn find_spec_files(src_dirs: &[PathBuf], deps_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for src in src_dirs {
        if let Some(parent) = src.parent() {
            roots.push(parent.to_path_buf());
        }
    }
    for deps in deps_dirs {
        let mut apps: Vec<PathBuf> = std::fs::read_dir(deps)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        apps.sort();
        roots.extend(apps);
    }
    let mut found = Vec::new();
    for root in roots {
        let spec = files_with_suffix(&root.join("src"), ".app.src")
            .or_else(|| files_with_suffix(&root.join("ebin"), ".app"));
        for file in spec.into_iter().flatten() {
            if !found.contains(&file) {
                found.push(file);
            }
        }
    }
    found
}

fn files_with_suffix(dir: &Path, suffix: &str) -> Option<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with(suffix))
        })
        .collect();
    files.sort();
    (!files.is_empty()).then_some(files)
}

/// The Erlang terms of one specification file, each without its final dot.
/// A file that does not lex, or holds a term that does not parse as an
/// expression, yields none: the build must not fail over a bad `.app` file.
fn terms(source: &str) -> Vec<String> {
    let Ok(tokens) = Lexer::lex_all(source) else {
        return Vec::new();
    };
    let mut terms = Vec::new();
    let mut from = 0;
    for (token, span) in &tokens {
        if *token == Token::Dot {
            terms.push(source[from..span.start].trim().to_string());
            from = span.end;
        }
    }
    terms.retain(|t| !t.is_empty() && is_expression(t));
    terms
}

fn is_expression(term: &str) -> bool {
    let wrapped = format!("-module(t).\nf() ->\n{term}\n.\n");
    !Parser::new(&wrapped).parse_module().has_errors()
}

/// Source of `nera_app_specs`, or `None` when no file holds a specification.
pub(crate) fn generate(files: &[PathBuf]) -> Option<String> {
    let terms: Vec<String> = files
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .flat_map(|s| terms(&s))
        .collect();
    if terms.is_empty() {
        return None;
    }
    Some(format!(
        "-module({MODULE}).\n-export([specs/0]).\nspecs() ->\n    [\n{}\n    ].\n",
        terms.join(",\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn app_src_beats_ebin_app_and_comments_survive() {
        let dir = tempfile_dir("pick");
        let app = dir.join("cowlib");
        fs::create_dir_all(app.join("src")).unwrap();
        fs::create_dir_all(app.join("ebin")).unwrap();
        fs::write(
            app.join("src/cowlib.app.src"),
            "%% erlang.mk\n{application, cowlib, [\n  {vsn, \"2.24.0\"}, % version\n  {modules, []}\n]}.\n",
        )
        .unwrap();
        fs::write(app.join("ebin/cowlib.app"), "{application, cowlib, []}.").unwrap();
        let files = find_spec_files(&[], std::slice::from_ref(&dir));
        assert_eq!(files, vec![app.join("src/cowlib.app.src")]);
        let module = generate(&files).unwrap();
        assert!(module.contains("{vsn, \"2.24.0\"}"));
        assert!(module.starts_with("-module(nera_app_specs)."));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn project_own_src_dir_and_two_terms() {
        let dir = tempfile_dir("own");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("src/a.app.src"),
            "{application, a, []}.\n{application, b, []}.\n",
        )
        .unwrap();
        let files = find_spec_files(&[dir.join("src")], &[]);
        let module = generate(&files).unwrap();
        assert!(module.contains("{application, a, []},\n{application, b, []}"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unparsable_spec_is_skipped() {
        assert!(terms("{application, a, [").is_empty());
        assert!(terms("{application, a, [}].").is_empty());
        assert_eq!(terms("{application, a, []}."), vec!["{application, a, []}"]);
    }

    fn tempfile_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nera-app-specs-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}
