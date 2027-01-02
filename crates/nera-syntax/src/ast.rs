use std::collections::HashSet;
use std::sync::Arc;

use crate::span::Span;

/// Interned atom identifier. Wraps a `string_interner::DefaultSymbol` index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AtomId(pub u32);

/// A complete Erlang module.
#[derive(Debug, Clone)]
pub struct Module {
    pub name: AtomId,
    /// Span covering just the module name atom in `-module(Name).`
    pub name_span: Span,
    pub exports: Vec<FunArity>,
    /// `-compile(export_all)`. `exports` keeps the explicit list; the flag
    /// also exports every source function and lists it in `module_info(exports)`.
    pub export_all: bool,
    pub imports: Vec<ImportDecl>,
    pub no_auto_import: NoAutoImport,
    pub type_exports: Vec<FunArity>,
    pub deprecated: Vec<FunArity>,
    pub functions: Vec<Function>,
    pub records: Vec<RecordDef>,
    pub type_defs: Vec<TypeDef>,
    pub specs: Vec<SpecDef>,
    pub behaviours: Vec<BehaviourAttr>,
    /// Type names referenced in `-spec` and `-callback` attributes (arguments,
    /// results and `when` constraints), `-type`/`-opaque` bodies and record
    /// field annotations. Collected during parsing as atoms followed by `(`
    /// in type contexts.
    pub type_refs: HashSet<AtomId>,
    /// Modules named by `-compile({parse_transform, Module})`, in source order.
    pub parse_transforms: Vec<AtomId>,
    /// Records named by the `is_record` and `record_info` forms that
    /// `parse_transform` expanded away; they count as used.
    pub expanded_record_forms: HashSet<AtomId>,
    pub span: Span,
}

/// Module-level auto-import suppression from compile options.
#[derive(Debug, Clone, Default)]
pub struct NoAutoImport {
    pub all: bool,
    pub functions: Vec<FunArity>,
}

/// Functions made available without a module qualifier by `-import`.
#[derive(Debug, Clone)]
pub struct ImportDecl {
    pub module: AtomId,
    pub functions: Vec<FunArity>,
}

/// A `-behaviour(name).` or `-behavior(name).` attribute.
#[derive(Debug, Clone)]
pub struct BehaviourAttr {
    pub name: AtomId,
    pub span: Span,
}

/// A `-type` or `-opaque` attribute definition.
#[derive(Debug, Clone)]
pub struct TypeDef {
    pub name: AtomId,
    pub name_span: Span,
    pub arity: u32,
    pub is_opaque: bool,
    pub span: Span,
}

/// A `-spec` or `-callback` attribute definition.
#[derive(Debug, Clone)]
pub struct SpecDef {
    pub func_name: AtomId,
    pub name_span: Span,
    pub arity: u32,
    pub is_callback: bool,
    pub span: Span,
}

/// A function name / arity pair, e.g. `foo/2`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FunArity {
    pub name: AtomId,
    pub arity: u32,
    pub span: Span,
}

/// A top-level function definition (all clauses sharing the same name/arity).
#[derive(Debug, Clone)]
pub struct Function {
    pub name: AtomId,
    /// Span covering just the function name atom (for semantic highlighting).
    pub name_span: Span,
    pub arity: u32,
    pub clauses: Vec<FunctionClause>,
    pub span: Span,
}

/// One clause of a function definition.
#[derive(Debug, Clone)]
pub struct FunctionClause {
    /// Span covering the function name atom for this clause.
    pub name_span: Span,
    /// Span of the parameter list, including its parentheses.
    pub params_span: Span,
    pub patterns: Vec<Pattern>,
    pub guard: Option<Guard>,
    pub body: Vec<Expr>,
    pub span: Span,
}

/// Guard expressions.
#[derive(Debug, Clone)]
pub enum Guard {
    /// A single guard test expression.
    Test(Box<Expr>),
    /// Comma-separated conjunction of guard tests.
    Conjunction(Vec<Expr>),
    /// Semicolon-separated disjunction of guard conjunctions.
    Disjunction(Vec<Guard>),
}

mod link;
pub use link::AstLink;

mod tuple;
pub use tuple::{TupleElements, TupleStep};

/// Pattern nodes used in function heads, case clauses, and match expressions.
#[derive(Debug)]
pub enum Pattern {
    /// The wildcard pattern `_`.
    Wildcard(Span),
    /// A variable pattern, e.g. `X`.
    Variable(AtomId, Span),
    /// An integer literal pattern.
    Integer(i64, Span),
    Char(CharLiteral, Span),
    /// Canonical decimal integer outside i64.
    BigInteger(String, Span),
    /// A float literal pattern.
    Float(f64, Span),
    Arithmetic(Arc<ArithmeticPattern>),
    /// An atom literal pattern.
    Atom(AtomId, Span),
    /// A string literal pattern.
    String(String, Span),
    /// A tuple pattern, e.g. `{ok, X}`.
    Tuple(Vec<Pattern>, Span),
    /// A cons cell pattern, e.g. `[H|T]`.
    Cons(AstLink<Pattern>, AstLink<Pattern>, Span),
    /// The empty list `[]`.
    Nil(Span),
    /// An alias / match pattern, e.g. `X = {ok, V}`.
    Match(Box<Pattern>, Box<Pattern>, Span),
    /// A binary pattern, e.g. `<<X:8, Y:16, Rest/binary>>`.
    Binary(Vec<BinSegment<Pattern>>, Span),
    /// A map pattern, e.g. `#{key := Value}`.
    Map(Vec<MapPatternField>, Span),
    /// A record pattern, e.g. `#person{name = N, age = _}`.
    Record {
        record_name: AtomId,
        fields: Vec<RecordPatternField>,
        span: Span,
    },
    /// List prefix match pattern, e.g. `[$a] ++ Rest` or `"prefix" ++ Rest`.
    Concat(AstLink<Pattern>, AstLink<Pattern>, ConcatSpan),
    /// An unexpanded macro call in pattern position: `?NAME` or `?NAME(...)`.
    /// Only produced when parsing without preprocessor (e.g. formatter path).
    MacroCall {
        name: AtomId,
        args: Option<Vec<Pattern>>,
        span: Span,
    },
}

/// Patterns are matched as constants, but parse transforms see the written operators.
#[derive(Debug, Clone)]
pub struct ArithmeticPattern {
    pub(crate) folded: Pattern,
    pub(crate) expression: Expr,
    pub(crate) first: Span,
}

impl Pattern {
    pub fn folded(&self) -> &Self {
        match self {
            Self::Arithmetic(arithmetic) => &arithmetic.folded,
            other => other,
        }
    }

    pub(crate) fn small_integer(&self) -> Option<i64> {
        match self.folded() {
            Self::Integer(n, _) => Some(*n),
            Self::Char(literal, _) => Some(literal.integer_value()),
            _ => None,
        }
    }

    /// A list's heads in order, followed by its final tail.
    pub fn list_parts(&self) -> impl Iterator<Item = &Pattern> {
        self.spine_parts(|pat| match pat {
            Self::Cons(head, tail, _) => Some((head, tail)),
            _ => None,
        })
    }

    /// The prefixes of `P1 ++ P2 ++ ... ++ Tail` in order, followed by the
    /// final tail. `++` nests to the right, one `Concat` per prefix.
    pub fn concat_parts(&self) -> impl Iterator<Item = &Pattern> {
        self.spine_parts(|pat| match pat {
            Self::Concat(prefix, tail, _) => Some((prefix, tail)),
            _ => None,
        })
    }

    fn spine_parts(&self, split: SpineSplit) -> impl Iterator<Item = &Pattern> {
        let mut rest = Some(self);
        std::iter::from_fn(move || {
            let pat = rest.take()?;
            match split(pat) {
                Some((part, tail)) => {
                    rest = Some(tail);
                    Some(part.as_ref())
                }
                None => Some(pat),
            }
        })
    }
}

/// A spine node's part and the rest of its spine, or `None` at the spine's end.
type SpineSplit = fn(&Pattern) -> Option<(&AstLink<Pattern>, &AstLink<Pattern>)>;

impl Clone for Pattern {
    fn clone(&self) -> Self {
        match self {
            Self::Cons(..) => clone_list(
                self,
                |pat| match pat {
                    Self::Cons(head, tail, span) => Some((head, tail, *span)),
                    _ => None,
                },
                Self::Cons,
            ),
            Self::Wildcard(span) => Self::Wildcard(*span),
            Self::Variable(value, span) => Self::Variable(*value, *span),
            Self::Integer(value, span) => Self::Integer(*value, *span),
            Self::Char(literal, span) => Self::Char(literal.clone(), *span),
            Self::BigInteger(value, span) => Self::BigInteger(value.clone(), *span),
            Self::Float(value, span) => Self::Float(*value, *span),
            Self::Arithmetic(arithmetic) => Self::Arithmetic(arithmetic.clone()),
            Self::Atom(value, span) => Self::Atom(*value, *span),
            Self::String(value, span) => Self::String(value.clone(), *span),
            Self::Tuple(elements, span) => Self::Tuple(elements.clone(), *span),
            Self::Nil(span) => Self::Nil(*span),
            Self::Match(lhs, rhs, span) => Self::Match(lhs.clone(), rhs.clone(), *span),
            Self::Binary(segments, span) => Self::Binary(segments.clone(), *span),
            Self::Map(fields, span) => Self::Map(fields.clone(), *span),
            Self::Record {
                record_name,
                fields,
                span,
            } => Self::Record {
                record_name: *record_name,
                fields: fields.clone(),
                span: *span,
            },
            Self::Concat(..) => clone_list(
                self,
                |pat| match pat {
                    Self::Concat(prefix, tail, span) => Some((prefix, tail, *span)),
                    _ => None,
                },
                Self::Concat,
            ),
            Self::MacroCall { name, args, span } => Self::MacroCall {
                name: *name,
                args: args.clone(),
                span: *span,
            },
        }
    }
}

/// The code point and the annotations OTP retains in a quoted character.
/// Signs are stored from the literal outward, so lowering can use a constant
/// without losing the operator nodes a parse transform sees.
#[derive(Debug, Clone)]
pub struct CharLiteral {
    pub(crate) codepoint: i64,
    pub(crate) annotation: Span,
    pub(crate) signs: Vec<(UnaryOp, Span)>,
}

impl CharLiteral {
    pub fn integer_value(&self) -> i64 {
        self.signs.iter().fold(
            self.codepoint,
            |n, (sign, _)| {
                if *sign == UnaryOp::Neg {
                    -n
                } else {
                    n
                }
            },
        )
    }

    pub fn has_sign(&self) -> bool {
        !self.signs.is_empty()
    }
}

fn clone_list<T: link::Linked + Clone, S>(
    mut rest: &T,
    split: impl Fn(&T) -> Option<(&AstLink<T>, &AstLink<T>, S)>,
    cons: impl Fn(AstLink<T>, AstLink<T>, S) -> T,
) -> T {
    let mut cells = Vec::new();
    while let Some((head, tail, span)) = split(rest) {
        cells.push((head.clone(), span));
        rest = tail;
    }
    cells
        .into_iter()
        .rev()
        .fold(rest.clone(), |tail, (head, span)| {
            cons(head, tail.into(), span)
        })
}

/// A single field in a map pattern: `KeyExpr := ValuePattern`.
#[derive(Debug, Clone)]
pub struct MapPatternField {
    pub key: Expr,
    pub value: Pattern,
    pub span: Span,
}

/// An item in a `maybe` block: either a plain expression or a conditional match (`?=`).
#[derive(Debug, Clone)]
pub enum MaybeExpr {
    /// A plain expression in the maybe body.
    Expr(Expr),
    /// A conditional match: `Pattern ?= Expr`.
    CondMatch(Pattern, Expr, Span),
}

#[derive(Debug, Clone, Copy)]
pub struct ConcatSpan {
    pub expression: Span,
    /// Parse transforms can quote patterns that would otherwise be illegal.
    pub invalid_prefix: Option<Span>,
}

/// Full diagnostic range and the source anchor for a runtime error.
#[derive(Debug, Clone, Copy)]
pub struct OperationSpan {
    pub expression: Span,
    pub anchor: Span,
}

/// Expression nodes.
#[derive(Debug)]
pub enum Expr {
    Integer(i64, Span),
    Char(CharLiteral, Span),
    /// Canonical decimal integer outside i64.
    BigInteger(String, Span),
    Float(f64, Span),
    Atom(AtomId, Span),
    String(String, Span),
    Nil(Span),
    Variable(AtomId, Span),
    Tuple(TupleElements, Span),
    Cons(AstLink<Expr>, AstLink<Expr>, Span),
    BinOp(BinOp, AstLink<Expr>, AstLink<Expr>, OperationSpan),
    UnaryOp(UnaryOp, Box<Expr>, OperationSpan),
    Match(Box<Pattern>, Box<Expr>, OperationSpan),
    Case(Box<Expr>, Vec<CaseClause>, Span),
    If(Vec<IfClause>, Span),
    Receive(Vec<CaseClause>, Option<AfterClause>, Span),
    Call(CallTarget, Vec<Expr>, Span),
    /// A remote qualifier without a call, retained for parse transforms.
    Remote(Box<Expr>, Box<Expr>, OperationSpan),
    Send(Box<Expr>, Box<Expr>, OperationSpan),
    Block(Vec<Expr>, Span),
    /// A binary expression, e.g. `<<1, 2, X:16>>`.
    Binary(Vec<BinSegment<Expr>>, OperationSpan),
    /// A map expression, e.g. `#{key => value}`.
    Map(Vec<MapField>, Span),
    /// A map update expression, e.g. `M#{key => value, key2 := value2}`.
    MapUpdate(Box<Expr>, Vec<MapUpdateField>, OperationSpan),
    /// A list comprehension, e.g. `[Expr || Var <- List, Guard]`.
    ListComp(Box<Expr>, Vec<LcQualifier>, Span),
    /// A binary comprehension, e.g. `<< <<X>> || X <- List >>`.
    BinComp(Box<Expr>, Vec<LcQualifier>, Span),
    /// A map comprehension (EEP 58), e.g. `#{K => V || K := V <- Map}`. The
    /// field's operator is always `=>`.
    MapComp(Box<MapField>, Vec<LcQualifier>, Span),
    /// A try/catch/after expression, optionally with `of` clauses.
    Try {
        body: Vec<Expr>,
        of_clauses: Vec<CaseClause>,
        catch_clauses: Vec<CatchClause>,
        after_body: Option<Vec<Expr>>,
        span: Span,
    },
    /// `throw(Reason)` — raises a throw exception.
    Throw(Box<Expr>, Span),
    /// `catch Expr` — unary catch operator (returns value or `{'EXIT', ...}`).
    Catch(Box<Expr>, Span),
    /// Anonymous or named fun: `fun(X) -> X + 1 end` or `fun Name(X) -> X end`.
    /// The optional `AtomId` is the name for named funs (used for self-recursion).
    Fun(Option<AtomId>, Vec<FunctionClause>, Span),
    /// Function reference: `fun name/arity`.
    FunRef(FunRefTarget, Span),
    /// Record creation: `#person{name = "Alice", age = 30}`.
    RecordCreate {
        record_name: AtomId,
        fields: Vec<RecordFieldAssign>,
        span: Span,
    },
    /// Record update: `R#person{name = "Bob"}`.
    RecordUpdate {
        base: Box<Expr>,
        record_name: AtomId,
        fields: Vec<RecordFieldAssign>,
        /// The `#`, or the macro use that supplies it.
        anchor: Span,
        span: Span,
    },
    /// Record field access: `R#person.name`.
    RecordAccess {
        base: Box<Expr>,
        record_name: AtomId,
        field_name: AtomId,
        field_name_span: Span,
        span: Span,
    },
    /// Record index: `#person.name` → integer (1-based Erlang field index).
    RecordIndex {
        record_name: AtomId,
        field_name: AtomId,
        field_name_span: Span,
        span: Span,
    },
    /// A `maybe...end` expression (EEP-49, OTP 25+).
    Maybe {
        body: Vec<MaybeExpr>,
        else_clauses: Vec<CaseClause>,
        span: Span,
    },
    /// An unexpanded macro call: `?NAME` or `?NAME(arg1, arg2, ...)`.
    /// Only produced when parsing without preprocessor (e.g. formatter path).
    MacroCall {
        name: AtomId,
        args: Option<Vec<Expr>>,
        span: Span,
    },
}

impl Expr {
    pub fn tuple(elements: Vec<Expr>, span: Span) -> Self {
        Self::Tuple(TupleElements::new(elements), span)
    }

    /// Return the source span of this expression.
    pub fn span(&self) -> Span {
        match self {
            Expr::BinOp(_, _, _, s)
            | Expr::UnaryOp(_, _, s)
            | Expr::Match(_, _, s)
            | Expr::Send(_, _, s)
            | Expr::MapUpdate(_, _, s)
            | Expr::Binary(_, s)
            | Expr::Remote(_, _, s) => s.expression,
            Expr::Integer(_, s)
            | Expr::Char(_, s)
            | Expr::BigInteger(_, s)
            | Expr::Float(_, s)
            | Expr::Atom(_, s)
            | Expr::String(_, s)
            | Expr::Nil(s)
            | Expr::Variable(_, s)
            | Expr::Tuple(_, s)
            | Expr::Cons(_, _, s)
            | Expr::Case(_, _, s)
            | Expr::If(_, s)
            | Expr::Receive(_, _, s)
            | Expr::Call(_, _, s)
            | Expr::Block(_, s)
            | Expr::Map(_, s)
            | Expr::ListComp(_, _, s)
            | Expr::BinComp(_, _, s)
            | Expr::MapComp(_, _, s)
            | Expr::Throw(_, s)
            | Expr::Catch(_, s)
            | Expr::Fun(_, _, s)
            | Expr::FunRef(_, s) => *s,
            Expr::Try { span, .. }
            | Expr::RecordCreate { span, .. }
            | Expr::RecordUpdate { span, .. }
            | Expr::RecordAccess { span, .. }
            | Expr::RecordIndex { span, .. }
            | Expr::Maybe { span, .. }
            | Expr::MacroCall { span, .. } => *span,
        }
    }

    pub fn small_integer(&self) -> Option<i64> {
        match self {
            Self::Integer(n, _) => Some(*n),
            Self::Char(literal, _) => Some(literal.integer_value()),
            _ => None,
        }
    }

    /// The elements of a list in order, then the expression that ends it:
    /// `Nil`, or the tail written after `|`. Only a `Cons` has parts; any
    /// other expression is its own single part.
    ///
    /// A list literal nests one `Cons` per element, so a walker that recurses
    /// on the tail is as deep as the list is long. The language server runs
    /// on 2 MiB threads, where such a walker overflows within a few hundred
    /// elements, so walkers visit these parts in a loop instead.
    pub fn list_parts(&self) -> ListParts<'_> {
        ListParts { rest: Some(self) }
    }

    /// Visit the non-operator operands of a tree of binary operators in
    /// source order. Use this only when the operators themselves are irrelevant.
    pub fn binop_operands(&self) -> impl Iterator<Item = &Expr> {
        let mut pending = vec![self];
        std::iter::from_fn(move || {
            while let Some(expr) = pending.pop() {
                if let Expr::BinOp(_, left, right, _) = expr {
                    pending.extend([right.as_ref(), left.as_ref()]);
                } else {
                    return Some(expr);
                }
            }
            None
        })
    }
}

/// The language server clones modules into its cache, so copying a long
/// list, tuple tree or binary operator chain must not use a frame per node.
impl Clone for Expr {
    fn clone(&self) -> Self {
        match self {
            Expr::Integer(value, span) => Expr::Integer(*value, *span),
            Expr::Char(literal, span) => Expr::Char(literal.clone(), *span),
            Expr::BigInteger(digits, span) => Expr::BigInteger(digits.clone(), *span),
            Expr::Float(value, span) => Expr::Float(*value, *span),
            Expr::Atom(atom, span) => Expr::Atom(*atom, *span),
            Expr::String(text, span) => Expr::String(text.clone(), *span),
            Expr::Nil(span) => Expr::Nil(*span),
            Expr::Variable(name, span) => Expr::Variable(*name, *span),
            Expr::Tuple(elements, span) => elements
                .try_fold(*span, |step| {
                    Ok::<_, std::convert::Infallible>(match step {
                        TupleStep::Leaf(expr) => expr.clone(),
                        TupleStep::Build(elements, span) => Expr::tuple(elements, span),
                    })
                })
                .unwrap(),
            Expr::Cons(..) => clone_list(
                self,
                |expr| match expr {
                    Expr::Cons(head, tail, span) => Some((head, tail, *span)),
                    _ => None,
                },
                Expr::Cons,
            ),
            Expr::BinOp(..) => {
                // A left- or right-associated spine needs the same postorder
                // as recursive cloning, without consuming the thread stack.
                enum Step<'a> {
                    Visit(&'a Expr),
                    Build(BinOp, OperationSpan),
                }
                let mut pending = vec![Step::Visit(self)];
                let mut copies = Vec::new();
                while let Some(step) = pending.pop() {
                    match step {
                        Step::Visit(Expr::BinOp(op, left, right, span)) => pending.extend([
                            Step::Build(*op, *span),
                            Step::Visit(right),
                            Step::Visit(left),
                        ]),
                        Step::Visit(expr) => copies.push(expr.clone()),
                        Step::Build(op, span) => {
                            let right = copies.pop().unwrap();
                            let left = copies.pop().unwrap();
                            copies.push(Expr::BinOp(op, left.into(), right.into(), span));
                        }
                    }
                }
                copies.pop().unwrap()
            }
            Expr::UnaryOp(op, operand, span) => Expr::UnaryOp(*op, operand.clone(), *span),
            Expr::Match(pattern, value, span) => Expr::Match(pattern.clone(), value.clone(), *span),
            Expr::Case(scrutinee, clauses, span) => {
                Expr::Case(scrutinee.clone(), clauses.clone(), *span)
            }
            Expr::If(clauses, span) => Expr::If(clauses.clone(), *span),
            Expr::Receive(clauses, after, span) => {
                Expr::Receive(clauses.clone(), after.clone(), *span)
            }
            Expr::Call(target, args, span) => Expr::Call(target.clone(), args.clone(), *span),
            Expr::Remote(module, function, span) => {
                Expr::Remote(module.clone(), function.clone(), *span)
            }
            Expr::Send(to, message, span) => Expr::Send(to.clone(), message.clone(), *span),
            Expr::Block(body, span) => Expr::Block(body.clone(), *span),
            Expr::Binary(segments, span) => Expr::Binary(segments.clone(), *span),
            Expr::Map(fields, span) => Expr::Map(fields.clone(), *span),
            Expr::MapUpdate(base, fields, span) => {
                Expr::MapUpdate(base.clone(), fields.clone(), *span)
            }
            Expr::ListComp(template, qualifiers, span) => {
                Expr::ListComp(template.clone(), qualifiers.clone(), *span)
            }
            Expr::BinComp(template, qualifiers, span) => {
                Expr::BinComp(template.clone(), qualifiers.clone(), *span)
            }
            Expr::MapComp(field, qualifiers, span) => {
                Expr::MapComp(field.clone(), qualifiers.clone(), *span)
            }
            Expr::Try {
                body,
                of_clauses,
                catch_clauses,
                after_body,
                span,
            } => Expr::Try {
                body: body.clone(),
                of_clauses: of_clauses.clone(),
                catch_clauses: catch_clauses.clone(),
                after_body: after_body.clone(),
                span: *span,
            },
            Expr::Throw(reason, span) => Expr::Throw(reason.clone(), *span),
            Expr::Catch(body, span) => Expr::Catch(body.clone(), *span),
            Expr::Fun(name, clauses, span) => Expr::Fun(*name, clauses.clone(), *span),
            Expr::FunRef(target, span) => Expr::FunRef(target.clone(), *span),
            Expr::RecordCreate {
                record_name,
                fields,
                span,
            } => Expr::RecordCreate {
                record_name: *record_name,
                fields: fields.clone(),
                span: *span,
            },
            Expr::RecordUpdate {
                base,
                record_name,
                fields,
                anchor,
                span,
            } => Expr::RecordUpdate {
                base: base.clone(),
                record_name: *record_name,
                fields: fields.clone(),
                anchor: *anchor,
                span: *span,
            },
            Expr::RecordAccess {
                base,
                record_name,
                field_name,
                field_name_span,
                span,
            } => Expr::RecordAccess {
                base: base.clone(),
                record_name: *record_name,
                field_name: *field_name,
                field_name_span: *field_name_span,
                span: *span,
            },
            Expr::RecordIndex {
                record_name,
                field_name,
                field_name_span,
                span,
            } => Expr::RecordIndex {
                record_name: *record_name,
                field_name: *field_name,
                field_name_span: *field_name_span,
                span: *span,
            },
            Expr::Maybe {
                body,
                else_clauses,
                span,
            } => Expr::Maybe {
                body: body.clone(),
                else_clauses: else_clauses.clone(),
                span: *span,
            },
            Expr::MacroCall { name, args, span } => Expr::MacroCall {
                name: *name,
                args: args.clone(),
                span: *span,
            },
        }
    }
}

/// Iterator returned by [`Expr::list_parts`].
pub struct ListParts<'a> {
    rest: Option<&'a Expr>,
}

impl<'a> Iterator for ListParts<'a> {
    type Item = &'a Expr;

    fn next(&mut self) -> Option<&'a Expr> {
        let expr = self.rest?;
        if let Expr::Cons(head, tail, _) = expr {
            self.rest = Some(tail);
            Some(head)
        } else {
            self.rest = None;
            Some(expr)
        }
    }
}

/// A qualifier in a list or binary comprehension.
#[derive(Debug, Clone)]
pub enum LcQualifier {
    /// List generator: `Pattern <- Expr` or `Pattern <:- Expr`.
    Generator(Pattern, Box<Expr>, ListGenerator),
    /// Binary generator: `<<Pattern>> <= Expr`.
    BinGenerator(Pattern, Box<Expr>, Span),
    /// Map generator (EEP 58): `KeyPattern := ValuePattern <- Expr`, or `<:-`.
    MapGenerator {
        key: Pattern,
        value: Pattern,
        source: Box<Expr>,
        generator: ListGenerator,
    },
    /// Filter: a boolean expression.
    Filter(Box<Expr>, Span),
}

#[derive(Debug, Clone, Copy)]
pub struct ListGenerator {
    pub mode: ListGeneratorMode,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListGeneratorMode {
    Relaxed,
    Strict,
}

/// Operator used in a map field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapFieldOp {
    /// `=>` — association (map construction)
    Assoc,
    /// `:=` — exact match (map pattern / update)
    Exact,
}

/// A single field in a map expression: `KeyExpr => ValueExpr` or `KeyExpr := ValueExpr`.
#[derive(Debug, Clone)]
pub struct MapField {
    pub key: Expr,
    pub value: Expr,
    pub op: MapFieldOp,
    pub op_span: Span,
    pub span: Span,
}

/// Operator in a map update field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapUpdateOp {
    /// `=>` — insert or replace (key may or may not exist)
    Assoc,
    /// `:=` — exact update (key must exist, otherwise `badkey`)
    Exact,
}

/// A single field in a map update expression: `KeyExpr Op ValueExpr`.
#[derive(Debug, Clone)]
pub struct MapUpdateField {
    pub key: Expr,
    pub value: Expr,
    pub op: MapUpdateOp,
    pub span: Span,
}

// ── Record definitions and fields ──────────────────────────────────────

/// A field definition in a `-record(name, {fields...}).` attribute.
#[derive(Debug, Clone)]
pub struct RecordFieldDef {
    /// Field name (an atom).
    pub name: AtomId,
    /// Span of the field name atom.
    pub name_span: Span,
    /// Default value expression, or None (defaults to `undefined`).
    pub default: Option<Expr>,
    pub span: Span,
}

/// A complete record definition from `-record(name, {fields...}).`
#[derive(Debug, Clone)]
pub struct RecordDef {
    /// Record name (an atom).
    pub name: AtomId,
    /// Span of the record name atom.
    pub name_span: Span,
    /// Ordered list of field definitions.
    pub fields: Vec<RecordFieldDef>,
    pub span: Span,
}

/// A field assignment in a record creation or update expression.
#[derive(Debug, Clone)]
pub struct RecordFieldAssign {
    /// `None` represents `_`, not the field named `'_'`.
    pub field_name: Option<AtomId>,
    pub field_name_span: Span,
    pub value: Expr,
    pub span: Span,
}

/// A field in a record pattern.
#[derive(Debug, Clone)]
pub struct RecordPatternField {
    /// `None` represents `_`, not the field named `'_'`.
    pub field_name: Option<AtomId>,
    pub field_name_span: Span,
    pub pattern: Pattern,
    pub span: Span,
}

/// A clause in a `catch` block: `Class:Pattern[:Stacktrace] [when Guard] -> Body`.
#[derive(Debug, Clone)]
pub struct CatchClause {
    pub class: CatchClass,
    pub pattern: Pattern,
    /// Optional stacktrace binding (3-part catch: `Class:Reason:Stacktrace`).
    pub stacktrace: Option<Pattern>,
    pub guard: Option<Guard>,
    pub body: Vec<Expr>,
    pub span: Span,
}

/// Exception class in a catch clause.
#[derive(Debug, Clone)]
pub enum CatchClass {
    Throw,
    Error,
    Exit,
    /// A literal atom outside the three runtime exception classes.
    OtherAtom(AtomId, Span),
    /// Variable binding for the class, e.g. `Class:Pattern`.
    Variable(AtomId, Span),
}

/// The target of a function call.
#[derive(Debug, Clone)]
pub enum CallTarget {
    /// Local call, e.g. `foo(1)`. The span covers the function name atom.
    Local(AtomId, Span),
    /// Remote call, e.g. `mod:fun(1)` or `Mod:Fun(1)`.
    Remote(Box<Expr>, Box<Expr>),
    /// Variable call, e.g. `F(1)` where F holds a fun. The span covers the variable.
    Variable(AtomId, Span),
    /// Call whose callee is an arbitrary expression, e.g.
    /// `(fun() -> 42 end)(0)` or `(make_fun())(x)`.
    Expr(Box<Expr>),
}

/// The target of a function reference (`fun name/arity` or `fun M:F/A`).
#[derive(Debug, Clone)]
pub enum FunRefTarget {
    /// Local function reference: `fun name/arity`.
    Local(AtomId, u32),
    /// Remote function reference: `fun Module:Function/Arity`.
    Remote(AtomId, AtomId, u32),
    /// Dynamic remote function reference: `fun Mod:Fun/Arity` where components are expressions.
    DynamicRemote(Box<Expr>, Box<Expr>, Box<Expr>),
}

/// A clause in a `case` or `receive` expression.
#[derive(Debug, Clone)]
pub struct CaseClause {
    pub pattern: Pattern,
    pub guard: Option<Guard>,
    pub body: Vec<Expr>,
    pub span: Span,
}

/// A clause in an `if` expression.
#[derive(Debug, Clone)]
pub struct IfClause {
    pub guard: Guard,
    pub body: Vec<Expr>,
    pub span: Span,
}

/// The `after` clause of a `receive` expression.
#[derive(Debug, Clone)]
pub struct AfterClause {
    pub timeout: Box<Expr>,
    pub body: Vec<Expr>,
    pub span: Span,
}

/// A single segment in a binary expression or pattern.
/// Represents: `Value:Size/TypeSpecifiers`
#[derive(Debug, Clone)]
pub struct BinSegment<T> {
    /// The value: an expression (for construction) or pattern (for matching)
    pub value: T,
    /// Size in bits (None = default: 8 for integer, all remaining for binary)
    pub size: Option<Box<Expr>>,
    /// Type specifier
    pub type_spec: BinSegmentType,
    pub span: Span,
}

/// Binary segment type specifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinSegmentType {
    pub typ: BinSegmentKind,
    pub signedness: Signedness,
    pub endianness: Endianness,
    /// Only a written `unit:N`; alias units are represented by `typ`.
    pub unit: Option<u32>,
    /// Whether a `/Type-Specifier` list was written. OTP refuses a string
    /// literal in a binary pattern with any list that names no UTF type,
    /// even one of defaults such as `"ab"/integer`.
    pub explicit: bool,
    /// Written declarations, before defaults. Semantic validation owns their
    /// merge policy; the effective fields above are used only after it passes.
    pub specifiers: Vec<BinSpecifier>,
    /// The exact written list, excluding `/`, for lossless formatting.
    pub specifiers_span: Option<Span>,
}

impl Default for BinSegmentType {
    fn default() -> Self {
        BinSegmentType {
            typ: BinSegmentKind::Integer,
            signedness: Signedness::Unsigned,
            endianness: Endianness::Big,
            unit: None,
            explicit: false,
            specifiers: Vec::new(),
            specifiers_span: None,
        }
    }
}

/// One written binary segment declaration. Aliases remain distinct where
/// they declare a unit: `bytes` is binary/unit:8, `bits` is bitstring/unit:1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinSpecifier {
    Type(BinSegmentKind),
    Bytes,
    Signedness(Signedness),
    Endianness(Endianness),
    Unit(u32),
}

/// Binary segment type kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinSegmentKind {
    Integer,
    Float,
    Binary,
    /// `bitstring` / `bits` — like `binary` but with default unit:1 instead of unit:8.
    Bitstring,
    Utf8,
    Utf16,
    Utf32,
}

/// Signedness for binary segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signedness {
    Unsigned,
    Signed,
}

impl std::fmt::Display for Signedness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsigned => "unsigned",
            Self::Signed => "signed",
        })
    }
}

/// Endianness for binary segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endianness {
    Big,
    Little,
    Native,
}

impl std::fmt::Display for Endianness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Big => "big",
            Self::Little => "little",
            Self::Native => "native",
        })
    }
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    IntDiv,
    Rem,
    Eq,
    ExactEq,
    NotEq,
    ExactNotEq,
    Lt,
    Gt,
    LtEq,
    GtEq,
    And,
    Or,
    Xor,
    Andalso,
    Orelse,
    Band,
    Bor,
    Bxor,
    Bsl,
    Bsr,
    ListAppend,
    ListSubtract,
}

/// Unary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Pos,
    Neg,
    Not,
    Bnot,
}
