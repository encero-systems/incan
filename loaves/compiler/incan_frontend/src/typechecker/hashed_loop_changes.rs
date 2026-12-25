//! What the body of a loop over a builtin dict or set may change of the collection it visits.
//!
//! Such a loop walks its collection with one native iterator, which holds the collection until the loop ends (RFC
//! 164), so the body cannot change which entries are left to visit: it may not add or remove one, by an index write
//! with another key or by a method that changes the collection, and may not replace the collection or its owner. A
//! loop over a dict may change the value of the entry it visits, `table[key] = ...` with its own key or through
//! `values()`; it then holds the dict exclusively, and its body reaches the dict only through that entry and fields
//! beside the dict's. A loop over a copy of the keys, `for key in table.keys()`, may change the dict freely.

use crate::ast::{Expr, Pattern, Span, Spanned};
use crate::diagnostics::CompileError;
use crate::symbols::ResolvedType;
use crate::typechecker::helpers::{borrowed_value_type, collection_type_id};
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use super::receiver_change::ReceiverChange;
use super::{LoopContext, TypeChecker};

/// The checked code of a refused change to storage a loop still visits.
const ITERATED_PLACE_CHANGE: &str = "INCAN-T0121";

/// The binding or receiver a visited collection is reached through.
#[derive(Debug, Clone, PartialEq)]
enum LoopRoot {
    Binding(CanonicalSymbolId),
    Receiver,
}

/// A visited collection's place: its root and the fields from it, by name.
#[derive(Debug, Clone, PartialEq)]
struct LoopPlace {
    root: LoopRoot,
    fields: Vec<String>,
}

impl LoopPlace {
    /// Whether this place is `other` or holds it.
    fn holds(&self, other: &LoopPlace) -> bool {
        self.root == other.root && other.fields.starts_with(&self.fields)
    }

    /// Whether this place is a field beside `other`'s, reached from the same root by another field.
    fn beside(&self, other: &LoopPlace) -> bool {
        self.root == other.root
            && self
                .fields
                .iter()
                .zip(&other.fields)
                .any(|(field, other)| field != other)
    }
}

/// The collection a loop over a builtin dict or set visits, and what its body did with it.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct HashedIteration {
    place: LoopPlace,
    /// The collection as the source spells it, for diagnostics.
    spelled: String,
    dictionary: bool,
    /// The loop's own key, when it loops over a dict's keys.
    key: Option<CanonicalSymbolId>,
    /// The places that name the entry the loop visits (`table` in `table[key]`).
    entries: Vec<Span>,
    /// The fields beside the collection's that the body names.
    beside: Vec<Span>,
    /// Every name of the collection's root in the body.
    mentions: Vec<Span>,
    /// Whether the body changes the value of the entry it visits.
    changes_entry: bool,
}

impl TypeChecker {
    /// Record the collection a statement loop visits when it is a builtin dict or set reached through a binding or
    /// `self`, directly or through a dict's `values()`.
    pub(in crate::typechecker) fn note_hashed_iteration(&mut self, iter: &Spanned<Expr>, pattern: &Spanned<Pattern>) {
        let (collection, through_values) = match &iter.node {
            Expr::MethodCall(base, method, _, args) if method == "values" && args.is_empty() => (base.as_ref(), true),
            _ => (iter, false),
        };
        let Some(kind) = self
            .type_info
            .expr_type(collection.span)
            .map(|ty| borrowed_value_type(ty.clone()))
            .and_then(|ty| match ty {
                ResolvedType::Generic(name, _) => collection_type_id(&name),
                _ => None,
            })
            .filter(|kind| matches!(kind, CollectionTypeId::Dict | CollectionTypeId::Set))
        else {
            return;
        };
        if through_values && kind != CollectionTypeId::Dict {
            return;
        }
        let (Some(place), Some(spelled)) = (self.loop_place(collection), spelled_place(collection)) else {
            return;
        };
        let key = match &pattern.node {
            Pattern::Binding(name) | Pattern::MutBinding(name) if !through_values && kind == CollectionTypeId::Dict => {
                self.type_info.resolved_write_identity(pattern.span, name).cloned()
            }
            _ => None,
        };
        if let Some(context) = self.loop_stack.last_mut() {
            context.hashed_iteration = Some(HashedIteration {
                place,
                spelled,
                dictionary: kind == CollectionTypeId::Dict,
                key,
                entries: Vec::new(),
                beside: Vec::new(),
                mentions: Vec::new(),
                changes_entry: false,
            });
        }
    }

    /// Note what a checked expression inside a loop over a dict or set does with the visited collection: names its
    /// root, names its visited entry or a field beside it, or calls a method that changes it or its entry.
    pub(in crate::typechecker) fn note_hashed_loop_expr(&mut self, expr: &Spanned<Expr>) {
        if !self.in_hashed_loop() {
            return;
        }
        match &expr.node {
            Expr::Ident(_) | Expr::SelfExpr => {
                let Some(root) = self.loop_place(expr) else { return };
                for loop_ in self.hashed_iterations_mut() {
                    if loop_.place.root == root.root {
                        loop_.mentions.push(expr.span);
                    }
                }
            }
            Expr::Index(base, index) => {
                let place = self.loop_place(base);
                let key = self.read_identity(index);
                for loop_ in self.hashed_iterations_mut() {
                    if place.as_ref() == Some(&loop_.place) && key.is_some() && key == loop_.key {
                        loop_.entries.push(base.span);
                    }
                }
            }
            Expr::Field(..) => {
                let Some(place) = self.loop_place(expr) else { return };
                for loop_ in self.hashed_iterations_mut() {
                    if place.beside(&loop_.place) {
                        loop_.beside.push(expr.span);
                    }
                }
            }
            Expr::MethodCall(base, method, ..) => {
                let Some(receiver) = self.type_info.expr_type(base.span).cloned() else {
                    return;
                };
                if self.method_receiver_change(&receiver, method, expr.span) != ReceiverChange::Changes {
                    return;
                }
                let place = self.loop_place(base);
                let entry = self.visited_entry(base);
                let mut refused = None;
                for (position, loop_) in self.hashed_iterations_mut().enumerate() {
                    if place.as_ref().is_some_and(|place| place.holds(&loop_.place)) {
                        refused = refused.or(Some((loop_.spelled.clone(), loop_.dictionary)));
                    } else if entry == Some(position) {
                        loop_.changes_entry = true;
                    }
                }
                if let Some((spelled, dictionary)) = refused {
                    self.errors
                        .push(changed_while_iterating(&spelled, dictionary, expr.span));
                }
            }
            _ => {}
        }
    }

    /// Note an index write inside a loop over a dict or set: the loop's own key changes the visited entry, and any
    /// other key can add one.
    pub(in crate::typechecker) fn note_hashed_index_write(
        &mut self,
        object: &Spanned<Expr>,
        index: &Spanned<Expr>,
        span: Span,
    ) {
        if !self.in_hashed_loop() {
            return;
        }
        let place = self.loop_place(object);
        let key = self.read_identity(index);
        let entry = self.visited_entry(object);
        let mut refused = None;
        for (position, loop_) in self.hashed_iterations_mut().enumerate() {
            if place.as_ref() == Some(&loop_.place) {
                if key.is_some() && key == loop_.key {
                    loop_.entries.push(object.span);
                    loop_.changes_entry = true;
                } else {
                    refused = refused.or(Some((loop_.spelled.clone(), loop_.dictionary)));
                }
            } else if entry == Some(position) {
                loop_.changes_entry = true;
            }
        }
        if let Some((spelled, dictionary)) = refused {
            self.errors.push(changed_while_iterating(&spelled, dictionary, span));
        }
    }

    /// Note a field write inside a loop over a dict or set: a field of the visited entry changes it, and a field that
    /// holds the collection replaces it.
    pub(in crate::typechecker) fn note_hashed_field_write(&mut self, object: &Spanned<Expr>, field: &str, span: Span) {
        if !self.in_hashed_loop() {
            return;
        }
        let entry = self.visited_entry(object);
        let target = self.loop_place(object).map(|mut place| {
            place.fields.push(field.to_string());
            place
        });
        let mut refused = None;
        for (position, loop_) in self.hashed_iterations_mut().enumerate() {
            if entry == Some(position) {
                loop_.changes_entry = true;
            } else if target.as_ref().is_some_and(|target| target.holds(&loop_.place)) {
                refused = refused.or(Some(loop_.spelled.clone()));
            }
        }
        if let Some(spelled) = refused {
            self.errors.push(replaced_while_iterating(&spelled, span));
        }
    }

    /// Note an assignment to a binding inside a loop over a dict or set, which replaces the collection the binding
    /// holds.
    pub(in crate::typechecker) fn note_hashed_binding_write(&mut self, name: &str, span: Span) {
        if !self.in_hashed_loop() {
            return;
        }
        let Some(identity) = self.type_info.resolved_write_identity(span, name).cloned() else {
            return;
        };
        let root = LoopRoot::Binding(identity);
        let refused = self
            .loop_stack
            .iter()
            .filter_map(|context| context.hashed_iteration.as_ref())
            .find(|loop_| loop_.place.root == root)
            .map(|loop_| loop_.spelled.clone());
        if let Some(spelled) = refused {
            self.errors.push(replaced_while_iterating(&spelled, span));
        }
    }

    /// Refuse, once a loop's body is checked, a loop that changes the value of the entry it visits and also names
    /// its dict, or the dict's owner, other than through that entry or a field beside the dict's.
    pub(in crate::typechecker) fn finish_hashed_iteration(&mut self, context: Option<&LoopContext>) {
        let Some(loop_) = context.and_then(|context| context.hashed_iteration.as_ref()) else {
            return;
        };
        if !loop_.changes_entry {
            return;
        }
        let covered = |span: &Span| {
            loop_
                .entries
                .iter()
                .chain(&loop_.beside)
                .any(|outer| outer.start <= span.start && span.end <= outer.end)
        };
        if let Some(span) = loop_.mentions.iter().find(|span| !covered(span)) {
            self.errors.push(used_while_changing_entries(&loop_.spelled, *span));
        }
    }

    /// Whether any active loop visits a dict or set.
    fn in_hashed_loop(&self) -> bool {
        self.loop_stack.iter().any(|context| context.hashed_iteration.is_some())
    }

    /// The active loops over a dict or set, innermost last.
    fn hashed_iterations_mut(&mut self) -> impl Iterator<Item = &mut HashedIteration> {
        self.loop_stack
            .iter_mut()
            .filter_map(|context| context.hashed_iteration.as_mut())
    }

    /// The position, among the active loops over a dict or set, of the loop whose visited entry `expr` names or
    /// reaches through fields (`table[key]`, `table[key].count`).
    fn visited_entry(&self, expr: &Spanned<Expr>) -> Option<usize> {
        match &expr.node {
            Expr::Paren(inner) | Expr::Field(inner, _) => self.visited_entry(inner),
            Expr::Index(base, index) => {
                let place = self.loop_place(base)?;
                let key = self.read_identity(index)?;
                self.loop_stack
                    .iter()
                    .filter_map(|context| context.hashed_iteration.as_ref())
                    .position(|loop_| loop_.place == place && loop_.key.as_ref() == Some(&key))
            }
            _ => None,
        }
    }

    /// The binding a plain name reads.
    fn read_identity(&self, expr: &Spanned<Expr>) -> Option<CanonicalSymbolId> {
        match &expr.node {
            Expr::Paren(inner) => self.read_identity(inner),
            Expr::Ident(_) => self.type_info.resolved_identity(expr.span).cloned(),
            _ => None,
        }
    }

    /// The place a name, `self` or a field of one names. A static is not reached through a place.
    fn loop_place(&self, expr: &Spanned<Expr>) -> Option<LoopPlace> {
        match &expr.node {
            Expr::Paren(inner) => self.loop_place(inner),
            Expr::SelfExpr => Some(LoopPlace {
                root: LoopRoot::Receiver,
                fields: Vec::new(),
            }),
            Expr::Ident(_) => {
                let identity = self.type_info.resolved_identity(expr.span)?;
                (identity.kind != SemanticSourceTargetKind::Static).then(|| LoopPlace {
                    root: LoopRoot::Binding(identity.clone()),
                    fields: Vec::new(),
                })
            }
            Expr::Field(object, field) => {
                let mut place = self.loop_place(object)?;
                place.fields.push(field.clone());
                Some(place)
            }
            _ => None,
        }
    }
}

/// The source spelling of a name, `self` or a field of one.
fn spelled_place(expr: &Spanned<Expr>) -> Option<String> {
    match &expr.node {
        Expr::Paren(inner) => spelled_place(inner),
        Expr::SelfExpr => Some("self".into()),
        Expr::Ident(name) => Some(name.clone()),
        Expr::Field(object, field) => Some(format!("{}.{field}", spelled_place(object)?)),
        _ => None,
    }
}

/// Refuse adding or removing an entry of a collection a loop visits.
fn changed_while_iterating(place: &str, dictionary: bool, span: Span) -> CompileError {
    let copy = if dictionary {
        format!("a copy of the keys, `for key in {place}.keys():`")
    } else {
        "a copy of the set".to_string()
    };
    CompileError::type_error(
        format!("Cannot add to or remove from '{place}' while iterating '{place}'"),
        span,
    )
    .with_stable_code(ITERATED_PLACE_CHANGE)
    .with_hint(format!(
        "Loop over {copy}, or collect the changes and apply them after the loop"
    ))
}

/// Refuse replacing a collection a loop visits, or the value that holds it.
fn replaced_while_iterating(place: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!("Cannot replace '{place}' or its parent while iterating '{place}'"),
        span,
    )
    .with_stable_code(ITERATED_PLACE_CHANGE)
    .with_hint("Finish the loop before replacing the collection, or loop over a copy of its keys")
}

/// Refuse naming a dict other than through the visited entry in a loop that changes the value of that entry.
fn used_while_changing_entries(place: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!("Cannot use '{place}' here while the loop changes the value of the entry it visits"),
        span,
    )
    .with_stable_code(ITERATED_PLACE_CHANGE)
    .with_hint(format!(
        "Reach '{place}' only through the entry the loop visits, or loop over a copy of the keys, `for key in {place}.keys():`"
    ))
}

#[cfg(test)]
#[path = "hashed_loop_changes_tests.rs"]
mod tests;
