use std::{mem, ops::Deref, slice, vec};

use super::Expr;
use crate::span::Span;

/// The elements of a tuple expression. Own the destructor here so `Expr`
/// remains movable by value in the parser and transforms.
#[derive(Debug)]
pub struct TupleElements(Vec<Expr>);

/// A leaf expression, or a tuple whose children have already been folded.
pub enum TupleStep<'a, T> {
    Leaf(&'a Expr),
    Build(Vec<T>, Span),
}

impl TupleElements {
    pub(super) fn new(elements: Vec<Expr>) -> Self {
        Self(elements)
    }

    /// Visit non-tuple descendants in evaluation order.
    pub fn leaves(&self) -> impl Iterator<Item = &Expr> {
        self.leaves_in_order(|elems| elems.next())
    }

    /// Walk nested tuples backwards for analyses that track later uses.
    pub fn leaves_rev(&self) -> impl Iterator<Item = &Expr> {
        self.leaves_in_order(|elems| elems.next_back())
    }

    fn leaves_in_order<'a>(
        &'a self,
        next: impl Fn(&mut slice::Iter<'a, Expr>) -> Option<&'a Expr>,
    ) -> impl Iterator<Item = &'a Expr> {
        let mut elems = self.iter();
        let mut parents = Vec::new();
        std::iter::from_fn(move || loop {
            match next(&mut elems) {
                Some(Expr::Tuple(nested, _)) => {
                    parents.push(mem::replace(&mut elems, nested.iter()));
                }
                Some(leaf) => return Some(leaf),
                None => elems = parents.pop()?,
            }
        })
    }

    /// Fold a tuple tree left-to-right, building each tuple after its children.
    pub fn try_fold<'a, T, E>(
        &'a self,
        mut span: Span,
        mut fold: impl FnMut(TupleStep<'a, T>) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut elems = self.iter();
        let mut values = Vec::with_capacity(elems.len());
        let mut parents = Vec::new();
        loop {
            match elems.next() {
                Some(Expr::Tuple(nested, nested_span)) => {
                    parents.push((elems, values, span));
                    elems = nested.iter();
                    values = Vec::with_capacity(elems.len());
                    span = *nested_span;
                }
                Some(leaf) => values.push(fold(TupleStep::Leaf(leaf))?),
                None => {
                    let tuple = fold(TupleStep::Build(values, span))?;
                    let Some(parent) = parents.pop() else {
                        return Ok(tuple);
                    };
                    (elems, values, span) = parent;
                    values.push(tuple);
                }
            }
        }
    }

    pub fn as_slice(&self) -> &[Expr] {
        &self.0
    }

    pub(crate) fn iter_mut(&mut self) -> slice::IterMut<'_, Expr> {
        self.0.iter_mut()
    }
}

impl Deref for TupleElements {
    type Target = [Expr];

    fn deref(&self) -> &[Expr] {
        self.as_slice()
    }
}

impl<'a> IntoIterator for &'a TupleElements {
    type Item = &'a Expr;
    type IntoIter = slice::Iter<'a, Expr>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl IntoIterator for TupleElements {
    type Item = Expr;
    type IntoIter = vec::IntoIter<Expr>;

    fn into_iter(mut self) -> Self::IntoIter {
        mem::take(&mut self.0).into_iter()
    }
}

impl Drop for TupleElements {
    fn drop(&mut self) {
        let mut elems = mem::take(&mut self.0).into_iter();
        let mut parents = Vec::new();
        loop {
            match elems.next() {
                Some(Expr::Tuple(nested, _)) => {
                    parents.push(elems);
                    elems = nested.into_iter();
                }
                Some(leaf) => drop(leaf),
                None => match parents.pop() {
                    Some(parent) => elems = parent,
                    None => break,
                },
            }
        }
    }
}
