//! Project a checked local loan into its existing storage dependency without inventing a reference-valued owner.

use std::collections::BTreeMap;

use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess};

use super::{CheckedInputBody, CheckedInputSource, calls};
use crate::ast::{Expr, Spanned};
use crate::symbols::ResolvedType;
use crate::typechecker::TypeCheckInfo;

/// Borrowed local environments and reusable-view classifications, derived once for one immutable checked body.
/// The index accelerates lookup only; retained capture events remain the source of ownership authority.
pub(in crate::typechecker::ownership_contracts) struct ClosureLocals<'a> {
    records: BTreeMap<&'a CanonicalSymbolId, (&'a super::flow::ClosureCaptures, bool)>,
}

impl<'a> ClosureLocals<'a> {
    /// Classify each named environment once, borrowing its identity and payload until this body view is released.
    pub(super) fn new(facts: &TypeCheckInfo, graph: &'a super::flow::Graph) -> Self {
        let mut records = BTreeMap::new();
        for (span, closure) in &graph.closures {
            if let Some(local) = &closure.local {
                records
                    .entry(local)
                    .or_insert_with(|| (closure, facts.reusable_closure(graph, *span, closure)));
            }
        }
        Self { records }
    }

    /// Select a named environment by its complete checked identity, without rescanning the body.
    pub(super) fn captures(&self, local: &CanonicalSymbolId) -> Option<&'a super::flow::ClosureCaptures> {
        self.records.get(local).map(|(closure, _)| *closure)
    }

    /// Projected fields are independent storage, never the reusable view held by the local itself.
    fn reusable(&self, place: &super::flow::Place) -> bool {
        let super::flow::Root::Binding(local) = &place.root else {
            return false;
        };
        place.projection.is_empty() && self.records.get(local).is_some_and(|(_, reusable)| *reusable)
    }
}

impl TypeCheckInfo {
    /// Read the captured owners the invocation transfers. A projected field consumes its capture's environment
    /// once, using the same projected transfer facts that diagnostics use to show the explicit clone remedy.
    pub(crate) fn closure_transfers(&self, span: HirSourceSpan) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.closure_transfer_places(span)
            .filter_map(|place| match &place.root {
                super::flow::Root::Binding(identity) => Some(identity),
                _ => None,
            })
    }

    /// Whether an owned input of a native call receives a reusable Callable, whose name stays usable after the call.
    pub(in crate::typechecker::ownership_contracts) fn reusable_callable_argument(
        &self,
        closures: &ClosureLocals<'_>,
        call: HirSourceSpan,
        argument: &super::flow::InvocationArgument,
    ) -> bool {
        argument.access == IncanInputAccess::Owned
            && argument.loan.is_none()
            && self
                .protocols
                .explicit_input_calls
                .get(&call)
                .is_some_and(|call| call.kind == super::super::InputCallKind::Native)
            && argument.source.as_ref().is_some_and(|place| closures.reusable(place))
    }

    /// Classify one environment from its authenticated captures and deferred effects. Both the source producer
    /// and immutable body index use this rule: no loan, boxed storage, consuming invocation or non-Copy capture.
    pub(in crate::typechecker::ownership_contracts) fn reusable_closure(
        &self,
        graph: &super::flow::Graph,
        span: HirSourceSpan,
        closure: &super::flow::ClosureCaptures,
    ) -> bool {
        closure.loans.is_empty()
            && !self.rust.closure_storage.contains_key(&span)
            && self.closure_transfers(span).next().is_none()
            && closure.reads.iter().all(|(_, node)| {
                matches!(
                    graph.nodes.get(*node).map(|node| &node.event),
                    Some(super::flow::Event::Access {
                        access: super::flow::Access::Read,
                        through: None,
                        ..
                    })
                )
            })
    }

    /// Select the checked lexical owner of this closure. Restored nested identities precede current declaration
    /// bindings, and an ordinary function can never authorize a closure invocation's flow.
    pub(in crate::typechecker::ownership_contracts) fn closure_input_owner(
        &self,
        span: HirSourceSpan,
    ) -> Option<&CanonicalSymbolId> {
        self.declarations
            .nested_declaration_identities
            .get(&span)
            .or_else(|| {
                self.declarations
                    .function_bindings_by_span
                    .get(&span)?
                    .identity
                    .as_ref()
            })
            .filter(|identity| crate::closure_body::is_closure(identity))
    }

    /// Read the invocation's exact moved places without erasing their field projections. Checking and lowering
    /// use their root identities; diagnostics keep the projection so the suggested body clone copies that value.
    pub(in crate::typechecker::ownership_contracts) fn closure_transfer_places(
        &self,
        span: HirSourceSpan,
    ) -> impl Iterator<Item = &super::flow::Place> {
        self.closure_input_owner(span)
            .and_then(|owner| self.protocols.explicit_input_flow.get(owner))
            .into_iter()
            .flat_map(|flow| match flow {
                super::InputFlow::Checked { graph, .. } => graph.nodes.as_slice(),
                _ => &[],
            })
            .filter_map(|node| match &node.event {
                super::flow::Event::Access {
                    place,
                    access: super::flow::Access::Move,
                    through: None,
                } => Some(place),
                _ => None,
            })
    }
}

/// A local alias retains its declared value type and permissions while referring to another checked source place.
/// Its destination identity is a source binding, never an independent native owner or a drop obligation.
pub(crate) struct CheckedLocalInputLoan<'a> {
    /// Exact canonical local that declared the alias.
    pub destination: &'a CanonicalSymbolId,
    /// Logical referent type, independent of any native reference carrier.
    pub value_type: &'a ResolvedType,
    /// Shared or exclusive access established by the declaration and source loan together.
    pub access: IncanInputAccess,
    /// Whether the source binding separately permits writes through the loan.
    pub writable: bool,
    /// Canonical source storage, including each static stored-field identity.
    pub source: CheckedInputSource,
}

/// An owned declaration receives either an authenticated stored value or a fresh checked initializer. It creates
/// independent destination storage; the optional source describes the transferred value, never a retained loan.
pub(crate) struct CheckedOwnedLocal<'a> {
    /// Underlying checked value type, without the source annotation wrapper.
    pub value_type: &'a ResolvedType,
    /// Exact source owner and field path, or no owner for a fresh initializer.
    pub source: Option<CheckedInputSource>,
}

impl<'a> CheckedInputBody<'a> {
    /// Whether this aggregate expression physically stores references retained by its checked owned local.
    pub(crate) fn dependent_value(&self, span: HirSourceSpan) -> bool {
        self.graph.dependent_values.contains(&span)
    }

    /// Select the initializer retained by this exact declaration. The body proof has already authenticated its
    /// event index, Copy/Move agreement and canonical destination; no source-span search reconstructs the edge.
    pub(crate) fn owned_local(
        &self,
        destination: &CanonicalSymbolId,
        initializer: HirSourceSpan,
    ) -> Result<CheckedOwnedLocal<'a>, &'static str> {
        let retained = self
            .graph
            .owned_locals
            .get(destination)
            .ok_or("owned local has no retained initializer")?;
        let mode = self
            .facts
            .protocols
            .explicit_local_modes
            .get(destination)
            .ok_or("owned local has no checked annotation")?;
        if retained.initializer != initializer || mode.mode != OwnershipMode::Owned {
            return Err("owned initializer differs from its checked declaration");
        }
        Ok(CheckedOwnedLocal {
            value_type: &mode.value_type,
            source: retained.source.as_ref().map(calls::project_source).transpose()?,
        })
    }

    /// The result loan of a local still holding the full carrier, through parentheses. Extracting a payload
    /// reborrows this loan under the original call's span.
    pub(in crate::typechecker) fn carrier_loan(
        &self,
        expression: &Spanned<Expr>,
    ) -> Option<(super::flow::LoanId, &super::flow::Loan)> {
        let local = super::super::builtins::view_call(expression);
        if !matches!(local.node, Expr::Ident(_))
            || !self
                .facts
                .expr_type(local.span)
                .is_some_and(|ty| ty.is_result() || ty.is_option())
        {
            return None;
        }
        let id = *self.graph.local_loans.get(self.facts.resolved_identity(local.span)?)?;
        let loan = self.graph.loans.get(id.0)?;
        self.facts.selected_builtin_carrier_payload(loan.span)?;
        Some((id, loan))
    }

    /// The call a view's loan is keyed to: the expression's view call, or the carried call a local holds when the
    /// view is `?` on that local.
    pub(crate) fn view_call_span(&self, expression: &Spanned<Expr>) -> HirSourceSpan {
        let call = super::super::builtins::view_call(expression);
        self.carrier_loan(call).map_or(call.span, |(_, loan)| loan.span)
    }

    /// The access of an unannotated local bound to a returned view, when its loan is exactly its initializer
    /// call's result loan: the initializer itself, or the call `?` takes a carried view out of. Annotated locals and
    /// ordinary bindings return `None`.
    pub(crate) fn view_local(
        &self,
        destination: &CanonicalSymbolId,
        initializer: &Spanned<Expr>,
    ) -> Result<Option<IncanInputAccess>, &'static str> {
        // A closure local holds its closure value; its loan is the closure's captured borrow, not a view.
        if self.facts.protocols.explicit_local_modes.contains_key(destination)
            || self
                .graph
                .closures
                .values()
                .any(|closure| closure.local.as_ref() == Some(destination))
        {
            return Ok(None);
        }
        let Some(id) = self.graph.local_loans.get(destination) else {
            return Ok(None);
        };
        let loan = self
            .graph
            .loans
            .get(id.0)
            .ok_or("returned view local has no result loan")?;
        if loan.span != self.view_call_span(initializer) {
            return Err("returned view local differs from its initializer call");
        }
        Ok(Some(match loan.kind {
            super::flow::LoanKind::Exclusive => IncanInputAccess::Exclusive,
            super::flow::LoanKind::Shared => IncanInputAccess::Shared,
        }))
    }

    /// The access held by a local that stores a returned aggregate whole. Extracting a stored payload with `?`
    /// initializes a reference-valued binding through the ordinary assignment path.
    pub(crate) fn aggregate_view_local(
        &self,
        destination: &CanonicalSymbolId,
        initializer: &Spanned<Expr>,
    ) -> Result<Option<IncanInputAccess>, &'static str> {
        if self.facts.protocols.explicit_local_modes.contains_key(destination) {
            return Ok(None);
        }
        let mut expression = initializer;
        while let Expr::Paren(inner) = &expression.node {
            expression = inner;
        }
        if matches!(expression.node, Expr::Try(_)) {
            return Ok(None);
        }
        let Some(loans) = self.graph.dependent_locals.get(destination) else {
            return Ok(None);
        };
        if loans.is_empty() {
            return Err("aggregate view local must retain at least one source loan");
        };
        let call = super::super::builtins::view_call(initializer);
        let Some((access, ..)) = self.facts.selected_aggregate_view(call.span) else {
            return Ok(None);
        };
        for id in loans {
            let loan = self
                .graph
                .loans
                .get(id.0)
                .ok_or("aggregate view local has no retained source loan")?;
            if loan.span != call.span {
                return Err("aggregate view local differs from its initializer call");
            }
        }
        Ok(Some(access))
    }

    /// The declarations the closure at `span` captures, as this body's ownership graph records them.
    pub(crate) fn closure_captures(&self, span: HirSourceSpan) -> Option<&'a [CanonicalSymbolId]> {
        self.graph
            .closures
            .get(&span)
            .map(|closure| closure.captures.as_slice())
    }

    /// Captures that move into this environment at construction, read once to index the environment's inputs.
    /// These transfers do not imply that calling the environment consumes it.
    pub(crate) fn closure_capture_moves(
        &self,
        span: HirSourceSpan,
    ) -> impl Iterator<Item = &'a CanonicalSymbolId> + '_ {
        self.graph.closures.get(&span).into_iter().flat_map(|closure| {
            closure.reads.iter().filter_map(|(identity, node)| {
                matches!(
                    self.graph.nodes.get(*node).map(|node| &node.event),
                    Some(super::flow::Event::Access {
                        access: super::flow::Access::Move,
                        through: None,
                        ..
                    })
                )
                .then_some(identity)
            })
        })
    }

    /// Access of the checked loan retained by this exact closure and capture, if the closure borrows it.
    pub(crate) fn closure_capture_access(
        &self,
        span: HirSourceSpan,
        capture: &CanonicalSymbolId,
    ) -> Option<IncanInputAccess> {
        let (_, loan) = self
            .graph
            .closures
            .get(&span)?
            .loans
            .iter()
            .find(|(identity, id)| identity == capture && !self.snapshot_captures.contains(id))?;
        Some(match self.graph.loans.get(loan.0)?.kind {
            super::flow::LoanKind::Shared => IncanInputAccess::Shared,
            super::flow::LoanKind::Exclusive => IncanInputAccess::Exclusive,
        })
    }

    /// The checked referent type of a local alias: an explicit borrowed annotation's underlying value or the closed
    /// binding type of an unannotated returned view.
    pub(crate) fn local_value_type(&self, local: &CanonicalSymbolId) -> Option<&'a ResolvedType> {
        self.facts
            .protocols
            .explicit_local_modes
            .get(local)
            .filter(|mode| mode.owner == self.owner)
            .map(|mode| &mode.value_type)
            .or_else(|| self.facts.expressions.body_ir_binding_types.get(local))
    }

    /// Select the exact declaration and initializer whose loan this body already authenticated. A matching name,
    /// another initializer span or an index lacking evaluated-storage identity cannot authorize an alias.
    pub(crate) fn local_loan(
        &self,
        destination: &CanonicalSymbolId,
        initializer: HirSourceSpan,
    ) -> Result<CheckedLocalInputLoan<'a>, &'static str> {
        let (local, id) = self
            .graph
            .local_loans
            .get_key_value(destination)
            .ok_or("local alias has no checked destination loan")?;
        let mode = self
            .facts
            .protocols
            .explicit_local_modes
            .get(local)
            .ok_or("local alias has no checked annotation")?;
        let loan = self.graph.loans.get(id.0).ok_or("local alias has no source loan")?;
        if loan.span != initializer {
            return Err("local alias initializer differs from its checked source loan");
        }
        let access = match mode.mode {
            OwnershipMode::Borrowed => IncanInputAccess::Shared,
            OwnershipMode::BorrowedMut => IncanInputAccess::Exclusive,
            _ => return Err("local alias does not declare shared or exclusive access"),
        };
        Ok(CheckedLocalInputLoan {
            destination: local,
            value_type: &mode.value_type,
            access,
            writable: mode.writable,
            source: calls::project_source(&loan.source)?,
        })
    }
}

impl super::TypeCheckInfo {
    /// Preserve the obligation even when body proof is unavailable, so lowering cannot treat an explicit alias as
    /// an ordinary copied local merely because its completed ownership evidence is missing.
    pub(crate) fn has_local_input_annotation(&self, destination: &CanonicalSymbolId) -> bool {
        self.protocols.explicit_local_modes.contains_key(destination)
    }
}
