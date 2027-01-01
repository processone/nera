//! Insert one comment into each tracked `.erl` file, at the end of a line or
//! at the start of one, and check what the formatter does with it:
//!   - it comes out exactly once,
//!   - the code tokens before and after it are the ones it sat between,
//!   - the tree is unchanged,
//!   - a second format changes nothing.
//!
//! Positions come from a fixed generator, so a failure names a file and an offset.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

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
    let toks = Lexer::lex_all(text).unwrap();
    let prev = toks
        .iter()
        .rev()
        .find(|(_, s)| s.end <= at)
        .map_or("", |(_, s)| &text[s.start..s.end]);
    let mut following = toks
        .iter()
        .filter(|(_, s)| s.start >= at)
        .map(|(_, s)| &text[s.start..s.end]);
    let mut next = following.next().unwrap_or("");
    // The tree check already guards semantics when `if` guard grouping is
    // removed or a catch class loses its quotes. Neither moves the comment.
    if prev == "if" {
        while next == "(" {
            next = following.next().unwrap_or("");
        }
    } else if prev == "catch" {
        next = match next {
            "'throw'" => "throw",
            "'error'" => "error",
            "'exit'" => "exit",
            _ => next,
        };
    }
    (prev.to_string(), next.to_string())
}

struct Injection {
    path: String,
    at: usize,
    trailing: bool,
    outcome: Outcome,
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
    let Ok(lexed) = Lexer::lex_all_with_comments(src) else {
        return (0, vec![]);
    };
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
    let mut state = path.bytes().fold(0x9e37_79b9_7f4a_7c15u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    }) | 1;
    let mut picks: Vec<(usize, bool)> = Vec::new();
    for (points, trailing) in [(&ends, true), (&starts, false)] {
        for _ in 0..PER_FILE.min(points.len()) {
            picks.push((
                points[xorshift(&mut state) as usize % points.len()],
                trailing,
            ));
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
            let from = src[..at].char_indices().rev().nth(60).map_or(0, |(i, _)| i);
            let to = (at + 40).min(src.len());
            let to = (to..=src.len()).find(|&e| src.is_char_boundary(e)).unwrap();
            found.push(Injection {
                path: path.to_string(),
                at,
                trailing,
                outcome,
                context: format!(
                    "{}⟦comment⟧{}",
                    src[from..at].replace('\n', "⏎"),
                    src[at..to].replace('\n', "⏎")
                ),
            });
        }
    }
    (tried, found)
}

/// Format `injected` (a module holding one `MARKER` comment); `None` when the
/// comment came through as asked.
fn judge(injected: &str, config: &FormatConfig) -> Option<Outcome> {
    let Ok(out) = format_source(injected, config) else {
        return Some(Outcome::FormatError);
    };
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
    let kept = neighbours(&out, out.find(MARKER).unwrap())
        == neighbours(injected, injected.find(MARKER).unwrap());
    (!kept).then_some(Outcome::Moved)
}

#[test]
fn comments_after_unary_signs_survive_once_in_place() {
    // NERA-403: the reported list grew another copy of its comment on each pass.
    let config = FormatConfig::default();
    for (before, after) in [
        ("values() -> [-  ", "\n               1, 2]."),
        ("rounded() -> round(- ", "\n    2.5)."),
        ("offset(X) -> X + - ", "\n    2.5."),
        ("delta(X) -> - ", "\n    (X + 1)."),
        ("delta(X) -> -\n    ", "\n    X."),
        ("negative([- ", "\n    7, _]) -> true."),
        ("positive() -> [+ ", "\n    1, 2]."),
        ("positive(X) -> + ", "\n    X."),
    ] {
        let source = format!("-module(unary_comments).\n{before}{MARKER}{after}\n");
        assert_eq!(judge(&source, &config), None, "{source}");
    }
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
    eprintln!(
        "{tried} comment injections in {} files, {} not kept",
        files.len(),
        all.len()
    );
    assert!(tried > 1000, "only {tried} comments were injected");
    let unexplained: Vec<String> = all
        .iter()
        .map(|i| {
            format!(
                "{:?} {} @{} ({}): {}",
                i.outcome,
                i.path,
                i.at,
                if i.trailing { "end" } else { "start" },
                i.context
            )
        })
        .collect();
    assert!(
        unexplained.is_empty(),
        "{} comments not kept:\n{}",
        unexplained.len(),
        unexplained.join("\n")
    );
}

#[test]
fn comment_between_call_arguments_stays_outside_the_nested_list() {
    // NERA-409: the list used to take the comment before its opening bracket.
    let source = "-module(log_key).
show(Key, Id) ->
    io:format(\"~p ~p~n\",
        %% nera-fmt-probe
        [Key, Id]).
";
    let config = FormatConfig::default();
    assert_eq!(judge(source, &config), None);
    let formatted = format_source(source, &config).unwrap();
    let prefix = &formatted[..formatted.find(MARKER).unwrap()];
    assert!(
        prefix.rsplit('\n').next().unwrap().trim().is_empty(),
        "{formatted}"
    );
}
