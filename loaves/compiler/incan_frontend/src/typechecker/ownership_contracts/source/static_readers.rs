//! Project module static effects onto the ordinary lazy-reader ownership graph.

use super::{Access, Builder, CallableSource, Event, Graph, Root, Span, TypeChecker, Unavailable};
use crate::typechecker::ownership_contracts::static_readers::CallEffects;
use incan_semantics_core::CanonicalSymbolId;

/// Build one conflict-only source graph after every selected callable has finished checking. It never grants an
/// executable ownership profile or changes the value semantics of an unrelated local.
pub(in crate::typechecker::ownership_contracts) fn build_static_reader_graph(
    checker: &TypeChecker,
    callable: CallableSource<'_>,
    span: Span,
    owner: &CanonicalSymbolId,
    effects: &CallEffects,
    deferred: &CallEffects,
    touches: &super::super::static_reader_locks::StaticTouches,
) -> Result<Graph, Unavailable> {
    let mut builder = Builder::new(checker, owner, false, span, true);
    builder.static_effects = Some(effects);
    builder.static_deferred = Some(deferred);
    builder.static_touches = Some(touches);
    builder.inputs(callable.params(), owner)?;
    builder.receiver_root(callable.receiver())?;
    builder.block(callable.body(), vec![0])?;
    Ok(builder.graph)
}

impl Builder<'_> {
    /// An ordinary call has no checked retained-input contract. A static-dependent reader cannot cross that
    /// boundary unless the caller uses an explicit independent snapshot or a proven borrowed input contract.
    pub(super) fn refuse_static_reader_argument(&self, value: &super::Spanned<super::Expr>) -> Result<(), Unavailable> {
        if self.static_effects.is_none() {
            return Ok(());
        }
        let static_dependency = |root: &CanonicalSymbolId| {
            self.graph.dependent_locals.get(root).is_some_and(|loans| {
                loans.iter().any(|id| {
                    self.graph.loans.get(id.0).is_some_and(|loan| {
                        matches!(&loan.source.root, Root::Binding(source)
                    if source.kind == incan_semantics_core::SemanticSourceTargetKind::Static)
                    })
                })
            })
        };
        if super::super::static_readers::value_has_static_reader(value, &self.checker.type_info)
            || crate::ast_walk::any_spanned_expr_in_expr(value, |_, span| {
                self.checker
                    .type_info
                    .resolved_identity(span)
                    .is_some_and(static_dependency)
            })
        {
            return Err(Unavailable {
                span: value.span,
                reason: "the generator or a Callable retaining it may escape through this call".into(),
            });
        }
        Ok(())
    }

    /// Admit the same native collection and immediate-view contracts as eager static loops. A checked lazy header
    /// must never silently materialize a view merely because its guarded lowering shape is unavailable.
    pub(super) fn require_static_source_shape(&self, value: &super::Spanned<super::Expr>) -> Result<(), Unavailable> {
        if self.static_effects.is_none() {
            return Ok(());
        }
        let facts = &self.checker.type_info;
        let mut roots = std::collections::BTreeSet::new();
        super::super::static_readers::source_place(value, facts, &mut roots);
        if roots.is_empty() || static_source_shape(value, facts) {
            return Ok(());
        }
        Err(Unavailable { span: value.span,
            reason: "this source selection has no proven guarded iterator contract; use a whole collection or a supported immediate view".into() })
    }

    /// Capturing an owning value can call its copy implementation before deferred work begins. Retain the same
    /// compiler-owned layout contract as eager loops; explicit references and Copy inputs invoke no copy hook.
    pub(super) fn require_static_capture_effects(
        &self,
        ty: &super::ResolvedType,
        span: Span,
    ) -> Result<(), Unavailable> {
        if self.static_effects.is_none()
            || self.copy_value(ty)
            || matches!(
                ty,
                super::ResolvedType::Ref(_) | super::ResolvedType::RefMut(_) | super::ResolvedType::Function(..)
            )
            || incan_semantics_core::body_ir::native_value(&crate::typechecker::type_info::semantic_type_from_resolved(
                ty,
            ))
        {
            return Ok(());
        }
        Err(Unavailable {
            span,
            reason: "an owning deferred capture may run copy code with unproven static effects".into(),
        })
    }

    /// Keep a lazy environment's effect identity in the ordinary retained-loan graph. The root represents
    /// environment storage, not a borrowed source payload, and remains valid for the enclosing checked frame.
    pub(super) fn retain_static_environment(
        &mut self,
        span: Span,
        result: &mut super::retained_results::RetainedResult,
    ) {
        if let Some(effects) = self.static_deferred
            && let Some(writes) = effects.get(&span)
        {
            let origins = environment_origins(&self.graph, &result.loans);
            if !origins.is_empty()
                && writes.iter().all(|root| {
                    origins
                        .iter()
                        .any(|origin| effects.get(origin).is_some_and(|known| known.contains(root)))
                })
            {
                return;
            }
            let root = Root::DeferredEnvironment {
                owner: self.owner.clone(),
                expression: span,
            };
            self.graph.permissions.insert(
                root.clone(),
                super::Permission {
                    exclusive: false,
                    writable: false,
                    transferable: false,
                    caller_visible: false,
                },
            );
            let place = super::Place {
                root,
                projection: Vec::new(),
            };
            let loan = super::LoanId(self.graph.loans.len());
            self.graph.loans.push(super::Loan {
                source: place,
                kind: super::LoanKind::Shared,
                writable: false,
                parent: None,
                span,
            });
            result.incoming = self.event(std::mem::take(&mut result.incoming), Event::Borrow(loan), span);
            result.loans.push(loan);
        }
    }

    /// Execute the work retained by every environment ancestor at a poll. Reborrows, aliases and Callable captures
    /// already preserve these exact loan identities, so no second value-flow graph is needed.
    pub(super) fn poll_static_environments(
        &mut self,
        loans: &[super::LoanId],
        span: Span,
        incoming: Vec<usize>,
    ) -> Vec<usize> {
        let Some(effects) = self.static_deferred else {
            return incoming;
        };
        let mut writes = std::collections::BTreeSet::new();
        let mut touched = std::collections::BTreeSet::new();
        for origin in environment_origins(&self.graph, loans) {
            if let Some(deferred) = effects.get(&origin) {
                writes.extend(deferred.iter().cloned());
            }
            if let Some(deferred) = self.static_touches.and_then(|touches| touches.deferred.get(&origin)) {
                touched.extend(deferred.iter().cloned());
            }
        }
        let incoming = self.static_reads(touched, span, incoming);
        self.static_writes(writes, span, incoming)
    }

    /// Execute a known lexical Callable's body effects at its invocation, before the captured-loan reads that keep
    /// those sources live for the complete call. This replaces the unknown function-value effect at that position.
    pub(super) fn static_deferred_effects(&mut self, expression: Span, span: Span, incoming: Vec<usize>) -> Vec<usize> {
        let touched = self
            .static_touches
            .and_then(|touches| touches.deferred.get(&expression))
            .cloned();
        let incoming = self.static_reads(touched.into_iter().flatten(), span, incoming);
        let Some(writes) = self.static_deferred.and_then(|effects| effects.get(&expression)) else {
            return incoming;
        };
        self.static_writes(writes.iter().cloned(), span, incoming)
    }

    /// Record the lockable statics an evaluated position reaches as reads, so a live reader's lock check sees them.
    /// A read changes nothing the ordinary conflicts check; it only names the storage this position locks.
    fn static_reads(
        &mut self,
        touched: impl IntoIterator<Item = CanonicalSymbolId>,
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Vec<usize> {
        for identity in touched {
            let Ok(place) = self.root(&identity, span) else {
                continue;
            };
            incoming = self.event(
                incoming,
                Event::Access {
                    place,
                    access: Access::Read,
                    through: None,
                },
                span,
            );
        }
        incoming
    }

    /// Emit possible source writes only for roots admitted by this source-only static graph.
    fn static_writes(
        &mut self,
        writes: impl IntoIterator<Item = CanonicalSymbolId>,
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Vec<usize> {
        for root in writes {
            let root = Root::Binding(root);
            if self.graph.permissions.contains_key(&root) {
                incoming = self.event(
                    incoming,
                    Event::Access {
                        place: super::Place {
                            root,
                            projection: Vec::new(),
                        },
                        access: Access::Write,
                        through: None,
                    },
                    span,
                );
            }
        }
        incoming
    }

    /// Record the selected call's possible static writes after evaluating its arguments. The ordinary flow engine
    /// decides whether an actual retained source is live here; writes after its final use remain legal.
    pub(super) fn static_call_effects(&mut self, span: Span, incoming: Vec<usize>) -> Vec<usize> {
        if self.static_lexical_calls.contains(&span) {
            return incoming;
        }
        let touched = self
            .static_touches
            .and_then(|touches| touches.calls.get(&span))
            .cloned();
        let incoming = self.static_reads(touched.into_iter().flatten(), span, incoming);
        let Some(writes) = self.static_effects.and_then(|effects| effects.get(&span)) else {
            return incoming;
        };
        self.static_writes(writes.iter().cloned(), span, incoming)
    }
}

/// Check a header by canonical operations and checked carrier types, preserving authored snapshot boundaries.
fn static_source_shape(value: &super::Spanned<super::Expr>, facts: &crate::typechecker::TypeCheckInfo) -> bool {
    use super::{Expr, ResolvedType};
    use incan_lang::lang::types::collections::{self, CollectionTypeId};
    let whole = |value: &super::Spanned<Expr>, collection| {
        super::super::checked_graph_place(value, facts).is_some_and(|place| {
            place.projection.is_empty()
                && matches!(place.root, Root::Binding(root)
                if root.kind == incan_semantics_core::SemanticSourceTargetKind::Static)
        }) && matches!(facts.expr_type(value.span), Some(ResolvedType::Generic(name, _))
            if collections::from_str(name) == Some(collection))
    };
    if let Some(place) = super::super::checked_graph_place(value, facts) {
        return place.projection.is_empty() && matches!(facts.expr_type(value.span), Some(ResolvedType::Str))
            || place.projection.is_empty()
                && [CollectionTypeId::List, CollectionTypeId::Dict, CollectionTypeId::Set]
                    .iter()
                    .any(|id| whole(value, *id));
    }
    match &value.node {
        Expr::Paren(inner) => static_source_shape(inner, facts),
        Expr::Slice(base, _) => whole(base, CollectionTypeId::List),
        Expr::MethodCall(receiver, _, _, _) if super::super::builtins::dictionary_source(facts, value.span) => {
            whole(receiver, CollectionTypeId::Dict)
        }
        Expr::MethodCall(receiver, _, _, _)
            if super::super::builtins::retained_iterator_method(facts, value.span).is_some() =>
        {
            static_source_shape(receiver, facts)
        }
        Expr::Call(_, _, arguments) => {
            let values: Vec<_> = arguments
                .iter()
                .filter_map(|arg| match arg {
                    super::CallArg::Positional(value) | super::CallArg::Named(_, value) => Some(value),
                    _ => None,
                })
                .collect();
            match (facts.resolved_builtin_call(value.span), values.as_slice()) {
                (Some(incan_lang::lang::builtins::BuiltinFnId::Enumerate), [source]) => {
                    whole(source, CollectionTypeId::List)
                }
                (Some(incan_lang::lang::builtins::BuiltinFnId::Sorted), [source]) => {
                    whole(source, CollectionTypeId::List)
                        && matches!(facts.expr_type(source.span), Some(ResolvedType::Generic(_, members))
                        if matches!(members.as_slice(), [ResolvedType::Str | ResolvedType::Int | ResolvedType::Bool]))
                }
                (Some(incan_lang::lang::builtins::BuiltinFnId::Zip), [left, right]) => {
                    whole(left, CollectionTypeId::List) && whole(right, CollectionTypeId::List)
                }
                _ => false,
            }
        }
        Expr::Generator(generator) => generator.clauses.iter().all(|clause| match clause {
            crate::ast::ComprehensionClause::For { iter, .. } => {
                let mut roots = std::collections::BTreeSet::new();
                super::super::static_readers::source_place(iter, facts, &mut roots);
                roots.is_empty() || static_source_shape(iter, facts)
            }
            _ => true,
        }),
        _ => false,
    }
}

/// Traverse each retained environment ancestor once at this evaluated poll. Reborrows preserve the birth identity,
/// so pure adapters share one marker instead of growing the graph by one redundant environment per chain link.
fn environment_origins(graph: &Graph, loans: &[super::LoanId]) -> std::collections::BTreeSet<Span> {
    let mut pending = loans.to_vec();
    let mut visited = std::collections::BTreeSet::new();
    let mut origins = std::collections::BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let loan = &graph.loans[id.0];
        if let Root::DeferredEnvironment { expression, .. } = loan.source.root {
            origins.insert(expression);
        }
        pending.extend(loan.parent);
    }
    origins
}
