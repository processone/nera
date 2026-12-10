//! Insert one comment into each tracked `.erl` file, at the end of a line or
//! at the start of one, and check what the formatter does with it:
//!   - it comes out exactly once,
//!   - the code tokens before and after it are the ones it sat between,
//!   - the tree is unchanged,
//!   - a second format changes nothing.
//!
//! Positions come from a fixed generator, so a failure names a file and an offset.
//! Shapes that fail today are listed in `COMMENT_SHAPES` below.

mod support;

use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::lexer::Lexer;
use support::{normalized, par_map, tracked_erl_files};

const MARKER: &str = "%% nera-fmt-probe";

/// Injections per file at line ends, and per file at line starts.
const PER_FILE: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Lost,
    Duplicated,
    Moved,
    TreeChanged,
    Unparsable,
    NotIdempotent,
    FormatError,
}

/// The code tokens on each side of the marker, as source text.
fn neighbours(text: &str, at: usize) -> (String, String) {
    let toks = Lexer::lex_all(text).unwrap_or_default();
    let prev = toks.iter().rev().find(|(_, s)| s.end <= at).map_or("", |(_, s)| &text[s.start..s.end]);
    let next = toks.iter().find(|(_, s)| s.start >= at).map_or("", |(_, s)| &text[s.start..s.end]);
    (prev.to_string(), next.to_string())
}

/// Is the marker between a `when` and the `->` that ends its guard?
fn in_guard(text: &str, at: usize) -> bool {
    let toks = Lexer::lex_all(text).unwrap_or_default();
    for (_, s) in toks.iter().rev().filter(|(_, s)| s.end <= at) {
        match &text[s.start..s.end] {
            "when" => return true,
            "->" | "." => return false,
            _ => {}
        }
    }
    false
}

struct Injection {
    path: String,
    at: usize,
    trailing: bool,
    outcome: Outcome,
    prev: String,
    next: String,
    guard: bool,
    context: String,
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn inject(path: &str, src: &str) -> (usize, Vec<Injection>) {
    let config = FormatConfig::default();
    let Ok(lexed) = Lexer::lex_all_with_comments(src) else { return (0, vec![]) };
    if normalized(src).is_err() {
        return (0, vec![]);
    }
    // Every point where a person would write a comment: after the last token
    // on a line, or before the first token on a line. Attribute lines are
    // left out, as the formatter keeps those verbatim.
    let mut ends = Vec::new();
    let mut starts = Vec::new();
    for (_, sp) in lexed.tokens.iter().skip(1) {
        let line_start = src[..sp.start].rfind('\n').map_or(0, |p| p + 1);
        if src[line_start..].trim_start().starts_with('-') {
            continue;
        }
        let after = &src[sp.end..];
        if after.split('\n').next().unwrap_or("").trim().is_empty() && after.contains('\n') {
            ends.push(sp.end);
        }
        if line_start > 0 && src[line_start..sp.start].trim().is_empty() {
            starts.push(sp.start);
        }
    }
    // Seeded by the path so adding a file does not move every other file's picks.
    let mut state = path.bytes().fold(0x9e37_79b9_7f4a_7c15u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3)) | 1;
    let mut picks: Vec<(usize, bool)> = Vec::new();
    for (points, trailing) in [(&ends, true), (&starts, false)] {
        for _ in 0..PER_FILE.min(points.len()) {
            picks.push((points[xorshift(&mut state) as usize % points.len()], trailing));
        }
    }
    picks.sort();
    picks.dedup();
    let mut found = Vec::new();
    let mut tried = 0;
    for (at, trailing) in picks {
        let line_start = src[..at].rfind('\n').map_or(0, |p| p + 1);
        let mut text = src[..at].to_string();
        if trailing {
            text.push(' ');
            text.push_str(MARKER);
            text.push('\n');
        } else {
            text.push_str(MARKER);
            text.push('\n');
            text.push_str(&src[line_start..at]);
        }
        text.push_str(&src[at..]);
        if normalized(&text).is_err() {
            continue;
        }
        tried += 1;
        if let Some(outcome) = judge(&text, &config) {
            let marker_at = text.find(MARKER).unwrap();
            let (prev, next) = neighbours(&text, marker_at);
            let from = src[..at].char_indices().rev().nth(60).map_or(0, |(i, _)| i);
            let to = (at + 40).min(src.len());
            let to = (to..=src.len()).find(|&e| src.is_char_boundary(e)).unwrap();
            found.push(Injection {
                path: path.to_string(),
                at,
                trailing,
                outcome,
                prev,
                next,
                guard: in_guard(&text, marker_at),
                context: format!("{}⟦comment⟧{}", src[from..at].replace('\n', "⏎"), src[at..to].replace('\n', "⏎")),
            });
        }
    }
    (tried, found)
}

/// Format `injected` (a module holding one `MARKER` comment); `None` when the
/// comment came through as asked.
fn judge(injected: &str, config: &FormatConfig) -> Option<Outcome> {
    let Ok(out) = format_source(injected, config) else { return Some(Outcome::FormatError) };
    match out.matches(MARKER).count() {
        0 => return Some(Outcome::Lost),
        1 => {}
        _ => return Some(Outcome::Duplicated),
    }
    let (Ok(before), Ok(after)) = (normalized(injected), normalized(&out)) else {
        return Some(Outcome::Unparsable);
    };
    if before != after {
        return Some(Outcome::TreeChanged);
    }
    if format_source(&out, config).ok().as_deref() != Some(out.as_str()) {
        return Some(Outcome::NotIdempotent);
    }
    let kept = neighbours(&out, out.find(MARKER).unwrap()) == neighbours(injected, injected.find(MARKER).unwrap());
    (!kept).then_some(Outcome::Moved)
}

/// A comment shape that fails today, tied to the task that fixes it. Its
/// `repro` is a module holding one `MARKER` comment that must still fail with
/// `outcome`; a fix makes `known_comment_shapes_still_fail` say so.
struct Shape {
    task: &'static str,
    what: &'static str,
    applies: fn(&Injection) -> bool,
    repro: &'static str,
    outcome: Outcome,
}

fn at_keyword(i: &Injection) -> bool {
    i.outcome == Outcome::Moved && ["end", "after", "catch", "else", "of"].contains(&i.next.as_str())
}

fn after_unary_sign(i: &Injection) -> bool {
    ["-", "+"].contains(&i.prev.as_str()) && i.trailing
}

fn in_guard_shape(i: &Injection) -> bool {
    i.guard
}

fn around_brackets(i: &Injection) -> bool {
    i.outcome == Outcome::Moved
        && ["[", "{", "]", "}", "|", "<<", ">>", "#"].iter().any(|b| i.prev == *b || i.next == *b)
}

fn between_arguments(i: &Injection) -> bool {
    i.outcome == Outcome::Moved
}

// Order matters: the first shape that applies explains the injection, so the
// catch-all `between_arguments` stays last.
const COMMENT_SHAPES: &[Shape] = &[
    Shape {
        task: "NERA-403",
        what: "a comment after a unary minus or plus is duplicated or moved",
        applies: after_unary_sign,
        repro: "-module(c).\nf3(X) ->\n    - %% nera-fmt-probe\n    X.\n",
        outcome: Outcome::Moved,
    },
    Shape {
        task: "NERA-402",
        what: "a comment inside a guard moves into a later expression",
        applies: in_guard_shape,
        repro: "-module(c).\nf2(X) when X > 1, %% nera-fmt-probe\n           X < 5 -> ok.\n",
        outcome: Outcome::Moved,
    },
    Shape {
        task: "NERA-408",
        what: "a comment written before end, after, catch or else moves",
        applies: at_keyword,
        repro: "-module(c).\nf4(M) ->\n    receive\n        0 -> ok\n    %% nera-fmt-probe\n    end.\n",
        outcome: Outcome::Moved,
    },
    Shape {
        task: "NERA-398",
        what: "a comment next to a bracket of a list or tuple pattern, or of a list comprehension, moves",
        applies: around_brackets,
        repro: "-module(c).\nf1([\n    %% nera-fmt-probe\n    a,\n    b]) -> ok.\n",
        outcome: Outcome::Moved,
    },
    Shape {
        task: "NERA-409",
        what: "a comment between call arguments or operands moves",
        applies: between_arguments,
        repro: "-module(c).\nf5(X) ->\n    io:format(\"a\",\n        %% nera-fmt-probe\n        [X]).\n",
        outcome: Outcome::Moved,
    },
];

fn explained(i: &Injection) -> bool {
    !support::known::strict() && COMMENT_SHAPES.iter().any(|s| (s.applies)(i))
}

#[test]
fn comments_survive_once_in_place() {
    let files: Vec<_> = tracked_erl_files()
        .into_iter()
        .filter(|(p, _)| !support::known::FILES.iter().any(|(k, ..)| k == p))
        .collect();
    let runs = par_map(&files, |(p, s)| inject(p, s));
    let tried: usize = runs.iter().map(|r| r.0).sum();
    let all: Vec<Injection> = runs.into_iter().flat_map(|r| r.1).collect();
    eprintln!("{tried} comment injections in {} files, {} not kept", files.len(), all.len());
    assert!(tried > 1000, "only {tried} comments were injected");
    let unexplained: Vec<String> = all
        .iter()
        .filter(|i| !explained(i))
        .map(|i| {
            format!("{:?} {} @{} ({}): {}", i.outcome, i.path, i.at, if i.trailing { "end" } else { "start" }, i.context)
        })
        .collect();
    assert!(unexplained.is_empty(), "{} comments not kept:\n{}", unexplained.len(), unexplained.join("\n"));
}

/// A known shape that now passes is fixed: its entry must go, so the
/// injection test covers it.
#[test]
fn known_comment_shapes_still_fail() {
    let config = FormatConfig::default();
    for s in COMMENT_SHAPES {
        match judge(s.repro, &config) {
            Some(got) => assert_eq!(got, s.outcome, "{} ({}) fails differently now", s.task, s.what),
            None => panic!("{} ({}) passes now: remove its entry from COMMENT_SHAPES", s.task, s.what),
        }
    }
}
