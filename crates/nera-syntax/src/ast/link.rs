use std::{
    fmt,
    ops::{Deref, DerefMut},
};

use super::{Expr, Pattern};

// Keep Drop on the links, not on Expr or Pattern: parsing and transforms
// still need to move the enum's fields out by value.
pub struct AstLink<T: Linked>(Option<Box<T>>);

pub trait Linked: Sized {
    fn links(&mut self) -> Option<(&mut AstLink<Self>, &mut AstLink<Self>)>;
}

impl Linked for Expr {
    fn links(&mut self) -> Option<(&mut AstLink<Self>, &mut AstLink<Self>)> {
        match self {
            Self::Cons(left, right, _) | Self::BinOp(_, left, right, _) => Some((left, right)),
            _ => None,
        }
    }
}

impl Linked for Pattern {
    fn links(&mut self) -> Option<(&mut AstLink<Self>, &mut AstLink<Self>)> {
        match self {
            Self::Cons(left, right, _) | Self::Concat(left, right, _) => Some((left, right)),
            _ => None,
        }
    }
}

impl<T: Linked> AstLink<T> {
    pub fn into_inner(mut self) -> T {
        *self.0.take().unwrap()
    }
}

impl<T: Linked> From<T> for AstLink<T> {
    fn from(value: T) -> Self {
        Self(Some(Box::new(value)))
    }
}

impl<T: Linked> AsRef<T> for AstLink<T> {
    fn as_ref(&self) -> &T {
        self.0.as_deref().unwrap()
    }
}

impl<T: Linked> Deref for AstLink<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.as_ref()
    }
}

impl<T: Linked> DerefMut for AstLink<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_deref_mut().unwrap()
    }
}

impl<T: Linked + fmt::Debug> fmt::Debug for AstLink<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_ref().fmt(f)
    }
}

impl<T: Linked + Clone> Clone for AstLink<T> {
    fn clone(&self) -> Self {
        Self::from(self.as_ref().clone())
    }
}

impl<T: Linked> Drop for AstLink<T> {
    fn drop(&mut self) {
        let Some(mut node) = self.0.take() else {
            return;
        };
        let mut pending = Vec::new();
        loop {
            if let Some((left, right)) = node.links() {
                // Remove both links before dropping the node so their destructors
                // do not recurse. Keep the left-to-right destruction order.
                if let Some(right) = right.0.take() {
                    pending.push(right);
                }
                if let Some(left) = left.0.take() {
                    node = left;
                    continue;
                }
            }
            let Some(next) = pending.pop() else { break };
            node = next;
        }
    }
}
