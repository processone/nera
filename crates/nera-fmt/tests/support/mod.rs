//! Shared checks for the meaning-preservation property tests.
//!
//! The three properties every test here asks of `nera fmt`:
//! 1. the output parses,
//!   2. the parsed tree is unchanged (spans cleared, atoms resolved),
//!   3. a second format changes nothing.
#![allow(dead_code)]

pub mod gen;
pub mod known;
pub mod otp;

use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::parser::Parser;
use std::path::PathBuf;
use std::process::Command;
use string_interner::{DefaultStringInterner, DefaultSymbol, Symbol};

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every `.erl` file tracked by git, as (relative path, contents), sorted by path.
pub fn tracked_erl_files() -> Vec<(String, String)> {
    let root = repo_root();
    let out = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["ls-files", "*.erl"])
        .output()
        .expect("git ls-files runs");
    assert!(out.status.success(), "git ls-files failed");
    let mut files: Vec<(String, String)> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter_map(|p| {
            std::fs::read_to_string(root.join(p))
                .ok()
                .map(|s| (p.to_string(), s))
        })
        .collect();
    files.sort();
    assert!(
        files.len() > 100,
        "expected the repository's .erl files, found {}",
        files.len()
    );
    files
}

/// Debug text of the parsed module with spans removed and atoms resolved.
/// `Err` holds the first parse error.
pub fn normalized(src: &str) -> Result<String, String> {
    // Macro bodies are not in the tree; compare them as functions when they
    // parse that way, and the plain source otherwise.
    let unfolded = unfold_defines(src);
    if unfolded != src {
        if let Ok(n) = normalized_plain(&unfolded) {
            return Ok(n);
        }
    }
    normalized_plain(src)
}

fn normalized_plain(src: &str) -> Result<String, String> {
    let mut parser = Parser::new(src);
    let result = parser.parse_module();
    if result.has_errors() {
        return Err(format!("{:?}", result.errors.first()));
    }
    let interner = parser.into_interner();
    let m = &result.module;
    // type_refs is a HashSet: its Debug order differs between two parses.
    let mut refs: Vec<&str> = m
        .type_refs
        .iter()
        .map(|a| resolve(&interner, a_index(a)))
        .collect();
    refs.sort();
    let dbg = format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        m.name,
        m.exports,
        m.export_all,
        m.imports,
        m.no_auto_import,
        m.type_exports,
        m.deprecated,
        m.functions,
        m.records,
        m.type_defs,
        m.specs,
        m.behaviours,
        m.parse_transforms
    );
    Ok(format!("{}|refs={:?}", scrub(&dbg, &interner), refs))
}

fn a_index<T: std::fmt::Debug>(a: &T) -> usize {
    // AtomId's Debug is `AtomId(n)`.
    let s = format!("{a:?}");
    s.trim_start_matches("AtomId(")
        .trim_end_matches(')')
        .parse()
        .unwrap()
}

fn resolve(interner: &DefaultStringInterner, n: usize) -> &str {
    interner
        .resolve(DefaultSymbol::try_from_usize(n).unwrap())
        .unwrap_or("???")
}

fn scrub(s: &str, interner: &DefaultStringInterner) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        let span_at = rest.find("Span { start: ");
        let atom_at = rest.find("AtomId(");
        let (at, is_span) = match (span_at, atom_at) {
            (None, None) => {
                out.push_str(rest);
                break;
            }
            (Some(a), None) => (a, true),
            (None, Some(b)) => (b, false),
            (Some(a), Some(b)) => {
                if a < b {
                    (a, true)
                } else {
                    (b, false)
                }
            }
        };
        out.push_str(&rest[..at]);
        if is_span {
            let end = rest[at..].find('}').unwrap() + at + 1;
            out.push('S');
            rest = &rest[end..];
        } else {
            let start = at + "AtomId(".len();
            let end = rest[start..].find(')').unwrap() + start;
            let n: usize = rest[start..end].parse().unwrap();
            out.push('\'');
            out.push_str(resolve(interner, n));
            out.push('\'');
            rest = &rest[end + 1..];
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Fail {
    FormatError,
    OutputUnparsable,
    MeaningChanged,
    NotIdempotent,
}

/// The three properties, against Nera's own parser. `Ok(false)` means the
/// input is not parseable, so there is nothing to check.
pub fn check_nera(src: &str) -> Result<bool, (Fail, String)> {
    check_nera_as(src, &|s| s.to_string())
}

/// `check_nera`, comparing trees of `view(source)` instead of the source.
pub fn check_nera_as(src: &str, view: &dyn Fn(&str) -> String) -> Result<bool, (Fail, String)> {
    let config = FormatConfig::default();
    let before = match normalized(&view(src)) {
        Ok(n) => n,
        Err(_) => return Ok(false),
    };
    let out = format_source(src, &config).map_err(|e| (Fail::FormatError, e))?;
    let after =
        normalized(&view(&out)).map_err(|e| (Fail::OutputUnparsable, format!("{out}\n{e}")))?;
    if before != after {
        return Err((Fail::MeaningChanged, out));
    }
    let again = format_source(&out, &config).map_err(|e| (Fail::FormatError, e))?;
    if again != out {
        return Err((
            Fail::NotIdempotent,
            format!("{out}\n----second format----\n{again}"),
        ));
    }
    Ok(true)
}

/// Turn each `-define(Name, Body).` into `'?define'() -> Body.` so both
/// parsers compare macro bodies as expressions. Macro heads with arguments
/// keep their argument list as function parameters.
pub fn unfold_defines(src: &str) -> String {
    let mut out = String::new();
    let mut rest = src;
    while let Some(at) = rest.find("-define(") {
        if !rest[..at].is_empty() && !rest[..at].ends_with('\n') {
            out.push_str(&rest[..at + 8]);
            rest = &rest[at + 8..];
            continue;
        }
        out.push_str(&rest[..at]);
        let after = &rest[at + 8..];
        match split_define(after) {
            Some((head, body, used)) => {
                let params = match head.find('(') {
                    Some(p) => head[p..].to_string(),
                    None => "()".to_string(),
                };
                let name = head.split('(').next().unwrap().trim();
                out.push_str(&format!("'?define_{name}'{params} -> {body}.\n"));
                rest = &after[used..];
            }
            None => {
                out.push_str("-define(");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Given the text after `-define(`, return (head, body, bytes used through the closing `).`).
fn split_define(s: &str) -> Option<(&str, &str, usize)> {
    let b = s.as_bytes();
    let mut depth = 1i32;
    let mut i = 0;
    let mut comma = None;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'$' => {
                i += 1;
                if i < b.len() && b[i] == b'\\' {
                    i += 1;
                }
            }
            b'%' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    let comma = comma?;
                    let body = &s[comma + 1..i];
                    let tail = s[i + 1..].strip_prefix('.')?;
                    return Some((&s[..comma], body.trim(), s.len() - tail.len()));
                }
            }
            b',' if depth == 1 && comma.is_none() => comma = Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Replace each use of `?D` by the body of `-define(D, Body).`, text for
/// text, as the preprocessor would. A formatter that drops parentheses from
/// the body changes what the expansion means, though the body alone parses
/// to the same tree.
pub fn expand_macro_d(src: &str) -> String {
    let Some(at) = src.find("-define(D,") else {
        return src.to_string();
    };
    let Some((_, body, used)) = split_define(&src[at + 8..]) else {
        return src.to_string();
    };
    let rest = &src[at + 8 + used..];
    let mut out = src[..at].to_string();
    let mut tail = rest;
    while let Some(i) = tail.find("?D") {
        out.push_str(&tail[..i]);
        let after = &tail[i + 2..];
        if after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
            out.push_str("?D");
        } else {
            out.push_str(body);
        }
        tail = after;
    }
    out.push_str(tail);
    out
}

/// Run `f` on every item across the machine's cores, results in item order.
pub fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .min(items.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut slots: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    let results = std::sync::Mutex::new(&mut slots);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= items.len() {
                    break;
                }
                let r = f(&items[i]);
                results.lock().unwrap()[i] = Some(r);
            });
        }
    });
    slots.into_iter().map(Option::unwrap).collect()
}
