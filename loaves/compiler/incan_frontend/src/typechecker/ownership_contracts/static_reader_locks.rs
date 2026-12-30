//! Keep a live static reader from taking a second static's lock.
//!
//! A lazy reader over a static holds that static's read lock from its creation to its last poll. An eager loop takes
//! every lock it needs at its entry, in the one global lock order; a lazy reader cannot, because the code between its
//! creation and its last poll is ordinary code. Taking another static's lock in that range, directly, through a
//! callee or in the reader's own deferred work, could wait on a thread that holds that lock and waits for the
//! reader's. A Copy scalar's cell is a leaf lock that is never held while another is taken, so it stays free.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::flow::{Analysis, Event, Graph, LoanId, Root};
use super::static_readers::CallEffects;
use crate::ast::{Declaration, Expr, Program, Span};
use crate::diagnostics::CompileError;
use crate::symbols::ResolvedType;
use crate::typechecker::TypeCheckInfo;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

/// The lockable statics each evaluated call may read or write through its callees, and each lazy expression's
/// deferred work, by the expression's span.
#[derive(Default)]
pub(super) struct StaticTouches {
    pub(super) calls: CallEffects,
    pub(super) deferred: CallEffects,
    /// Every lockable static this module or a reached body names.
    pub(super) lockable: BTreeSet<CanonicalSymbolId>,
}

/// Whether reading or writing a static of this checked type takes only a leaf lock.
pub(super) fn leaf_static(ty: &ResolvedType) -> bool {
    matches!(
        ty,
        ResolvedType::Int | ResolvedType::Float | ResolvedType::Bool | ResolvedType::Numeric(_)
    )
}

/// A referenced static whose access takes a lock that other code can hold, from its checked reference.
pub(super) fn lockable_reference(facts: &TypeCheckInfo, span: Span) -> Option<&CanonicalSymbolId> {
    facts
        .resolved_identity(span)
        .filter(|identity| identity.kind == SemanticSourceTargetKind::Static)
        .filter(|_| !facts.expr_type(span).is_some_and(leaf_static))
}

/// This module's lockable statics by declaration span, so the effect collector can name the ones a statement writes.
pub(super) fn lockable_statics(
    facts: &TypeCheckInfo,
    program: &Program,
) -> (HashMap<Span, usize>, Vec<CanonicalSymbolId>) {
    let mut slots = HashMap::new();
    let mut identities = Vec::new();
    for declaration in &program.declarations {
        let Declaration::Static(storage) = &declaration.node else {
            continue;
        };
        let Some(identity) = facts.declarations.declaration_identities.get(&declaration.span) else {
            continue;
        };
        if facts.expr_type(storage.value.span).is_some_and(leaf_static) {
            continue;
        }
        slots.insert(identity.declaration_span, identities.len());
        identities.push(identity.clone());
    }
    (slots, identities)
}

/// Refuse every access to a lockable static other than the ones a live reader already holds. A builtin zip takes
/// its two sources together in the global lock order, so its second source is not a later acquisition.
pub(super) fn lock_conflicts(
    graph: &Graph,
    analysis: &Analysis,
    body: &[crate::ast::Spanned<crate::ast::Statement>],
    facts: &TypeCheckInfo,
    lockable: &BTreeSet<CanonicalSymbolId>,
) -> Vec<CompileError> {
    let mut zips = Vec::new();
    crate::ast_walk::any_spanned_expr_in_body(body, |expr, span| {
        if matches!(expr, Expr::Call(..))
            && facts.resolved_builtin_call(span) == Some(incan_lang::lang::builtins::BuiltinFnId::Zip)
        {
            zips.push(span);
        }
        false
    });
    let within = |outer: Span, inner: Span| outer.start <= inner.start && inner.end <= outer.end;
    let mut errors = BTreeMap::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        let (accessed, created) = match &node.event {
            Event::Access { place, .. } => (static_root(&place.root), None),
            Event::Borrow(loan) => (loan_static(graph, *loan), Some(graph.loans[loan.0].span)),
            Event::Nothing => (None, None),
        };
        let Some(accessed) = accessed else { continue };
        if !lockable.contains(accessed) {
            continue;
        }
        // Only an operation that names a lockable static pays for the live-loan walk.
        let held = held_statics(graph, &analysis.live_before[index]);
        if held.contains_key(accessed) {
            continue;
        }
        let Some((holder, reader)) = held.iter().next().map(|(root, span)| (*root, *span)) else {
            continue;
        };
        if let Some(created) = created
            && zips.iter().any(|zip| within(*zip, created) && within(*zip, reader))
        {
            continue;
        }
        errors
            .entry((node.span, accessed.declaration_name.clone()))
            .or_insert_with(|| {
                let (other, held_name) = (&accessed.declaration_name, &holder.declaration_name);
                CompileError::type_error(
                    format!(
                        "cannot use static `{other}` while a generator still reads static `{held_name}`: the generator \
                     holds `{held_name}`'s lock until its last use, and taking `{other}`'s lock as well can deadlock \
                     with another thread"
                    ),
                    node.span,
                )
                .with_stable_code("INCAN-T0001")
                .with_related_span(reader, "the generator that holds this lock is created here")
                .with_hint(format!(
                    "Use `{other}` before creating the generator, collect the generator into a list first, or read an \
                 explicit `{held_name}.clone()` snapshot"
                ))
            });
    }
    errors.into_values().collect()
}

/// The statics the live loans read, each with the span of the loan that first lent it.
fn held_statics<'g>(graph: &'g Graph, live: &BTreeSet<LoanId>) -> BTreeMap<&'g CanonicalSymbolId, Span> {
    let mut held = BTreeMap::new();
    for loan in live {
        if let Some(root) = loan_static(graph, *loan) {
            held.entry(root).or_insert(graph.loans[loan.0].span);
        }
    }
    held
}

/// The static a loan lends, through every reborrow it derives from.
fn loan_static(graph: &Graph, loan: LoanId) -> Option<&CanonicalSymbolId> {
    std::iter::successors(Some(loan), |id| graph.loans.get(id.0).and_then(|loan| loan.parent))
        .find_map(|id| graph.loans.get(id.0).and_then(|loan| static_root(&loan.source.root)))
}

/// A graph root that names a static.
fn static_root(root: &Root) -> Option<&CanonicalSymbolId> {
    match root {
        Root::Binding(identity) if identity.kind == SemanticSourceTargetKind::Static => Some(identity),
        _ => None,
    }
}
