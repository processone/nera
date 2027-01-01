//! Erlang type forms for compile-time consumers of OTP-style abstract types.

use string_interner::{DefaultStringInterner, DefaultSymbol, Symbol};

use crate::{
    ast::{AtomId, CallTarget, Expr, UnaryOp},
    escape::unescape,
    span::Span,
    token::Token,
};

pub(crate) struct Forms<'a, 'tokens, 'source> {
    tokens: &'tokens [(Token, Span)],
    spelling: &'a dyn Fn(Span) -> &'source str,
    atoms: &'a mut DefaultStringInterner,
    span: Span,
    constructor_probe: bool,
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
            constructor_probe: false,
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

    pub(crate) fn spec(
        mut self,
        name: AtomId,
        arity: u32,
        module: AtomId,
        first_range: &'tokens [(Token, Span)],
    ) -> Expr {
        let written = self.tokens;
        let fun = self.spec_clause(arity).unwrap_or_else(|| {
            self.constructor_probe = true;
            self.tokens = written;
            let args = if self.tokens.len() <= 1024 {
                self.spec_domain(arity).unwrap_or_default()
            } else {
                Vec::new()
            };
            self.tokens = first_range;
            let shape = if self.tokens.len() <= 1024 {
                self.spec_result(args, true)
            } else {
                None
            };
            shape.unwrap_or_else(|| {
                let result = first_range
                    .split(|(token, _)| *token == Token::KwWhen)
                    .next()
                    .unwrap_or_default();
                let may_use_constraints = result.iter().any(|(token, _)| *token == Token::Variable);
                let candidates = self.possible_constructor_types(
                    module,
                    if may_use_constraints {
                        first_range
                    } else {
                        result
                    },
                );
                let range = Expr::Tuple(
                    vec![
                        self.atom("$nera_unparsed_constructor"),
                        self.list(candidates),
                    ],
                    self.span,
                );
                let domain = self.named("product", vec![]);
                self.named("fun", vec![domain, range])
            })
        });
        let mfa = Expr::Tuple(
            vec![
                Expr::Atom(name, self.span),
                Expr::Integer(i64::from(arity), self.span),
            ],
            self.span,
        );
        let spec = Expr::Tuple(vec![mfa, self.list(vec![fun])], self.span);
        let kind = self.atom("spec");
        self.form("attribute", vec![kind, spec])
    }

    fn spec_clause(&mut self, arity: u32) -> Option<Expr> {
        if self.tokens.len() > 1024 {
            return None;
        }
        let args = self.spec_domain(arity)?;
        self.expect(&Token::Arrow)?;
        self.spec_result(args, false)
    }

    fn spec_domain(&mut self, arity: u32) -> Option<Vec<Expr>> {
        self.expect(&Token::LParen)?;
        let args = self.sequence(64, &Token::RParen)?;
        (args.len() == arity as usize).then_some(args)
    }

    fn spec_result(&mut self, args: Vec<Expr>, incomplete: bool) -> Option<Expr> {
        let mut range = self.ty(64)?;
        if incomplete {
            // Use a type node so PropEr substitutes the result bounds before
            // testing whether it would select this constructor.
            range = self.named("$nera_incomplete_constructor", vec![range]);
        }
        let domain = self.named("product", args);
        let mut fun = self.named("fun", vec![domain, range]);
        if self.eat(&Token::KwWhen) {
            let mut constraints = vec![self.constraint()?];
            while self.eat(&Token::Comma) {
                constraints.push(self.constraint()?);
            }
            fun = self.named("bounded_fun", vec![fun, self.list(constraints)]);
        }
        // PropEr 1.5 reads only the first clause of a spec.
        if !self.tokens.is_empty() && !self.eat(&Token::Semicolon) {
            return None;
        }
        Some(fun)
    }

    fn possible_constructor_types(&mut self, module: AtomId, range: &[(Token, Span)]) -> Vec<Expr> {
        // PropEr can only recognize a constructor from the first return type
        // and its bounds. When that spec cannot be represented, track calls
        // conservatively in that part so the generator cannot lose a choice.
        let mut groups = Vec::new();
        let mut candidates = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (i, (token, _)) in range.iter().enumerate() {
            match token {
                Token::LParen => {
                    let name = i.checked_sub(1).and_then(|j| {
                        let (token, span) = &range[j];
                        let name = self.atom_spelling(token, *span)?;
                        if j >= 2 && range[j - 1].0 == Token::Colon {
                            let (token, span) = &range[j - 2];
                            if self
                                .atom_spelling(token, *span)
                                .is_some_and(|remote| self.intern(&remote) != module)
                            {
                                return None;
                            }
                        }
                        Some(self.intern(&name))
                    });
                    let arity = i64::from(!matches!(range.get(i + 1), Some((Token::RParen, _))));
                    groups.push((name, arity));
                }
                Token::LBrace | Token::LBracket | Token::BinOpen => groups.push((None, 0)),
                Token::RParen | Token::RBrace | Token::RBracket | Token::BinClose => {
                    match groups.pop() {
                        Some((Some(name), arity)) if seen.insert((name, arity)) => {
                            candidates.push(Expr::Tuple(
                                vec![Expr::Atom(name, self.span), Expr::Integer(arity, self.span)],
                                self.span,
                            ));
                        }
                        _ => {}
                    }
                }
                Token::Comma => {
                    if let Some((_, arity)) = groups.last_mut() {
                        *arity += 1;
                    }
                }
                _ => {}
            }
        }
        candidates
    }

    fn constraint(&mut self) -> Option<Expr> {
        let (Token::Variable, span) = self.take()? else {
            return None;
        };
        let name = self.atom((self.spelling)(*span));
        let var = self.form("var", vec![name]);
        self.expect(&Token::Colon)?;
        self.expect(&Token::Colon)?;
        let bound = self.ty(64)?;
        let kind = self.atom_form("is_subtype");
        Some(self.named("constraint", vec![kind, self.list(vec![var, bound])]))
    }

    fn intern(&mut self, name: &str) -> AtomId {
        AtomId(self.atoms.get_or_intern(name).to_usize() as u32)
    }

    pub(crate) fn atom(&mut self, name: &str) -> Expr {
        Expr::Atom(self.intern(name), self.span)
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

    pub(crate) fn expression(&mut self, expr: &Expr) -> Option<Expr> {
        let mut budget = 1024;
        self.expr(expr, 64, &mut budget)
    }

    fn expr(&mut self, expr: &Expr, depth: u8, budget: &mut usize) -> Option<Expr> {
        let depth = depth.checked_sub(1)?;
        *budget = budget.checked_sub(1)?;
        let form = match expr {
            Expr::Atom(name, _) => self.form("atom", vec![Expr::Atom(*name, self.span)]),
            Expr::Variable(name, _) => self.form("var", vec![Expr::Atom(*name, self.span)]),
            Expr::Integer(n, _) => self.form("integer", vec![Expr::Integer(*n, self.span)]),
            Expr::Char(literal, _) => self.form(
                "integer",
                vec![Expr::Integer(literal.integer_value(), self.span)],
            ),
            Expr::BigInteger(n, _) => {
                self.form("integer", vec![Expr::BigInteger(n.clone(), self.span)])
            }
            Expr::UnaryOp(UnaryOp::Pos, inner, _)
                if matches!(
                    **inner,
                    Expr::Integer(..) | Expr::Char(..) | Expr::BigInteger(..)
                ) =>
            {
                self.expr(inner, depth, budget)?
            }
            Expr::UnaryOp(UnaryOp::Neg, inner, _)
                if matches!(
                    **inner,
                    Expr::Integer(..) | Expr::Char(..) | Expr::BigInteger(..)
                ) =>
            {
                let integer = self.expr(inner, depth, budget)?;
                let minus = self.atom("-");
                self.form("op", vec![minus, integer])
            }
            Expr::Tuple(fields, _) => {
                let args = fields
                    .iter()
                    .map(|x| self.expr(x, depth, budget))
                    .collect::<Option<_>>()?;
                self.named("tuple", args)
            }
            Expr::Nil(_) => self.named("nil", vec![]),
            Expr::Cons(head, tail, _) if matches!(**tail, Expr::Nil(_)) => {
                let head = self.expr(head, depth, budget)?;
                self.named("list", vec![head])
            }
            Expr::Call(CallTarget::Local(name, _), args, _) => {
                let args = args
                    .iter()
                    .map(|x| self.expr(x, depth, budget))
                    .collect::<Option<_>>()?;
                self.local_call(*name, args)
            }
            Expr::Call(CallTarget::Remote(module, name), args, _)
                if matches!((&**module, &**name), (Expr::Atom(..), Expr::Atom(..))) =>
            {
                let module = self.expr(module, depth, budget)?;
                let name = self.expr(name, depth, budget)?;
                let args = args
                    .iter()
                    .map(|x| self.expr(x, depth, budget))
                    .collect::<Option<_>>()?;
                self.remote_call(module, name, args)
            }
            _ => return None,
        };
        Some(form)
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
            Token::Integer(_)
            | Token::Char(_)
            | Token::BigInteger(_)
            | Token::Minus
            | Token::Plus => {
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
            Token::BinOpen if self.constructor_probe => {
                self.skip_type_group(Token::BinClose)?;
                self.named("binary", vec![])
            }
            Token::Hash if self.constructor_probe => {
                let shape = if self.eat(&Token::LBrace) {
                    "map"
                } else {
                    let (token, span) = self.take()?;
                    self.atom_spelling(token, *span)?;
                    self.expect(&Token::LBrace)?;
                    "record"
                };
                self.skip_type_group(Token::RBrace)?;
                self.named(shape, vec![])
            }
            Token::KwFun => {
                self.expect(&Token::LParen)?;
                if self.eat(&Token::RParen) {
                    self.named("fun", vec![])
                } else {
                    let body = self.tokens;
                    if let Some(function) = self.function_type(depth) {
                        function
                    } else if self.constructor_probe {
                        self.tokens = body;
                        self.skip_type_group(Token::RParen)?;
                        self.named("fun", vec![])
                    } else {
                        return None;
                    }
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
                    self.remote_call(module, function, args)
                } else if self.eat(&Token::LParen) {
                    let args = self.sequence(depth, &Token::RParen)?;
                    let name = self.intern(&name);
                    self.local_call(name, args)
                } else {
                    self.atom_form(&name)
                }
            }
        };
        Some(result)
    }

    fn function_type(&mut self, depth: u8) -> Option<Expr> {
        self.expect(&Token::LParen)?;
        let args = self.sequence(depth, &Token::RParen)?;
        let domain = self.named("product", args);
        self.expect(&Token::Arrow)?;
        let range = self.ty(depth)?;
        self.expect(&Token::RParen)?;
        Some(self.named("fun", vec![domain, range]))
    }

    fn local_call(&mut self, name: AtomId, args: Vec<Expr>) -> Expr {
        let text = DefaultSymbol::try_from_usize(name.0 as usize)
            .and_then(|id| self.atoms.resolve(id))
            .unwrap_or_default();
        let (tag, any) = if args.is_empty() && matches!(text, "tuple" | "map") {
            ("type", true)
        } else if is_builtin(text, args.len()) {
            ("type", false)
        } else {
            ("user_type", false)
        };
        let args = if any {
            self.atom("any")
        } else {
            self.list(args)
        };
        self.form(tag, vec![Expr::Atom(name, self.span), args])
    }

    fn remote_call(&mut self, module: Expr, name: Expr, args: Vec<Expr>) -> Expr {
        self.form(
            "remote_type",
            vec![self.list(vec![module, name, self.list(args)])],
        )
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
            Token::Integer(n) | Token::Char(n) => {
                Expr::Integer(if negative { -*n } else { *n }, self.span)
            }
            Token::BigInteger(n) => Expr::BigInteger(
                if negative { format!("-{n}") } else { n.clone() },
                self.span,
            ),
            _ => return None,
        };
        Some(self.form("integer", vec![value]))
    }

    fn skip_type_group(&mut self, end: Token) -> Option<()> {
        let mut ends = vec![end];
        while let Some((token, _)) = self.take() {
            if Some(token) == ends.last() {
                ends.pop();
                if ends.is_empty() {
                    return Some(());
                }
            } else {
                match token {
                    Token::LParen => ends.push(Token::RParen),
                    Token::LBracket => ends.push(Token::RBracket),
                    Token::LBrace => ends.push(Token::RBrace),
                    Token::BinOpen => ends.push(Token::BinClose),
                    _ => {}
                }
            }
        }
        None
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
    fn proper_type_forms_keep_negated_characters_as_integers() {
        // PropEr already receives integer forms for character bounds in native types.
        for (source, operand) in [("-($a).", 97), ("- -$a.", -97), ("-(+$z).", 122)] {
            let mut parser = crate::parser::Parser::new(source);
            let expr = parser.parse_single_expression().unwrap();
            let mut atoms = parser.into_interner();
            let mut forms = Forms::new(&[], &|_| "", &mut atoms, expr.span());
            let Some(Expr::Tuple(op, _)) = forms.expression(&expr) else {
                panic!("expected a negation type form for {source}");
            };
            let [Expr::Atom(tag, _), Expr::Integer(0, _), Expr::Atom(sign, _), Expr::Tuple(arg, _)] =
                op.as_slice()
            else {
                panic!("expected an operator form for {source}: {op:?}");
            };
            let [Expr::Atom(kind, _), Expr::Integer(0, _), Expr::Integer(value, _)] =
                arg.as_slice()
            else {
                panic!("expected an integer operand for {source}: {arg:?}");
            };
            let name =
                |id: &AtomId| atoms.resolve(DefaultSymbol::try_from_usize(id.0 as usize).unwrap());
            assert_eq!(
                (name(tag), name(sign), name(kind), *value),
                (Some("op"), Some("-"), Some("integer"), operand),
                "{source}"
            );
        }
    }

    #[test]
    fn unsupported_integer_type_is_not_read_as_its_literal_prefix() {
        // PropEr native types must not silently generate 1 for an exact 256.
        let source = "() :: 1 bsl 8";
        let tokens = Lexer::lex_all(source).unwrap();
        let spelling = |span: Span| &source[span.start..span.end];
        let mut atoms = DefaultStringInterner::default();
        let name = AtomId(atoms.get_or_intern("packet_size").to_usize() as u32);
        let forms = Forms::new(&tokens, &spelling, &mut atoms, Span::new(0, source.len()));
        let Expr::Tuple(attribute, _) = forms.declaration(name, false, false).unwrap() else {
            panic!("expected a type attribute")
        };
        let Expr::Tuple(declaration, _) = &attribute[3] else {
            panic!("expected a type declaration")
        };
        let Expr::Tuple(form, _) = &declaration[1] else {
            panic!("expected a type form")
        };
        let Expr::Atom(tag, _) = form[0] else {
            panic!("expected a form tag")
        };
        assert_eq!(
            atoms.resolve(DefaultSymbol::try_from_usize(tag.0 as usize).unwrap()),
            Some("nera_unsupported_type")
        );
    }
}
