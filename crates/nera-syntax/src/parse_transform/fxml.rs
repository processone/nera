use super::{intern, operator_name, resolve, walk, walk_module, Rewrite};
use crate::ast::{
    AtomId, CallTarget, CatchClass, CharLiteral, Expr, FunRefTarget, Guard, Module, Pattern,
    TupleStep, UnaryOp,
};
use crate::lexer::Lexer;
use crate::parser::pattern_span;
use crate::parser::Parser;
use crate::preproc::{ExpansionSpans, PreprocessedTokens};
use crate::span::Span;
use crate::token::Token;
use string_interner::DefaultStringInterner;

/// Replace each `ast__mark_/1` call by its quoted argument.
///
/// The module's own tree cannot tell two uses of a macro apart: both hold the
/// spans of the macro's definition. So quote a second tree, parsed from the
/// respelled tokens, and put its quotes in the module in the order of the walk.
pub(super) fn apply(
    module: &mut Module,
    atoms: &mut DefaultStringInterner,
    (source, tokens): (String, PreprocessedTokens),
    location: &dyn Fn(Span) -> (usize, usize),
) {
    let marker = intern(atoms, "ast__mark_");
    let origins = tokens.expansions.clone();
    let mut parser = Parser::with_preprocessed(&source, tokens, std::mem::take(atoms));
    let mut respelled = parser.parse_module().module;
    *atoms = parser.into_interner();
    let mut markers = Markers {
        fxml: Fxml {
            atoms,
            source: &source,
            location: &|span| location(origins.origin(span)),
        },
        origins: &origins,
        marker,
        quotes: Vec::new(),
    };
    walk_module(&mut markers, &mut respelled);
    let quotes = markers.quotes.into_iter();
    walk_module(&mut Replace { marker, quotes }, module);
}

fn marker_argument(expr: &Expr, marker: AtomId) -> Option<&Expr> {
    match expr {
        Expr::Call(CallTarget::Local(name, _), args, _) if *name == marker => match &args[..] {
            [argument] => Some(argument),
            _ => None,
        },
        _ => None,
    }
}

/// Collects the quote of each marker, or `None` for one that cannot be quoted
/// and whose argument is walked instead.
struct Markers<'a> {
    fxml: Fxml<'a>,
    origins: &'a ExpansionSpans,
    marker: AtomId,
    quotes: Vec<Option<Expr>>,
}

impl Rewrite for Markers<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        let Some(argument) = marker_argument(expr, self.marker) else {
            return false;
        };
        let mut quoted = self.fxml.expression(argument);
        if let Some(quoted) = &mut quoted {
            walk(&mut Relocate(self.origins), quoted);
        }
        let done = quoted.is_some();
        self.quotes.push(quoted);
        done
    }
}

struct Replace<I> {
    marker: AtomId,
    quotes: I,
}

impl<I: Iterator<Item = Option<Expr>>> Rewrite for Replace<I> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        if marker_argument(expr, self.marker).is_none() {
            return false;
        }
        let Some(quoted) = self.quotes.next().flatten() else {
            return false;
        };
        *expr = quoted;
        true
    }
}

/// Moves a quoted term's spans from the respelled text back to the module.
struct Relocate<'a>(&'a ExpansionSpans);

impl Rewrite for Relocate<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        match expr {
            Expr::Integer(_, span)
            | Expr::BigInteger(_, span)
            | Expr::Float(_, span)
            | Expr::Atom(_, span)
            | Expr::String(_, span)
            | Expr::Nil(span)
            | Expr::Tuple(_, span)
            | Expr::Cons(_, _, span) => {
                *span = self.0.origin(*span);
                false
            }
            // Antiquoted code has spans in its own text.
            _ => true,
        }
    }
}

struct Fxml<'a> {
    atoms: &'a mut DefaultStringInterner,
    source: &'a str,
    location: &'a dyn Fn(Span) -> (usize, usize),
}

impl Fxml<'_> {
    fn atom(&mut self, name: &str, span: Span) -> Expr {
        Expr::Atom(intern(self.atoms, name), span)
    }

    fn list(&self, values: Vec<Expr>, span: Span) -> Expr {
        values
            .into_iter()
            .rev()
            .fold(Expr::Nil(span), |tail, item| {
                Expr::Cons(item.into(), tail.into(), span)
            })
    }

    fn position(&self, source: Span, output: Span) -> Expr {
        let (line, column) = (self.location)(source);
        Expr::tuple(
            vec![
                Expr::Integer(line as i64, output),
                Expr::Integer(column as i64, output),
            ],
            output,
        )
    }

    fn primitive(&mut self, kind: &str, value: Expr, source: Span) -> Expr {
        let tag = self.atom(kind, source);
        let position = self.position(source, source);
        Expr::tuple(vec![tag, position, value], source)
    }

    fn tree_at(&mut self, kind: &str, data: Expr, source: Span, position: Expr) -> Expr {
        let tree = self.atom("tree", source);
        let kind = self.atom(kind, source);
        let attr = self.atom("attr", source);
        let none = self.atom("none", source);
        let attrs = Expr::tuple(vec![attr, position, Expr::Nil(source), none], source);
        Expr::tuple(vec![tree, kind, attrs, data], source)
    }

    fn tree(&mut self, kind: &str, data: Expr, source: Span, anchor: Span) -> Expr {
        let position = self.position(anchor, source);
        self.tree_at(kind, data, source, position)
    }

    fn remote(&mut self, module: &Expr, function: &Expr, span: Span, anchor: Span) -> Option<Expr> {
        let module = self.expression(module)?;
        let function = self.expression(function)?;
        let tag = self.atom("module_qualifier", span);
        let data = Expr::tuple(vec![tag, module, function], span);
        Some(self.tree("module_qualifier", data, span, anchor))
    }

    fn qualifier(&mut self, qualifier: &crate::ast::LcQualifier) -> Option<Expr> {
        use crate::ast::{LcQualifier, ListGeneratorMode};
        let (pattern, source, span, kind) = match qualifier {
            LcQualifier::Generator(pattern, source, generator) => (
                pattern,
                &**source,
                generator.span,
                match generator.mode {
                    ListGeneratorMode::Relaxed => "generator",
                    ListGeneratorMode::Strict => "strict_generator",
                },
            ),
            LcQualifier::BinGenerator(pattern, source, span) => {
                (pattern, &**source, *span, "binary_generator")
            }
            LcQualifier::Filter(expression, _) => return self.expression(expression),
            LcQualifier::MapGenerator {
                key,
                value,
                source,
                generator,
            } => {
                let span = generator.span;
                let field_start = pattern_span(key).end;
                let between = self.source.get(field_start..pattern_span(value).start)?;
                let field_anchor = Lexer::new(between)
                    .filter_map(Result::ok)
                    .find(|(token, _)| *token == Token::ColonEq)?
                    .1;
                let field_anchor = Span::new(
                    field_start + field_anchor.start,
                    field_start + field_anchor.end,
                );
                let text = self.source.get(span.start..source.span().start)?;
                let anchor = Lexer::new(text)
                    .filter_map(Result::ok)
                    .filter(|(token, _)| matches!(token, Token::LArrow | Token::StrictLArrow))
                    .last()?
                    .1;
                let anchor = Span::new(span.start + anchor.start, span.start + anchor.end);
                let key = self.pattern(key)?;
                let value = self.pattern(value)?;
                let field_tag = self.atom("map_field_exact", span);
                let field_data = Expr::tuple(vec![field_tag, key, value], span);
                let field = self.tree("map_field_exact", field_data, span, field_anchor);
                let source = self.expression(source)?;
                let kind = match generator.mode {
                    ListGeneratorMode::Relaxed => "map_generator",
                    ListGeneratorMode::Strict => "strict_map_generator",
                };
                let tag = self.atom(kind, span);
                let data = Expr::tuple(vec![tag, field, source], span);
                return Some(self.tree(kind, data, span, anchor));
            }
        };
        let text = self.source.get(span.start..source.span().start)?;
        let anchor = Lexer::new(text)
            .filter_map(Result::ok)
            .filter(|(token, _)| {
                matches!(
                    token,
                    Token::LArrow | Token::StrictLArrow | Token::BinLArrow
                )
            })
            .last()?
            .1;
        let anchor = Span::new(span.start + anchor.start, span.start + anchor.end);
        let pattern = self.pattern(pattern)?;
        let source = self.expression(source)?;
        let tag = self.atom(kind, span);
        let data = Expr::tuple(vec![tag, pattern, source], span);
        Some(self.tree(kind, data, span, anchor))
    }

    fn record_field(
        &mut self,
        name: Option<AtomId>,
        name_span: Span,
        value: Expr,
        span: Span,
    ) -> Expr {
        let name = match name {
            Some(name) => self.primitive("atom", Expr::Atom(name, name_span), name_span),
            None => {
                let wildcard = self.atom("_", name_span);
                self.primitive("var", wildcard, name_span)
            }
        };
        let tag = self.atom("record_field", span);
        let data = Expr::tuple(vec![tag, name, value], span);
        self.tree("record_field", data, span, name_span)
    }

    fn record_expr(
        &mut self,
        base: Option<Expr>,
        name: AtomId,
        fields: Vec<Expr>,
        span: Span,
        anchor: Span,
    ) -> Expr {
        let base = base.unwrap_or_else(|| self.atom("none", span));
        let record = self.tree("atom", Expr::Atom(name, span), span, anchor);
        let fields = self.list(fields, span);
        let tag = self.atom("record_expr", span);
        let data = Expr::tuple(vec![tag, base, record, fields], span);
        self.tree("record_expr", data, span, anchor)
    }

    fn record_anchor(&self, base: &Expr, span: Span) -> Option<Span> {
        let start = base.span().end;
        let text = self.source.get(start..span.end)?;
        let anchor = Lexer::new(text)
            .filter_map(Result::ok)
            .find(|(token, _)| *token == Token::Hash)?
            .1;
        Some(Span::new(start + anchor.start, start + anchor.end))
    }

    fn binary_field(
        &mut self,
        mut value: Expr,
        size: Option<&Expr>,
        spec: &crate::ast::BinSegmentType,
        span: Span,
        value_span: Span,
    ) -> Option<Expr> {
        use crate::ast::{BinSegmentKind, BinSpecifier};
        if let Some(size) = size {
            let size = self.expression(size)?;
            let tag = self.atom("size_qualifier", span);
            let data = Expr::tuple(vec![tag, value, size], span);
            value = self.tree_at("size_qualifier", data, span, Expr::Integer(0, span));
        }
        let written = spec
            .specifiers_span
            .and_then(|at| self.source.get(at.start..at.end));
        let names: Vec<_> = written
            .into_iter()
            .flat_map(|text| {
                Lexer::new(text)
                    .filter_map(Result::ok)
                    .filter_map(move |(token, at)| {
                        matches!(token, Token::Atom | Token::QuotedAtom)
                            .then(|| text[at.start..at.end].trim_matches('\''))
                    })
            })
            .collect();
        let mut types = Vec::new();
        for (index, item) in spec.specifiers.iter().enumerate() {
            let name = match item {
                BinSpecifier::Type(BinSegmentKind::Integer) => "integer",
                BinSpecifier::Type(BinSegmentKind::Float) => "float",
                BinSpecifier::Type(BinSegmentKind::Binary) => "binary",
                BinSpecifier::Type(BinSegmentKind::Bitstring) => *names.get(index)?,
                BinSpecifier::Type(BinSegmentKind::Utf8) => "utf8",
                BinSpecifier::Type(BinSegmentKind::Utf16) => "utf16",
                BinSpecifier::Type(BinSegmentKind::Utf32) => "utf32",
                BinSpecifier::Bytes => "bytes",
                BinSpecifier::Signedness(crate::ast::Signedness::Signed) => "signed",
                BinSpecifier::Signedness(crate::ast::Signedness::Unsigned) => "unsigned",
                BinSpecifier::Endianness(crate::ast::Endianness::Big) => "big",
                BinSpecifier::Endianness(crate::ast::Endianness::Little) => "little",
                BinSpecifier::Endianness(crate::ast::Endianness::Native) => "native",
                BinSpecifier::Unit(unit) => {
                    let unit_atom = self.atom("unit", span);
                    let unit_atom = self.tree_at("atom", unit_atom, span, Expr::Integer(0, span));
                    let unit_value = self.tree_at(
                        "integer",
                        Expr::Integer(*unit as i64, span),
                        span,
                        Expr::Integer(0, span),
                    );
                    let tag = self.atom("size_qualifier", span);
                    let data = Expr::tuple(vec![tag, unit_atom, unit_value], span);
                    types.push(self.tree("size_qualifier", data, span, value_span));
                    continue;
                }
            };
            let atom = self.atom(name, span);
            types.push(self.tree("atom", atom, span, value_span));
        }
        let types = self.list(types, span);
        let tag = self.atom("binary_field", span);
        let data = Expr::tuple(vec![tag, value, types], span);
        Some(self.tree("binary_field", data, span, value_span))
    }

    fn operator_between(
        &self,
        start: usize,
        end: usize,
        accept: &[Token],
    ) -> Option<(Token, Span)> {
        let (token, at) = Lexer::new(self.source.get(start..end)?)
            .filter_map(Result::ok)
            .find(|(token, _)| accept.contains(token))?;
        Some((token, Span::new(start + at.start, start + at.end)))
    }

    // erl_syntax:is_leaf/1 counts an empty tuple and an empty map without a
    // base as leaves, so erl_syntax_lib:map keeps their erl_parse forms
    // instead of rebuilding them as trees.
    fn tuple(&mut self, values: Vec<Expr>, span: Span) -> Expr {
        if values.is_empty() {
            return self.primitive("tuple", Expr::Nil(span), span);
        }
        let values = self.list(values, span);
        self.tree("tuple", values, span, span)
    }

    fn map_expr(
        &mut self,
        base: Option<Expr>,
        fields: Vec<Expr>,
        span: Span,
        anchor: Span,
    ) -> Expr {
        if base.is_none() && fields.is_empty() {
            return self.primitive("map", Expr::Nil(span), span);
        }
        let base = base.unwrap_or_else(|| self.atom("none", span));
        let fields = self.list(fields, span);
        let tag = self.atom("map_expr", span);
        let data = Expr::tuple(vec![tag, base, fields], span);
        self.tree("map_expr", data, span, anchor)
    }

    fn infix(&mut self, name: &str, left: Expr, right: Expr, span: Span, anchor: Span) -> Expr {
        let operator = self.atom(name, span);
        let operator = self.tree("operator", operator, span, anchor);
        let tag = self.atom("infix_expr", span);
        let data = Expr::tuple(vec![tag, operator, left, right], span);
        self.tree("infix_expr", data, span, anchor)
    }

    fn arity_qualifier(&mut self, name: Expr, arity: Expr, span: Span) -> Expr {
        let tag = self.atom("arity_qualifier", span);
        let data = Expr::tuple(vec![tag, name, arity], span);
        self.tree_at("arity_qualifier", data, span, Expr::Integer(0, span))
    }

    fn map_field(
        &mut self,
        key: &Expr,
        value: &Expr,
        kind: &str,
        span: Span,
        anchor: Span,
    ) -> Option<Expr> {
        let key = self.expression(key)?;
        let value = self.expression(value)?;
        Some(self.quoted_map_field(key, value, kind, span, anchor))
    }

    fn quoted_map_field(
        &mut self,
        key: Expr,
        value: Expr,
        kind: &str,
        span: Span,
        anchor: Span,
    ) -> Expr {
        let tag = self.atom(kind, span);
        let data = Expr::tuple(vec![tag, key, value], span);
        self.tree(kind, data, span, anchor)
    }

    fn character(&mut self, literal: &CharLiteral, span: Span) -> Expr {
        let value = self.primitive(
            "char",
            Expr::Integer(literal.codepoint, span),
            literal.annotation,
        );
        literal.signs.iter().fold(value, |value, &(op, anchor)| {
            self.prefix(op, value, span, anchor)
        })
    }

    fn prefix(&mut self, op: UnaryOp, value: Expr, span: Span, anchor: Span) -> Expr {
        let name = match op {
            UnaryOp::Pos => "+",
            UnaryOp::Neg => "-",
            UnaryOp::Not => "not",
            UnaryOp::Bnot => "bnot",
        };
        let operator = self.atom(name, span);
        let operator = self.tree("operator", operator, span, anchor);
        let tag = self.atom("prefix_expr", span);
        let data = Expr::tuple(vec![tag, operator, value], span);
        self.tree("prefix_expr", data, span, anchor)
    }

    fn number(&mut self, literal: &Expr, kind: &str, folded: Expr) -> Expr {
        match self.signed_number(literal, kind) {
            Some(quoted) => quoted,
            None => self.primitive(kind, folded, literal.span()),
        }
    }

    // erl_parse keeps each sign written before a number as a prefix operator
    // over the unsigned number, but the parser folds the signs into the
    // literal's value and widens its span over them. Read them back from that
    // span. A span that holds anything else, such as `?FUNCTION_ARITY`, gives
    // None and the folded leaf.
    fn signed_number(&mut self, literal: &Expr, kind: &str) -> Option<Expr> {
        let span = literal.span();
        let absolute = |at: Span| Span::new(span.start + at.start, span.start + at.end);
        let tokens = Lexer::new(self.source.get(span.start..span.end)?)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let mut signs = Vec::new();
        let mut open = 0;
        let mut tokens = tokens.into_iter();
        let (number, at) = loop {
            match tokens.next()? {
                (Token::Plus, at) => signs.push((UnaryOp::Pos, absolute(at))),
                (Token::Minus, at) => signs.push((UnaryOp::Neg, absolute(at))),
                (Token::LParen, _) => open += 1,
                written => break written,
            }
        };
        let closing: Vec<_> = tokens.collect();
        if signs.is_empty()
            || closing.len() != open
            || closing.iter().any(|(token, _)| *token != Token::RParen)
        {
            return None;
        }
        let negative = signs.iter().filter(|(op, _)| *op == UnaryOp::Neg).count() % 2 == 1;
        let at = absolute(at);
        let unsigned = match (number, literal) {
            (Token::Integer(n), Expr::Integer(value, _))
                if (if negative { -n } else { n }) == *value =>
            {
                Expr::Integer(n, at)
            }
            (Token::BigInteger(digits), _) => {
                let signed = if negative {
                    format!("-{digits}")
                } else {
                    digits.clone()
                };
                let same = match literal {
                    Expr::Integer(value, _) => signed.parse() == Ok(*value),
                    Expr::BigInteger(value, _) => *value == signed,
                    _ => false,
                };
                if !same {
                    return None;
                }
                Expr::BigInteger(digits, at)
            }
            (Token::Float(f), Expr::Float(value, _))
                if (if negative { -f } else { f }).to_bits() == value.to_bits() =>
            {
                Expr::Float(f, at)
            }
            _ => return None,
        };
        let value = self.primitive(kind, unsigned, at);
        Some(signs.into_iter().rev().fold(value, |value, (op, anchor)| {
            self.prefix(op, value, span, anchor)
        }))
    }

    fn pattern(&mut self, pattern: &Pattern) -> Option<Expr> {
        let span = pattern_span(pattern);
        match pattern {
            Pattern::Wildcard(_) => {
                let wildcard = self.atom("_", span);
                Some(self.primitive("var", wildcard, span))
            }
            Pattern::Variable(id, _) => Some(self.primitive("var", Expr::Atom(*id, span), span)),
            Pattern::Atom(id, _) => self.expression(&Expr::Atom(*id, span)),
            Pattern::Arithmetic(arithmetic) => self.operator_tree(&arithmetic.expression),
            Pattern::Integer(value, _) => self.expression(&Expr::Integer(*value, span)),
            Pattern::Char(literal, _) => Some(self.character(literal, span)),
            Pattern::BigInteger(value, _) => {
                self.expression(&Expr::BigInteger(value.clone(), span))
            }
            Pattern::Float(value, _) => self.expression(&Expr::Float(*value, span)),
            Pattern::String(value, _) => self.expression(&Expr::String(value.clone(), span)),
            Pattern::Nil(_) => self.expression(&Expr::Nil(span)),
            Pattern::Tuple(items, _) => {
                let values = items
                    .iter()
                    .map(|item| self.pattern(item))
                    .collect::<Option<Vec<_>>>()?;
                Some(self.tuple(values, span))
            }
            Pattern::Cons(_, _, _) => {
                let mut values = Vec::new();
                let mut tail = pattern;
                while let Pattern::Cons(head, next, _) = tail {
                    values.push(self.pattern(head)?);
                    tail = next;
                }
                let suffix = if matches!(tail, Pattern::Nil(_)) {
                    self.atom("none", span)
                } else {
                    self.pattern(tail)?
                };
                let values = self.list(values, span);
                let tag = self.atom("list", span);
                let data = Expr::tuple(vec![tag, values, suffix], span);
                Some(self.tree("list", data, span, span))
            }
            Pattern::Match(left, right, _) => {
                let left = self.pattern(left)?;
                let right = self.pattern(right)?;
                let tag = self.atom("match_expr", span);
                let data = Expr::tuple(vec![tag, left, right], span);
                Some(self.tree("match_expr", data, span, span))
            }
            Pattern::Map(fields, _) => {
                let mut quoted = Vec::new();
                for field in fields {
                    let value_start = pattern_span(&field.value).start;
                    let (token, anchor) = self.operator_between(
                        field.key.span().end,
                        value_start,
                        &[Token::ColonEq, Token::FatArrow],
                    )?;
                    let kind = if token == Token::ColonEq {
                        "map_field_exact"
                    } else {
                        "map_field_assoc"
                    };
                    let key = self.expression(&field.key)?;
                    let value = self.pattern(&field.value)?;
                    quoted.push(self.quoted_map_field(key, value, kind, field.span, anchor));
                }
                Some(self.map_expr(None, quoted, span, span))
            }
            Pattern::Concat(..) => {
                let mut prefixes = Vec::new();
                let mut rest = pattern;
                while let Pattern::Concat(left, right, _) = rest {
                    let (_, anchor) = self.operator_between(
                        pattern_span(left).end,
                        pattern_span(right).start,
                        &[Token::PlusPlus],
                    )?;
                    prefixes.push((self.pattern(left)?, pattern_span(rest), anchor));
                    rest = right;
                }
                let tail = self.pattern(rest)?;
                Some(
                    prefixes
                        .into_iter()
                        .rev()
                        .fold(tail, |right, (left, span, anchor)| {
                            self.infix("++", left, right, span, anchor)
                        }),
                )
            }
            Pattern::Record {
                record_name,
                fields,
                ..
            } => {
                let mut quoted = Vec::new();
                for field in fields {
                    let value = self.pattern(&field.pattern)?;
                    quoted.push(self.record_field(
                        field.field_name,
                        field.field_name_span,
                        value,
                        field.span,
                    ));
                }
                Some(self.record_expr(None, *record_name, quoted, span, span))
            }
            Pattern::Binary(segments, _) => {
                let mut fields = Vec::new();
                for segment in segments {
                    let value = self.pattern(&segment.value)?;
                    fields.push(self.binary_field(
                        value,
                        segment.size.as_deref(),
                        &segment.type_spec,
                        segment.span,
                        Self::pattern_anchor(&segment.value, pattern_span(&segment.value)),
                    )?);
                }
                let fields = self.list(fields, span);
                Some(self.tree("binary", fields, span, span))
            }
            _ => None,
        }
    }

    fn pattern_anchor(pattern: &Pattern, fallback: Span) -> Span {
        match pattern {
            Pattern::Arithmetic(arithmetic) => arithmetic.first,
            _ => fallback,
        }
    }

    fn single_pattern_clause(
        &mut self,
        pattern: &Pattern,
        guard: &Option<Guard>,
        body: &[Expr],
        span: Span,
    ) -> Option<Expr> {
        let anchor = Self::pattern_anchor(pattern, span);
        let pattern = self.pattern(pattern)?;
        self.quoted_clause(vec![pattern], guard, body, span, anchor)
    }

    fn clause(
        &mut self,
        patterns: &[Pattern],
        guard: &Option<crate::ast::Guard>,
        body: &[Expr],
        span: Span,
    ) -> Option<Expr> {
        let patterns = patterns
            .iter()
            .map(|pattern| self.pattern(pattern))
            .collect::<Option<Vec<_>>>()?;
        self.quoted_clause(patterns, guard, body, span, span)
    }

    fn quoted_clause(
        &mut self,
        patterns: Vec<Expr>,
        guard: &Option<crate::ast::Guard>,
        body: &[Expr],
        span: Span,
        anchor: Span,
    ) -> Option<Expr> {
        let guard = match guard {
            Some(guard) => self.guard(guard, span)?,
            None => self.atom("none", span),
        };
        let patterns = self.list(patterns, span);
        let body = body
            .iter()
            .map(|expr| self.expression(expr))
            .collect::<Option<Vec<_>>>()?;
        let body = self.list(body, span);
        let tag = self.atom("clause", span);
        let data = Expr::tuple(vec![tag, patterns, guard, body], span);
        Some(self.tree("clause", data, span, anchor))
    }

    fn guard(&mut self, guard: &Guard, span: Span) -> Option<Expr> {
        let alternatives: Vec<&Guard> = match guard {
            Guard::Disjunction(alternatives) => alternatives.iter().collect(),
            other => vec![other],
        };
        let mut conjunctions = Vec::new();
        for alternative in alternatives {
            let tests: Vec<&Expr> = match alternative {
                Guard::Test(test) => vec![test],
                Guard::Conjunction(tests) => tests.iter().collect(),
                Guard::Disjunction(_) => return None,
            };
            let tests = tests
                .into_iter()
                .map(|test| self.expression(test))
                .collect::<Option<Vec<_>>>()?;
            let tests = self.list(tests, span);
            conjunctions.push(self.tree_at("conjunction", tests, span, Expr::Integer(0, span)));
        }
        let conjunctions = self.list(conjunctions, span);
        Some(self.tree_at("disjunction", conjunctions, span, Expr::Integer(0, span)))
    }

    fn catch_clause(&mut self, clause: &crate::ast::CatchClause) -> Option<Expr> {
        let span = clause.span;
        if matches!(clause.class, CatchClass::Throw) {
            let pattern = Self::pattern_anchor(&clause.pattern, pattern_span(&clause.pattern));
            let prefix = self.source.get(span.start..pattern.start)?;
            let explicit = Lexer::new(prefix)
                .filter_map(Result::ok)
                .any(|(token, _)| token == Token::Colon);
            if !explicit {
                return self.single_pattern_clause(
                    &clause.pattern,
                    &clause.guard,
                    &clause.body,
                    span,
                );
            }
        }
        let class = match &clause.class {
            CatchClass::Variable(name, at) => self.primitive("var", Expr::Atom(*name, *at), *at),
            CatchClass::OtherAtom(name, at) => self.primitive("atom", Expr::Atom(*name, *at), *at),
            other => {
                let name = match other {
                    CatchClass::Throw => "throw",
                    CatchClass::Error => "error",
                    CatchClass::Exit => "exit",
                    _ => return None,
                };
                let atom = self.atom(name, span);
                self.primitive("atom", atom, span)
            }
        };
        let reason = self.pattern(&clause.pattern)?;
        let stack = match &clause.stacktrace {
            Some(pattern) => self.pattern(pattern)?,
            None => self.pattern(&Pattern::Wildcard(pattern_span(&clause.pattern)))?,
        };
        let tag = self.atom("class_qualifier", span);
        let data = Expr::tuple(vec![tag, class, reason, stack], span);
        let qualifier = self.tree_at("class_qualifier", data, span, Expr::Integer(0, span));
        self.quoted_clause(vec![qualifier], &clause.guard, &clause.body, span, span)
    }

    fn expression(&mut self, expr: &Expr) -> Option<Expr> {
        let span = expr.span();
        match expr {
            Expr::Integer(value, _) => {
                Some(self.number(expr, "integer", Expr::Integer(*value, span)))
            }
            Expr::Char(literal, _) => Some(self.character(literal, span)),
            Expr::BigInteger(value, _) => {
                Some(self.number(expr, "integer", Expr::BigInteger(value.clone(), span)))
            }
            Expr::Float(value, _) => Some(self.number(expr, "float", Expr::Float(*value, span))),
            Expr::String(value, _) => {
                Some(self.primitive("string", Expr::String(value.clone(), span), span))
            }
            Expr::Variable(id, _) => Some(self.primitive("var", Expr::Atom(*id, span), span)),
            Expr::Atom(id, _) => {
                let name = resolve(self.atoms, *id)?.to_owned();
                if let Some(code) = name.strip_prefix('?') {
                    let source = format!("{code}.");
                    let mut parser = Parser::with_interner(&source, std::mem::take(self.atoms));
                    let parsed = parser.parse_single_expression().ok();
                    *self.atoms = parser.into_interner();
                    if let Some(expression) = parsed {
                        return Some(expression);
                    }
                }
                Some(self.primitive("atom", Expr::Atom(*id, span), span))
            }
            Expr::Nil(_) => {
                let tag = self.atom("nil", span);
                Some(Expr::tuple(vec![tag, self.position(span, span)], span))
            }
            Expr::Tuple(items, _) => items
                .try_fold(span, |step| match step {
                    TupleStep::Leaf(item) => self.expression(item).ok_or(()),
                    TupleStep::Build(values, span) => Ok(self.tuple(values, span)),
                })
                .ok(),
            Expr::Cons(_, _, _) => {
                let mut values = Vec::new();
                let mut tail = expr;
                while let Expr::Cons(head, next, _) = tail {
                    values.push(self.expression(head)?);
                    tail = next;
                }
                let suffix = if matches!(tail, Expr::Nil(_)) {
                    self.atom("none", span)
                } else {
                    self.expression(tail)?
                };
                let values = self.list(values, span);
                let tag = self.atom("list", span);
                let data = Expr::tuple(vec![tag, values, suffix], span);
                Some(self.tree("list", data, span, span))
            }
            Expr::MapComp(field, qualifiers, _) => {
                let kind = match field.op {
                    crate::ast::MapFieldOp::Assoc => "map_field_assoc",
                    crate::ast::MapFieldOp::Exact => "map_field_exact",
                };
                let body =
                    self.map_field(&field.key, &field.value, kind, field.span, field.op_span)?;
                let qualifiers = qualifiers
                    .iter()
                    .map(|q| self.qualifier(q))
                    .collect::<Option<Vec<_>>>()?;
                let qualifiers = self.list(qualifiers, span);
                let tag = self.atom("map_comp", span);
                let data = Expr::tuple(vec![tag, body, qualifiers], span);
                Some(self.tree("map_comp", data, span, span))
            }
            Expr::ListComp(body, qualifiers, _) | Expr::BinComp(body, qualifiers, _) => {
                let kind = if matches!(expr, Expr::ListComp(..)) {
                    "list_comp"
                } else {
                    "binary_comp"
                };
                let body = self.expression(body)?;
                let qualifiers = qualifiers
                    .iter()
                    .map(|q| self.qualifier(q))
                    .collect::<Option<Vec<_>>>()?;
                let qualifiers = self.list(qualifiers, span);
                let tag = self.atom(kind, span);
                let data = Expr::tuple(vec![tag, body, qualifiers], span);
                Some(self.tree(kind, data, span, span))
            }
            Expr::RecordCreate {
                record_name,
                fields,
                ..
            } => {
                let mut quoted = Vec::new();
                for field in fields {
                    let value = self.expression(&field.value)?;
                    quoted.push(self.record_field(
                        field.field_name,
                        field.field_name_span,
                        value,
                        field.span,
                    ));
                }
                Some(self.record_expr(None, *record_name, quoted, span, span))
            }
            Expr::RecordUpdate {
                base,
                record_name,
                fields,
                ..
            } => {
                let anchor = self.record_anchor(base, span)?;
                let base = self.expression(base)?;
                let mut quoted = Vec::new();
                for field in fields {
                    let value = self.expression(&field.value)?;
                    quoted.push(self.record_field(
                        field.field_name,
                        field.field_name_span,
                        value,
                        field.span,
                    ));
                }
                Some(self.record_expr(Some(base), *record_name, quoted, span, anchor))
            }
            Expr::RecordAccess {
                base,
                record_name,
                field_name,
                field_name_span,
                ..
            } => {
                let anchor = self.record_anchor(base, span)?;
                let base = self.expression(base)?;
                let record = self.tree("atom", Expr::Atom(*record_name, span), span, anchor);
                let field = self.primitive(
                    "atom",
                    Expr::Atom(*field_name, *field_name_span),
                    *field_name_span,
                );
                let tag = self.atom("record_access", span);
                let data = Expr::tuple(vec![tag, base, record, field], span);
                Some(self.tree("record_access", data, span, anchor))
            }
            Expr::RecordIndex {
                record_name,
                field_name,
                field_name_span,
                ..
            } => {
                let record = self.tree("atom", Expr::Atom(*record_name, span), span, span);
                let field = self.primitive(
                    "atom",
                    Expr::Atom(*field_name, *field_name_span),
                    *field_name_span,
                );
                let tag = self.atom("record_index_expr", span);
                let data = Expr::tuple(vec![tag, record, field], span);
                Some(self.tree("record_index_expr", data, span, span))
            }
            Expr::Map(fields, _) => {
                let mut quoted = Vec::new();
                for field in fields {
                    let kind = match field.op {
                        crate::ast::MapFieldOp::Assoc => "map_field_assoc",
                        crate::ast::MapFieldOp::Exact => "map_field_exact",
                    };
                    quoted.push(self.map_field(
                        &field.key,
                        &field.value,
                        kind,
                        field.span,
                        field.op_span,
                    )?);
                }
                Some(self.map_expr(None, quoted, span, span))
            }
            Expr::MapUpdate(base, fields, operation) => {
                let base = self.expression(base)?;
                let mut quoted = Vec::new();
                for field in fields {
                    let kind = match field.op {
                        crate::ast::MapUpdateOp::Assoc => "map_field_assoc",
                        crate::ast::MapUpdateOp::Exact => "map_field_exact",
                    };
                    let start = field.key.span().end;
                    let between = self.source.get(start..field.value.span().start)?;
                    let token = Lexer::new(between)
                        .filter_map(Result::ok)
                        .find(|(token, _)| matches!(token, Token::FatArrow | Token::ColonEq))?
                        .1;
                    let anchor = Span::new(start + token.start, start + token.end);
                    quoted.push(self.map_field(
                        &field.key,
                        &field.value,
                        kind,
                        field.span,
                        anchor,
                    )?);
                }
                Some(self.map_expr(Some(base), quoted, span, operation.anchor))
            }
            Expr::UnaryOp(op, value, operation) => {
                let value = self.expression(value)?;
                Some(self.prefix(*op, value, span, operation.anchor))
            }
            Expr::Catch(value, _) => {
                let value = self.expression(value)?;
                Some(self.tree("catch_expr", value, span, span))
            }
            Expr::Block(values, _) => {
                let values = values
                    .iter()
                    .map(|value| self.expression(value))
                    .collect::<Option<Vec<_>>>()?;
                let values = self.list(values, span);
                Some(self.tree("block_expr", values, span, span))
            }
            Expr::Send(left, right, operation) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                Some(self.infix("!", left, right, span, operation.anchor))
            }
            Expr::Try {
                body,
                of_clauses,
                catch_clauses,
                after_body,
                ..
            } => {
                let body = body
                    .iter()
                    .map(|expr| self.expression(expr))
                    .collect::<Option<Vec<_>>>()?;
                let body = self.list(body, span);
                let of = of_clauses
                    .iter()
                    .map(|clause| {
                        self.single_pattern_clause(
                            &clause.pattern,
                            &clause.guard,
                            &clause.body,
                            clause.span,
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                let of = self.list(of, span);
                let catches = catch_clauses
                    .iter()
                    .map(|clause| self.catch_clause(clause))
                    .collect::<Option<Vec<_>>>()?;
                let catches = self.list(catches, span);
                let after = after_body
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .map(|expr| self.expression(expr))
                    .collect::<Option<Vec<_>>>()?;
                let after = self.list(after, span);
                let tag = self.atom("try_expr", span);
                let data = Expr::tuple(vec![tag, body, of, catches, after], span);
                Some(self.tree("try_expr", data, span, span))
            }
            Expr::Maybe {
                body, else_clauses, ..
            } => {
                let mut quoted = Vec::new();
                for item in body {
                    let value = match item {
                        crate::ast::MaybeExpr::Expr(expr) => self.expression(expr)?,
                        crate::ast::MaybeExpr::CondMatch(pattern, value, item_span) => {
                            let start = pattern_span(pattern).end;
                            let between = self.source.get(start..value.span().start)?;
                            let op = Lexer::new(between)
                                .filter_map(Result::ok)
                                .find(|(token, _)| *token == Token::MaybeMatch)?
                                .1;
                            let anchor = Span::new(start + op.start, start + op.end);
                            let pattern = self.pattern(pattern)?;
                            let value = self.expression(value)?;
                            let tag = self.atom("maybe_match_expr", *item_span);
                            let data = Expr::tuple(vec![tag, pattern, value], *item_span);
                            self.tree("maybe_match_expr", data, *item_span, anchor)
                        }
                    };
                    quoted.push(value);
                }
                let quoted = self.list(quoted, span);
                let otherwise = if let Some(first) = else_clauses.first() {
                    let prefix = self.source.get(span.start..first.span.start)?;
                    let keyword = Lexer::new(prefix)
                        .filter_map(Result::ok)
                        .filter(|(token, _)| *token == Token::KwElse)
                        .last()?
                        .1;
                    let anchor = Span::new(span.start + keyword.start, span.start + keyword.end);
                    let mut clauses = Vec::new();
                    for clause in else_clauses {
                        clauses.push(self.single_pattern_clause(
                            &clause.pattern,
                            &clause.guard,
                            &clause.body,
                            clause.span,
                        )?);
                    }
                    let clauses = self.list(clauses, span);
                    self.tree("else_expr", clauses, span, anchor)
                } else {
                    self.atom("none", span)
                };
                let tag = self.atom("maybe_expr", span);
                let data = Expr::tuple(vec![tag, quoted, otherwise], span);
                Some(self.tree("maybe_expr", data, span, span))
            }
            Expr::If(clauses, _) => {
                let clauses = clauses
                    .iter()
                    .map(|clause| {
                        self.quoted_clause(
                            vec![],
                            &Some(clause.guard.clone()),
                            &clause.body,
                            clause.span,
                            clause.span,
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                let clauses = self.list(clauses, span);
                Some(self.tree("if_expr", clauses, span, span))
            }
            Expr::Receive(clauses, after, _) => {
                let clauses = clauses
                    .iter()
                    .map(|clause| {
                        self.single_pattern_clause(
                            &clause.pattern,
                            &clause.guard,
                            &clause.body,
                            clause.span,
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                let clauses = self.list(clauses, span);
                let (timeout, body) = if let Some(after) = after {
                    let timeout = self.expression(&after.timeout)?;
                    let body = after
                        .body
                        .iter()
                        .map(|value| self.expression(value))
                        .collect::<Option<Vec<_>>>()?;
                    (timeout, self.list(body, span))
                } else {
                    (self.atom("none", span), Expr::Nil(span))
                };
                let tag = self.atom("receive_expr", span);
                let data = Expr::tuple(vec![tag, clauses, timeout, body], span);
                Some(self.tree("receive_expr", data, span, span))
            }
            Expr::Case(value, clauses, _) => {
                let value = self.expression(value)?;
                let clauses = clauses
                    .iter()
                    .map(|clause| {
                        self.single_pattern_clause(
                            &clause.pattern,
                            &clause.guard,
                            &clause.body,
                            clause.span,
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                let clauses = self.list(clauses, span);
                let tag = self.atom("case_expr", span);
                let data = Expr::tuple(vec![tag, value, clauses], span);
                Some(self.tree("case_expr", data, span, span))
            }
            Expr::Fun(Some(name), clauses, _) => {
                let mut quoted = Vec::new();
                for clause in clauses {
                    let text = self.source.get(span.start..clause.params_span.start)?;
                    let name_pos = Lexer::new(text)
                        .filter_map(Result::ok)
                        .filter(|(token, _)| matches!(token, Token::Variable))
                        .last()?
                        .1;
                    let anchor = Span::new(span.start + name_pos.start, span.start + name_pos.end);
                    quoted.push(self.clause(
                        &clause.patterns,
                        &clause.guard,
                        &clause.body,
                        anchor,
                    )?);
                }
                let name = self.tree("variable", Expr::Atom(*name, span), span, span);
                let clauses = self.list(quoted, span);
                let tag = self.atom("named_fun_expr", span);
                let data = Expr::tuple(vec![tag, name, clauses], span);
                Some(self.tree("named_fun_expr", data, span, span))
            }
            Expr::Fun(None, clauses, _) => {
                let clauses = clauses
                    .iter()
                    .map(|clause| {
                        self.clause(
                            &clause.patterns,
                            &clause.guard,
                            &clause.body,
                            clause.params_span,
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                let clauses = self.list(clauses, span);
                Some(self.tree("fun_expr", clauses, span, span))
            }
            Expr::FunRef(target, _) => {
                let qualifier = match target {
                    FunRefTarget::Local(name, arity) => {
                        let name = self.tree("atom", Expr::Atom(*name, span), span, span);
                        let arity =
                            self.tree("integer", Expr::Integer(*arity as i64, span), span, span);
                        self.arity_qualifier(name, arity, span)
                    }
                    FunRefTarget::Remote(module, function, arity) => {
                        let text = self.source.get(span.start..span.end)?;
                        let tokens: Vec<_> = Lexer::new(text)
                            .filter_map(Result::ok)
                            .filter(|(token, _)| !matches!(token, Token::Comment))
                            .collect();
                        let [(_, _), (_, module_span), (Token::Colon, _), (_, function_span), (Token::Slash, _), (_, arity_span)] =
                            &tokens[..]
                        else {
                            return None;
                        };
                        let absolute =
                            |at: &Span| Span::new(span.start + at.start, span.start + at.end);
                        let module = self.primitive(
                            "atom",
                            Expr::Atom(*module, absolute(module_span)),
                            absolute(module_span),
                        );
                        let function = self.primitive(
                            "atom",
                            Expr::Atom(*function, absolute(function_span)),
                            absolute(function_span),
                        );
                        let arity = self.primitive(
                            "integer",
                            Expr::Integer(*arity as i64, absolute(arity_span)),
                            absolute(arity_span),
                        );
                        let arity = self.arity_qualifier(function, arity, span);
                        let tag = self.atom("module_qualifier", span);
                        let data = Expr::tuple(vec![tag, module, arity], span);
                        self.tree_at("module_qualifier", data, span, Expr::Integer(0, span))
                    }
                    FunRefTarget::DynamicRemote(module, function, arity) => {
                        let module = self.expression(module)?;
                        let function = self.expression(function)?;
                        let arity = self.expression(arity)?;
                        let arity = self.arity_qualifier(function, arity, span);
                        let tag = self.atom("module_qualifier", span);
                        let data = Expr::tuple(vec![tag, module, arity], span);
                        self.tree_at("module_qualifier", data, span, Expr::Integer(0, span))
                    }
                };
                Some(self.tree("implicit_fun", qualifier, span, span))
            }
            Expr::Remote(module, function, operation) => {
                self.remote(module, function, span, operation.anchor)
            }
            Expr::Call(target, args, _) => {
                let callee = match target {
                    CallTarget::Local(name, name_span) => {
                        self.expression(&Expr::Atom(*name, *name_span))?
                    }
                    CallTarget::Variable(name, name_span) => {
                        self.expression(&Expr::Variable(*name, *name_span))?
                    }
                    CallTarget::Expr(expr) => self.expression(expr)?,
                    CallTarget::Remote(module, function) => {
                        let start = module.span().end;
                        let between = self.source.get(start..function.span().start)?;
                        let colon = Lexer::new(between)
                            .filter_map(Result::ok)
                            .filter(|(token, _)| *token == Token::Colon)
                            .last()?
                            .1;
                        let anchor = Span::new(start + colon.start, start + colon.end);
                        self.remote(module, function, span, anchor)?
                    }
                };
                let args = args
                    .iter()
                    .map(|arg| self.expression(arg))
                    .collect::<Option<Vec<_>>>()?;
                let args = self.list(args, span);
                let tag = self.atom("application", span);
                let data = Expr::tuple(vec![tag, callee, args], span);
                Some(self.tree("application", data, span, span))
            }
            Expr::BinOp(..) => self.operator_tree(expr),
            Expr::Match(pattern, value, _) => {
                let pattern = self.pattern(pattern)?;
                let value = self.expression(value)?;
                let tag = self.atom("match_expr", span);
                let data = Expr::tuple(vec![tag, pattern, value], span);
                Some(self.tree("match_expr", data, span, span))
            }
            Expr::Binary(segments, _) => {
                let mut fields = Vec::new();
                for segment in segments {
                    let value = self.expression(&segment.value)?;
                    fields.push(self.binary_field(
                        value,
                        segment.size.as_deref(),
                        &segment.type_spec,
                        segment.span,
                        segment.value.span(),
                    )?);
                }
                let fields = self.list(fields, span);
                Some(self.tree("binary", fields, span, span))
            }
            _ => None,
        }
    }

    /// Quote a tree of binary operators in the order recursive quoting would,
    /// each operand before its operator, without a stack frame per operator.
    fn operator_tree(&mut self, expr: &Expr) -> Option<Expr> {
        enum Step<'a> {
            Quote(&'a Expr),
            Combine(&'a Expr),
        }
        let mut pending = vec![Step::Quote(expr)];
        let mut quoted = Vec::new();
        while let Some(step) = pending.pop() {
            match step {
                Step::Quote(node @ Expr::BinOp(_, left, right, _)) => {
                    pending.extend([Step::Combine(node), Step::Quote(right), Step::Quote(left)])
                }
                Step::Quote(operand) => quoted.push(self.expression(operand)?),
                Step::Combine(node) => {
                    let Expr::BinOp(op, _, _, operation) = node else {
                        unreachable!("only operators are combined")
                    };
                    let right = quoted.pop()?;
                    let left = quoted.pop()?;
                    quoted.push(self.infix(
                        operator_name(*op),
                        left,
                        right,
                        node.span(),
                        operation.anchor,
                    ));
                }
            }
        }
        quoted.pop()
    }
}
