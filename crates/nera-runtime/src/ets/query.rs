//! The read-only subset of ETS match specifications used by Poolboy.

use super::{
    copy_to_process_heap, single_list, stored_to_heap_tuple, triple_fields, EtsError, EtsStorage,
    StoredTuple, TableRef,
};
use crate::atom_table::global_atom_table;
use crate::ffi::compare::compare_terms_mode;
use crate::heap::ProcessHeap;
use crate::term::{BoxedHeader, ErlTerm, BOXED_TUPLE};
use std::collections::{btree_map::Entry, BTreeMap};

struct Head {
    fields: Option<Vec<Field>>,
    bindings: BTreeMap<(usize, String), usize>,
}

enum Field {
    Wildcard,
    Exact(ErlTerm),
    SameAs(usize),
}

enum Value {
    Constant(ErlTerm),
    Bound(usize),
    Object,
    Bindings,
}

enum Output {
    Value(Value),
    Tuple(Vec<Value>),
}

struct Clause {
    head: Head,
    output: Output,
}

fn atom_name(term: ErlTerm) -> Option<String> {
    global_atom_table().resolve(term.as_atom_id()?)
}

fn variable_key(name: &str) -> Option<(usize, String)> {
    let digits = name.strip_prefix('$')?;
    if digits.is_empty()
        || (digits.starts_with('0') && digits.len() > 1)
        || !digits.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    // Canonical decimal strings sort numerically by length, then by digits.
    // Nera keeps oversized numbers distinct; OTP's internal index is bounded.
    Some((digits.len(), name.to_owned()))
}

unsafe fn tuple_fields(term: ErlTerm) -> Option<Vec<ErlTerm>> {
    let ptr = term.as_boxed_ptr()?;
    let header = BoxedHeader(*ptr);
    (header.subtype() == BOXED_TUPLE).then(|| {
        (1..=header.arity() as usize)
            .map(|i| ErlTerm(*ptr.add(i)))
            .collect()
    })
}

unsafe fn scalar(term: ErlTerm) -> bool {
    !term.is_cons() && !term.is_tuple() && !term.is_map()
}

impl Head {
    unsafe fn parse(term: ErlTerm) -> Result<Self, EtsError> {
        let mut bindings = BTreeMap::new();
        let fields = if atom_name(term).as_deref() == Some("_") {
            None
        } else {
            let terms = tuple_fields(term).ok_or(EtsError::UnsupportedMatchSpec)?;
            let mut fields = Vec::with_capacity(terms.len());
            for (position, term) in terms.into_iter().enumerate() {
                let name = atom_name(term);
                let field = if let Some(var) = name.as_deref().and_then(variable_key) {
                    match bindings.entry(var) {
                        Entry::Occupied(entry) => Field::SameAs(*entry.get()),
                        Entry::Vacant(entry) => {
                            entry.insert(position);
                            Field::Wildcard
                        }
                    }
                } else if name.as_deref() == Some("_") {
                    Field::Wildcard
                } else if scalar(term) {
                    Field::Exact(term)
                } else {
                    return Err(EtsError::UnsupportedMatchSpec);
                };
                fields.push(field);
            }
            Some(fields)
        };
        Ok(Self { fields, bindings })
    }

    unsafe fn matches(&self, row: &StoredTuple) -> bool {
        self.fields.as_ref().is_none_or(|fields| {
            fields.len() == row.elements.len()
                && fields.iter().zip(&row.elements).all(|(field, &term)| {
                    let exact = match *field {
                        Field::Wildcard => return true,
                        Field::Exact(value) => value,
                        Field::SameAs(position) => row.elements[position],
                    };
                    compare_terms_mode(term, exact, true) == 0
                })
        })
    }
}

impl Value {
    unsafe fn parse(term: ErlTerm, head: &Head) -> Result<Self, EtsError> {
        let name = atom_name(term);
        if let Some(var) = name.as_deref().and_then(variable_key) {
            let &position = head.bindings.get(&var).ok_or(EtsError::InvalidMatchSpec)?;
            return Ok(Self::Bound(position));
        }
        match name.as_deref() {
            Some("$_") => Ok(Self::Object),
            Some("$$") => Ok(Self::Bindings),
            _ if scalar(term) => Ok(Self::Constant(term)),
            _ => Err(EtsError::UnsupportedMatchSpec),
        }
    }

    unsafe fn project(&self, head: &Head, row: &StoredTuple, heap: &mut ProcessHeap) -> ErlTerm {
        match *self {
            Self::Object => stored_to_heap_tuple(row, heap),
            Self::Bindings => {
                let values: Vec<_> = head
                    .bindings
                    .values()
                    .map(|&i| copy_to_process_heap(row.elements[i], heap))
                    .collect();
                heap.alloc_list_from_slice(&values)
            }
            Self::Bound(i) => copy_to_process_heap(row.elements[i], heap),
            Self::Constant(term) => term,
        }
    }
}

impl Clause {
    unsafe fn parse(term: ErlTerm) -> Result<Self, EtsError> {
        let [pattern, guards, body] = triple_fields(term)?;
        if !guards.is_nil() {
            return Err(EtsError::UnsupportedMatchSpec);
        }
        let head = Head::parse(pattern)?;
        let expression = single_list(body)?.ok_or(EtsError::InvalidMatchSpec)?;
        let output = if let Some(fields) = tuple_fields(expression) {
            // In a match-spec body {Expr} wraps a tuple constructor. A bare
            // tuple is a function call, not data.
            let [tuple] = fields.as_slice() else {
                return Err(EtsError::UnsupportedMatchSpec);
            };
            let values = tuple_fields(*tuple).ok_or(EtsError::UnsupportedMatchSpec)?;
            Output::Tuple(
                values
                    .into_iter()
                    .map(|value| Value::parse(value, &head))
                    .collect::<Result<_, _>>()?,
            )
        } else {
            Output::Value(Value::parse(expression, &head)?)
        };
        Ok(Self { head, output })
    }

    unsafe fn project(&self, row: &StoredTuple, heap: &mut ProcessHeap) -> ErlTerm {
        match &self.output {
            Output::Value(value) => value.project(&self.head, row, heap),
            Output::Tuple(values) => {
                let fields: Vec<_> = values
                    .iter()
                    .map(|value| value.project(&self.head, row, heap))
                    .collect();
                heap.alloc_tuple(&fields)
            }
        }
    }
}

/// # Safety
/// Input terms must remain live, immutable and unmoved throughout the call.
pub(crate) unsafe fn match_rows(
    table: impl TableRef,
    pattern: ErlTerm,
    heap: &mut ProcessHeap,
) -> Result<ErlTerm, EtsError> {
    query(
        table,
        &[Clause {
            head: Head::parse(pattern)?,
            output: Output::Value(Value::Bindings),
        }],
        heap,
    )
}

/// # Safety
/// Input terms must remain live, immutable and unmoved throughout the call.
pub(crate) unsafe fn select_rows(
    table: impl TableRef,
    mut spec: ErlTerm,
    heap: &mut ProcessHeap,
) -> Result<ErlTerm, EtsError> {
    let mut clauses = Vec::new();
    while let Some(cell) = spec.as_cons_ptr() {
        clauses.push(Clause::parse((*cell).head)?);
        spec = (*cell).tail;
    }
    if !spec.is_nil() {
        return Err(EtsError::InvalidMatchSpec);
    }
    query(table, &clauses, heap)
}

unsafe fn query(
    table: impl TableRef,
    clauses: &[Clause],
    heap: &mut ProcessHeap,
) -> Result<ErlTerm, EtsError> {
    let (_, table) = table.resolve().ok_or(EtsError::InvalidTable)?;
    if clauses.is_empty() {
        return Ok(ErlTerm::nil());
    }
    let mut results = Vec::new();
    // Test under the storage read lock and copy only projected values while
    // their StoredTuple still owns the backing memory.
    let mut visit = |row: &StoredTuple| {
        if let Some(clause) = clauses.iter().find(|c| c.head.matches(row)) {
            results.push(clause.project(row, heap));
        }
    };
    match &table.storage {
        EtsStorage::Set(rows) => rows.read().unwrap().values().for_each(visit),
        EtsStorage::OrderedSet(rows) => rows.read().unwrap().values().for_each(visit),
        EtsStorage::Bag(rows) | EtsStorage::DuplicateBag(rows) => {
            for row in rows.read().unwrap().values().flatten() {
                visit(row);
            }
        }
    }
    Ok(heap.alloc_list_from_slice(&results))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_decimal_binding_names_do_not_truncate_in_nera() {
        // Poolboy needs numeric binding order; the oversized name exercises Nera's parser.
        let mut keys: Vec<_> = [
            "$10",
            "$01",
            "$9999999999999999999999999",
            "$+1",
            "$2",
            "$0",
        ]
        .into_iter()
        .filter_map(variable_key)
        .collect();
        keys.sort();
        assert_eq!(
            keys.iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>(),
            ["$0", "$2", "$10", "$9999999999999999999999999"]
        );
    }
}
