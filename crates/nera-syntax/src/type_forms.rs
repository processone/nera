//! Erlang type forms for compile-time consumers of OTP-style abstract types.

use string_interner::{DefaultStringInterner, Symbol};

use crate::{
    ast::{AtomId, Expr},
    escape::unescape,
    span::Span,
    token::Token,
};

pub(crate) struct Forms<'a, 'tokens, 'source> {
    tokens: &'tokens [(Token, Span)],
    spelling: &'a dyn Fn(Span) -> &'source str,
    atoms: &'a mut DefaultStringInterner,
    span: Span,
}

impl<'a, 'tokens, 'source> Forms<'a, 'tokens, 'source> {
    pub(crate) fn new(
        tokens: &'tokens [(Token, Span)],
        spelling: &'a dyn Fn(Span) -> &'source str,
        atoms: &'a mut DefaultStringInterner,
        span: Span,
    ) -> Self {
        Self {
            tokens,
            spelling,
            atoms,
            span,
        }
    }

    pub(crate) fn declaration(mut self, name: AtomId, opaque: bool, wrapped: bool) -> Option<Expr> {
        self.expect(&Token::LParen)?;
        let mut vars = Vec::new();
        if !self.eat(&Token::RParen) {
            loop {
                let (Token::Variable, span) = self.take()? else {
                    return None;
                };
                let name = self.atom((self.spelling)(*span));
                vars.push(self.form("var", vec![name]));
                if !self.eat(&Token::Comma) {
                    break;
                }
            }
            self.expect(&Token::RParen)?;
        }
        self.expect(&Token::Colon)?;
        self.expect(&Token::Colon)?;
        let name = Expr::Atom(name, self.span);
        let body = if self.tokens.len() <= 1024 {
            self.ty(64)
                .filter(|_| (!wrapped || self.eat(&Token::RParen)) && self.tokens.is_empty())
        } else {
            None
        }
        .unwrap_or_else(|| self.form("nera_unsupported_type", vec![name.clone()]));
        let kind = self.atom(if opaque { "opaque" } else { "type" });
        let decl = Expr::Tuple(vec![name, body, self.list(vars)], self.span);
        Some(self.form("attribute", vec![kind, decl]))
    }

    pub(crate) fn atom(&mut self, name: &str) -> Expr {
        let id = AtomId(self.atoms.get_or_intern(name).to_usize() as u32);
        Expr::Atom(id, self.span)
    }

    pub(crate) fn list(&self, entries: Vec<Expr>) -> Expr {
        entries
            .into_iter()
            .rev()
            .fold(Expr::Nil(self.span), |tail, head| {
                Expr::Cons(Box::new(head), Box::new(tail), self.span)
            })
    }

    pub(crate) fn form(&mut self, tag: &str, fields: Vec<Expr>) -> Expr {
        let mut tuple = vec![self.atom(tag), Expr::Integer(0, self.span)];
        tuple.extend(fields);
        Expr::Tuple(tuple, self.span)
    }

    pub(crate) fn parse(mut self) -> Option<Expr> {
        // Metadata is optional for unused declarations. Bound the depth and
        // size of the expression tree we generate from a single declaration.
        if self.tokens.len() > 1024 {
            return None;
        }
        let form = self.ty(64)?;
        self.tokens.is_empty().then_some(form)
    }

    fn take(&mut self) -> Option<&'tokens (Token, Span)> {
        let (head, rest) = self.tokens.split_first()?;
        self.tokens = rest;
        Some(head)
    }

    fn eat(&mut self, expected: &Token) -> bool {
        if self.tokens.first().is_some_and(|(tok, _)| tok == expected) {
            self.take();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &Token) -> Option<()> {
        self.eat(token).then_some(())
    }

    fn named(&mut self, name: &str, args: Vec<Expr>) -> Expr {
        let name = self.atom(name);
        self.form("type", vec![name, self.list(args)])
    }

    fn ty(&mut self, depth: u8) -> Option<Expr> {
        let depth = depth.checked_sub(1)?;
        let first = self.primary(depth)?;
        if self.eat(&Token::Pipe) {
            let mut types = vec![first, self.primary(depth)?];
            while self.eat(&Token::Pipe) {
                types.push(self.primary(depth)?);
            }
            Some(self.named("union", types))
        } else {
            Some(first)
        }
    }

    fn primary(&mut self, depth: u8) -> Option<Expr> {
        let (tok, span) = self.take()?;
        let result = match tok {
            Token::Variable => {
                let var = self.atom((self.spelling)(*span));
                if self
                    .tokens
                    .get(..2)
                    .is_some_and(|t| t[0].0 == Token::Colon && t[1].0 == Token::Colon)
                {
                    self.take();
                    self.take();
                    let var = self.form("var", vec![var]);
                    let ty = self.ty(depth)?;
                    self.form("ann_type", vec![self.list(vec![var, ty])])
                } else {
                    self.form("var", vec![var])
                }
            }
            Token::Integer(_) | Token::BigInteger(_) | Token::Minus | Token::Plus => {
                let first = self.integer(tok)?;
                if self.eat(&Token::DotDot) {
                    let (upper, _) = self.take()?;
                    let last = self.integer(upper)?;
                    self.named("range", vec![first, last])
                } else {
                    first
                }
            }
            Token::LParen => {
                let inner = self.ty(depth)?;
                self.expect(&Token::RParen)?;
                inner
            }
            Token::LBrace => {
                let args = self.sequence(depth, &Token::RBrace)?;
                self.named("tuple", args)
            }
            Token::LBracket => {
                if self.eat(&Token::RBracket) {
                    self.named("nil", vec![])
                } else {
                    let inner = self.ty(depth)?;
                    let name = if self.eat(&Token::Comma) {
                        self.expect(&Token::Ellipsis)?;
                        "nonempty_list"
                    } else {
                        "list"
                    };
                    self.expect(&Token::RBracket)?;
                    self.named(name, vec![inner])
                }
            }
            Token::KwFun => {
                self.expect(&Token::LParen)?;
                if self.eat(&Token::RParen) {
                    self.named("fun", vec![])
                } else {
                    self.expect(&Token::LParen)?;
                    let args = self.sequence(depth, &Token::RParen)?;
                    let domain = self.named("product", args);
                    self.expect(&Token::Arrow)?;
                    let range = self.ty(depth)?;
                    self.expect(&Token::RParen)?;
                    self.named("fun", vec![domain, range])
                }
            }
            _ => {
                let name = self.atom_spelling(tok, *span)?;
                if self.eat(&Token::Colon) {
                    let (tok, span) = self.take()?;
                    let remote_name = self.atom_spelling(tok, *span)?;
                    let module = self.atom_form(&name);
                    let function = self.atom_form(&remote_name);
                    self.expect(&Token::LParen)?;
                    let args = self.sequence(depth, &Token::RParen)?;
                    self.form(
                        "remote_type",
                        vec![self.list(vec![module, function, self.list(args)])],
                    )
                } else if self.eat(&Token::LParen) {
                    let args = self.sequence(depth, &Token::RParen)?;
                    if args.is_empty() && matches!(name.as_str(), "tuple" | "map") {
                        let name = self.atom(&name);
                        let any = self.atom("any");
                        self.form("type", vec![name, any])
                    } else {
                        let tag = if is_builtin(&name, args.len()) {
                            "type"
                        } else {
                            "user_type"
                        };
                        let name = self.atom(&name);
                        self.form(tag, vec![name, self.list(args)])
                    }
                } else {
                    self.atom_form(&name)
                }
            }
        };
        Some(result)
    }

    fn atom_spelling(&self, tok: &Token, span: Span) -> Option<String> {
        let text = (self.spelling)(span);
        match tok {
            Token::QuotedAtom => Some(unescape(&text[1..text.len() - 1])),
            Token::Atom
            | Token::KwTrue
            | Token::KwFalse
            | Token::KwModule
            | Token::KwExport
            | Token::KwImport
            | Token::KwThrow => Some(text.to_owned()),
            _ => None,
        }
    }

    fn atom_form(&mut self, name: &str) -> Expr {
        let value = self.atom(name);
        self.form("atom", vec![value])
    }

    fn integer(&mut self, tok: &Token) -> Option<Expr> {
        let (negative, tok) = match tok {
            Token::Minus | Token::Plus => (*tok == Token::Minus, &self.take()?.0),
            _ => (false, tok),
        };
        let value = match tok {
            Token::Integer(n) => Expr::Integer(if negative { -*n } else { *n }, self.span),
            Token::BigInteger(n) => Expr::BigInteger(
                if negative { format!("-{n}") } else { n.clone() },
                self.span,
            ),
            _ => return None,
        };
        Some(self.form("integer", vec![value]))
    }

    fn sequence(&mut self, depth: u8, end: &Token) -> Option<Vec<Expr>> {
        if self.eat(end) {
            return Some(vec![]);
        }
        let mut items = vec![self.ty(depth)?];
        while self.eat(&Token::Comma) {
            items.push(self.ty(depth)?);
        }
        self.expect(end)?;
        Some(items)
    }
}

fn is_builtin(name: &str, arity: usize) -> bool {
    match arity {
        0 => matches!(
            name,
            "any"
                | "arity"
                | "atom"
                | "binary"
                | "bitstring"
                | "bool"
                | "boolean"
                | "byte"
                | "char"
                | "dynamic"
                | "float"
                | "function"
                | "identifier"
                | "integer"
                | "iodata"
                | "iolist"
                | "list"
                | "maybe_improper_list"
                | "mfa"
                | "module"
                | "neg_integer"
                | "nil"
                | "no_return"
                | "node"
                | "non_neg_integer"
                | "none"
                | "nonempty_binary"
                | "nonempty_bitstring"
                | "nonempty_list"
                | "nonempty_maybe_improper_list"
                | "nonempty_string"
                | "number"
                | "pid"
                | "port"
                | "pos_integer"
                | "reference"
                | "string"
                | "term"
                | "timeout"
        ),
        1 => matches!(name, "list" | "nonempty_list"),
        2 => matches!(
            name,
            "maybe_improper_list" | "nonempty_improper_list" | "nonempty_maybe_improper_list"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    #[test]
    fn unsupported_integer_type_is_not_read_as_its_literal_prefix() {
        // PropEr native types must not silently generate 1 for an exact 256.
        let source = "1 bsl 8";
        let tokens = Lexer::lex_all(source).unwrap();
        let spelling = |span: Span| &source[span.start..span.end];
        let mut atoms = DefaultStringInterner::default();
        let forms = Forms::new(&tokens, &spelling, &mut atoms, Span::new(0, source.len()));
        assert!(forms.parse().is_none());
    }
}
