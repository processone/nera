//! A recursive generator of Erlang expressions, printed with full
//! parentheses so the source tree never depends on precedence: any change
//! the formatter makes to the tree is its own.

use proptest::prelude::*;

#[derive(Clone, Debug)]
pub enum E {
    Leaf(&'static str),
    Call(Box<E>),
    Remote(Box<E>),
    /// `?F(E)`, with `-define(F(X), id(X)).` in the module.
    MacroCall(Box<E>),
    Bin(&'static str, Box<E>, Box<E>),
    Un(&'static str, Box<E>),
    Catch(Box<E>),
    Send(Box<E>, Box<E>),
    Match(&'static str, Box<E>),
    RecAcc(Box<E>),
    RecUpd(Box<E>, Box<E>),
    MapUpd(Box<E>, Box<E>),
    Tuple(Vec<E>),
    List(Vec<E>),
    Cons(Box<E>, Box<E>),
    BinComp(Box<E>),
    ListComp(Box<E>),
    Begin(Box<E>),
    Fun(Box<E>),
    NamedFun(Box<E>),
    Case(Box<E>, Box<E>),
    Map(Box<E>),
}

/// One module: a function body and the body of `-define(D, ...)`.
#[derive(Clone, Debug)]
pub struct Case {
    pub body: E,
    pub define: E,
}

pub const LEAVES: &[&str] = &[
    "A",
    "B",
    "C",
    "R",
    "M",
    "0",
    "1",
    "42",
    "ok",
    "'q a'",
    "[]",
    "\"s\"",
    "$\"",
    "$'",
    "$%",
    "$.",
    "$a",
    "$\\n",
    "\"a.b\"",
    "\"%x\"",
    "\"a%b.c\"",
    "\"\\\"\"",
    "<<1>>",
    "#r{}",
    "#{}",
    "?D",
    "?MODULE",
    "fun m:f/1",
    "fun f/0",
];

pub const BINOPS: &[&str] = &[
    "+", "-", "*", "/", "div", "rem", "band", "bor", "bxor", "bsl", "bsr", "and", "or", "xor",
    "andalso", "orelse", "++", "--", "==", "/=", "=<", "<", ">=", ">", "=:=", "=/=",
];
pub const COMPARISONS: &[&str] = &["==", "/=", "=<", "<", ">=", ">", "=:=", "=/="];
pub const UNOPS: &[&str] = &["-", "+", "not", "bnot"];

impl E {
    pub fn children(&self) -> Vec<&E> {
        match self {
            E::Leaf(_) => vec![],
            E::Call(a)
            | E::Remote(a)
            | E::MacroCall(a)
            | E::Un(_, a)
            | E::Catch(a)
            | E::Match(_, a)
            | E::RecAcc(a)
            | E::BinComp(a)
            | E::ListComp(a)
            | E::Begin(a)
            | E::Fun(a)
            | E::NamedFun(a)
            | E::Map(a) => vec![a],
            E::Bin(_, l, r)
            | E::Send(l, r)
            | E::RecUpd(l, r)
            | E::MapUpd(l, r)
            | E::Cons(l, r)
            | E::Case(l, r) => vec![l, r],
            E::Tuple(xs) | E::List(xs) => xs.iter().collect(),
        }
    }

    /// Whether `f` holds for this node or any node under it.
    pub fn any(&self, f: &dyn Fn(&E) -> bool) -> bool {
        f(self) || self.children().into_iter().any(|c| c.any(f))
    }

    /// Syntactically complete without parentheses as an operand.
    fn is_leaf(&self) -> bool {
        matches!(
            self,
            E::Leaf(_)
                | E::Tuple(_)
                | E::List(_)
                | E::Cons(..)
                | E::Call(_)
                | E::Remote(_)
                | E::MacroCall(_)
                | E::Begin(_)
                | E::Fun(_)
                | E::NamedFun(_)
                | E::Case(..)
                | E::Map(_)
                | E::BinComp(_)
                | E::ListComp(_)
        )
    }

    /// May stand before `#` without parentheses (Erlang's `expr_max`).
    pub fn is_record_base(&self) -> bool {
        // A number before `#` reads as a radix (`16#ff`), so it needs parentheses.
        let number = matches!(self, E::Leaf(l) if l.starts_with(|c: char| c.is_ascii_digit()));
        self.is_leaf() && !number && !matches!(self, E::Call(_) | E::Remote(_) | E::MacroCall(_))
    }
}

fn wrap(e: &E, out: &mut String) {
    if e.is_leaf() {
        print(e, out);
    } else {
        paren(e, out);
    }
}

fn paren(e: &E, out: &mut String) {
    out.push('(');
    print(e, out);
    out.push(')');
}

fn base(e: &E, out: &mut String) {
    if e.is_record_base() {
        print(e, out);
    } else {
        paren(e, out);
    }
}

fn seq(xs: &[E], out: &mut String) {
    for (i, x) in xs.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        print(x, out);
    }
}

pub fn print(e: &E, out: &mut String) {
    match e {
        E::Leaf(s) => out.push_str(s),
        E::Call(a) => {
            out.push_str("id(");
            print(a, out);
            out.push(')');
        }
        E::Remote(a) => {
            out.push_str("m:f(");
            print(a, out);
            out.push(')');
        }
        E::MacroCall(a) => {
            out.push_str("?F(");
            print(a, out);
            out.push(')');
        }
        E::Bin(op, l, r) => {
            wrap(l, out);
            out.push_str(&format!(" {op} "));
            wrap(r, out);
        }
        E::Un(op, a) => {
            out.push_str(op);
            out.push(' ');
            wrap(a, out);
        }
        E::Catch(a) => {
            out.push_str("catch ");
            wrap(a, out);
        }
        E::Send(l, r) => {
            wrap(l, out);
            out.push_str(" ! ");
            wrap(r, out);
        }
        E::Match(v, r) => {
            out.push_str(v);
            out.push_str(" = ");
            wrap(r, out);
        }
        E::RecAcc(b) => {
            base(b, out);
            out.push_str("#r.a");
        }
        E::RecUpd(b, v) => {
            base(b, out);
            out.push_str("#r{a = ");
            print(v, out);
            out.push('}');
        }
        E::MapUpd(b, v) => {
            base(b, out);
            out.push_str("#{k => ");
            print(v, out);
            out.push('}');
        }
        E::Tuple(xs) => {
            out.push('{');
            seq(xs, out);
            out.push('}');
        }
        E::List(xs) => {
            out.push('[');
            seq(xs, out);
            out.push(']');
        }
        E::Cons(h, t) => {
            out.push('[');
            print(h, out);
            out.push_str(" | ");
            print(t, out);
            out.push(']');
        }
        E::BinComp(b) => {
            out.push_str("<< (");
            print(b, out);
            out.push_str(") || _ <- L >>");
        }
        E::ListComp(b) => {
            out.push('[');
            print(b, out);
            out.push_str(" || X <- L]");
        }
        E::Begin(b) => {
            out.push_str("begin ");
            print(b, out);
            out.push_str(" end");
        }
        E::Fun(b) => {
            out.push_str("fun() -> ");
            print(b, out);
            out.push_str(" end");
        }
        E::NamedFun(b) => {
            out.push_str("fun F(X) -> ");
            print(b, out);
            out.push_str(" end");
        }
        E::Case(s, b) => {
            out.push_str("case ");
            print(s, out);
            out.push_str(" of _ -> ");
            print(b, out);
            out.push_str(" end");
        }
        E::Map(v) => {
            out.push_str("#{k => ");
            print(v, out);
            out.push('}');
        }
    }
}

pub fn module_source(c: &Case) -> String {
    let mut body = String::new();
    print(&c.body, &mut body);
    let mut def = String::new();
    wrap(&c.define, &mut def);
    module_with(&body, &def)
}

/// The module around a printed function body and `-define(D, ...)` body.
pub fn module_with(body: &str, def: &str) -> String {
    format!(
        "-module(p).\n-export([f/5]).\n-record(r, {{a}}).\n-define(D, {def}).\n-define(F(X), id(X)).\n\n\
         f(A, B, C, R, M) ->\n    L = [1],\n    {body}.\n\n%% doc for g\ng() -> ok.\n"
    )
}

pub fn expr() -> impl Strategy<Value = E> {
    let leaf = prop::sample::select(LEAVES).prop_map(E::Leaf);
    leaf.prop_recursive(5, 40, 3, |inner| {
        let b = |s: BoxedStrategy<E>| s.prop_map(Box::new);
        let i = inner.boxed();
        prop_oneof![
            4 => (prop::sample::select(BINOPS), b(i.clone()), b(i.clone())).prop_map(|(o, l, r)| E::Bin(o, l, r)),
            2 => (prop::sample::select(UNOPS), b(i.clone())).prop_map(|(o, a)| E::Un(o, a)),
            1 => b(i.clone()).prop_map(E::Catch),
            1 => (b(i.clone()), b(i.clone())).prop_map(|(l, r)| E::Send(l, r)),
            1 => (prop::sample::select(&["X", "Y", "_"][..]), b(i.clone())).prop_map(|(v, r)| E::Match(v, r)),
            1 => b(i.clone()).prop_map(E::RecAcc),
            1 => (b(i.clone()), b(i.clone())).prop_map(|(x, v)| E::RecUpd(x, v)),
            1 => (b(i.clone()), b(i.clone())).prop_map(|(x, v)| E::MapUpd(x, v)),
            1 => prop::collection::vec(i.clone(), 0..3).prop_map(E::Tuple),
            1 => prop::collection::vec(i.clone(), 0..3).prop_map(E::List),
            1 => (b(i.clone()), b(i.clone())).prop_map(|(h, t)| E::Cons(h, t)),
            1 => b(i.clone()).prop_map(E::BinComp),
            1 => b(i.clone()).prop_map(E::ListComp),
            1 => b(i.clone()).prop_map(E::Call),
            1 => b(i.clone()).prop_map(E::Remote),
            1 => b(i.clone()).prop_map(E::MacroCall),
            1 => b(i.clone()).prop_map(E::Begin),
            1 => b(i.clone()).prop_map(E::Fun),
            1 => b(i.clone()).prop_map(E::NamedFun),
            1 => (b(i.clone()), b(i.clone())).prop_map(|(s, x)| E::Case(s, x)),
            1 => b(i.clone()).prop_map(E::Map),
        ]
    })
}

pub fn case() -> impl Strategy<Value = Case> {
    (expr(), expr()).prop_map(|(body, define)| Case { body, define })
}
