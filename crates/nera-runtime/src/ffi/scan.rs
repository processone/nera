//! Convert the shared Nera lexer output into OTP scanner tokens.

use super::helpers::{raise_badarg, with_ctx_heap};
use crate::atom_table::{global_atom_table, ATOM_TRUE};
use crate::bigint::{bigint_to_term, term_to_bigint};
use crate::io_value::IoValue;
use crate::process::ProcessContext;
use crate::term::{BoxedHeader, ErlTerm, BOXED_TUPLE};
use nera_lexer::token::Token;
use num_bigint::BigInt;

#[derive(Clone)]
struct Location {
    line: BigInt,
    column: Option<BigInt>,
}

impl Location {
    unsafe fn parse(term: ErlTerm) -> Option<Self> {
        if let Some(line) = term_to_bigint(term) {
            return (line >= BigInt::from(0)).then_some(Self { line, column: None });
        }
        let ptr = term.as_boxed_ptr()?;
        let header = BoxedHeader(*ptr);
        if header.subtype() != BOXED_TUPLE || header.arity() != 2 {
            return None;
        }
        let line = term_to_bigint(ErlTerm(*ptr.add(1)))?;
        let column = term_to_bigint(ErlTerm(*ptr.add(2)))?;
        (line >= BigInt::from(0) && column >= BigInt::from(1)).then_some(Self {
            line,
            column: Some(column),
        })
    }

    fn advance(&self, text: &str) -> Self {
        let mut next = self.clone();
        for character in text.chars() {
            if character == '\n' {
                next.line += 1;
                if next.column.is_some() {
                    next.column = Some(BigInt::from(1));
                }
            } else if let Some(column) = &mut next.column {
                *column += 1;
            }
        }
        next
    }

    fn term(&self, heap: &mut crate::heap::ProcessHeap) -> ErlTerm {
        let line = bigint_to_term(heap, self.line.clone());
        match &self.column {
            Some(column) => {
                let column = bigint_to_term(heap, column.clone());
                heap.alloc_tuple(&[line, column])
            }
            None => line,
        }
    }
}

fn reserved(word: &str) -> bool {
    matches!(
        word,
        "after"
            | "begin"
            | "case"
            | "try"
            | "cond"
            | "catch"
            | "andalso"
            | "orelse"
            | "end"
            | "fun"
            | "if"
            | "let"
            | "of"
            | "receive"
            | "when"
            | "bnot"
            | "not"
            | "div"
            | "rem"
            | "band"
            | "and"
            | "bor"
            | "bxor"
            | "bsl"
            | "bsr"
            | "or"
            | "xor"
            | "maybe"
            | "else"
    )
}

#[no_mangle]
pub unsafe extern "C" fn nera_rt_scan_erl_exprs(
    ctx: *mut ProcessContext,
    text: u64,
    location: u64,
    eof: u64,
) -> u64 {
    let text_term = ErlTerm(text);
    let Some(bytes) = text_term.binary_bytes_any() else {
        return raise_badarg(ctx);
    };
    let Ok(source) = std::str::from_utf8(bytes) else {
        return raise_badarg(ctx);
    };
    let Some(start) = Location::parse(ErlTerm(location)) else {
        return raise_badarg(ctx);
    };
    let end_of_file = ErlTerm(eof).as_atom_id() == Some(ATOM_TRUE);
    let atoms = global_atom_table();
    let lexed = nera_lexer::lex(source);
    if !end_of_file
        && (lexed.is_err()
            || !matches!(
                lexed.as_ref().ok().and_then(|v| v.last()),
                Some((Token::Dot, _))
            ))
    {
        return ErlTerm::atom(atoms.intern("more")).0;
    }
    with_ctx_heap(ctx, |heap| {
        let end = start.advance(source).term(heap);
        match lexed {
            Err(errors) => {
                let offset = errors.first().map_or(0, |(_, span)| span.start);
                let loc = start.advance(&source[..offset]).term(heap);
                let illegal = heap.alloc_tuple(&[
                    ErlTerm::atom(atoms.intern("illegal")),
                    ErlTerm::atom(atoms.intern("character")),
                ]);
                let detail =
                    heap.alloc_tuple(&[loc, ErlTerm::atom(atoms.intern("erl_scan")), illegal]);
                heap.alloc_tuple(&[ErlTerm::atom(atoms.intern("error")), detail, end])
            }
            Ok(tokens) if tokens.is_empty() => {
                heap.alloc_tuple(&[ErlTerm::atom(atoms.intern("eof")), end])
            }
            Ok(tokens)
                if tokens.iter().any(
                    |(token, _)| matches!(token, Token::Float(value) if !value.is_finite()),
                ) =>
            {
                let (_, span) = tokens
                    .iter()
                    .find(|(token, _)| matches!(token, Token::Float(value) if !value.is_finite()))
                    .unwrap();
                let error_location = start.advance(&source[..span.start]).term(heap);
                let error_end = start.advance(&source[..span.end]).term(heap);
                let illegal = heap.alloc_tuple(&[
                    ErlTerm::atom(atoms.intern("illegal")),
                    ErlTerm::atom(atoms.intern("float")),
                ]);
                let detail = heap.alloc_tuple(&[
                    error_location,
                    ErlTerm::atom(atoms.intern("erl_scan")),
                    illegal,
                ]);
                heap.alloc_tuple(&[ErlTerm::atom(atoms.intern("error")), detail, error_end])
            }
            Ok(tokens) => {
                let mut out = Vec::with_capacity(tokens.len());
                let mut cursor = 0;
                let mut position = start.clone();
                for (token, span) in tokens {
                    position = position.advance(&source[cursor..span.start]);
                    let loc = position.term(heap);
                    let raw = &source[span.start..span.end];
                    position = position.advance(raw);
                    cursor = span.end;
                    let category;
                    let value = match token {
                        token @ (Token::Integer(value) | Token::Char(value)) => {
                            category = if matches!(token, Token::Char(_)) {
                                "char"
                            } else {
                                "integer"
                            };
                            Some(bigint_to_term(heap, BigInt::from(value)))
                        }
                        Token::BigInteger(value) => {
                            category = "integer";
                            Some(bigint_to_term(
                                heap,
                                BigInt::parse_bytes(value.as_bytes(), 10)
                                    .expect("lexer emitted decimal digits"),
                            ))
                        }
                        Token::Float(value) => {
                            category = "float";
                            Some(heap.alloc_float(value))
                        }
                        Token::Variable => {
                            category = "var";
                            Some(ErlTerm::atom(atoms.intern(raw)))
                        }
                        Token::QuotedAtom => {
                            category = "atom";
                            Some(ErlTerm::atom(atoms.intern(&nera_lexer::escape::unescape(
                                &raw[1..raw.len() - 1],
                            ))))
                        }
                        Token::String => {
                            category = "string";
                            Some(
                                IoValue::Text(nera_lexer::escape::unescape(&raw[1..raw.len() - 1]))
                                    .into_term(heap),
                            )
                        }
                        Token::TripleString => {
                            category = "string";
                            Some(
                                IoValue::Text(nera_lexer::escape::triple_quoted(raw))
                                    .into_term(heap),
                            )
                        }
                        Token::Dot => {
                            category = if source[span.end..]
                                .chars()
                                .next()
                                .is_none_or(|next| next.is_whitespace() || next == '%')
                            {
                                "dot"
                            } else {
                                "."
                            };
                            None
                        }
                        _ if raw.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                            && !reserved(raw) =>
                        {
                            category = "atom";
                            Some(ErlTerm::atom(atoms.intern(raw)))
                        }
                        _ => {
                            category = raw;
                            None
                        }
                    };
                    let kind = ErlTerm::atom(atoms.intern(category));
                    let result = match value {
                        Some(value) => heap.alloc_tuple(&[kind, loc, value]),
                        None => heap.alloc_tuple(&[kind, loc]),
                    };
                    out.push(result);
                }
                let out = heap.alloc_list_from_slice(&out);
                heap.alloc_tuple(&[ErlTerm::atom(atoms.intern("ok")), out, end])
            }
        }
    })
    .0
}
