use super::{intern, resolve, Rewrite};
use crate::ast::{AtomId, CallTarget, Expr};
use crate::parser::Parser;
use crate::span::Span;
use string_interner::DefaultStringInterner;

pub(super) struct Fxml<'a> {
    pub atoms: &'a mut DefaultStringInterner,
    pub location: &'a dyn Fn(Span) -> (usize, usize),
    pub marker: AtomId,
}

impl Rewrite for Fxml<'_> {
    fn rewrite(&mut self, expr: &mut Expr) -> bool {
        let Expr::Call(CallTarget::Local(name, _), args, _) = expr else {
            return false;
        };
        if *name != self.marker || args.len() != 1 {
            return false;
        }
        if let Some(quoted) = self.expression(&args[0]) {
            *expr = quoted;
            true
        } else {
            false
        }
    }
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
                Expr::Cons(Box::new(item), Box::new(tail), span)
            })
    }

    fn position(&self, source: Span, output: Span) -> Expr {
        let (line, column) = (self.location)(source);
        Expr::Tuple(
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
        Expr::Tuple(vec![tag, position, value], source)
    }

    fn tree(&mut self, kind: &str, data: Expr, source: Span, anchor: Span) -> Expr {
        let tree = self.atom("tree", source);
        let kind = self.atom(kind, source);
        let attr = self.atom("attr", source);
        let none = self.atom("none", source);
        let position = self.position(anchor, source);
        let attrs = Expr::Tuple(vec![attr, position, Expr::Nil(source), none], source);
        Expr::Tuple(vec![tree, kind, attrs, data], source)
    }

    fn expression(&mut self, expr: &Expr) -> Option<Expr> {
        let span = expr.span();
        match expr {
            Expr::Integer(value, _) => {
                Some(self.primitive("integer", Expr::Integer(*value, span), span))
            }
            Expr::BigInteger(value, _) => {
                Some(self.primitive("integer", Expr::BigInteger(value.clone(), span), span))
            }
            Expr::Float(value, _) => Some(self.primitive("float", Expr::Float(*value, span), span)),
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
                Some(Expr::Tuple(vec![tag, self.position(span, span)], span))
            }
            Expr::Tuple(items, _) => {
                let values = items
                    .iter()
                    .map(|item| self.expression(item))
                    .collect::<Option<Vec<_>>>()?;
                let values = self.list(values, span);
                Some(self.tree("tuple", values, span, span))
            }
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
                let data = Expr::Tuple(vec![tag, values, suffix], span);
                Some(self.tree("list", data, span, span))
            }
            Expr::Remote(module, function, operation) => {
                let module = self.expression(module)?;
                let function = self.expression(function)?;
                let tag = self.atom("module_qualifier", span);
                let data = Expr::Tuple(vec![tag, module, function], span);
                Some(self.tree("module_qualifier", data, span, operation.anchor))
            }
            _ => None,
        }
    }
}
