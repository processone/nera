use string_interner::DefaultStringInterner;

use nera_syntax::ast::*;
use nera_syntax::lexer::{LexResult, Lexer};
use nera_syntax::parser::pattern_span;
use nera_syntax::span::Span;
use nera_syntax::token::Token;

use crate::comment::Comment;
use crate::config::FormatConfig;
use crate::doc::*;

/// Formats an Erlang module AST into a Doc.
pub struct Formatter<'src> {
    source: &'src str,
    tokens: Vec<(Token, Span)>,
    comments: Vec<Comment>,
    comment_cursor: usize,
    /// End offsets of the expressions and patterns being formatted, innermost
    /// last. A comment past the innermost end belongs to that enclosing node.
    enclosing_ends: Vec<usize>,
    interner: &'src DefaultStringInterner,
    config: FormatConfig,
}

impl<'src> Formatter<'src> {
    pub fn new(
        source: &'src str,
        comments: Vec<Comment>,
        interner: &'src DefaultStringInterner,
        config: FormatConfig,
    ) -> Self {
        let tokens = Lexer::lex_all(source).unwrap_or_default();
        Self::with_tokens(source, tokens, comments, interner, config)
    }

    fn from_lexed(
        source: &'src str,
        lexed: LexResult,
        interner: &'src DefaultStringInterner,
        config: FormatConfig,
    ) -> Self {
        let comments = crate::comment::extract_comments(lexed.comments, source);
        Self::with_tokens(source, lexed.tokens, comments, interner, config)
    }

    fn with_tokens(
        source: &'src str,
        tokens: Vec<(Token, Span)>,
        comments: Vec<Comment>,
        interner: &'src DefaultStringInterner,
        config: FormatConfig,
    ) -> Self {
        Self {
            source,
            tokens,
            comments,
            comment_cursor: 0,
            enclosing_ends: Vec::new(),
            interner,
            config,
        }
    }

    /// Resolve an AtomId to its string representation.
    fn atom_str(&self, id: AtomId) -> &str {
        use string_interner::Symbol;
        let sym = string_interner::DefaultSymbol::try_from_usize(id.0 as usize).unwrap();
        self.interner.resolve(sym).unwrap_or("???")
    }

    /// Get the original source text for a span.
    fn span_text(&self, span: Span) -> &str {
        &self.source[span.start..span.end]
    }

    fn comments_in(&self, span: Span) -> std::ops::Range<usize> {
        let pending = &self.comments[self.comment_cursor..];
        let start = pending.partition_point(|c| c.span.start < span.start);
        let len = pending[start..].partition_point(|c| c.span.start < span.end);
        self.comment_cursor + start..self.comment_cursor + start + len
    }

    fn verbatim_span(&mut self, span: Span) -> &str {
        // The source text already holds these comments; no later node owns them.
        let written = self.comments_in(span);
        self.comments.drain(written);
        self.span_text(span)
    }

    /// Returns true if the expression is a multi-line "container" that
    /// benefits from last-argument expansion in function calls.
    fn is_expandable_expr(expr: &Expr) -> bool {
        matches!(
            expr,
            Expr::Fun(..)
                | Expr::Block(..)
                | Expr::Case(..)
                | Expr::If(..)
                | Expr::Receive(..)
                | Expr::Try { .. }
                | Expr::Tuple(..)
                | Expr::Cons(..)
                | Expr::Map(..)
                | Expr::MapUpdate(..)
                | Expr::Binary(..)
                | Expr::ListComp(..)
                | Expr::BinComp(..)
                | Expr::MapComp(..)
                | Expr::RecordCreate { .. }
                | Expr::Maybe { .. }
        )
    }

    /// Format one container element together with the comments before it.
    /// Elements are formatted in source order so nested comments stay inside
    /// the element they were written in.
    fn container_item(
        &mut self,
        span: Span,
        format: impl FnOnce(&mut Self) -> Doc,
    ) -> ContainerItem {
        let trailing = self.take_trailing_before(span.start);
        let leading = self.drain_comments_before(span.start);
        let doc = format(self);
        ContainerItem {
            span,
            separator: None,
            trailing,
            leading,
            doc,
        }
    }

    fn comma_items<T>(
        &mut self,
        values: &[T],
        span: impl Fn(&T) -> Span,
        format: impl Fn(&mut Self, &T) -> Doc,
    ) -> Vec<ContainerItem> {
        let mut previous_end = None;
        values
            .iter()
            .map(|value| {
                let span = span(value);
                let separator = previous_end
                    .filter(|&end| self.has_standalone_between(end, span.start))
                    .and_then(|end| {
                        let comma = self.token_between(end, span.start, Token::Comma)?;
                        Some(self.commented_separator(end, comma, span.start, ","))
                    });
                previous_end = Some(span.end);
                let mut item = self.container_item(span, |f| format(f, value));
                item.separator = separator;
                item
            })
            .collect()
    }

    fn token_between(&self, start: usize, end: usize, wanted: Token) -> Option<Span> {
        let first = self.tokens.partition_point(|(_, span)| span.start < start);
        self.tokens[first..]
            .iter()
            .take_while(|(_, span)| span.start < end)
            .find_map(|(token, span)| (*token == wanted && span.end <= end).then_some(*span))
    }

    /// Build a hanging-bracket container whose elements may carry comments.
    /// A commented container keeps its written line structure, because the
    /// comments describe those lines. `end` is the offset just past `close`;
    /// call this after formatting `items`, so only the comments after the
    /// last element are left before it.
    fn hanging_container_with_comments(
        &mut self,
        open: &str,
        items: Vec<ContainerItem>,
        close: &str,
        end: usize,
    ) -> Doc {
        let closing = self.closing_comments(end);
        // The last element's doc already holds a comment written on its line,
        // so only the source still shows that it precedes the closing bracket.
        let comment_after_last = items
            .last()
            .is_some_and(|item| holds_comment(&self.source[item.span.end..end]));
        let last = items.len().saturating_sub(1);
        let has_comments = !matches!(closing, Doc::Nil)
            || comment_after_last
            || items.iter().enumerate().any(|(i, item)| {
                item.separator.is_some()
                    || !matches!(item.leading, Doc::Nil)
                    || !matches!(item.trailing, Doc::Nil)
                    || (i < last && contains_line_comment(&item.doc))
            });
        if has_comments {
            return self.commented_container(open, items, closing, close);
        }
        if items.is_empty() {
            return text(format!("{}{}", open, close));
        }
        let indent = self.config.indent_size as i32;
        let docs = items.into_iter().map(|item| item.doc).collect();
        group(concat_all(vec![
            text(open.to_string()),
            nest(
                indent,
                concat(
                    if_break(hardline(), nil()),
                    intersperse(docs, concat(text(","), line())),
                ),
            ),
            if_break(hardline(), nil()),
            text(close.to_string()),
        ]))
    }

    /// Lay out a container that holds comments: the brackets on their own
    /// lines, and elements broken where the source breaks them. `closing`
    /// holds the comments after the last element, from `closing_comments`.
    fn commented_container(
        &self,
        open: &str,
        items: Vec<ContainerItem>,
        closing: Doc,
        close: &str,
    ) -> Doc {
        let mut opening_comment = nil();
        let mut body = Vec::new();
        let mut prev_end = None;
        for item in items {
            match (prev_end, item.separator) {
                (None, _) => {
                    opening_comment = item.trailing;
                    body.push(hardline());
                }
                (Some(_), Some(separator)) => body.push(separator),
                (Some(end), None) => {
                    body.push(text(","));
                    body.push(item.trailing);
                    let same_line = matches!(item.leading, Doc::Nil)
                        && !self.source[end..item.span.start].contains('\n');
                    body.push(if same_line { text(" ") } else { hardline() });
                }
            }
            body.push(item.leading);
            body.push(item.doc);
            prev_end = Some(item.span.end);
        }
        body.push(closing);
        concat_all(vec![
            break_parent(),
            text(open.to_string()),
            opening_comment,
            nest(self.config.indent_size as i32, concat_all(body)),
            hardline(),
            text(close.to_string()),
        ])
    }

    /// Build a hanging-bracket container: when flat, renders as `OPEN a, b, c CLOSE`;
    /// when broken, renders the open and close on their own lines with each item
    /// indented by `indent_size`, one item per line. Used for tuples, lists, and maps.
    fn hanging_container(&self, open: &str, items: Vec<Doc>, close: &str) -> Doc {
        if items.is_empty() {
            return text(format!("{}{}", open, close));
        }
        let indent = self.config.indent_size as i32;
        group(concat_all(vec![
            text(open.to_string()),
            nest(
                indent,
                concat(
                    if_break(hardline(), nil()),
                    intersperse(items, concat(text(","), line())),
                ),
            ),
            if_break(hardline(), nil()),
            text(close.to_string()),
        ]))
    }

    /// Format an atom, quoting and escaping if necessary.
    fn format_atom(&self, id: AtomId) -> Doc {
        let s = self.atom_str(id);
        if needs_quoting(s) {
            text(format!("'{}'", escape_atom(s)))
        } else {
            text(s.to_string())
        }
    }

    /// Check whether the original source has at least one blank line between
    /// two byte positions.  A blank line is a line containing only whitespace.
    /// Used to preserve the user's vertical spacing (erlfmt-style).
    fn has_blank_line_between(&self, prev_end: usize, next_start: usize) -> bool {
        if next_start <= prev_end {
            return false;
        }
        let between = &self.source[prev_end..next_start];
        // Look for two newlines with only whitespace (spaces/tabs/CR) between them.
        let mut saw_newline = false;
        for b in between.bytes() {
            if b == b'\n' {
                if saw_newline {
                    return true;
                }
                saw_newline = true;
            } else if b == b' ' || b == b'\t' || b == b'\r' {
                // whitespace doesn't reset
            } else {
                saw_newline = false;
            }
        }
        false
    }

    /// Check if there are unconsumed standalone comments before `pos`.
    fn has_comments_before(&self, pos: usize) -> bool {
        self.has_standalone_between(0, pos)
    }

    fn has_standalone_between(&self, start: usize, end: usize) -> bool {
        self.comments[self.comments_in(Span::new(start, end))]
            .iter()
            .any(|comment| !comment.is_trailing)
    }

    /// Drain each side before formatting the next item, which may contain a
    /// nested expression that would otherwise claim the waiting comments.
    fn commented_separator(
        &mut self,
        left_end: usize,
        separator: Span,
        right_start: usize,
        spelling: &str,
    ) -> Doc {
        let before_trailing = self.take_trailing_before(separator.start);
        let before_leading = self.drain_comments_before(separator.start);
        let after_trailing = self.take_trailing_before(right_start);
        let after_leading = self.drain_comments_before(right_start);
        // The left item's doc may already hold a trailing comment that the
        // separator must not cross.
        let before = if !matches!(before_leading, Doc::Nil)
            || holds_comment(&self.source[left_end..separator.start])
        {
            hardline()
        } else if spelling == "," {
            nil()
        } else {
            text(" ")
        };
        let after = if !matches!(after_trailing, Doc::Nil)
            || !matches!(after_leading, Doc::Nil)
            || self.source[separator.end..right_start].contains('\n')
        {
            hardline()
        } else {
            text(" ")
        };
        concat_all(vec![
            break_parent(),
            before_trailing,
            before,
            before_leading,
            text(spelling),
            after_trailing,
            after,
            after_leading,
        ])
    }

    /// Take the trailing comments that start before `pos`. Callers place the
    /// result before the line break that follows the code those comments end.
    fn take_trailing_before(&mut self, pos: usize) -> Doc {
        let mut docs = Vec::new();
        let mut i = self.comment_cursor;
        while i < self.comments.len() && self.comments[i].span.start < pos {
            if self.comments[i].is_trailing {
                docs.push(line_comment(self.comments.remove(i).text));
            } else {
                i += 1;
            }
        }
        concat_all(docs)
    }

    /// Take the trailing comment that directly follows code ending at `end`.
    /// Only separators, closing brackets and operators may sit between them.
    /// A comment past the enclosing node's end is left for that node, so it
    /// stays after a closing bracket that the node prints.
    fn take_trailing_after(&mut self, end: usize) -> Doc {
        let next = (self.comment_cursor..self.comments.len())
            .find(|&i| self.comments[i].span.start >= end);
        let Some(i) = next else { return nil() };
        let comment = &self.comments[i];
        let enclosing_end = self.enclosing_ends.last().copied().unwrap_or(usize::MAX);
        if !comment.is_trailing
            || comment.span.start >= enclosing_end
            || !only_continuation_tokens(&self.source[end..comment.span.start])
        {
            return nil();
        }
        line_comment(self.comments.remove(i).text)
    }

    /// Drain the comments that appear before `pos` and return them as a Doc.
    /// Standalone comments keep their own lines. Callers take trailing
    /// comments first when they end a line before `pos`; any left here still
    /// print, at the end of the current line. Preserves blank lines between
    /// consecutive comments and between the last comment and the code at `pos`.
    fn drain_comments_before(&mut self, pos: usize) -> Doc {
        let trailing = self.take_trailing_before(pos);
        let mut docs = Vec::new();
        let mut prev_end: Option<usize> = None;
        while self.comment_cursor < self.comments.len()
            && self.comments[self.comment_cursor].span.start < pos
        {
            let comment = &self.comments[self.comment_cursor];
            // Preserve blank line between consecutive comments
            if let Some(pe) = prev_end {
                if self.has_blank_line_between(pe, comment.span.start) {
                    docs.push(hardline());
                }
            }
            prev_end = Some(comment.span.end);
            docs.push(text(comment.text.clone()));
            docs.push(hardline());
            self.comment_cursor += 1;
        }
        // Preserve blank line between last comment and the following code
        if let Some(pe) = prev_end {
            if self.has_blank_line_between(pe, pos) {
                docs.push(hardline());
            }
        }
        concat(trailing, concat_all(docs))
    }

    /// Take the comments left before `end`, the offset just past a container's
    /// closing bracket. Each standalone comment starts its own line, so the
    /// bracket follows on the next. Blank lines between them are kept.
    fn closing_comments(&mut self, end: usize) -> Doc {
        let mut docs = vec![self.take_trailing_before(end)];
        let mut prev_end: Option<usize> = None;
        while self.comment_cursor < self.comments.len()
            && self.comments[self.comment_cursor].span.start < end
        {
            let comment = &self.comments[self.comment_cursor];
            if let Some(pe) = prev_end {
                if self.has_blank_line_between(pe, comment.span.start) {
                    docs.push(hardline());
                }
            }
            prev_end = Some(comment.span.end);
            docs.push(hardline());
            docs.push(text(comment.text.clone()));
            self.comment_cursor += 1;
        }
        concat_all(docs)
    }

    /// Emit a block boundary with just the comments between it and the preceding
    /// token. Earlier comments may still belong to expressions in that section.
    fn block_keyword(&mut self, keyword: &'static str, next: usize) -> Doc {
        let boundary = concat(hardline(), text(keyword));
        let pending = &self.comments[self.comment_cursor..];
        if pending
            .first()
            .is_none_or(|comment| comment.span.start >= next)
        {
            return boundary;
        }

        let after = self.tokens.partition_point(|(_, span)| span.start < next);
        // Child spans omit grouping parentheses; the keyword is before them.
        let Some(index) = self.tokens[..after]
            .iter()
            .rposition(|(token, _)| *token != Token::LParen)
        else {
            return boundary;
        };
        let span = self.tokens[index].1;
        if index == 0 || self.span_text(span) != keyword {
            return boundary;
        }
        let prev_token_end = self.tokens[index - 1].1.end;
        let first = pending.partition_point(|comment| comment.span.start < prev_token_end);
        let end = pending.partition_point(|comment| comment.span.start < span.start);

        let mut parts = Vec::new();
        let mut last_standalone = None;
        for comment in &pending[first..end] {
            if comment.is_trailing {
                parts.push(line_comment(comment.text.clone()));
            } else {
                if last_standalone
                    .is_some_and(|prev| self.has_blank_line_between(prev, comment.span.start))
                {
                    parts.push(hardline());
                }
                parts.push(hardline());
                parts.push(text(comment.text.clone()));
                last_standalone = Some(comment.span.end);
            }
        }
        if last_standalone.is_some_and(|prev| self.has_blank_line_between(prev, span.start)) {
            parts.push(hardline());
        }
        self.comments
            .drain(self.comment_cursor + first..self.comment_cursor + end);
        parts.push(boundary);
        concat_all(parts)
    }

    /// Start clause `index` of a clause list: the `;` that ends the previous
    /// clause with its trailing comment, then the comments before this clause.
    fn push_clause_start(&mut self, index: usize, start: usize, parts: &mut Vec<Doc>) {
        if index > 0 {
            parts.push(text(";"));
            parts.push(self.take_trailing_before(start));
            parts.push(hardline());
        }
        parts.push(self.drain_comments_before(start));
    }

    /// Drain all remaining comments, preserving blank lines between them.
    fn drain_remaining_comments(&mut self) -> Doc {
        let mut docs = Vec::new();
        let mut prev_end: Option<usize> = None;
        while self.comment_cursor < self.comments.len() {
            let comment = &self.comments[self.comment_cursor];
            if let Some(pe) = prev_end {
                if self.has_blank_line_between(pe, comment.span.start) {
                    docs.push(hardline());
                }
            }
            prev_end = Some(comment.span.end);
            docs.push(text(comment.text.clone()));
            docs.push(hardline());
            self.comment_cursor += 1;
        }
        concat_all(docs)
    }

    // ── Export list ──────────────────────────────────────────────────

    fn format_export_list(&mut self, exports: &[FunArity]) -> Doc {
        let entries: Vec<Doc> = exports
            .iter()
            .map(|fa| concat(self.format_atom(fa.name), text(format!("/{}", fa.arity))))
            .collect();

        let body = intersperse(entries, concat(text(","), line()));

        group(concat_all(vec![
            text("-export(["),
            nest(
                self.config.indent_size as i32,
                concat(if_break(line(), nil()), body),
            ),
            if_break(line(), nil()),
            text("])."),
        ]))
    }

    // ── Record definition ───────────────────────────────────────────

    fn format_record_def(&mut self, rec: &RecordDef) -> Doc {
        let fields: Vec<Doc> = rec
            .fields
            .iter()
            .map(|f| {
                let name = self.format_atom(f.name);
                match &f.default {
                    Some(expr) => concat(name, concat(text(" = "), self.format_expr(expr))),
                    None => name,
                }
            })
            .collect();

        let body = intersperse(fields, concat(text(","), line()));

        group(concat_all(vec![
            text("-record("),
            self.format_atom(rec.name),
            text(", {"),
            nest(
                self.config.indent_size as i32,
                concat(if_break(line(), nil()), body),
            ),
            if_break(line(), nil()),
            text("})."),
        ]))
    }

    // ── Function ────────────────────────────────────────────────────

    fn format_function(&mut self, func: &Function) -> Doc {
        let mut parts = Vec::new();
        for (i, clause) in func.clauses.iter().enumerate() {
            // Each clause ends with its own trailing comment (erlfmt-style),
            // before later clauses can take it.
            if i > 0 {
                parts.push(text(";"));
                parts.push(self.take_trailing_before(clause.span.start));
                // Preserve blank line between clauses
                if self.has_blank_line_between(func.clauses[i - 1].span.end, clause.span.start) {
                    parts.push(hardline());
                }
                parts.push(hardline());
            }

            // Comments before clause
            parts.push(self.drain_comments_before(clause.span.start));

            // function name
            parts.push(self.format_atom(func.name));

            parts.push(self.format_clause_parameters(clause));

            // guard
            if let Some(guard) = &clause.guard {
                parts.push(self.when_guard(guard));
            }

            // arrow and body
            parts.push(self.clause_body(&clause.body));
        }
        parts.push(text("."));
        // A trailing comment after the final dot stays on its line; anything
        // else left inside the form follows on its own lines.
        parts.push(self.take_trailing_before(self.source.len()));
        let rest = self.drain_comments_before(self.source.len());
        if !matches!(rest, Doc::Nil) {
            parts.push(hardline());
            parts.push(rest);
        }
        concat_all(parts)
    }

    fn format_clause_parameters(&mut self, clause: &FunctionClause) -> Doc {
        let comments = &self.comments[self.comment_cursor..];
        let has_comment_between_parameters = !comments.is_empty()
            && clause.patterns.windows(2).any(|pair| {
                let start = pattern_span(&pair[0]).end;
                let end = pattern_span(&pair[1]).start;
                let first = comments.partition_point(|comment| comment.span.start < start);
                comments[first..]
                    .iter()
                    .take_while(|comment| comment.span.start < end)
                    .any(|comment| !comment.is_trailing)
            });
        if !has_comment_between_parameters {
            let params = clause
                .patterns
                .iter()
                .map(|p| self.format_pattern(p))
                .collect();
            return self.hanging_container("(", params, ")");
        }

        // The last pattern must not take a comment from beyond the head's `)`.
        let end = clause.params_span.end;
        self.enclosing_ends.push(end);
        let items = clause
            .patterns
            .iter()
            .map(|p| self.container_item(pattern_span(p), |f| f.format_pattern(p)))
            .collect();
        self.enclosing_ends.pop();
        self.hanging_container_with_comments("(", items, ")", end)
    }

    // ── Guard ───────────────────────────────────────────────────────

    /// Format a guard on one line. Where a comment was written between two
    /// tests, the next test starts a new line `align` columns in, under the
    /// first test, so the comment keeps the line it ends.
    fn format_guard(&mut self, guard: &Guard, align: i32) -> Doc {
        match guard {
            Guard::Test(expr) => self.format_expr(expr),
            Guard::Conjunction(exprs) => {
                let mut parts = Vec::new();
                for (i, expr) in exprs.iter().enumerate() {
                    if i > 0 {
                        let prev_end = exprs[i - 1].span().end;
                        parts.push(self.guard_separator(",", prev_end, expr.span().start, align));
                    }
                    parts.push(self.format_expr(expr));
                }
                concat_all(parts)
            }
            Guard::Disjunction(guards) => {
                let mut parts = Vec::new();
                for (i, g) in guards.iter().enumerate() {
                    if i > 0 {
                        parts.push(match (guard_span(&guards[i - 1]), guard_span(g)) {
                            (Some(prev), Some(next)) => {
                                self.guard_separator(";", prev.end, next.start, align)
                            }
                            _ => text("; "),
                        });
                    }
                    parts.push(self.format_guard(g, align));
                }
                concat_all(parts)
            }
        }
    }

    /// The `,` or `;` between the guard tests ending at `prev_end` and
    /// starting at `next_start`, with the comments written between them.
    /// A trailing comment is printed only where its line ends, so the next
    /// test must start a new line; otherwise the comment would wait for the
    /// next break inside a later test, and a second format would see it there.
    fn guard_separator(
        &mut self,
        sep: &str,
        prev_end: usize,
        next_start: usize,
        align: i32,
    ) -> Doc {
        let trailing = self.take_trailing_before(next_start);
        let leading = self.drain_comments_before(next_start);
        let commented = self
            .source
            .get(prev_end..next_start)
            .is_some_and(holds_comment)
            || !matches!(trailing, Doc::Nil)
            || !matches!(leading, Doc::Nil);
        if !commented {
            return text(format!("{sep} "));
        }
        concat(text(sep.to_string()), guard_break(trailing, leading, align))
    }

    /// The comments written between `when` and the guard's first test, which
    /// starts at `first_start`, followed by the break to that test. Comments
    /// before `when` are left to the clause head.
    fn guard_head_comments(&mut self, first_start: usize, align: i32) -> Doc {
        use nera_syntax::lexer::Lexer;
        use nera_syntax::token::Token;
        let Some(from) = self
            .comments
            .get(self.comment_cursor)
            .map(|c| c.span.start)
            .filter(|&start| start < first_start)
        else {
            return nil();
        };
        // A `when` between the first waiting comment and the test is this
        // guard's, as a guard test cannot hold one; without one, `when` comes
        // before every waiting comment.
        let Ok(tokens) = Lexer::lex_all(&self.source[from..first_start]) else {
            return nil();
        };
        let when_end = tokens
            .iter()
            .rev()
            .find(|(token, _)| matches!(token, Token::KwWhen))
            .map_or(from, |(_, span)| from + span.end);
        let mut trailing = Vec::new();
        let mut i = self.comment_cursor;
        while i < self.comments.len() && self.comments[i].span.start < first_start {
            if self.comments[i].is_trailing && self.comments[i].span.start >= when_end {
                trailing.push(line_comment(self.comments.remove(i).text));
            } else {
                i += 1;
            }
        }
        // Standalone comments are drained in order, so these are taken only
        // when none written before `when` is still waiting.
        let leading = if self
            .comments
            .get(self.comment_cursor)
            .is_some_and(|c| c.span.start >= when_end)
        {
            self.drain_comments_before(first_start)
        } else {
            nil()
        };
        if trailing.is_empty() && matches!(leading, Doc::Nil) {
            return nil();
        }
        guard_break(concat_all(trailing), leading, align)
    }

    // ── Pattern ─────────────────────────────────────────────────────

    fn format_pattern(&mut self, pat: &Pattern) -> Doc {
        let span = pattern_span(pat);
        let before = self.take_trailing_before(span.start);
        self.enclosing_ends.push(span.end);
        let doc = self.format_pattern_inner(pat);
        self.enclosing_ends.pop();
        let after = self.take_trailing_after(span.end);
        concat(before, concat(doc, after))
    }

    fn format_pattern_inner(&mut self, pat: &Pattern) -> Doc {
        match pat {
            Pattern::Wildcard(_) => text("_"),
            Pattern::Variable(id, _) => text(self.atom_str(*id).to_string()),
            Pattern::Integer(_, span)
            | Pattern::Char(_, span)
            | Pattern::BigInteger(_, span)
            | Pattern::Float(_, span) => text(self.verbatim_span(*span)),
            Pattern::Arithmetic(..) => text(self.verbatim_span(pattern_span(pat))),
            Pattern::Atom(id, _) => self.format_atom(*id),
            Pattern::String(s, _) => text(format!("\"{}\"", escape_string(s))),
            Pattern::Tuple(elems, span) => {
                let items = self.comma_items(elems, pattern_span, Self::format_pattern);
                self.hanging_container_with_comments("{", items, "}", span.end)
            }
            Pattern::Cons(head, tail, span) => self.format_list_pattern(head, tail, span.end),
            Pattern::Nil(span) => {
                self.hanging_container_with_comments("[", Vec::new(), "]", span.end)
            }
            Pattern::Match(lhs, rhs, _) => concat(
                self.format_pattern(lhs),
                concat(text(" = "), self.format_pattern(rhs)),
            ),
            Pattern::Binary(segments, span) => self.format_bin_segments_pat(segments, *span),
            Pattern::Map(fields, span) => {
                let items = self.comma_items(
                    fields,
                    |f| f.span,
                    |s, f| {
                        concat(
                            s.format_expr(&f.key),
                            concat(text(" := "), s.format_pattern(&f.value)),
                        )
                    },
                );
                self.hanging_container_with_comments("#{", items, "}", span.end)
            }
            Pattern::Record {
                record_name,
                fields,
                span,
                ..
            } => {
                let items = fields
                    .iter()
                    .map(|f| {
                        self.container_item(f.span, |s| {
                            concat(
                                s.format_record_field_name(f.field_name),
                                concat(text(" = "), s.format_pattern(&f.pattern)),
                            )
                        })
                    })
                    .collect();
                let name_doc = concat(text("#"), self.format_atom(*record_name));
                concat(
                    name_doc,
                    self.hanging_container_with_comments("{", items, "}", span.end),
                )
            }
            Pattern::Concat(..) => self.format_concat_pattern(pat),
            Pattern::MacroCall { name, args, .. } => {
                let name_str = self.atom_str(*name);
                let prefix = if macro_name_needs_quotes(name_str) {
                    format!("?'{}'", escape_atom(name_str))
                } else {
                    format!("?{}", name_str)
                };
                match args {
                    Some(args) if !args.is_empty() => {
                        let open = format!("{}(", prefix);
                        let arg_docs: Vec<Doc> =
                            args.iter().map(|p| self.format_pattern(p)).collect();
                        self.hanging_container(&open, arg_docs, ")")
                    }
                    Some(_) => concat(text(prefix), text("()")),
                    None => text(prefix),
                }
            }
        }
    }

    /// Format `P1 ++ P2 ++ ... ++ Tail` with the comment boundaries that
    /// `format_pattern` gives each nested tail, in one loop over the chain.
    fn format_concat_pattern(&mut self, pat: &Pattern) -> Doc {
        let mut outer = Vec::new();
        let mut current = pat;
        let mut doc = loop {
            let Pattern::Concat(lhs, rhs, _) = current else {
                unreachable!("a chain starts at a concatenation")
            };
            let left = self.format_pattern(lhs);
            let left = if matches!(lhs.as_ref(), Pattern::Concat(..) | Pattern::Match(..)) {
                concat_all(vec![text("("), left, text(")")])
            } else {
                left
            };
            if matches!(rhs.as_ref(), Pattern::Concat(..)) {
                let span = pattern_span(rhs);
                let before = self.take_trailing_before(span.start);
                self.enclosing_ends.push(span.end);
                outer.push((left, before, span.end));
                current = rhs;
                continue;
            }
            let right = self.format_pattern(rhs);
            let right = if matches!(rhs.as_ref(), Pattern::Match(..)) {
                concat_all(vec![text("("), right, text(")")])
            } else {
                right
            };
            break concat_all(vec![left, text(" ++ "), right]);
        };
        while let Some((left, before, end)) = outer.pop() {
            self.enclosing_ends.pop();
            let after = self.take_trailing_after(end);
            doc = concat_all(vec![left, text(" ++ "), concat(before, concat(doc, after))]);
        }
        doc
    }

    // ── Expression ──────────────────────────────────────────────────

    fn format_expr(&mut self, expr: &Expr) -> Doc {
        let span = expr.span();
        let before = self.take_trailing_before(span.start);
        self.enclosing_ends.push(span.end);
        let doc = self.format_expr_inner(expr);
        self.enclosing_ends.pop();
        let after = self.take_trailing_after(span.end);
        concat(before, concat(doc, after))
    }

    fn format_expr_inner(&mut self, expr: &Expr) -> Doc {
        match expr {
            Expr::Integer(_, span)
            | Expr::Char(_, span)
            | Expr::BigInteger(_, span)
            | Expr::Float(_, span) => {
                // Preserve separators, bases, characters and float exponents.
                text(self.verbatim_span(*span))
            }
            Expr::Atom(id, _) => self.format_atom(*id),
            Expr::String(s, _) => text(format!("\"{}\"", escape_string(s))),
            Expr::Nil(span) => self.hanging_container_with_comments("[", Vec::new(), "]", span.end),
            Expr::Variable(id, _) => text(self.atom_str(*id).to_string()),
            Expr::Tuple(elems, span) => {
                let items = self.comma_items(elems, Expr::span, Self::format_expr);
                self.hanging_container_with_comments("{", items, "}", span.end)
            }
            Expr::Cons(head, tail, span) => self.format_list_expr(head, tail, span.end),
            Expr::Remote(module, function, _) => {
                let module = self.format_remote_component(module, true);
                let function = self.format_remote_component(function, false);
                concat_all(vec![module, text(":"), function])
            }
            Expr::BinOp(..) => self.format_binop_tree(expr),
            Expr::UnaryOp(op, operand, span) => {
                let op_str = match op {
                    UnaryOp::Pos => "+",
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "not ",
                    UnaryOp::Bnot => "bnot ",
                };
                let gap = if matches!(op, UnaryOp::Pos | UnaryOp::Neg) {
                    self.take_sign_comments(span.expression.start + 1, operand.span().start)
                } else {
                    None
                };
                let operand_doc = self.format_expr(operand);
                // Preserve weaker-binding operands and avoid turning repeated
                // signs into the `++` or `--` token after grouping is discarded.
                let needs_grouping = matches!(
                    operand.as_ref(),
                    Expr::BinOp(..) | Expr::Match(..) | Expr::Send(..) | Expr::Catch(..)
                ) || (*op == UnaryOp::Pos
                    && match operand.as_ref() {
                        Expr::UnaryOp(UnaryOp::Pos, ..) => true,
                        Expr::Char(_, span) => self.span_text(*span).starts_with('+'),
                        _ => false,
                    })
                    || (*op == UnaryOp::Neg
                        && match operand.as_ref() {
                            Expr::UnaryOp(UnaryOp::Neg, ..) => true,
                            // Numeric literals retain their source spelling, including
                            // the minus on integer -0 and arbitrary-size integers.
                            Expr::Integer(_, span)
                            | Expr::Char(_, span)
                            | Expr::BigInteger(_, span)
                            | Expr::Float(_, span) => self.span_text(*span).starts_with('-'),
                            _ => false,
                        });
                let operand_doc =
                    if needs_grouping || gap.as_ref().is_some_and(|(_, grouped)| *grouped) {
                        concat_all(vec![text("("), operand_doc, text(")")])
                    } else {
                        operand_doc
                    };
                if let Some((comments, _)) = gap {
                    concat_all(vec![
                        break_parent(),
                        text(op_str),
                        nest(
                            self.config.indent_size as i32,
                            concat(comments, operand_doc),
                        ),
                    ])
                } else {
                    concat(text(op_str), operand_doc)
                }
            }
            Expr::Match(pat, expr, _) => group(concat_all(vec![
                self.format_pattern(pat),
                text(" ="),
                nest(
                    self.config.indent_size as i32,
                    concat(line(), self.format_expr(expr)),
                ),
            ])),
            Expr::Case(scrutinee, clauses, span) => {
                let mut parts = vec![text("case "), self.format_expr(scrutinee), text(" of")];
                if let Some(first) = clauses.first() {
                    parts.push(self.take_trailing_before(first.span.start));
                }
                let mut clause_parts = Vec::new();
                for (i, c) in clauses.iter().enumerate() {
                    self.push_clause_start(i, c.span.start, &mut clause_parts);
                    clause_parts.push(self.format_case_clause(c));
                }
                parts.push(nest(
                    self.config.indent_size as i32,
                    concat(hardline(), concat_all(clause_parts)),
                ));
                parts.push(self.block_keyword("end", span.end));
                concat_all(parts)
            }
            Expr::If(clauses, span) => {
                let keyword_comment = match clauses.first() {
                    Some(first) => self.take_trailing_before(first.span.start),
                    None => nil(),
                };
                let mut clause_parts = Vec::new();
                for (i, c) in clauses.iter().enumerate() {
                    self.push_clause_start(i, c.span.start, &mut clause_parts);
                    clause_parts.push(self.format_if_clause(c));
                }
                concat_all(vec![
                    text("if"),
                    keyword_comment,
                    nest(
                        self.config.indent_size as i32,
                        concat(hardline(), concat_all(clause_parts)),
                    ),
                    self.block_keyword("end", span.end),
                ])
            }
            Expr::Receive(clauses, after, span) => {
                let mut parts = vec![text("receive")];
                if let Some(first) = clauses.first() {
                    parts.push(self.take_trailing_before(first.span.start));
                    let mut clause_parts = Vec::new();
                    for (i, c) in clauses.iter().enumerate() {
                        self.push_clause_start(i, c.span.start, &mut clause_parts);
                        clause_parts.push(self.format_case_clause(c));
                    }
                    parts.push(nest(
                        self.config.indent_size as i32,
                        concat(hardline(), concat_all(clause_parts)),
                    ));
                }
                if let Some(after_clause) = after {
                    let timeout_start = after_clause.timeout.span().start;
                    parts.push(self.block_keyword("after", timeout_start));
                    parts.push(self.take_trailing_before(timeout_start));
                    // Drain comments before the timeout expression
                    let timeout_comments = self.drain_comments_before(timeout_start);
                    let timeout = self.format_expr(&after_clause.timeout);
                    let after_body = self.clause_body(&after_clause.body);
                    parts.push(nest(
                        self.config.indent_size as i32,
                        concat_all(vec![hardline(), timeout_comments, timeout, after_body]),
                    ));
                }
                parts.push(self.block_keyword("end", span.end));
                concat_all(parts)
            }
            Expr::Call(target, args, span) => {
                let target_doc = self.format_call_target(target);
                let target_end = match target {
                    CallTarget::Local(_, span) | CallTarget::Variable(_, span) => span.end,
                    CallTarget::Remote(_, name) | CallTarget::Expr(name) => name.span().end,
                };
                if self.has_commented_arguments(args, target_end, span.end) {
                    let items = self.comma_items(args, Expr::span, Self::format_expr);
                    let closing = self.closing_comments(span.end);
                    return concat(
                        target_doc,
                        self.commented_container("(", items, closing, ")"),
                    );
                }
                let arg_docs: Vec<Doc> = args.iter().map(|a| self.format_expr(a)).collect();
                let indent = self.config.indent_size as i32;

                let last_expandable =
                    args.len() >= 2 && Self::is_expandable_expr(args.last().unwrap());
                let first_expandable =
                    args.len() >= 2 && Self::is_expandable_expr(args.first().unwrap());

                if !last_expandable && !first_expandable {
                    // Standard layout: single group with fill_sep
                    group(concat_all(vec![
                        target_doc,
                        text("("),
                        nest(
                            indent,
                            concat(
                                if_break(nil(), nil()),
                                fill_sep(arg_docs, concat(text(","), line())),
                            ),
                        ),
                        text(")"),
                    ]))
                } else {
                    self.format_call_with_expansion(
                        target_doc,
                        args,
                        arg_docs,
                        first_expandable,
                        last_expandable,
                        indent,
                    )
                }
            }
            Expr::Send(dest, msg, _) => {
                // `=`, `!` and `catch` take everything to their right:
                // `A = B ! M` parses as `A = (B ! M)`, not `(A = B) ! M`.
                // A macro written in parentheses may expand to one of them.
                let dest_doc = self.format_expr(dest);
                let needs_parens = match dest.as_ref() {
                    Expr::Match(..) | Expr::Send(..) | Expr::Catch(..) => true,
                    Expr::MacroCall { span, .. } => self.followed_by_rparen(span.end),
                    _ => false,
                };
                let dest_doc = if needs_parens {
                    concat_all(vec![text("("), dest_doc, text(")")])
                } else {
                    dest_doc
                };
                concat(dest_doc, concat(text(" ! "), self.format_expr(msg)))
            }
            Expr::Block(exprs, span) => {
                let keyword_comment = match exprs.first() {
                    Some(first) => self.take_trailing_before(first.span().start),
                    None => nil(),
                };
                concat_all(vec![
                    text("begin"),
                    keyword_comment,
                    nest(
                        self.config.indent_size as i32,
                        concat(hardline(), self.format_body_exprs(exprs)),
                    ),
                    self.block_keyword("end", span.end),
                ])
            }
            Expr::Binary(segments, span) => {
                self.format_bin_segments_expr(segments, span.expression)
            }
            Expr::Map(fields, span) => {
                let items = self.comma_items(fields, |f| f.span, Self::format_map_field);
                self.hanging_container_with_comments("#{", items, "}", span.end)
            }
            Expr::MapUpdate(base, fields, span) => {
                let base_doc = self.format_update_base(base, true);
                let items = self.comma_items(fields, |f| f.span, Self::format_map_update_field);
                concat(
                    base_doc,
                    self.hanging_container_with_comments("#{", items, "}", span.expression.end),
                )
            }
            Expr::ListComp(body, quals, span) | Expr::BinComp(body, quals, span) => {
                let kind = if matches!(expr, Expr::BinComp(..)) {
                    CompKind::Binary
                } else {
                    CompKind::List
                };
                self.format_comprehension(CompBody::Expr(body), quals, *span, kind)
            }
            Expr::MapComp(field, quals, span) => {
                self.format_comprehension(CompBody::Field(field), quals, *span, CompKind::Map)
            }
            Expr::Try {
                body,
                of_clauses,
                catch_clauses,
                after_body,
                span,
            } => {
                let mut parts = vec![text("try")];
                if let Some(first) = body.first() {
                    parts.push(self.take_trailing_before(first.span().start));
                }
                parts.push(nest(
                    self.config.indent_size as i32,
                    concat(hardline(), self.format_body_exprs(body)),
                ));
                if !of_clauses.is_empty() {
                    parts.push(hardline());
                    parts.push(text("of"));
                    parts.push(self.take_trailing_before(of_clauses[0].span.start));
                    let mut clause_parts = Vec::new();
                    for (i, c) in of_clauses.iter().enumerate() {
                        self.push_clause_start(i, c.span.start, &mut clause_parts);
                        clause_parts.push(self.format_case_clause(c));
                    }
                    parts.push(nest(
                        self.config.indent_size as i32,
                        concat(hardline(), concat_all(clause_parts)),
                    ));
                }
                if let Some(first) = catch_clauses.first() {
                    parts.push(self.block_keyword("catch", first.span.start));
                    parts.push(self.take_trailing_before(first.span.start));
                    let mut clause_parts = Vec::new();
                    for (i, c) in catch_clauses.iter().enumerate() {
                        self.push_clause_start(i, c.span.start, &mut clause_parts);
                        clause_parts.push(self.format_catch_clause(c));
                    }
                    parts.push(nest(
                        self.config.indent_size as i32,
                        concat(hardline(), concat_all(clause_parts)),
                    ));
                }
                if let Some(after) = after_body {
                    let start = after[0].span().start;
                    parts.push(self.block_keyword("after", start));
                    parts.push(self.take_trailing_before(start));
                    parts.push(nest(
                        self.config.indent_size as i32,
                        concat(hardline(), self.format_body_exprs(after)),
                    ));
                }
                parts.push(self.block_keyword("end", span.end));
                concat_all(parts)
            }
            Expr::Throw(expr, _) => {
                concat(text("throw("), concat(self.format_expr(expr), text(")")))
            }
            Expr::Catch(expr, _) => concat(text("catch "), self.format_expr(expr)),
            Expr::Fun(name, clauses, span) => {
                let mut parts = vec![text("fun")];
                if let Some(first) = clauses.first() {
                    let keyword_comment = self.take_trailing_before(first.span.start);
                    // Code written after a comment cannot share its line.
                    let needs_break = !matches!(keyword_comment, Doc::Nil)
                        || self.has_comments_before(first.span.start);
                    parts.push(keyword_comment);
                    parts.push(if needs_break { hardline() } else { text(" ") });
                }
                let mut clause_parts = Vec::new();
                for (i, c) in clauses.iter().enumerate() {
                    self.push_clause_start(i, c.span.start, &mut clause_parts);
                    clause_parts.push(self.format_fun_clause(c, name));
                }
                parts.push(concat_all(clause_parts));
                parts.push(self.block_keyword("end", span.end));
                concat_all(parts)
            }
            Expr::FunRef(target, _) => self.format_fun_ref(target),
            Expr::RecordCreate {
                record_name,
                fields,
                span,
            } => {
                let items = fields
                    .iter()
                    .map(|f| self.container_item(f.span, |s| s.format_record_field(f)))
                    .collect();
                let name_doc = concat(text("#"), self.format_atom(*record_name));
                concat(
                    name_doc,
                    self.hanging_container_with_comments("{", items, "}", span.end),
                )
            }
            Expr::RecordUpdate {
                base,
                record_name,
                fields,
                span,
                ..
            } => {
                let base_doc = self.format_update_base(base, false);
                let items = fields
                    .iter()
                    .map(|f| self.container_item(f.span, |s| s.format_record_field(f)))
                    .collect();
                concat_all(vec![
                    base_doc,
                    text("#"),
                    self.format_atom(*record_name),
                    self.hanging_container_with_comments("{", items, "}", span.end),
                ])
            }
            Expr::RecordAccess {
                base,
                record_name,
                field_name,
                ..
            } => concat_all(vec![
                self.format_update_base(base, false),
                text("#"),
                self.format_atom(*record_name),
                text("."),
                self.format_atom(*field_name),
            ]),
            Expr::RecordIndex {
                record_name,
                field_name,
                ..
            } => concat_all(vec![
                text("#"),
                self.format_atom(*record_name),
                text("."),
                self.format_atom(*field_name),
            ]),
            Expr::MacroCall { name, args, .. } => {
                let name_str = self.atom_str(*name);
                let prefix = if macro_name_needs_quotes(name_str) {
                    format!("?'{}'", escape_atom(name_str))
                } else {
                    format!("?{}", name_str)
                };
                match args {
                    Some(args) if !args.is_empty() => {
                        let open = format!("{}(", prefix);
                        let arg_docs: Vec<Doc> = args.iter().map(|a| self.format_expr(a)).collect();
                        self.hanging_container(&open, arg_docs, ")")
                    }
                    Some(_) => {
                        // ?MACRO() with empty args
                        concat(text(prefix), text("()"))
                    }
                    None => text(prefix),
                }
            }
            Expr::Maybe {
                body,
                else_clauses,
                span,
            } => {
                let mut parts = vec![text("maybe")];
                if let Some(first) = body.first() {
                    let start = match first {
                        MaybeExpr::Expr(e) => e.span().start,
                        MaybeExpr::CondMatch(_, _, span) => span.start,
                    };
                    parts.push(self.take_trailing_before(start));
                }
                let body_docs: Vec<Doc> = body
                    .iter()
                    .map(|me| match me {
                        MaybeExpr::Expr(e) => self.format_expr(e),
                        MaybeExpr::CondMatch(pat, expr, _) => concat(
                            self.format_pattern(pat),
                            concat(text(" ?= "), self.format_expr(expr)),
                        ),
                    })
                    .collect();
                parts.push(nest(
                    self.config.indent_size as i32,
                    concat(
                        hardline(),
                        intersperse(body_docs, concat(text(","), hardline())),
                    ),
                ));
                if let Some(first) = else_clauses.first() {
                    parts.push(self.block_keyword("else", first.span.start));
                    parts.push(self.take_trailing_before(first.span.start));
                    let mut clause_parts = Vec::new();
                    for (i, c) in else_clauses.iter().enumerate() {
                        self.push_clause_start(i, c.span.start, &mut clause_parts);
                        clause_parts.push(self.format_case_clause(c));
                    }
                    parts.push(nest(
                        self.config.indent_size as i32,
                        concat(hardline(), concat_all(clause_parts)),
                    ));
                }
                parts.push(self.block_keyword("end", span.end));
                concat_all(parts)
            }
        }
    }

    /// Format the expression before a map update's `#{` (`map` true) or a
    /// record update's or access's `#name`. The parser drops the parentheses
    /// a base was written with, but erlc accepts only a primary expression or
    /// an update of the same kind there: it rejects `f(X)#r{}`, `#{}#r{}` and
    /// `X#r{}#{}`.
    fn format_update_base(&mut self, base: &Expr, map: bool) -> Doc {
        let needs_parens = match base {
            Expr::Variable(..)
            | Expr::Atom(..)
            | Expr::String(..)
            | Expr::Nil(..)
            | Expr::Tuple(..)
            | Expr::Cons(..)
            | Expr::Binary(..)
            | Expr::ListComp(..)
            | Expr::BinComp(..)
            | Expr::MapComp(..)
            | Expr::Block(..)
            | Expr::Case(..)
            | Expr::If(..)
            | Expr::Receive(..)
            | Expr::Try { .. }
            | Expr::Maybe { .. }
            | Expr::Fun(..) => false,
            // A digit before `#` starts a based integer such as 16#FF.
            Expr::Integer(..) | Expr::BigInteger(..) => true,
            Expr::Char(literal, _) => literal.has_sign(),
            // A signed float is a folded unary operator: -1.0#{} negates the update.
            Expr::Float(_, span) => self.span_text(*span).starts_with(['-', '+']),
            Expr::Map(..) | Expr::MapUpdate(..) => !map,
            Expr::RecordCreate { .. }
            | Expr::RecordUpdate { .. }
            | Expr::RecordAccess { .. }
            | Expr::RecordIndex { .. } => map,
            // A macro may expand to an expression that needs them.
            Expr::MacroCall { span, .. } => self.followed_by_rparen(span.end),
            // Calls, operators, `=`, `!`, `catch` and fun references.
            _ => true,
        };
        if needs_parens {
            concat_all(vec![text("("), self.format_expr(base), text(")")])
        } else {
            self.format_expr(base)
        }
    }

    /// True when the next token after `offset`, past blanks and comments, is `)`.
    fn followed_by_rparen(&self, offset: usize) -> bool {
        let mut rest = &self.source[offset..];
        loop {
            rest = rest.trim_start();
            match rest.strip_prefix('%') {
                Some(comment) => rest = comment.split_once('\n').map_or("", |(_, next)| next),
                None => return rest.starts_with(')'),
            }
        }
    }

    // ── Helper formatters ───────────────────────────────────────────

    fn take_sign_comments(&mut self, sign_end: usize, operand_start: usize) -> Option<(Doc, bool)> {
        let gap = self.comments_in(Span::new(sign_end, operand_start));
        let mut last_end = sign_end;
        let mut end = gap.start;
        for comment in &self.comments[gap.clone()] {
            // An opening parenthesis belongs to the operand, not to the sign.
            if !self.source[last_end..comment.span.start].trim().is_empty() {
                break;
            }
            last_end = comment.span.end;
            end += 1;
        }
        if end == gap.start {
            return None;
        }
        let grouped = self.source[last_end..operand_start]
            .trim_start()
            .starts_with('(');
        let comments: Vec<_> = self.comments.drain(gap.start..end).collect();
        let mut parts = Vec::new();
        let mut prev_end = None;
        for comment in comments {
            if comment.is_trailing {
                parts.push(line_comment(comment.text));
            } else {
                parts.push(hardline());
                if prev_end.is_some_and(|end| self.has_blank_line_between(end, comment.span.start))
                {
                    parts.push(hardline());
                }
                parts.push(text(comment.text));
            }
            prev_end = Some(comment.span.end);
        }
        parts.push(hardline());
        if self.has_blank_line_between(last_end, operand_start) {
            parts.push(hardline());
        }
        Some((concat_all(parts), grouped))
    }

    /// Flatten only along the operator's associative side, where omitting
    /// parentheses cannot change the tree.
    fn collect_binop_chain(expr: &Expr) -> Option<(&Expr, Vec<(Span, &Expr)>)> {
        let Expr::BinOp(op, lhs, rhs, span) = expr else {
            return None;
        };
        let (lhs_prec, rhs_prec) = operand_precedences(*op);
        // List operators keep their existing nested continuation layout.
        if lhs_prec == rhs_prec || matches!(op, BinOp::ListAppend | BinOp::ListSubtract) {
            return None;
        }
        let right = lhs_prec > rhs_prec;
        let next = if right { rhs } else { lhs };
        if !matches!(next.as_ref(), Expr::BinOp(inner, ..) if inner == op) {
            return None;
        }

        let mut rest = Vec::new();
        if right {
            let mut separator = span.anchor;
            let mut next = rhs.as_ref();
            while let Expr::BinOp(inner, lhs, rhs, span) = next {
                if inner != op {
                    break;
                }
                rest.push((separator, lhs.as_ref()));
                separator = span.anchor;
                next = rhs;
            }
            rest.push((separator, next));
            Some((lhs, rest))
        } else {
            let mut first = expr;
            while let Expr::BinOp(inner, lhs, rhs, span) = first {
                if inner != op {
                    break;
                }
                rest.push((span.anchor, rhs.as_ref()));
                first = lhs;
            }
            rest.reverse();
            Some((first, rest))
        }
    }

    fn binop_separator(
        &mut self,
        lhs: &Expr,
        operator: Span,
        rhs: &Expr,
        spelling: &str,
    ) -> Option<Doc> {
        let left_end = lhs.span().end;
        let right_start = rhs.span().start;
        (left_end <= operator.start
            && operator.end <= right_start
            && self.has_standalone_between(left_end, right_start))
        .then(|| self.commented_separator(left_end, operator, right_start, spelling))
    }

    fn format_binop_tree(&mut self, expr: &Expr) -> Doc {
        enum Step<'a> {
            Inner(&'a Expr),
            Child(&'a Expr, u8),
            EndChild {
                before: Doc,
                end: usize,
                parens: bool,
            },
            Separator(&'a Expr, Span, &'a Expr, &'static str, bool),
            Nested(&'static str),
            Chain(usize),
        }
        let mut pending = vec![Step::Inner(expr)];
        let mut docs = Vec::new();
        while let Some(step) = pending.pop() {
            match step {
                Step::Inner(expr) => {
                    let Expr::BinOp(op, lhs, rhs, span) = expr else {
                        unreachable!()
                    };
                    let spelling = binop_str(*op);
                    let (lhs_prec, rhs_prec) = operand_precedences(*op);
                    if let Some((first, rest)) = Self::collect_binop_chain(expr) {
                        pending.push(Step::Chain(1 + 2 * rest.len()));
                        for (index, &(op_span, operand)) in rest.iter().enumerate().rev() {
                            let previous = if index == 0 { first } else { rest[index - 1].1 };
                            let prec = if lhs_prec > rhs_prec && index + 1 < rest.len() {
                                lhs_prec
                            } else {
                                rhs_prec
                            };
                            pending.push(Step::Child(operand, prec));
                            pending
                                .push(Step::Separator(previous, op_span, operand, spelling, true));
                        }
                        pending.push(Step::Child(first, lhs_prec));
                    } else {
                        pending.extend([
                            Step::Nested(spelling),
                            Step::Child(rhs, rhs_prec),
                            Step::Separator(lhs, span.anchor, rhs, spelling, false),
                            Step::Child(lhs, lhs_prec),
                        ]);
                    }
                }
                Step::Child(child, parent_prec) => {
                    // Match, send and catch bind more weakly than every binary operator.
                    let parens = match child {
                        Expr::BinOp(op, ..) => binop_precedence(*op) < parent_prec,
                        Expr::Match(..) | Expr::Send(..) | Expr::Catch(..) => true,
                        _ => false,
                    };
                    if matches!(child, Expr::BinOp(..)) {
                        // Match format_expr's comment boundaries without recurring
                        // into another binary operator on the native stack.
                        let span = child.span();
                        let before = self.take_trailing_before(span.start);
                        self.enclosing_ends.push(span.end);
                        pending.push(Step::EndChild {
                            before,
                            end: span.end,
                            parens,
                        });
                        pending.push(Step::Inner(child));
                    } else {
                        let doc = self.format_expr(child);
                        docs.push(Some(binop_parentheses(doc, parens)));
                    }
                }
                Step::EndChild {
                    before,
                    end,
                    parens,
                } => {
                    let inner = docs.pop().unwrap().unwrap();
                    self.enclosing_ends.pop();
                    let after = self.take_trailing_after(end);
                    docs.push(Some(binop_parentheses(
                        concat(before, concat(inner, after)),
                        parens,
                    )));
                }
                Step::Separator(lhs, span, rhs, spelling, flat_chain) => {
                    let doc = self.binop_separator(lhs, span, rhs, spelling).or_else(|| {
                        flat_chain.then(|| concat(line(), text(format!("{spelling} "))))
                    });
                    docs.push(doc);
                }
                Step::Nested(spelling) => {
                    let rhs = docs.pop().unwrap().unwrap();
                    let separator = docs.pop().unwrap();
                    let lhs = docs.pop().unwrap().unwrap();
                    let indent = self.config.indent_size as i32;
                    let doc = if let Some(separator) = separator {
                        concat(lhs, nest(indent, concat(separator, rhs)))
                    } else {
                        group(concat_all(vec![
                            lhs,
                            text(" "),
                            text(spelling),
                            nest(indent, concat(line(), rhs)),
                        ]))
                    };
                    docs.push(Some(doc));
                }
                Step::Chain(count) => {
                    let chain = docs
                        .drain(docs.len() - count..)
                        .map(Option::unwrap)
                        .collect();
                    docs.push(Some(group(concat_all(chain))));
                }
            }
        }
        docs.pop().unwrap().unwrap()
    }

    fn format_list_expr(&mut self, head: &Expr, tail: &Expr, end: usize) -> Doc {
        let mut head = head;
        let mut tail = tail;
        let mut items = Vec::new();
        loop {
            let head_end = head.span().end;
            let tail_start = tail.span().start;
            let bar = self.list_bar_with_comment(head_end, tail_start);
            let mut item = self.container_item(head.span(), |f| {
                if let Some(bar) = bar {
                    // The head must not claim the bar's trailing comment.
                    f.enclosing_ends.push(bar);
                    let doc = f.format_expr(head);
                    f.enclosing_ends.pop();
                    doc
                } else {
                    f.format_expr(head)
                }
            });
            // Flattening an explicit list tail would erase the commented bar.
            match tail {
                Expr::Cons(next_head, next_tail, _) if bar.is_none() => {
                    items.push(item);
                    head = next_head;
                    tail = next_tail;
                    continue;
                }
                Expr::Nil(_) if bar.is_none() => {}
                _ => {
                    let separator = match bar {
                        Some(bar) => self.format_commented_list_bar(head_end, bar, tail_start),
                        None => concat(line(), text("| ")),
                    };
                    item.span.end = tail.span().end;
                    item.doc = group(concat_all(vec![
                        item.doc,
                        separator,
                        self.format_expr(tail),
                    ]));
                }
            }
            items.push(item);
            break;
        }
        self.hanging_container_with_comments("[", items, "]", end)
    }

    fn list_bar_with_comment(&self, element_end: usize, tail_start: usize) -> Option<usize> {
        use nera_syntax::{lexer::Lexer, token::Token};

        if element_end >= tail_start {
            return None;
        }
        let comments = &self.comments[self.comment_cursor..];
        let first = comments.partition_point(|c| c.span.start < element_end);
        let mut in_gap = comments[first..]
            .iter()
            .take_while(|c| c.span.start < tail_start)
            .peekable();
        in_gap.peek()?;
        Lexer::lex_all(&self.source[element_end..tail_start])
            .ok()?
            .into_iter()
            .find_map(|(token, span)| (token == Token::Pipe).then_some(element_end + span.start))
            .filter(|&bar| in_gap.any(|c| c.span.start > bar || !c.is_trailing))
    }

    fn format_commented_list_bar(&mut self, head_end: usize, bar: usize, tail_start: usize) -> Doc {
        let before_trailing = self.take_trailing_before(bar);
        let before_leading = self.drain_comments_before(bar);
        let before_break = if self.source[head_end..bar].contains('\n') {
            hardline()
        } else {
            text(" ")
        };
        let after_trailing = self.take_trailing_before(tail_start);
        let after_leading = self.drain_comments_before(tail_start);
        let after = if matches!(after_trailing, Doc::Nil) && matches!(after_leading, Doc::Nil) {
            text(" ")
        } else {
            concat_all(vec![after_trailing, hardline(), after_leading])
        };
        concat_all(vec![
            break_parent(),
            before_trailing,
            before_break,
            before_leading,
            text("|"),
            after,
        ])
    }

    fn format_list_pattern(&mut self, head: &Pattern, tail: &Pattern, end: usize) -> Doc {
        let mut items = vec![self.container_item(pattern_span(head), |f| f.format_pattern(head))];
        let mut current = tail;
        loop {
            match current {
                Pattern::Cons(h, t, _) => {
                    items.push(self.container_item(pattern_span(h), |f| f.format_pattern(h)));
                    current = t.as_ref();
                }
                Pattern::Nil(_) => break,
                _ => {
                    // Improper list: last elem | tail. A comment before the
                    // tail stays before its `|`, which then starts a line.
                    let last = items.pop().unwrap();
                    let tail_span = pattern_span(current);
                    let before_tail = self.drain_comments_before(tail_span.start);
                    let bar =
                        if matches!(before_tail, Doc::Nil) && !contains_line_comment(&last.doc) {
                            text(" | ")
                        } else {
                            concat_all(vec![break_parent(), hardline(), before_tail, text("| ")])
                        };
                    let tail_doc = self.format_pattern(current);
                    items.push(ContainerItem {
                        span: Span::new(last.span.start, tail_span.end),
                        separator: last.separator,
                        trailing: last.trailing,
                        leading: last.leading,
                        doc: concat_all(vec![last.doc, bar, tail_doc]),
                    });
                    break;
                }
            }
        }
        self.hanging_container_with_comments("[", items, "]", end)
    }

    fn comprehension_separator_after_comment(
        &self,
        body_end: usize,
        qualifier_start: usize,
    ) -> Option<usize> {
        use nera_syntax::{lexer::Lexer, token::Token};

        let comments = &self.comments[self.comment_cursor..];
        let first = comments.get(comments.partition_point(|c| c.span.start < body_end))?;
        if first.span.start >= qualifier_start {
            return None;
        }
        Lexer::lex_all(&self.source[body_end..qualifier_start])
            .ok()?
            .into_iter()
            .find_map(|(token, span)| (token == Token::DoublePipe).then_some(body_end + span.start))
            .filter(|&separator| first.span.start < separator)
    }

    fn format_comprehension(
        &mut self,
        body: CompBody,
        quals: &[LcQualifier],
        span: Span,
        kind: CompKind,
    ) -> Doc {
        let binary = kind == CompKind::Binary;
        let (open, close) = match kind {
            CompKind::Binary => ("<< ", " >>"),
            CompKind::Map => ("#{", "}"),
            CompKind::List => ("[", "]"),
        };
        // Formatting the body may already attach a trailing comment to it.
        let commented_separator = quals.first().and_then(|q| {
            let first = qualifier_span(q).start;
            self.comprehension_separator_after_comment(body.end(), first)
                .map(|separator| (separator, first))
        });
        let body_doc = match body {
            CompBody::Expr(body) => self.format_expr(body),
            CompBody::Field(field) => self.format_map_field(field),
        };
        let needs_parens = match body {
            CompBody::Expr(body) => binary && self.bin_comp_body_needs_parens(span.start, body),
            CompBody::Field(_) => false,
        };
        let body_doc = if needs_parens {
            concat_all(vec![text("("), body_doc, text(")")])
        } else {
            body_doc
        };
        let separator = if let Some((separator, first)) = commented_separator {
            let trailing = self.take_trailing_before(separator);
            let leading = self.drain_comments_before(separator);
            let after = self.take_trailing_before(first);
            concat_all(vec![trailing, hardline(), leading, text("||"), after])
        } else {
            text(" ||")
        };
        let (brk, qual_parts) = self.format_qualifiers(quals);
        let qualifiers = concat(brk, qual_parts);
        let contents = if commented_separator.is_some() {
            concat_all(vec![break_parent(), body_doc, separator, group(qualifiers)])
        } else {
            concat_all(vec![body_doc, separator, qualifiers])
        };
        let closing = self.closing_comments(span.end);
        // A comment on the last qualifier's line is already in its doc; only
        // the source shows that the closing bracket comes after it.
        let comment_after_last = quals
            .last()
            .is_some_and(|q| holds_comment(&self.source[qualifier_span(q).end..span.end]));
        let commented = !matches!(closing, Doc::Nil) || comment_after_last;
        let inner = nest(self.config.indent_size as i32, concat(contents, closing));
        if commented {
            group(concat_all(vec![
                break_parent(),
                text(open.to_string()),
                inner,
                hardline(),
                text(close.trim_start().to_string()),
            ]))
        } else {
            group(concat_all(vec![
                text(open.to_string()),
                inner,
                text(close.to_string()),
            ]))
        }
    }

    /// True for expressions that always render across multiple lines
    /// (their own internal structure forces a break). When such an expression
    /// is the body of a clause, the arrow must move to the next line — sitting
    /// a multi-line construct right after `->` produces ugly output like
    /// `has_item(E, K) -> case get_item(E, K) of` followed by the rest of the
    /// case on subsequent lines.
    fn is_block_expr(expr: &Expr) -> bool {
        matches!(
            expr,
            Expr::Case(..)
                | Expr::If(..)
                | Expr::Receive(..)
                | Expr::Try { .. }
                | Expr::Block(..)
                | Expr::Maybe { .. }
        )
    }

    /// Decide whether a clause body can share its line with `->`. Bodies that
    /// contain a single, non-block expression can flatten when they fit;
    /// everything else breaks after the arrow.
    fn body_can_flatten(body: &[Expr]) -> bool {
        body.len() == 1 && !Self::is_block_expr(&body[0])
    }

    /// Build ` when <guard>` as a breakable group. When the clause head fits
    /// on one line, renders as ` when Guard`. When the head is too long,
    /// breaks the `when` onto its own line indented by `indent_size`:
    ///
    /// ```text
    /// function_name(Args)
    ///     when Guard ->
    /// ```
    ///
    /// This is the standard Erlang layout for long clause heads.
    fn when_guard(&mut self, guard: &Guard) -> Doc {
        // Tests on later lines start under the first one, after `when `.
        let align = "when ".len() as i32;
        let head = match guard_span(guard) {
            Some(span) => self.guard_head_comments(span.start, align),
            None => nil(),
        };
        let when = match head {
            Doc::Nil => text("when "),
            head => concat(text("when"), head),
        };
        group(nest(
            self.config.indent_size as i32,
            concat(line(), concat(when, self.format_guard(guard, align))),
        ))
    }

    /// Build `" ->"` followed by the clause body, deciding whether the body
    /// can share a line with the arrow. A single-expression body stays on the
    /// arrow's line when it fits (erlfmt style: `ok -> 1`); a multi-expression
    /// body always starts on the next line — flattening a body that contains
    /// hardlines produces inconsistent half-broken output.
    fn arrow_body(&self, arrow_comment: Doc, body: Doc, single_expr: bool) -> Doc {
        let indent = self.config.indent_size as i32;
        let arrow = concat(text(" ->"), arrow_comment);
        if single_expr {
            concat(arrow, group(nest(indent, concat(line(), body))))
        } else {
            concat(arrow, nest(indent, concat(hardline(), body)))
        }
    }

    /// Build a clause's arrow and body. A comment after the arrow stays on
    /// the arrow's line and moves the body to the next line.
    fn clause_body(&mut self, body: &[Expr]) -> Doc {
        let (arrow_comment, has_body_comment) = match body.first() {
            Some(first) => {
                let start = first.span().start;
                let arrow_comment = self.take_trailing_before(start);
                let has_comment =
                    !matches!(arrow_comment, Doc::Nil) || self.has_comments_before(start);
                (arrow_comment, has_comment)
            }
            None => (nil(), false),
        };
        let body_doc = self.format_body_exprs(body);
        let can_flatten = Self::body_can_flatten(body) && !has_body_comment;
        self.arrow_body(arrow_comment, body_doc, can_flatten)
    }

    fn format_body_exprs(&mut self, exprs: &[Expr]) -> Doc {
        let mut docs = Vec::new();
        for (i, expr) in exprs.iter().enumerate() {
            // Take comments BEFORE emitting ',' so a trailing comment on the
            // preceding line prints after the comma.
            let trailing = self.take_trailing_before(expr.span().start);
            let pre_comments = self.drain_comments_before(expr.span().start);
            if i > 0 {
                docs.push(text(","));
                docs.push(trailing);
                // Preserve a single blank line between body expressions
                if let Some(prev) = exprs.get(i - 1) {
                    if self.has_blank_line_between(prev.span().end, expr.span().start) {
                        docs.push(hardline());
                    }
                }
                docs.push(hardline());
            } else {
                docs.push(trailing);
            }
            docs.push(pre_comments);
            docs.push(self.format_expr(expr));
        }
        concat_all(docs)
    }

    /// Format comprehension qualifiers. Returns the break that separates
    /// them, which is forced when a standalone comment sits between them.
    fn format_qualifiers(&mut self, quals: &[LcQualifier]) -> (Doc, Doc) {
        let has_qual_comments = quals
            .iter()
            .any(|q| self.has_comments_before(qualifier_span(q).start));
        let brk = if has_qual_comments {
            hardline()
        } else {
            line()
        };
        let mut parts = Vec::new();
        for (i, q) in quals.iter().enumerate() {
            let start = qualifier_span(q).start;
            let trailing = self.take_trailing_before(start);
            let pre_comments = self.drain_comments_before(start);
            if i > 0 {
                parts.push(text(","));
                parts.push(trailing);
                parts.push(brk.clone());
            } else {
                parts.push(trailing);
            }
            parts.push(pre_comments);
            parts.push(self.format_qualifier(q));
        }
        (brk, concat_all(parts))
    }

    fn has_commented_arguments(&self, args: &[Expr], target_end: usize, call_end: usize) -> bool {
        if !self.has_standalone_between(target_end, call_end) {
            return false;
        }
        let first_start = args.first().map_or(call_end, |arg| arg.span().start);
        self.token_between(target_end, first_start, Token::LParen)
            .is_some_and(|open| self.has_standalone_between(open.end, first_start))
            || args
                .windows(2)
                .any(|pair| self.has_standalone_between(pair[0].span().end, pair[1].span().start))
            || args
                .last()
                .is_some_and(|last| self.has_standalone_between(last.span().end, call_end))
    }

    /// Build a call doc with argument expansion (first or last expandable arg).
    /// Tries three layouts in priority order:
    ///   1. All flat (only if the expandable arg has no HardLine)
    ///   2. Expandable arg expanded in place, other args flat
    ///   3. Full cascade (one arg per line)
    fn format_call_with_expansion(
        &mut self,
        target_doc: Doc,
        _args: &[Expr],
        arg_docs: Vec<Doc>,
        _first_expandable: bool,
        last_expandable: bool,
        indent: i32,
    ) -> Doc {
        // Decide which arg to expand: prefer last, fall back to first.
        let expand_idx = if last_expandable {
            arg_docs.len() - 1
        } else {
            0
        };

        let expand_doc = &arg_docs[expand_idx];
        let expandable_is_flattenable = can_flatten(expand_doc);
        // The compact layouts would pull a following argument onto a commented line.
        let has_comment = arg_docs[..arg_docs.len() - 1]
            .iter()
            .any(contains_line_comment);

        let mut alternatives = Vec::new();

        // Layout 1: everything flat — only if expandable arg has no HardLine
        if expandable_is_flattenable && !has_comment {
            alternatives.push(group(concat_all(vec![
                target_doc.clone(),
                text("("),
                nest(
                    indent,
                    concat(
                        if_break(nil(), nil()),
                        fill_sep(arg_docs.clone(), concat(text(","), line())),
                    ),
                ),
                text(")"),
            ])));
        }

        // Layout 2: expandable arg expanded in place, rest flat
        if !has_comment {
            let mut parts = vec![target_doc.clone(), text("(")];
            for (i, doc) in arg_docs.iter().enumerate() {
                if i > 0 {
                    parts.push(text(","));
                    parts.push(text(" "));
                }
                if i == expand_idx {
                    parts.push(force_break(doc.clone()));
                } else {
                    parts.push(doc.clone());
                }
            }
            parts.push(text(")"));
            alternatives.push(concat_all(parts));
        }

        // Layout 3: full cascade (one arg per line)
        {
            alternatives.push(concat_all(vec![
                target_doc,
                text("("),
                nest(
                    indent,
                    concat(
                        hardline(),
                        intersperse(arg_docs, concat(text(","), hardline())),
                    ),
                ),
                hardline(),
                text(")"),
            ]));
        }

        match alternatives.len() {
            1 => alternatives.remove(0),
            _ => best_of(alternatives),
        }
    }

    fn format_call_target(&mut self, target: &CallTarget) -> Doc {
        match target {
            CallTarget::Local(name, _) => self.format_atom(*name),
            CallTarget::Remote(module, func) => concat(
                self.format_remote_component(module, true),
                concat(text(":"), self.format_remote_component(func, false)),
            ),
            CallTarget::Variable(name, _) => text(self.atom_str(*name).to_string()),
            CallTarget::Expr(callee) => {
                concat(text("("), concat(self.format_expr(callee), text(")")))
            }
        }
    }

    // The AST drops source parentheses. Computed remote targets need them
    // when printed, especially a call in the function position: m:(name())().
    fn format_remote_component(&mut self, expr: &Expr, module_position: bool) -> Doc {
        let doc = self.format_expr(expr);
        match expr {
            Expr::Atom(_, _) | Expr::Variable(_, _) => doc,
            // In the function position, ?F(X) would invoke a parameterized
            // macro instead of applying the object-like ?F as a remote target.
            Expr::MacroCall { args: None, .. } if module_position => doc,
            _ => concat(text("("), concat(doc, text(")"))),
        }
    }

    fn format_case_clause(&mut self, clause: &CaseClause) -> Doc {
        let mut parts = vec![self.format_pattern(&clause.pattern)];
        if let Some(guard) = &clause.guard {
            parts.push(self.when_guard(guard));
        }
        parts.push(self.clause_body(&clause.body));
        concat_all(parts)
    }

    fn format_if_clause(&mut self, clause: &IfClause) -> Doc {
        let mut parts = vec![self.format_guard(&clause.guard, 0)];
        parts.push(self.clause_body(&clause.body));
        concat_all(parts)
    }

    fn format_catch_clause(&mut self, clause: &CatchClause) -> Doc {
        let mut parts = Vec::new();
        // class:pattern
        let class_doc = match &clause.class {
            CatchClass::Throw => text("throw"),
            CatchClass::Error => text("error"),
            CatchClass::Exit => text("exit"),
            CatchClass::OtherAtom(id, _) => self.format_atom(*id),
            CatchClass::Variable(id, _) => text(self.atom_str(*id).to_string()),
        };
        parts.push(class_doc);
        parts.push(text(":"));
        parts.push(self.format_pattern(&clause.pattern));
        if let Some(st) = &clause.stacktrace {
            parts.push(text(":"));
            parts.push(self.format_pattern(st));
        }
        if let Some(guard) = &clause.guard {
            parts.push(self.when_guard(guard));
        }
        parts.push(self.clause_body(&clause.body));
        concat_all(parts)
    }

    fn format_fun_clause(&mut self, clause: &FunctionClause, name: &Option<AtomId>) -> Doc {
        let mut parts = Vec::new();
        if let Some(name_id) = name {
            parts.push(self.format_fun_name(*name_id));
        }
        parts.push(self.format_clause_parameters(clause));
        if let Some(guard) = &clause.guard {
            parts.push(self.when_guard(guard));
        }
        parts.push(self.clause_body(&clause.body));
        concat_all(parts)
    }

    /// Print a named fun's name. Erlang requires a variable here, so a name
    /// shaped like one is never quoted; the parser also accepts atoms.
    fn format_fun_name(&self, id: AtomId) -> Doc {
        let name = self.atom_str(id);
        if nera_syntax::token::is_variable_name(name) {
            text(name.to_string())
        } else {
            self.format_atom(id)
        }
    }

    fn format_fun_ref(&mut self, target: &FunRefTarget) -> Doc {
        match target {
            FunRefTarget::Local(name, arity) => concat_all(vec![
                text("fun "),
                self.format_atom(*name),
                text(format!("/{}", arity)),
            ]),
            FunRefTarget::Remote(module, func, arity) => concat_all(vec![
                text("fun "),
                self.format_atom(*module),
                text(":"),
                self.format_atom(*func),
                text(format!("/{}", arity)),
            ]),
            FunRefTarget::DynamicRemote(mod_expr, fun_expr, arity_expr) => concat_all(vec![
                text("fun "),
                self.format_expr(mod_expr),
                text(":"),
                self.format_expr(fun_expr),
                text("/"),
                self.format_expr(arity_expr),
            ]),
        }
    }

    fn format_map_field(&mut self, field: &MapField) -> Doc {
        let op = match field.op {
            MapFieldOp::Assoc => " => ",
            MapFieldOp::Exact => " := ",
        };
        concat(
            self.format_expr(&field.key),
            concat(text(op), self.format_expr(&field.value)),
        )
    }

    fn format_map_update_field(&mut self, field: &MapUpdateField) -> Doc {
        let op = match field.op {
            MapUpdateOp::Assoc => " => ",
            MapUpdateOp::Exact => " := ",
        };
        concat(
            self.format_expr(&field.key),
            concat(text(op), self.format_expr(&field.value)),
        )
    }

    fn format_record_field_name(&self, name: Option<AtomId>) -> Doc {
        name.map_or_else(|| text("_"), |name| self.format_atom(name))
    }

    fn format_record_field(&mut self, field: &RecordFieldAssign) -> Doc {
        concat(
            self.format_record_field_name(field.field_name),
            concat(text(" = "), self.format_expr(&field.value)),
        )
    }

    fn format_qualifier(&mut self, qual: &LcQualifier) -> Doc {
        match qual {
            LcQualifier::Generator(pat, expr, generator) => {
                let arrow = match generator.mode {
                    ListGeneratorMode::Relaxed => " <- ",
                    ListGeneratorMode::Strict => " <:- ",
                };
                concat(
                    self.format_pattern(pat),
                    concat(text(arrow), self.format_expr(expr)),
                )
            }
            LcQualifier::BinGenerator(pat, expr, _) => concat(
                self.format_pattern(pat),
                concat(text(" <= "), self.format_expr(expr)),
            ),
            LcQualifier::MapGenerator {
                key,
                value,
                source,
                generator,
            } => {
                let arrow = match generator.mode {
                    ListGeneratorMode::Relaxed => " <- ",
                    ListGeneratorMode::Strict => " <:- ",
                };
                concat_all(vec![
                    self.format_pattern(key),
                    text(" := ".to_string()),
                    self.format_pattern(value),
                    text(arrow.to_string()),
                    self.format_expr(source),
                ])
            }
            LcQualifier::Filter(expr, _) => self.format_expr(expr),
        }
    }

    // ── Binary segments ─────────────────────────────────────────────

    /// True when a comment sits in a binary outside its written specifier
    /// lists, which are printed verbatim with any comments inside them.
    fn binary_has_comments<T>(&self, span: Span, segments: &[BinSegment<T>]) -> bool {
        self.comments[self.comment_cursor..].iter().any(|c| {
            let pos = c.span.start;
            pos >= span.start
                && pos < span.end
                && !segments.iter().any(|s| {
                    s.type_spec
                        .specifiers_span
                        .is_some_and(|sp| pos >= sp.start && pos < sp.end)
                })
        })
    }

    fn format_bin_segments_expr(&mut self, segments: &[BinSegment<Expr>], span: Span) -> Doc {
        if self.binary_has_comments(span, segments) {
            let items = segments
                .iter()
                .map(|s| self.container_item(s.span, |f| f.format_bin_segment_expr(s)))
                .collect();
            let closing = self.closing_comments(span.end);
            return self.commented_container("<<", items, closing, ">>");
        }
        let docs: Vec<Doc> = segments
            .iter()
            .map(|s| self.format_bin_segment_expr(s))
            .collect();
        group(concat_all(vec![
            text("<<"),
            nest(
                self.config.indent_size as i32,
                concat(
                    if_break(nil(), nil()),
                    intersperse(docs, concat(text(","), line())),
                ),
            ),
            text(">>"),
        ]))
    }

    fn format_bin_segment_expr(&mut self, seg: &BinSegment<Expr>) -> Doc {
        let value_doc = self.format_expr(&seg.value);
        // Numeric unary plus may retain several signs in its source spelling
        // (for example +-0.0); only one bare sign is valid in a binary value.
        let mut parts = if needs_parens_in_bin_segment(&seg.value)
            || self.span_text(seg.value.span()).starts_with('+')
        {
            vec![text("("), value_doc, text(")")]
        } else {
            vec![value_doc]
        };
        if let Some(size) = &seg.size {
            parts.push(text(":"));
            let size_doc = self.format_expr(size);
            if self.bin_size_needs_parens(size) {
                parts.push(text("("));
                parts.push(size_doc);
                parts.push(text(")"));
            } else {
                parts.push(size_doc);
            }
        }
        let type_specs = self.format_bin_type_spec(&seg.type_spec);
        if !type_specs.is_empty() {
            parts.push(text("/"));
            parts.push(text(type_specs));
        }
        concat_all(parts)
    }

    fn format_bin_segments_pat(&mut self, segments: &[BinSegment<Pattern>], span: Span) -> Doc {
        if self.binary_has_comments(span, segments) {
            let items = segments
                .iter()
                .map(|s| self.container_item(s.span, |f| f.format_bin_segment_pat(s)))
                .collect();
            let closing = self.closing_comments(span.end);
            return self.commented_container("<<", items, closing, ">>");
        }
        let docs: Vec<Doc> = segments
            .iter()
            .map(|s| self.format_bin_segment_pat(s))
            .collect();
        group(concat_all(vec![
            text("<<"),
            nest(
                self.config.indent_size as i32,
                concat(
                    if_break(nil(), nil()),
                    intersperse(docs, concat(text(","), line())),
                ),
            ),
            text(">>"),
        ]))
    }

    fn format_bin_segment_pat(&mut self, seg: &BinSegment<Pattern>) -> Doc {
        let mut parts = vec![self.format_pattern(&seg.value)];
        if let Some(size) = &seg.size {
            parts.push(text(":"));
            let size_doc = self.format_expr(size);
            if self.bin_size_needs_parens(size) {
                parts.push(text("("));
                parts.push(size_doc);
                parts.push(text(")"));
            } else {
                parts.push(size_doc);
            }
        }
        let type_specs = self.format_bin_type_spec(&seg.type_spec);
        if !type_specs.is_empty() {
            parts.push(text("/"));
            parts.push(text(type_specs));
        }
        concat_all(parts)
    }

    fn bin_size_needs_parens(&self, size: &Expr) -> bool {
        // The parser folds signed numbers into literals, but their leading
        // sign still needs grouping in a size, including spellings like -0.
        needs_parens_in_bin_segment(size) || self.span_text(size.span()).starts_with(['-', '+'])
    }

    /// The parser checks which bodies require parentheses, but drops them from
    /// the AST. Keep source parentheses where a macro may expand to a body
    /// that needs them.
    fn bin_comp_body_needs_parens(&self, comp_start: usize, body: &Expr) -> bool {
        match body {
            Expr::Variable(..) | Expr::Binary(..) | Expr::BinComp(..) => false,
            _ => {
                // Only blanks, comments and open parentheses precede the body.
                let before_body = Span::new(comp_start + "<<".len(), body.span().start);
                self.span_text(before_body).lines().any(|line| {
                    line.split('%')
                        .next()
                        .is_some_and(|code| code.contains('('))
                })
            }
        }
    }

    fn format_bin_type_spec(&mut self, spec: &BinSegmentType) -> String {
        // A written list is source, not just effective flags. Reconstructing
        // it can erase a semantic conflict or change an alias's spelling.
        if let Some(span) = spec.specifiers_span {
            return self.verbatim_span(span).to_string();
        }
        String::new()
    }
}

/// A container element with the comments written before it.
struct ContainerItem {
    span: Span,
    separator: Option<Doc>,
    /// Trailing comments of the code before this element.
    trailing: Doc,
    /// Standalone comments on the lines above this element.
    leading: Doc,
    doc: Doc,
}

// ── Utility functions ───────────────────────────────────────────────

/// True when `text` holds only tokens that continue the code before it:
/// separators, closing brackets and binary operators. Anything else starts
/// new code, so a comment after it does not describe the code before `text`.
fn only_continuation_tokens(text: &str) -> bool {
    use nera_syntax::lexer::Lexer;
    use nera_syntax::token::Token;
    Lexer::lex_all_with_comments(text).is_ok_and(|lexed| {
        // After a separator or operator, a sign starts the next operand.
        // After a closing delimiter (or with no intervening token), it is infix.
        if matches!(lexed.tokens.as_slice(),
            [.., (before, _), (Token::Plus | Token::Minus, _)]
                if !matches!(before, Token::RParen | Token::RBrace | Token::RBracket | Token::BinClose)
        ) {
            return false;
        }
        lexed.comments.is_empty()
            && lexed.tokens.iter().all(|(token, _)| {
                matches!(
                    token,
                    Token::Comma | Token::Semicolon | Token::Dot | Token::RParen
                        | Token::RBrace | Token::RBracket | Token::BinClose
                        | Token::Arrow | Token::LArrow | Token::StrictLArrow | Token::BinLArrow
                        | Token::FatArrow | Token::ColonEq | Token::Equals
                        | Token::MaybeMatch | Token::Pipe | Token::DoublePipe
                        | Token::Colon | Token::Bang | Token::Plus | Token::Minus
                        | Token::Star | Token::Slash | Token::PlusPlus
                        | Token::MinusMinus | Token::ExactEq | Token::ExactNotEq
                        | Token::Eq | Token::NotEq | Token::Lt | Token::Gt
                        | Token::LtEq | Token::GtEq | Token::KwAnd | Token::KwOr
                        | Token::KwXor | Token::KwAndalso | Token::KwOrelse
                        | Token::KwDiv | Token::KwRem | Token::KwBand | Token::KwBor
                        | Token::KwBxor | Token::KwBsl | Token::KwBsr
                )
            })
    })
}

fn holds_comment(text: &str) -> bool {
    nera_syntax::lexer::Lexer::lex_all_with_comments(text)
        .is_ok_and(|lexed| !lexed.comments.is_empty())
}

/// True when a comment sits between a form's first and last tokens.
fn has_inner_comment(form: &str) -> bool {
    let Ok(lexed) = nera_syntax::lexer::Lexer::lex_all_with_comments(form) else {
        return false;
    };
    match (lexed.tokens.first(), lexed.tokens.last()) {
        (Some((_, first)), Some((_, last))) => lexed
            .comments
            .iter()
            .any(|(_, c)| c.start > first.start && c.start < last.start),
        _ => false,
    }
}

/// End a guard line after the comments written on it, then start the next
/// test on its own line, `align` columns in, after any standalone comments.
fn guard_break(trailing: Doc, leading: Doc, align: i32) -> Doc {
    concat_all(vec![
        trailing,
        // A guard broken by a comment cannot share the clause head's line,
        // so `when` starts its own and `align` lines the tests up after it.
        break_parent(),
        nest(align, concat(hardline(), leading)),
    ])
}

/// The span from a guard's first test to its last; `None` when it has none.
fn guard_span(guard: &Guard) -> Option<Span> {
    match guard {
        Guard::Test(expr) => Some(expr.span()),
        Guard::Conjunction(exprs) => Some(Span::new(
            exprs.first()?.span().start,
            exprs.last()?.span().end,
        )),
        Guard::Disjunction(guards) => Some(Span::new(
            guard_span(guards.first()?)?.start,
            guard_span(guards.last()?)?.end,
        )),
    }
}

/// Get the span of a list comprehension qualifier.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CompKind {
    List,
    Binary,
    Map,
}

/// What a comprehension produces for each element: an expression, or the
/// `K => V` field of a map comprehension.
#[derive(Clone, Copy)]
enum CompBody<'a> {
    Expr(&'a Expr),
    Field(&'a MapField),
}

impl CompBody<'_> {
    fn end(&self) -> usize {
        match self {
            CompBody::Expr(body) => body.span().end,
            CompBody::Field(field) => field.span.end,
        }
    }
}

fn qualifier_span(q: &LcQualifier) -> Span {
    match q {
        LcQualifier::Generator(_, _, generator) => generator.span,
        LcQualifier::BinGenerator(_, _, span) => *span,
        LcQualifier::MapGenerator { generator, .. } => generator.span,
        LcQualifier::Filter(_, span) => *span,
    }
}

/// Check if an atom needs quoting.
fn needs_quoting(s: &str) -> bool {
    nera_syntax::token::atom_needs_quoting(s)
}

/// `?'id-ce-keyUsage'`: a macro name that is not a plain atom or variable
/// keeps its quotes, since `?id-ce-keyUsage` reads as a macro minus a name.
fn macro_name_needs_quotes(s: &str) -> bool {
    s.is_empty()
        || !s
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '@')
}

/// Escape a string for output.
fn escape_string(s: &str) -> String {
    nera_syntax::escape::escape_literal(s, Some('"'))
}

/// Escape a quoted atom for output (single-quote delimited).
fn escape_atom(s: &str) -> String {
    nera_syntax::escape::escape_literal(s, Some('\''))
}

/// Returns the precedence level of a binary operator (higher = tighter binding).
/// Matches the Pratt parser binding powers in parser.rs.
fn binop_precedence(op: BinOp) -> u8 {
    match op {
        BinOp::Orelse => 2,
        BinOp::Andalso => 4,
        BinOp::Eq
        | BinOp::NotEq
        | BinOp::ExactEq
        | BinOp::ExactNotEq
        | BinOp::Lt
        | BinOp::Gt
        | BinOp::LtEq
        | BinOp::GtEq => 6,
        BinOp::ListAppend | BinOp::ListSubtract => 8,
        BinOp::Add
        | BinOp::Sub
        | BinOp::Bor
        | BinOp::Bxor
        | BinOp::Bsl
        | BinOp::Bsr
        | BinOp::Or
        | BinOp::Xor => 10,
        BinOp::Mul | BinOp::Div | BinOp::IntDiv | BinOp::Rem | BinOp::Band | BinOp::And => 12,
    }
}

fn is_comparison(op: BinOp) -> bool {
    binop_precedence(op) == binop_precedence(BinOp::Eq)
}

/// The lowest precedence each operand of `op` may have without parentheses.
fn operand_precedences(op: BinOp) -> (u8, u8) {
    let prec = binop_precedence(op);
    if is_comparison(op) {
        // Comparisons do not associate: erlc rejects `A < B =:= C`, so a
        // comparison on either side keeps its parentheses.
        (prec + 1, prec + 1)
    } else if matches!(
        op,
        BinOp::Orelse | BinOp::Andalso | BinOp::ListAppend | BinOp::ListSubtract
    ) {
        (prec + 1, prec)
    } else {
        // Keep a right-nested expression grouped for left-associative
        // operators; otherwise re-parsing changes the expression tree.
        (prec, prec + 1)
    }
}

/// Returns true if an expression requires parenthesization when used as a
/// value or size in a binary segment (`<<(Expr):Size/Type>>`).
/// Only primary expressions (literals, variables, strings) are allowed bare.
fn needs_parens_in_bin_segment(expr: &Expr) -> bool {
    !matches!(
        expr,
        Expr::Integer(_, _)
            | Expr::Char(_, _)
            | Expr::BigInteger(_, _)
            | Expr::Float(_, _)
            | Expr::Atom(_, _)
            | Expr::String(_, _)
            | Expr::Nil(_)
            | Expr::Variable(_, _)
    )
}

fn binop_parentheses(doc: Doc, needed: bool) -> Doc {
    if needed {
        concat_all(vec![text("("), doc, text(")")])
    } else {
        doc
    }
}

fn binop_str(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::IntDiv => "div",
        BinOp::Rem => "rem",
        BinOp::Eq => "==",
        BinOp::ExactEq => "=:=",
        BinOp::NotEq => "/=",
        BinOp::ExactNotEq => "=/=",
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        BinOp::LtEq => "=<",
        BinOp::GtEq => ">=",
        BinOp::And => "and",
        BinOp::Or => "or",
        BinOp::Xor => "xor",
        BinOp::Andalso => "andalso",
        BinOp::Orelse => "orelse",
        BinOp::Band => "band",
        BinOp::Bor => "bor",
        BinOp::Bxor => "bxor",
        BinOp::Bsl => "bsl",
        BinOp::Bsr => "bsr",
        BinOp::ListAppend => "++",
        BinOp::ListSubtract => "--",
    }
}

// ── Form-based source formatter ─────────────────────────────────────

/// Split source into top-level forms and format them.
/// This operates on raw source, preserving preprocessor directives verbatim.
pub fn format_source_forms(source: &str, config: &FormatConfig) -> Result<String, String> {
    let forms = split_into_forms(source);
    let mut output = String::new();
    let mut prev_was_blank = false;

    for form in &forms {
        let trimmed = form.text.trim();
        if trimmed.is_empty() {
            if !prev_was_blank && !output.is_empty() {
                output.push('\n');
                prev_was_blank = true;
            }
            continue;
        }

        // If the raw form text has a leading blank line (at least two newlines
        // before any non-whitespace), preserve one blank line in the output.
        if !output.is_empty() && !prev_was_blank && has_leading_blank_line(&form.text) {
            output.push('\n');
        }
        prev_was_blank = false;

        // Extract trailing comment from the form text (after the `.` on the same line).
        // We'll re-attach it after formatting so formatters don't need to handle it.
        let (form_text, trailing_comment) = split_trailing_comment(trimmed);

        if is_attribute_only(form_text) && has_inner_comment(form_text) {
            // Attribute layouts have no place for a comment between their
            // tokens, so such a form keeps the lines it was written on.
            output.push_str(trimmed);
            output.push('\n');
        } else if is_define_directive(form_text) {
            match try_format_define_form(form_text, config) {
                Some(formatted) => {
                    push_formatted(&mut output, &formatted, trailing_comment);
                }
                None => {
                    output.push_str(trimmed);
                    output.push('\n');
                }
            }
        } else if is_simple_preprocessor_directive(form_text) {
            let normalized = normalize_simple_directive(form_text);
            push_formatted(&mut output, &normalized, trailing_comment);
        } else if is_export_attribute(form_text) {
            match try_format_export_form(form_text, config) {
                Some(formatted) => {
                    push_formatted(&mut output, &formatted, trailing_comment);
                }
                None => {
                    output.push_str(trimmed);
                    output.push('\n');
                }
            }
        } else if is_record_attribute(form_text) {
            match try_format_record_form(form_text, config) {
                Some(formatted) => {
                    push_formatted(&mut output, &formatted, trailing_comment);
                }
                None => {
                    output.push_str(trimmed);
                    output.push('\n');
                }
            }
        } else if crate::spec_format::is_spec_or_type_attribute(form_text) {
            // Preserve leading comments before the spec/type attribute
            let leading_comments = extract_leading_comments(form_text);
            match crate::spec_format::try_format_spec_form(form_text, config) {
                Some(formatted) => {
                    output.push_str(&leading_comments);
                    push_formatted(&mut output, &formatted, trailing_comment);
                }
                None => {
                    output.push_str(trimmed);
                    output.push('\n');
                }
            }
        } else if is_attribute_only(form_text) {
            // Preserve other attributes verbatim (with trailing comment)
            output.push_str(trimmed);
            output.push('\n');
        } else if looks_like_function(form_text) {
            // Try to parse and format as a function
            match try_format_function_form(form_text, config) {
                Some(formatted) => {
                    push_formatted(&mut output, &formatted, trailing_comment);
                }
                None => {
                    // Fallback: preserve verbatim
                    output.push_str(trimmed);
                    output.push('\n');
                }
            }
        } else {
            output.push_str(trimmed);
            output.push('\n');
        }
    }

    // Ensure trailing newline
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }

    Ok(output)
}

/// A raw form extracted from source.
struct RawForm {
    text: String,
}

/// Split source into top-level forms by scanning for `.` followed by
/// whitespace/EOF at statement level (not inside strings, brackets, etc.).
fn split_into_forms(source: &str) -> Vec<RawForm> {
    let mut forms = Vec::new();
    let mut current = String::new();
    let mut chars = source.char_indices().peekable();
    let mut depth: i32 = 0; // bracket/paren depth
    let mut in_string = false;
    let mut in_quoted_atom = false;
    let mut in_comment = false;
    let mut escape_next = false;

    while let Some((_, ch)) = chars.next() {
        current.push(ch);

        if escape_next {
            escape_next = false;
            continue;
        }

        if in_comment {
            if ch == '\n' {
                in_comment = false;
            }
            continue;
        }

        if in_string {
            match ch {
                '\\' => escape_next = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }

        if in_quoted_atom {
            match ch {
                '\\' => escape_next = true,
                '\'' => in_quoted_atom = false,
                _ => {}
            }
            continue;
        }

        match ch {
            // A character literal such as `$"`, `$%`, `$.` or `$\'` is one
            // character, never the start of a string, comment or form end.
            // Only the character after `\`, or after `\^`, can be misread: the
            // rest of an escape such as `$\x{22}` or `$\042` holds no quote,
            // percent sign or unbalanced bracket.
            '$' => {
                if take_char(&mut chars, &mut current) == Some('\\')
                    && take_char(&mut chars, &mut current) == Some('^')
                {
                    take_char(&mut chars, &mut current);
                }
            }
            '%' => in_comment = true,
            '"' => in_string = true,
            '\'' => in_quoted_atom = true,
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            '.' if depth <= 0 => {
                // The last dot of a range or ellipsis can also precede whitespace.
                if chars.peek().is_some_and(|&(_, c)| c == '.') {
                    take_char(&mut chars, &mut current);
                    if chars.peek().is_some_and(|&(_, c)| c == '.') {
                        take_char(&mut chars, &mut current);
                    }
                    continue;
                }
                // Check if followed by whitespace, comment, or EOF
                let next = chars.peek().map(|(_, c)| *c);
                if next.is_none()
                    || next == Some('\n')
                    || next == Some('\r')
                    || next == Some(' ')
                    || next == Some('\t')
                    || next == Some('%')
                {
                    // Also consume any trailing comment on the same line
                    // (e.g., `f() -> ok. % comment\n`)
                    if next == Some(' ') || next == Some('\t') || next == Some('%') {
                        // Peek ahead to see if there's a comment on this line
                        let mut saw_comment = next == Some('%');
                        if !saw_comment {
                            // Consume whitespace to check for comment
                            let mut temp = Vec::new();
                            while let Some(&(_, c)) = chars.peek() {
                                if c == ' ' || c == '\t' {
                                    temp.push(chars.next().unwrap());
                                } else if c == '%' {
                                    saw_comment = true;
                                    break;
                                } else {
                                    break;
                                }
                            }
                            // Add consumed whitespace to current
                            for (_, c) in temp {
                                current.push(c);
                            }
                        }
                        if saw_comment {
                            // Consume the rest of the line (the comment)
                            while let Some(&(_, c)) = chars.peek() {
                                if c == '\n' {
                                    break;
                                }
                                current.push(chars.next().unwrap().1);
                            }
                        }
                    }
                    forms.push(RawForm {
                        text: std::mem::take(&mut current),
                    });
                }
            }
            _ => {}
        }
    }

    // Leftover (comments, blank lines after last form)
    let leftover = current.trim().to_string();
    if !leftover.is_empty() {
        forms.push(RawForm { text: current });
    }

    forms
}

fn take_char(
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
    current: &mut String,
) -> Option<char> {
    let (_, c) = chars.next()?;
    current.push(c);
    Some(c)
}

/// Check if the raw form text starts with a blank line (two newlines with only
/// whitespace between them before any non-whitespace content).  This means the
/// original source had an empty line separating this form from the previous one.
fn has_leading_blank_line(text: &str) -> bool {
    let mut saw_newline = false;
    for b in text.bytes() {
        if b == b'\n' {
            if saw_newline {
                return true;
            }
            saw_newline = true;
        } else if b == b' ' || b == b'\t' || b == b'\r' {
            // whitespace doesn't reset
        } else {
            return false;
        }
    }
    false
}

/// Check if a form is a `-define(...)` directive.
fn is_define_directive(s: &str) -> bool {
    let stripped = strip_leading_comments(s);
    stripped.starts_with("-define(")
}

/// Check if a form is a simple preprocessor directive (not `-define`).
fn is_simple_preprocessor_directive(s: &str) -> bool {
    let stripped = strip_leading_comments(s);
    stripped.starts_with("-ifdef(")
        || stripped.starts_with("-ifndef(")
        || stripped.starts_with("-else.")
        || stripped.starts_with("-endif.")
        || stripped.starts_with("-undef(")
        || stripped.starts_with("-include(")
        || stripped.starts_with("-include_lib(")
}

/// Normalize whitespace in simple preprocessor directives.
///
/// For directives like `-ifdef( DEBUG ).` → `-ifdef(DEBUG).`
fn normalize_simple_directive(s: &str) -> String {
    let leading_comments = extract_leading_comments(s);
    let stripped = strip_leading_comments(s);

    // Find the directive keyword and its argument
    if stripped.starts_with("-else.") || stripped.starts_with("-endif.") {
        // No arguments to normalize
        return format!("{}{}", leading_comments, stripped.trim());
    }

    // Pattern: -keyword(content).
    if let Some(open) = stripped.find('(') {
        // Find matching close paren (last one before the dot)
        if let Some(close) = stripped.rfind(')') {
            let keyword = &stripped[..open];
            let inner = stripped[open + 1..close].trim();
            return format!("{}{}({}).", leading_comments, keyword, inner);
        }
    }

    // Fallback: return as-is
    format!("{}{}", leading_comments, stripped)
}

/// Try to format a `-define(...)` directive.
///
/// Parses the define to extract the macro header and body, then formats
/// the body expression using the standard expression formatter.
/// Returns `None` if parsing fails (caller preserves verbatim).
fn try_format_define_form(source: &str, config: &FormatConfig) -> Option<String> {
    let leading_comments = extract_leading_comments(source);
    let stripped = strip_leading_comments(source);

    // Parse the define structure: -define(Name, Body). or -define(Name(Args), Body).
    // or -define(Name). (no body)
    let after_define = stripped.strip_prefix("-define(")?;

    // Find the macro header (name + optional params) and optional body.
    // We need to find the first top-level comma that separates header from body.
    let (header, body_opt) = split_define_header_body(after_define)?;

    let header = header.trim();

    match body_opt {
        None => {
            // No body: -define(NAME).
            Some(format!("{}-define({}).\n", leading_comments, header))
        }
        Some(body_text) => {
            let body_text = body_text.trim();

            // Try to parse the body as an expression by wrapping it
            // Use a valid lowercase function name so the parser recognizes it
            let wrapper = format!("x() -> {}.", body_text);
            let formatted_body = try_format_define_body(&wrapper, config);

            let body_str = match &formatted_body {
                // A macro body is pasted token by token where the macro is
                // used, so a reprint that adds or drops a token can change
                // the value: `((X) * 2)` reprinted from the AST, which keeps
                // no source parentheses, becomes `X * 2`, and `?TWICE(1 + 1)`
                // then gives 3 instead of 4. Such a define keeps its text.
                Some(s) if !same_tokens(body_text, s) => return None,
                Some(s) => s.as_str(),
                None => body_text,
            };

            // Try single-line first
            let single_line = format!("-define({}, {}).", header, body_str);
            if !body_str.contains('\n') && single_line.len() <= config.max_width {
                Some(format!("{}{}\n", leading_comments, single_line))
            } else {
                // Multi-line: indent body 4 spaces from the define
                let indented_body = indent_body(body_str, config.indent_size);
                Some(format!(
                    "{}-define({},\n{}\n).\n",
                    leading_comments, header, indented_body
                ))
            }
        }
    }
}

/// Split the define content after `-define(` into header and optional body.
///
/// Returns `(header, Some(body))` or `(header, None)` for defines without body.
/// The header includes the macro name and optional parameter list.
/// Returns `None` if the structure cannot be parsed.
fn split_define_header_body(s: &str) -> Option<(&str, Option<&str>)> {
    // We need to find the first comma at depth 0 (not inside parens/brackets/braces)
    // or the closing `)` followed by `.` if there's no body.
    let mut depth: i32 = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    // Track whether we're inside the macro's parameter list
    let mut in_string = false;
    let mut escape_next = false;

    while i < bytes.len() {
        if escape_next {
            escape_next = false;
            i += 1;
            continue;
        }

        match bytes[i] {
            b'\\' if in_string => {
                escape_next = true;
            }
            b'"' => {
                in_string = !in_string;
            }
            _ if in_string => {}
            b'(' | b'[' | b'{' => {
                depth += 1;
            }
            b')' | b']' | b'}' => {
                if depth == 0 {
                    // This is the closing paren of -define(...)
                    let header = &s[..i];
                    return Some((header.trim(), None));
                }
                depth -= 1;
            }
            b',' if depth == 0 => {
                // First top-level comma separates header from body
                let header = &s[..i];
                // Body is everything after the comma up to the final `).`
                let rest = &s[i + 1..];
                // Find the final `)` (last occurrence)
                if let Some(close) = rest.rfind(')') {
                    let body = &rest[..close];
                    return Some((header.trim(), Some(body.trim())));
                }
                return None;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Try to parse and format a define body expression.
///
/// Wraps the body in a fake function `_() -> Body.` and extracts the
/// formatted expression from the result.
fn try_format_define_body(wrapper_source: &str, config: &FormatConfig) -> Option<String> {
    use nera_syntax::lexer::Lexer;
    use nera_syntax::parser::Parser;

    let lex_result = Lexer::lex_all_with_comments(wrapper_source).ok()?;
    let mut parser = Parser::new(wrapper_source);
    let result = parser.parse_module();

    if result.errors.is_empty() && !result.module.functions.is_empty() {
        let func = &result.module.functions[0];
        if !func.clauses.is_empty() {
            let clause = &func.clauses[0];
            let interner = parser.into_interner();
            let mut formatter =
                Formatter::from_lexed(wrapper_source, lex_result, &interner, config.clone());
            // Format body expressions, comma-separated
            let body_doc = if clause.body.len() == 1 {
                formatter.format_expr(&clause.body[0])
            } else {
                formatter.format_body_exprs(&clause.body)
            };
            let rendered = render(config.max_width, &body_doc);
            return Some(rendered);
        }
    }
    None
}

/// True when two pieces of source hold the same tokens, written the same
/// way, whatever their spacing, line breaks and comments.
fn same_tokens(a: &str, b: &str) -> bool {
    use nera_syntax::lexer::Lexer;

    match (Lexer::lex_all(a), Lexer::lex_all(b)) {
        (Ok(ta), Ok(tb)) => {
            ta.len() == tb.len()
                && ta
                    .iter()
                    .zip(&tb)
                    .all(|((_, sa), (_, sb))| a[sa.start..sa.end] == b[sb.start..sb.end])
        }
        _ => false,
    }
}

/// Indent a multi-line body string by the given number of spaces.
fn indent_body(body: &str, indent: usize) -> String {
    let prefix: String = " ".repeat(indent);
    body.lines()
        .map(|line| {
            if line.trim().is_empty() {
                String::new()
            } else {
                format!("{}{}", prefix, line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Check if a form is an export attribute that should be formatted.
fn is_export_attribute(s: &str) -> bool {
    let stripped = strip_leading_comments(s);
    stripped.starts_with("-export(")
}

/// Check if a form is a record definition that should be formatted.
fn is_record_attribute(s: &str) -> bool {
    let stripped = strip_leading_comments(s);
    stripped.starts_with("-record(")
}

/// Try to parse and format an export attribute form.
fn try_format_export_form(source: &str, config: &FormatConfig) -> Option<String> {
    use nera_syntax::lexer::Lexer;
    use nera_syntax::parser::Parser;

    let lex_result = Lexer::lex_all_with_comments(source).ok()?;
    let mut parser = Parser::new(source);
    let result = parser.parse_module();

    if !result.module.exports.is_empty() {
        let interner = parser.into_interner();
        let first = lex_result.tokens[0].1.start;
        let mut formatter = Formatter::from_lexed(source, lex_result, &interner, config.clone());
        // Drain leading comments before the export attribute
        let leading = formatter.drain_comments_before(first);
        let doc = formatter.format_export_list(&result.module.exports);
        let full_doc = concat(leading, doc);
        let mut output = render(config.max_width, &full_doc);
        // Safety net: emit any remaining comments not yet consumed
        let remaining = formatter.drain_remaining_comments();
        let rem_text = render(config.max_width, &remaining);
        if !rem_text.is_empty() {
            if !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(&rem_text);
        }
        Some(output)
    } else {
        None
    }
}

/// Try to parse and format a record definition form.
fn try_format_record_form(source: &str, config: &FormatConfig) -> Option<String> {
    use nera_syntax::lexer::Lexer;
    use nera_syntax::parser::Parser;

    let lex_result = Lexer::lex_all_with_comments(source).ok()?;
    let mut parser = Parser::new(source);
    let result = parser.parse_module();

    if !result.module.records.is_empty() {
        let interner = parser.into_interner();
        let first = lex_result.tokens[0].1.start;
        let mut formatter = Formatter::from_lexed(source, lex_result, &interner, config.clone());
        // Drain leading comments before the record attribute
        let leading = formatter.drain_comments_before(first);
        let doc = formatter.format_record_def(&result.module.records[0]);
        let full_doc = concat(leading, doc);
        let mut output = render(config.max_width, &full_doc);
        // Safety net: emit any remaining comments not yet consumed
        let remaining = formatter.drain_remaining_comments();
        let rem_text = render(config.max_width, &remaining);
        if !rem_text.is_empty() {
            if !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(&rem_text);
        }
        Some(output)
    } else {
        None
    }
}

/// Check if a form is a simple attribute (not a function).
fn is_attribute_only(s: &str) -> bool {
    let stripped = strip_leading_comments(s);
    if !stripped.starts_with('-') {
        return false;
    }
    // It's an attribute if it starts with -atom( and is not a negative number
    if let Some(rest) = stripped.strip_prefix('-') {
        let first_char = rest.chars().next().unwrap_or(' ');
        first_char.is_ascii_lowercase()
    } else {
        false
    }
}

/// Check if a form looks like a function definition.
fn looks_like_function(s: &str) -> bool {
    let stripped = strip_leading_comments(s);
    if stripped.is_empty() {
        return false;
    }
    let first_char = stripped.chars().next().unwrap_or(' ');
    // Functions start with lowercase atom or quoted atom
    first_char.is_ascii_lowercase() || first_char == '\''
}

/// Append formatted text to output, re-attaching an optional trailing comment
/// inline after the last `.` (before the final newline).
fn push_formatted(output: &mut String, formatted: &str, trailing_comment: Option<&str>) {
    let text = formatted.trim_end_matches('\n');
    output.push_str(text);
    if let Some(comment) = trailing_comment {
        output.push(' ');
        output.push_str(comment);
    }
    output.push('\n');
}

/// Extract a trailing comment from the end of a form text.
/// A trailing comment is a `% ...` after the terminating `.` on the same line.
/// Reads tokens, because a comment's own text may hold dots and percent signs.
/// Returns `(form_without_trailing, Option<trailing_comment_text>)`.
fn split_trailing_comment(s: &str) -> (&str, Option<&str>) {
    use nera_syntax::token::Token;
    let Ok(lexed) = nera_syntax::lexer::Lexer::lex_all_with_comments(s) else {
        return (s, None);
    };
    let Some((Token::Dot, dot)) = lexed.tokens.last() else {
        return (s, None);
    };
    match lexed.comments.iter().find(|(_, c)| c.start >= dot.end) {
        Some((_, comment)) if !s[dot.end..comment.start].contains('\n') => {
            (&s[..dot.end], Some(s[comment.start..].trim_end()))
        }
        _ => (s, None),
    }
}

/// Extract leading comment lines (including their trailing newlines) from a
/// form.  Returns the comment text as a string ready to emit.
fn extract_leading_comments(s: &str) -> String {
    let mut out = String::new();
    for line in s.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('%') {
            out.push_str(trimmed);
            out.push('\n');
        } else if trimmed.is_empty() {
            // Preserve blank lines between leading comment blocks
            if !out.is_empty() {
                out.push('\n');
            }
        } else {
            break;
        }
    }
    out
}

/// Strip leading comment lines.
fn strip_leading_comments(s: &str) -> &str {
    let mut start = 0;
    for line in s.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('%') || trimmed.is_empty() {
            start += line.len();
        } else {
            break;
        }
    }
    if start >= s.len() {
        s
    } else {
        &s[start..]
    }
}

/// Try to parse and format a function form.
fn try_format_function_form(source: &str, config: &FormatConfig) -> Option<String> {
    use nera_syntax::lexer::Lexer;
    use nera_syntax::parser::Parser;

    let lex_result = Lexer::lex_all_with_comments(source).ok()?;
    let mut parser = Parser::new(source);
    let result = parser.parse_module();

    if !result.module.functions.is_empty() {
        let interner = parser.into_interner();
        let mut formatter = Formatter::from_lexed(source, lex_result, &interner, config.clone());
        let mut output = String::new();
        for (i, func) in result.module.functions.iter().enumerate() {
            if i > 0 {
                output.push('\n');
            }
            let doc = formatter.format_function(func);
            output.push_str(&render(config.max_width, &doc));
        }
        // Safety net: emit any remaining comments not yet consumed
        let remaining = formatter.drain_remaining_comments();
        let rem_text = render(config.max_width, &remaining);
        if !rem_text.is_empty() {
            output.push_str(&rem_text);
        }
        Some(output)
    } else {
        None
    }
}

/// Format a standalone Erlang term file (`.app` / `.app.src`).
///
/// Parses the source as a single term, formats it using the expression
/// formatter, and appends a trailing dot.
pub fn format_term_file(source: &str, config: &FormatConfig) -> Result<String, String> {
    use nera_syntax::lexer::Lexer;
    use nera_syntax::parser::Parser;

    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Ok(String::from("\n"));
    }

    let lex_result =
        Lexer::lex_all_with_comments(source).map_err(|e| format!("lex error: {:?}", e))?;
    let mut parser = Parser::new(source);
    let expr = parser
        .parse_term()
        .map_err(|e| format!("parse error: {:?}", e))?;

    let interner = parser.into_interner();
    let mut formatter = Formatter::from_lexed(source, lex_result, &interner, config.clone());

    // Drain comments that appear before the term
    let leading = formatter.drain_comments_before(expr.span().start);
    let expr_doc = formatter.format_expr(&expr);

    // The dot is part of the doc so a trailing comment prints after it.
    let doc = concat_all(vec![leading, expr_doc, text(".")]);
    let mut output = render(config.max_width, &doc);
    output.push('\n');

    // Append any remaining comments (after the term)
    let remaining = formatter.drain_remaining_comments();
    let rem_text = render(config.max_width, &remaining);
    if !rem_text.is_empty() {
        output.push_str(&rem_text);
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format_source(source: &str) -> String {
        let config = FormatConfig::default();
        format_source_forms(source, &config).unwrap()
    }

    fn format_source_width(source: &str, width: usize) -> String {
        let config = FormatConfig {
            max_width: width,
            indent_size: 4,
        };
        format_source_forms(source, &config).unwrap()
    }

    #[test]
    fn format_simple_module() {
        let src = "-module(test).\n-export([hello/0]).\nhello() -> world.\n";
        let result = format_source(src);
        assert!(result.contains("-module(test)."));
        assert!(result.contains("-export(["));
        assert!(result.contains("hello() ->"));
        assert!(result.contains("world."));
    }

    #[test]
    fn preserve_numeric_lexemes_in_patterns_and_expressions() {
        // NERA-21 F4: formatting must retain cow_hpack-style digit separators,
        // including the sibling big-integer, float-pattern and exponent paths.
        let source = "-module(test).\n-export([pick/1]).\npick(10_000) -> 1_000.5;\npick(16#FF_FF) -> 16#1_0000_0000_0000_0000;\npick(-10_000) -> -1_0.0e+1_0;\npick(1_000.5) -> 1_0.0e-1_0;\npick(16#1_0000_0000_0000_0000) -> $a.\n";
        let formatted = format_source(source);
        assert_eq!(formatted, source);
        assert_eq!(format_source(&formatted), formatted);
    }

    #[test]
    fn preserve_written_binary_specifiers() {
        // Captain's NERA-129 decision: formatting must preserve conflicts so
        // compilation still diagnoses them, and must not rewrite aliases.
        for spec in [
            "binary-utf8",
            "signed-unsigned-utf8",
            "bytes-bits",
            "bits",
            "bitstring",
            "bytes",
            "binary-bits",
            "bits-binary",
            "bits-unit:1",
            "bytes-unit:8",
            "binary-unit:1",
            "binary - utf8",
            "'binary'-'utf8'",
            "binary- % keep this\nutf8",
            "binary % note\n-utf8",
        ] {
            let source = format!("-module(test).\nf(<<B/{spec}>>) -> <<B/{spec}>>.\n");
            let formatted = format_source(&source);
            assert_eq!(formatted, source, "{spec}");
            assert_eq!(format_source(&formatted), formatted, "{spec}");
        }
    }

    #[test]
    fn format_case_expression() {
        let src = "-module(test).\n-export([f/1]).\nf(X) -> case X of 1 -> one; 2 -> two end.\n";
        let result = format_source(src);
        assert!(result.contains("case X of"));
        assert!(result.contains("end"));
    }

    #[test]
    fn format_pattern_match() {
        let src = "-module(test).\n-export([f/1]).\nf({ok, V}) -> V.\n";
        let result = format_source(src);
        assert!(result.contains("{ok, V}"));
    }

    #[test]
    fn format_binary_op() {
        let src = "-module(test).\n-export([add/2]).\nadd(A, B) -> A + B.\n";
        let result = format_source(src);
        assert!(result.contains("A + B"));
    }

    #[test]
    fn format_record_create() {
        let src = "-module(test).\n-export([f/0]).\n-record(person, {name, age}).\nf() -> #person{name = \"Alice\", age = 30}.\n";
        let result = format_source(src);
        assert!(result.contains("#person{"));
    }

    #[test]
    fn format_list_comprehension() {
        let src = "-module(test).\n-export([f/1]).\nf(L) -> [X * 2 || X <- L].\n";
        let result = format_source(src);
        assert!(result.contains("||"));
        assert!(result.contains("<-"));
    }

    #[test]
    fn format_strict_record_generator() {
        // Formatting a newly accepted comprehension must not change its match behavior.
        let source = concat!(
            "-module(packets).\n-export([ids/1]).\n-record(packet, {id, options}).\n",
            "ids(Packets)->[Id||#packet{id=Id,_=[]}<:-Packets].\n",
        );
        let formatted = format_source(source);
        assert!(
            formatted.ends_with("ids(Packets) -> [Id || #packet{id = Id, _ = []} <:- Packets].\n"),
            "{formatted}"
        );
    }

    #[test]
    fn format_spaced_type_range() {
        // The form splitter must send the whole range to the typespec formatter.
        let source = "-module(pdu).\n-type msg_id() :: 0 .. 2147483647.\n";
        let expected = "-module(pdu).\n-type msg_id() :: 0..2147483647.\n";
        assert_eq!(format_source(source), expected);
    }

    #[test]
    fn format_try_catch() {
        let src = "-module(test).\n-export([f/0]).\nf() -> try 1 + 2 catch error:E -> E end.\n";
        let result = format_source(src);
        assert!(result.contains("try"));
        assert!(result.contains("catch"));
        assert!(result.contains("end"));
    }

    #[test]
    fn format_fun_ref() {
        let src = "-module(test).\n-export([f/0]).\nf() -> fun g/1.\ng(X) -> X.\n";
        let result = format_source(src);
        assert!(result.contains("fun g/1"));
    }

    #[test]
    fn atom_quoting() {
        assert!(!needs_quoting("hello"));
        assert!(needs_quoting("case"));
        assert!(needs_quoting("maybe"));
        assert!(!needs_quoting("module"));
        assert!(!needs_quoting("foo_bar"));
        assert!(needs_quoting("Hello"));
        assert!(needs_quoting("foo bar"));
        assert!(needs_quoting(""));
    }

    #[test]
    fn split_forms_basic() {
        let src = "-module(test).\nhello() -> ok.\n";
        let forms = split_into_forms(src);
        assert_eq!(forms.len(), 2);
    }

    // ── Term formatting tests ──────────────────────────────────────

    fn format_term(source: &str) -> String {
        let config = FormatConfig::default();
        format_term_file(source, &config).unwrap()
    }

    #[test]
    fn format_term_simple_tuple() {
        let result = format_term("{application, myapp, []}.");
        assert_eq!(result, "{application, myapp, []}.\n");
    }

    #[test]
    fn format_term_atom() {
        let result = format_term("hello.");
        assert_eq!(result, "hello.\n");
    }

    #[test]
    fn format_term_nested() {
        let src = "{application, myapp, [{vsn, \"1.0\"}, {modules, [mod1, mod2]}]}.";
        let result = format_term(src);
        assert!(result.starts_with("{application"));
        assert!(result.ends_with(".\n"));
        assert!(result.contains("vsn"));
        assert!(result.contains("mod1"));
    }

    #[test]
    fn format_term_idempotent() {
        let src = "{application, myapp, [{vsn, \"1.0\"}, {modules, [mod1, mod2]}]}.";
        let first = format_term(src);
        let second = format_term(&first);
        assert_eq!(first, second);
    }

    #[test]
    fn format_term_empty_source() {
        let result = format_term("");
        assert_eq!(result, "\n");
    }

    #[test]
    fn format_term_without_trailing_dot() {
        let result = format_term("{ok, value}");
        assert_eq!(result, "{ok, value}.\n");
    }

    #[test]
    fn format_term_realistic_app() {
        let src = r#"{application, myapp, [{description, "My Application"}, {vsn, "1.0.0"}, {modules, [myapp_app, myapp_sup, myapp_server]}, {registered, [myapp_sup]}, {applications, [kernel, stdlib]}, {mod, {myapp_app, []}}]}."#;
        let result = format_term(src);
        // Should break across lines due to width
        assert!(result.contains('\n'));
        assert!(result.ends_with(".\n"));
        // Idempotent
        let second = format_term(&result);
        assert_eq!(result, second);
    }

    #[test]
    fn format_term_with_leading_comment() {
        let src = "% Application resource file\n{application, myapp, []}.\n";
        let result = format_term(src);
        assert!(result.contains("% Application resource file"));
        assert!(result.contains("{application, myapp, []}"));
        assert!(result.ends_with(".\n"));
    }

    #[test]
    fn format_term_with_trailing_comment() {
        let src = "{application, myapp, []}.\n% end of file\n";
        let result = format_term(src);
        assert!(result.contains("{application, myapp, []}"));
        assert!(result.contains("% end of file"));
    }

    #[test]
    fn format_term_whitespace_only() {
        let result = format_term("   \n  \n  ");
        assert_eq!(result, "\n");
    }

    #[test]
    fn format_term_integer() {
        let result = format_term("42.");
        assert_eq!(result, "42.\n");
    }

    #[test]
    fn format_term_string() {
        let result = format_term(r#""hello world"."#);
        assert_eq!(result, "\"hello world\".\n");
    }

    #[test]
    fn format_term_nested_list_of_tuples() {
        let src = "[{a, 1}, {b, 2}, {c, 3}].";
        let result = format_term(src);
        assert!(result.contains("{a, 1}"));
        assert!(result.ends_with(".\n"));
        // Idempotent
        let second = format_term(&result);
        assert_eq!(result, second);
    }

    #[test]
    fn format_term_negative_integer() {
        let result = format_term("{port, -1}.");
        assert!(result.contains("-1"));
        assert!(result.ends_with(".\n"));
    }

    // ── Hanging-bracket container tests ───────────────────────────
    //
    // Containers (tuples, lists, maps) should stay flat on one line when they
    // fit within max_width, and when they don't fit they should break with
    // the open bracket on its own line, each element on its own line indented
    // by indent_size, and the close bracket back at the outer indent.
    // This matches erlfmt / prettier "consistent break" behaviour.

    #[test]
    fn hanging_tuple_flat_when_it_fits() {
        let result = format_term("{a, 1, ok}.");
        assert_eq!(result, "{a, 1, ok}.\n");
    }

    #[test]
    fn hanging_list_flat_when_it_fits() {
        let result = format_term("[a, b, c].");
        assert_eq!(result, "[a, b, c].\n");
    }

    #[test]
    fn hanging_list_breaks_one_per_line_when_too_wide() {
        // Each tuple is long enough that the whole list can't fit on one 100-col line.
        let src = "[{aaaaaaaaaaaaaaa, 1}, {bbbbbbbbbbbbbbb, 2}, {ccccccccccccccc, 3}, \
                   {ddddddddddddddd, 4}, {eeeeeeeeeeeeeee, 5}, {fffffffffffffff, 6}].";
        let result = format_term(src);
        // Opening bracket on its own line
        assert!(
            result.starts_with("[\n"),
            "list should hang: open bracket on its own line, got:\n{}",
            result
        );
        // Closing bracket on its own line at outer indent (column 0 for a term)
        assert!(
            result.contains("\n]."),
            "closing bracket should be on its own line at outer indent, got:\n{}",
            result
        );
        // Items indented by indent_size (4), one per line — count commas-at-end-of-line
        let trailing_commas = result
            .lines()
            .filter(|l| l.trim_end().ends_with(','))
            .count();
        assert_eq!(
            trailing_commas, 5,
            "expected 5 comma-separated breaks for 6 items, got:\n{}",
            result
        );
        // Each item line starts with 4 spaces of indent
        let indented = result.lines().filter(|l| l.starts_with("    {")).count();
        assert_eq!(
            indented, 6,
            "expected 6 items indented by 4 spaces, got:\n{}",
            result
        );
        // Idempotent
        let second = format_term(&result);
        assert_eq!(result, second);
    }

    #[test]
    fn hanging_tuple_breaks_one_per_line_when_too_wide() {
        let src = "{aaaaaaaaaaaaaaaaaaaaa, bbbbbbbbbbbbbbbbbbbbb, ccccccccccccccccccccc, \
                   ddddddddddddddddddddd, eeeeeeeeeeeeeeeeeeeee, fffffffffffffffffffff}.";
        let result = format_term(src);
        assert!(result.starts_with("{\n"), "got:\n{}", result);
        assert!(result.contains("\n}."), "got:\n{}", result);
        let indented = result.lines().filter(|l| l.starts_with("    ")).count();
        assert_eq!(indented, 6, "got:\n{}", result);
        let second = format_term(&result);
        assert_eq!(result, second);
    }

    #[test]
    fn hanging_list_matches_erlfmt_supervisor_shape() {
        // Child-spec list longer than 100 cols — classic supervisor init shape.
        // Each child spec itself is >96 chars so at depth-4 indent it also breaks,
        // cascading through the nested tuples. This matches how erlfmt and prettier
        // behave: once a group breaks, inner groups decide independently.
        let src = "[{onecached_expiry, {onecached_expiry, start_link, []}, permanent, 5000, \
                   worker, [onecached_expiry]}, {onecached_listener, {onecached_listener, \
                   start_link, []}, permanent, brutal_kill, worker, [onecached_listener]}].";
        let result = format_term(src);
        // Open bracket on its own line
        assert!(result.starts_with("[\n"), "got:\n{}", result);
        // Close bracket on its own line
        assert!(result.contains("\n]."), "got:\n{}", result);
        // Each of the two child specs opens its tuple on one line then breaks.
        // Their opening "{" should appear at column 4 (indent inside the list).
        let child_open_lines: Vec<_> = result.lines().filter(|l| l.trim_start() == "{").collect();
        assert_eq!(
            child_open_lines.len(),
            2,
            "expected two child-spec tuples opening at indent 4, got:\n{}",
            result
        );
        for line in &child_open_lines {
            assert!(
                line.starts_with("    {"),
                "child-tuple open should be at indent 4, got: {:?}",
                line
            );
        }
        // The two atom tags appear one level deeper (indent 8) on their own line.
        assert!(
            result.contains("\n        onecached_expiry,\n"),
            "expected 'onecached_expiry,' at indent 8, got:\n{}",
            result
        );
        assert!(
            result.contains("\n        onecached_listener,\n"),
            "expected 'onecached_listener,' at indent 8, got:\n{}",
            result
        );
        // Idempotent
        let second = format_term(&result);
        assert_eq!(result, second);
    }

    #[test]
    fn hanging_empty_containers() {
        assert_eq!(format_term("{}."), "{}.\n");
        assert_eq!(format_term("[]."), "[].\n");
    }

    #[test]
    fn hanging_single_item_container() {
        assert_eq!(format_term("{a}."), "{a}.\n");
        assert_eq!(format_term("[a]."), "[a].\n");
    }

    #[test]
    fn hanging_list_inside_tuple_cascades() {
        // When an inner container forces the outer container to exceed width in
        // flat form, the outer also breaks — this is correct Wadler behaviour
        // (groups are consistent, not fill). Argument expansion (BestOf) is
        // used for Call expressions; tuples still use standard group behaviour.
        let src = "{ok, [aaaaaaaaaaaaaaaa, bbbbbbbbbbbbbbbb, cccccccccccccccc, dddddddddddddddd, \
                   eeeeeeeeeeeeeeee, ffffffffffffffff, gggggggggggggggg]}.";
        let result = format_term(src);
        // Outer tuple breaks
        assert!(result.starts_with("{\n"), "got:\n{}", result);
        assert!(result.contains("\n}."), "got:\n{}", result);
        // Inner list also breaks, at deeper indent
        assert!(
            result.contains("\n    [\n"),
            "inner list should hang at indent 4, got:\n{}",
            result
        );
        assert!(
            result.contains("\n    ]\n"),
            "inner list close should be at indent 4, got:\n{}",
            result
        );
        // Atoms are at indent 8 (4 for outer tuple + 4 for inner list)
        assert!(
            result.contains("\n        aaaaaaaaaaaaaaaa,\n"),
            "got:\n{}",
            result
        );
        let second = format_term(&result);
        assert_eq!(result, second);
    }

    #[test]
    fn hanging_small_tuple_with_small_list_stays_flat() {
        // When everything fits, nothing breaks.
        let result = format_term("{ok, [a, b, c]}.");
        assert_eq!(result, "{ok, [a, b, c]}.\n");
    }

    // ── Clause head-to-body flattening ────────────────────────────
    //
    // erlfmt rule: a clause's "Pat -> Body" stays on one line if the body
    // is a single expression AND it fits under max_width. Multi-expression
    // bodies always break after the arrow (otherwise you get half-flat,
    // half-broken output with comma-hardline between exprs).

    #[test]
    fn short_case_clauses_flatten_single_expr() {
        let src = "-module(t).\n-export([f/1]).\nf(X) -> case X of ok -> 1; error -> 2 end.\n";
        let result = format_source(src);
        assert!(
            result.contains("        ok -> 1;"),
            "expected 'ok -> 1;' on one line, got:\n{}",
            result
        );
        assert!(
            result.contains("        error -> 2"),
            "expected 'error -> 2' on one line, got:\n{}",
            result
        );
    }

    #[test]
    fn multi_expr_case_body_breaks_after_arrow() {
        let src = "-module(t).\n-export([f/1]).\n\
                   f(X) -> case X of ok -> a = 1, b = 2, a + b; error -> 0 end.\n";
        let result = format_source(src);
        // Multi-expr body: arrow should be followed by a newline, not a space+expr
        assert!(
            !result.contains("ok -> a = 1"),
            "multi-expr body should NOT sit on the arrow line, got:\n{}",
            result
        );
        assert!(
            result.contains("ok ->\n"),
            "expected newline after '->' for multi-expr body, got:\n{}",
            result
        );
        // Single-expr clause (error) still flattens
        assert!(
            result.contains("error -> 0"),
            "single-expr clause 'error -> 0' should flatten, got:\n{}",
            result
        );
    }

    #[test]
    fn long_single_expr_body_breaks_after_arrow() {
        // Body is one expression but too long for the arrow line.
        let src = "-module(t).\n-export([f/1]).\n\
                   f(X) -> case X of ok -> some_really_long_function_name_here(argument_one, \
                   argument_two, argument_three, argument_four, argument_five); error -> 0 end.\n";
        let result = format_source(src);
        // Arrow followed by newline because body doesn't fit on arrow line
        assert!(
            result.contains("ok ->\n"),
            "expected arrow to break when single-expr body doesn't fit, got:\n{}",
            result
        );
    }

    #[test]
    fn if_clauses_flatten_single_expr() {
        let src = "-module(t).\n-export([f/1]).\nf(X) -> if X > 0 -> pos; X < 0 -> neg; true -> zero end.\n";
        let result = format_source(src);
        assert!(
            result.contains("X > 0 -> pos;"),
            "expected 'X > 0 -> pos;' on one line, got:\n{}",
            result
        );
        assert!(
            result.contains("true -> zero"),
            "expected 'true -> zero' on one line, got:\n{}",
            result
        );
    }

    #[test]
    fn try_catch_clauses_flatten_single_expr() {
        let src = "-module(t).\n-export([f/0]).\nf() -> try risky() catch \
                   throw:E -> E; error:E -> {error, E} end.\n";
        let result = format_source(src);
        assert!(
            result.contains("throw:E -> E;"),
            "expected 'throw:E -> E;' on one line, got:\n{}",
            result
        );
        assert!(
            result.contains("error:E -> {error, E}"),
            "expected catch body to flatten, got:\n{}",
            result
        );
    }

    #[test]
    fn function_clauses_flatten_single_expr() {
        // Function clauses should follow the same rule: short single-expr bodies
        // stay on the same line as the arrow.
        let src = "-module(t).\n-export([size/1]).\nsize([]) -> 0; size([_|T]) -> 1 + size(T).\n";
        let result = format_source(src);
        assert!(
            result.contains("size([]) -> 0;"),
            "expected 'size([]) -> 0;' on one line, got:\n{}",
            result
        );
        assert!(
            result.contains("size([_ | T]) -> 1 + size(T)"),
            "expected second clause to flatten, got:\n{}",
            result
        );
    }

    #[test]
    fn clauses_stay_one_per_line_even_when_short() {
        // Even trivially short clauses never share a line with another clause.
        let src = "-module(t).\n-export([f/1]).\nf(X) -> case X of a -> 1; b -> 2 end.\n";
        let result = format_source(src);
        assert!(
            !result.contains("a -> 1; b -> 2"),
            "clauses must not share a line, got:\n{}",
            result
        );
        // Each clause on its own line
        assert!(
            result.lines().filter(|l| l.contains(" -> ")).count() >= 2,
            "expected 2 clause lines, got:\n{}",
            result
        );
    }

    #[test]
    fn when_guard_breaks_when_head_too_wide() {
        // Long function head + guard should break the `when` onto its own line.
        let src = "-module(t).\n-export([store_item/2]).\n\
                   store_item(ets, #storage_command{key = Key, flags = Flags, exptime = Exptime, data = Data}) when Exptime =:= 0; Exptime > 60 * 60 * 24 * 30 -> Key.\n";
        let result = format_source(src);
        // `when` should NOT be on the same line as `})` since the head is too wide.
        assert!(
            !result.contains("}) when"),
            "when should break onto its own line, got:\n{}",
            result
        );
        // `when` should appear at start of a line, indented by 4.
        assert!(
            result.contains("\n    when "),
            "expected 'when' at indent 4 on its own line, got:\n{}",
            result
        );
    }

    #[test]
    fn when_guard_stays_inline_when_head_fits() {
        // Short function head + guard: stays on one line.
        let src = "-module(t).\n-export([f/1]).\nf(X) when X > 0 -> X.\n";
        let result = format_source(src);
        assert!(
            result.contains("f(X) when X > 0 -> X"),
            "short head+guard should stay flat, got:\n{}",
            result
        );
    }

    #[test]
    fn when_guard_case_clause_flat_when_fits() {
        let src = "-module(t).\n-export([f/1]).\n\
                   f(X) -> case X of Y when Y > 0 -> pos; _ -> other end.\n";
        let result = format_source(src);
        assert!(
            result.contains("Y when Y > 0 -> pos;"),
            "short case guard should stay flat, got:\n{}",
            result
        );
    }

    #[test]
    fn case_clauses_indent_under_case_keyword() {
        // Regression: case clauses should be indented deeper than the `case` keyword.
        let src = "-module(t).\n-export([f/1]).\n\
                   f(Name) -> case catch ets:lookup(stats, Name) of [{_, V}] when is_integer(V) -> V; _ -> 0 end.\n";
        let result = format_source(src);
        // `case` sits at indent 4 (inside function body).
        assert!(result.contains("    case "), "got:\n{}", result);
        // Each case clause should sit at indent 8 (4 deeper than `case`).
        assert!(
            result.contains("\n        [{_, V}] when"),
            "expected clause at indent 8, got:\n{}",
            result
        );
        assert!(
            result.contains("\n        _ ->"),
            "expected second clause at indent 8, got:\n{}",
            result
        );
        // `end` back at indent 4.
        assert!(
            result.contains("\n    end"),
            "expected 'end' at indent 4, got:\n{}",
            result
        );
    }

    #[test]
    fn block_expr_body_never_flattens_on_arrow() {
        // A single-expression body that IS a block construct (case, if,
        // receive, try, begin, maybe) must break the arrow onto the next
        // line — pasting a multi-line construct after `->` looks wrong.
        let src = "-module(t).\n-export([has_item/2]).\n\
                   has_item(E, K) -> case get_item(E, K) of {ok, _} -> true; _ -> false end.\n";
        let result = format_source(src);
        assert!(
            !result.contains("-> case "),
            "case-body should not sit on the arrow line, got:\n{}",
            result
        );
        assert!(
            result.contains("has_item(E, K) ->\n"),
            "function arrow should break before case-body, got:\n{}",
            result
        );
        // The nested case clauses themselves DO flatten (they have single-expr bodies
        // that are not blocks).
        assert!(
            result.contains("{ok, _} -> true;"),
            "inner case clause should still flatten, got:\n{}",
            result
        );
    }

    #[test]
    fn block_body_variants_all_break_arrow() {
        // Same rule for if, receive, try, begin.
        for (name, body) in [
            ("f_if", "if X > 0 -> pos; true -> nonpos end"),
            ("f_try", "try risky() catch _:_ -> failed end"),
            ("f_begin", "begin a = 1, b = 2, a + b end"),
        ] {
            let src = format!(
                "-module(t).\n-export([{n}/1]).\n{n}(X) -> {b}.\n",
                n = name,
                b = body
            );
            let result = format_source(&src);
            let arrow_line = format!("{}(X) ->\n", name);
            assert!(
                result.contains(&arrow_line),
                "{}-body should break the arrow, got:\n{}",
                name,
                result
            );
        }
    }

    #[test]
    fn clause_flattening_is_idempotent() {
        let src = "-module(t).\n-export([f/1]).\nf(X) -> case X of ok -> 1; error -> 2 end.\n";
        let first = format_source(src);
        let second = format_source(&first);
        assert_eq!(
            first, second,
            "clause formatting not idempotent:\n{}",
            first
        );
    }

    // ── Blank line preservation tests ─────────────────────────────

    #[test]
    fn preserves_blank_line_before_export() {
        let src = "-module(test).\n\n-export([f/0]).\nf() -> ok.\n";
        let result = format_source(src);
        assert!(
            result.contains("-module(test).\n\n-export("),
            "blank line before -export should be preserved: {:?}",
            result
        );
    }

    #[test]
    fn no_blank_line_before_export_when_absent() {
        let src = "-module(test).\n-export([f/0]).\nf() -> ok.\n";
        let result = format_source(src);
        assert!(
            result.contains("-module(test).\n-export("),
            "should not insert blank line when absent: {:?}",
            result
        );
    }

    #[test]
    fn preserves_blank_line_between_functions() {
        let src = "-module(test).\n-export([f/0, g/0]).\nf() -> ok.\n\ng() -> ok.\n";
        let result = format_source(src);
        assert!(
            result.contains("ok.\n\ng() ->"),
            "blank line between functions should be preserved: {:?}",
            result
        );
    }

    #[test]
    fn no_blank_line_between_functions_when_absent() {
        let src = "-module(test).\n-export([f/0, g/0]).\nf() -> ok.\ng() -> ok.\n";
        let result = format_source(src);
        assert!(
            result.contains("ok.\ng() ->"),
            "should not insert blank line between functions when absent: {:?}",
            result
        );
    }

    #[test]
    fn collapses_multiple_blank_lines() {
        let src = "-module(test).\n\n\n\n-export([f/0]).\nf() -> ok.\n";
        let result = format_source(src);
        // Should have exactly one blank line, not multiple
        assert!(
            result.contains("-module(test).\n\n-export("),
            "multiple blank lines should collapse to one: {:?}",
            result
        );
        assert!(
            !result.contains("-module(test).\n\n\n"),
            "should not have more than one blank line: {:?}",
            result
        );
    }

    #[test]
    fn preserves_blank_line_between_comments() {
        let src = "-module(test).\n-export([init/0]).\n\n%%===\n%% API\n%%===\n\n%% Init.\n\ninit() -> ok.\n";
        let result = format_source(src);
        // Blank line between section header and function comment
        assert!(
            result.contains("%%===\n\n%% Init."),
            "blank line between section comments and function comment should be preserved:\n{}",
            result
        );
        // Blank line between function comment and function
        assert!(
            result.contains("%% Init.\n\ninit()"),
            "blank line between comment and function should be preserved:\n{}",
            result
        );
    }

    #[test]
    fn no_blank_line_between_adjacent_comments() {
        // Comments without a blank line between them should stay adjacent
        let src = "-module(test).\n-export([f/0]).\n%% First.\n%% Second.\nf() -> ok.\n";
        let result = format_source(src);
        assert!(
            result.contains("%% First.\n%% Second."),
            "adjacent comments should not get a blank line inserted:\n{}",
            result
        );
    }

    #[test]
    fn preserves_blank_line_comment_before_function_no_section() {
        // Single comment separated from function by a blank line
        let src = "-module(test).\n-export([f/0]).\n\n%% Do something.\n\nf() -> ok.\n";
        let result = format_source(src);
        assert!(
            result.contains("%% Do something.\n\nf()"),
            "blank line between comment and function should be preserved:\n{}",
            result
        );
    }

    #[test]
    fn preserves_blank_line_between_comment_blocks_idempotent() {
        // Full section header + function comment + function, verify idempotence
        let src =
            "-module(test).\n-export([f/0]).\n\n%%===\n%% API\n%%===\n\n%% F doc.\n\nf() -> ok.\n";
        let first = format_source(src);
        let second = format_source(&first);
        assert_eq!(
            first, second,
            "comment blank line preservation is not idempotent:\n{}",
            first
        );
    }

    #[test]
    fn no_blank_line_when_comment_directly_above_function() {
        // Comment directly above function (no blank line) should stay that way
        let src = "-module(test).\n-export([f/0]).\n%% Doc.\nf() -> ok.\n";
        let result = format_source(src);
        assert!(
            result.contains("%% Doc.\nf()"),
            "should not insert blank line when absent:\n{}",
            result
        );
    }

    #[test]
    fn preserves_blank_line_before_behaviour() {
        let src = "-module(test).\n\n-behaviour(gen_server).\n-export([f/0]).\nf() -> ok.\n";
        let result = format_source(src);
        assert!(
            result.contains("-module(test).\n\n-behaviour("),
            "blank line before -behaviour should be preserved: {:?}",
            result
        );
    }

    // ── Argument expansion ──────────────────────────────────────────────

    #[test]
    fn first_arg_fun_expands_inline() {
        // Fun is the first arg in lists:map — it expands in place,
        // with the remaining args following on the `end` line.
        let src = "-module(test).\n-export([f/0]).\n\
                   f() -> lists:map(fun(X) -> X end, L).\n";
        let result = format_source(src);
        // Fun always has a hardline before `end`, so it expands
        assert!(
            result.contains("lists:map(fun (X) -> X"),
            "fun should expand on opening line:\n{}",
            result
        );
        assert!(
            result.contains("end, L)"),
            "trailing arg should follow end:\n{}",
            result
        );
    }

    #[test]
    fn first_arg_fun_expands_at_narrow_width() {
        // At width 40, the fun in foldl expands and trailing args follow `end`
        let src = "-module(test).\n-export([f/1]).\n\
                   f(List) -> lists:foldl(fun(X, Acc) -> Acc + X end, 0, List).\n";
        let result = format_source_width(src, 40);
        assert!(
            result.contains("lists:foldl(fun (X, Acc) ->"),
            "fun should start on opening line:\n{}",
            result
        );
        assert!(
            result.contains("end, 0, List)"),
            "trailing args should follow end:\n{}",
            result
        );
    }

    #[test]
    fn last_arg_list_expands() {
        // The list is the last argument and should expand while the first arg stays flat
        let src = "-module(test).\n-export([f/0]).\n\
                   f() -> foo(bar, [aaaa, bbbb, cccc, dddd, eeee, ffff, gggg, hhhh]).\n";
        let result = format_source_width(src, 50);
        // Layout 2: prefix arg flat, list expands
        assert!(
            result.contains("foo(bar, ["),
            "prefix arg should stay flat with list on same line:\n{}",
            result
        );
    }

    #[test]
    fn last_arg_single_arg_no_expansion() {
        // Only one arg — should NOT use expansion (needs 2+).
        // With a list that exceeds width, the standard cascade is used.
        let src = "-module(test).\n-export([f/0]).\n\
                   f() -> foo([aaaa, bbbb, cccc, dddd, eeee, ffff]).\n";
        let result = format_source_width(src, 30);
        // Single-arg call: standard group with fill_sep, should cascade
        assert!(
            result.contains("foo(\n") || result.contains("foo(["),
            "single-arg call should use standard layout:\n{}",
            result
        );
    }

    #[test]
    fn last_arg_non_expandable_no_expansion() {
        // Last arg is a variable, not expandable — standard layout
        let src = "-module(test).\n-export([f/0]).\n\
                   f() -> some_long_function_name(some_long_arg_a, some_long_arg_b, some_long_arg_c).\n";
        let result = format_source_width(src, 50);
        // Should not contain "best_of" text (sanity check)
        assert!(
            !result.contains("best_of"),
            "non-expandable args should use standard layout:\n{}",
            result
        );
    }

    #[test]
    fn first_arg_expansion_idempotent() {
        let src = "-module(test).\n-export([f/1]).\n\
                   f(List) -> lists:foldl(fun(X, Acc) -> Acc + X end, 0, List).\n";
        let first = format_source_width(src, 40);
        let second = format_source_width(&first, 40);
        assert_eq!(first, second, "expansion should be idempotent:\n{}", first);
    }

    #[test]
    fn last_arg_cascade_when_prefix_too_wide() {
        // Even Layout 2 doesn't fit (prefix args too wide), so cascade to Layout 3
        let src = "-module(test).\n-export([f/0]).\n\
                   f() -> foo(very_long_argument_name_a, very_long_argument_name_b, [a, b, c]).\n";
        let result = format_source_width(src, 40);
        // Should cascade all args
        assert!(
            result.contains("foo(\n"),
            "should cascade when prefix too wide:\n{}",
            result
        );
    }

    #[test]
    fn last_arg_case_expands() {
        let src = "-module(test).\n-export([f/1]).\n\
                   f(X) -> handle(X, case X of ok -> 1; error -> 2 end).\n";
        let result = format_source_width(src, 45);
        assert!(
            result.contains("handle(X, case X of"),
            "case as last arg should expand on same line:\n{}",
            result
        );
    }

    // ── Preprocessor directive formatting ──────────────────────────────

    #[test]
    fn define_no_body() {
        let src = "-module(test).\n-define(DEBUG).\n";
        let result = format_source(src);
        assert!(
            result.contains("-define(DEBUG)."),
            "define without body:\n{}",
            result
        );
    }

    #[test]
    fn define_simple_constant() {
        let src = "-module(test).\n-define(TIMEOUT,  5000).\n";
        let result = format_source(src);
        assert!(
            result.contains("-define(TIMEOUT, 5000)."),
            "simple constant define:\n{}",
            result
        );
    }

    #[test]
    fn define_string_body() {
        let src = "-module(test).\n-define(APP_NAME,   \"myapp\").\n";
        let result = format_source(src);
        assert!(
            result.contains("-define(APP_NAME, \"myapp\")."),
            "string define:\n{}",
            result
        );
    }

    #[test]
    fn define_parameterized_simple() {
        let src = "-module(test).\n-define(ADD( X,  Y ),  X + Y).\n";
        let result = format_source(src);
        assert!(
            result.contains("-define(ADD( X,  Y ), X + Y)."),
            "parameterized define:\n{}",
            result
        );
    }

    #[test]
    fn define_tuple_body() {
        let src = "-module(test).\n-define(PAIR(A, B),  {A,  B}).\n";
        let result = format_source(src);
        assert!(
            result.contains("-define(PAIR(A, B), {A, B})."),
            "tuple body define:\n{}",
            result
        );
    }

    #[test]
    fn define_case_body_breaks() {
        let src = "-module(test).\n-define(CHOOSE(X), case X of true -> yes; false -> no end).\n";
        let result = format_source_width(src, 40);
        assert!(
            result.contains("-define(CHOOSE(X),\n"),
            "complex define body should break:\n{}",
            result
        );
        // Should be idempotent
        let second = format_source_width(&result, 40);
        assert_eq!(
            result, second,
            "define formatting not idempotent:\n{}",
            result
        );
    }

    #[test]
    fn define_idempotent() {
        let src =
            "-module(test).\n-define(TIMEOUT, 5000).\n-define(LOG(X), io:format(\"~p~n\", [X])).\n";
        let first = format_source(src);
        let second = format_source(&first);
        assert_eq!(first, second, "define formatting not idempotent");
    }

    #[test]
    fn normalize_ifdef_whitespace() {
        let src = "-module(test).\n-ifdef(  DEBUG  ).\n-endif.\n";
        let result = format_source(src);
        assert!(
            result.contains("-ifdef(DEBUG)."),
            "ifdef whitespace not normalized:\n{}",
            result
        );
    }

    #[test]
    fn normalize_include_whitespace() {
        let src = "-module(test).\n-include(  \"header.hrl\"  ).\n";
        let result = format_source(src);
        assert!(
            result.contains("-include(\"header.hrl\")."),
            "include whitespace not normalized:\n{}",
            result
        );
    }

    #[test]
    fn normalize_include_lib() {
        let src = "-module(test).\n-include_lib(  \"kernel/include/file.hrl\"  ).\n";
        let result = format_source(src);
        assert!(
            result.contains("-include_lib(\"kernel/include/file.hrl\")."),
            "include_lib not normalized:\n{}",
            result
        );
    }

    #[test]
    fn normalize_undef_whitespace() {
        let src = "-module(test).\n-undef(  MACRO  ).\n";
        let result = format_source(src);
        assert!(
            result.contains("-undef(MACRO)."),
            "undef whitespace not normalized:\n{}",
            result
        );
    }

    #[test]
    fn preprocessor_trailing_comment() {
        let src = "-module(test).\n-define(TIMEOUT, 5000). % default timeout\n";
        let result = format_source(src);
        assert!(
            result.contains("-define(TIMEOUT, 5000). % default timeout"),
            "trailing comment on define:\n{}",
            result
        );
    }

    #[test]
    fn preprocessor_leading_comment() {
        let src = "-module(test).\n%% Timeout in ms\n-define(TIMEOUT, 5000).\n";
        let result = format_source(src);
        assert!(
            result.contains("%% Timeout in ms\n-define(TIMEOUT, 5000)."),
            "leading comment on define:\n{}",
            result
        );
    }

    // ── Macro call formatting tests ────────────────────────────────

    #[test]
    fn macro_names_that_are_quoted_atoms_keep_their_quotes() {
        // From OTP's pubkey_policy_tree.erl, whose macros come from ASN.1 object identifier names.
        let src = "-module(t).\n-export([f/1]).\n\
                   f(#'Q'{id = ?'id-qt-unotice'}) -> ?'id-qt-unotice'; f(X) -> ?'a b'(X).\n";
        let result = format_source(src);
        assert!(
            result.contains("?'id-qt-unotice'}"),
            "pattern lost its quotes, got:\n{}",
            result
        );
        assert!(
            result.contains("-> ?'id-qt-unotice';"),
            "expression lost its quotes, got:\n{}",
            result
        );
        assert!(
            result.contains("?'a b'(X)"),
            "call lost its quotes, got:\n{}",
            result
        );
    }

    #[test]
    fn macro_call_with_args_formats_correctly() {
        let src = "-module(t).\n-export([f/1]).\n\
                   f(X) -> ?ERROR_MSG(\"bad ~p\", [X]), error.\n";
        let result = format_source(src);
        assert!(
            result.contains("?ERROR_MSG(\"bad ~p\", [X])"),
            "macro call should be preserved, got:\n{}",
            result
        );
        // Verify function is actually formatted (indented)
        assert!(
            result.contains("    ?ERROR_MSG"),
            "macro call should be indented in function body, got:\n{}",
            result
        );
    }

    #[test]
    fn object_like_macro_formats_correctly() {
        let src = "-module(t).\n-export([f/0]).\n\
                   f() -> {ok, ?MODULE}.\n";
        let result = format_source(src);
        assert!(
            result.contains("?MODULE"),
            "object-like macro should be preserved, got:\n{}",
            result
        );
    }

    #[test]
    fn case_catch_with_macro_in_clause() {
        // Regression: case catch with ?MACRO in a clause body must format
        // with correct clause indentation (deeper than `case`).
        let src = "-module(t).\n-export([f/2]).\n\
                   f(Storage, Key) -> \
                   case catch storage:get(Storage, Key) of \
                   {ok, V} -> V; \
                   Other -> ?ERROR_MSG(\"error ~p\", [Other]), error \
                   end.\n";
        let result = format_source(src);
        // `case` sits at indent 4 (inside function body).
        assert!(
            result.contains("    case catch"),
            "case should be at indent 4, got:\n{}",
            result
        );
        // Each clause should be at indent 8 (4 deeper than `case`).
        assert!(
            result.contains("\n        {ok, V}"),
            "first clause should be at indent 8, got:\n{}",
            result
        );
        assert!(
            result.contains("\n        Other ->"),
            "second clause should be at indent 8, got:\n{}",
            result
        );
        // `end` back at indent 4.
        assert!(
            result.contains("\n    end"),
            "end should be at indent 4, got:\n{}",
            result
        );
        // ?ERROR_MSG preserved
        assert!(
            result.contains("?ERROR_MSG("),
            "macro call should be preserved, got:\n{}",
            result
        );
    }

    #[test]
    fn macro_in_pattern_position() {
        let src = "-module(t).\n-export([f/1]).\n\
                   f(X) -> case X of ?OK -> good; _ -> bad end.\n";
        let result = format_source(src);
        assert!(
            result.contains("?OK ->"),
            "macro in pattern should be preserved, got:\n{}",
            result
        );
    }

    #[test]
    fn macro_formatting_is_idempotent() {
        let src = "-module(t).\n-export([f/2]).\n\
                   f(Socket, X) -> \
                   case catch foo(X) of \
                   {ok, V} -> V; \
                   Other -> ?LOG(\"err ~p\", [Other]), send(Socket, error), error \
                   end.\n";
        let first = format_source(src);
        let second = format_source(&first);
        assert_eq!(
            first, second,
            "formatting with macros should be idempotent.\nFirst:\n{}\nSecond:\n{}",
            first, second
        );
    }
}
