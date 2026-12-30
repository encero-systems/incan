//! Verify the retained sources and destinations of assignments.

use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};

use super::{SourceAccesses, flow};
use crate::ast::{AssignmentStmt, BindingKind, Expr, ListEntry, Spanned, TupleUnpackStmt};
use crate::typechecker::ownership_contracts::source::call_results::call_result_projection;

impl SourceAccesses<'_, '_> {
    /// Validate a declaration or whole binding replacement only after its actual initializer has been evaluated.
    pub(super) fn assignment(&mut self, assignment: &AssignmentStmt) -> Result<(), &'static str> {
        if assignment.name == "_" {
            return self.expression(&assignment.value, true);
        }
        let root = self
            .proof
            .facts
            .resolved_write_identity(assignment.name_span, &assignment.name)
            .ok_or("source assignment lacks a canonical target")?
            .clone();
        let mode = (root.declaration_span == assignment.name_span)
            .then(|| self.proof.facts.protocols.explicit_local_modes.get(&root))
            .flatten();
        // A closure binding reads or borrows its captures where it is built; those events are its retained record's.
        if let Expr::Closure(params, body) = &assignment.value.node {
            self.closure_binding(&root, &assignment.value, params, body)?;
            return self.name_write(root, assignment.binding, assignment.name_span);
        }
        if mode.is_none() && self.local_element_reference(assignment, &root)? {
            return Ok(());
        }
        // A dependent local owns the stored carrier while its initializer supplies its source loans.
        if mode.is_none()
            && root.declaration_span == assignment.name_span
            && let Some(loans) = self.proof.graph.dependent_locals.get(&root)
        {
            let sources = match &assignment.value.node {
                Expr::List(entries) => entries
                    .iter()
                    .filter_map(|entry| match entry {
                        ListEntry::Element(value) => Some(self.proof.view_call_span(value)),
                        ListEntry::Spread(_) => None,
                    })
                    .collect::<Vec<_>>(),
                _ => {
                    let initializer = &assignment.value;
                    let call = call_result_projection(self.proof.facts, initializer)
                        .map_or(initializer, |projection| projection.call);
                    vec![self.proof.view_call_span(call)]
                }
            };
            if loans.iter().any(|id| {
                self.proof
                    .graph
                    .loans
                    .get(id.0)
                    .is_none_or(|loan| !sources.contains(&loan.span))
            }) {
                return Err("dependent local differs from its initializer call");
            }
            self.known.insert(flow::Root::Binding(root));
            return self.expression(&assignment.value, false);
        }
        if mode.is_none()
            && root.declaration_span == assignment.name_span
            && let Some(id) = self.proof.graph.local_loans.get(&root)
        {
            let loan = self
                .proof
                .graph
                .loans
                .get(id.0)
                .ok_or("returned view local has no result loan")?;
            if loan.span != self.proof.view_call_span(&assignment.value) {
                return Err("returned view local differs from its initializer call");
            }
            return self.expression(&assignment.value, false);
        }
        let source = self.place(&assignment.value)?;
        if mode.is_some_and(|mode| matches!(mode.mode, OwnershipMode::Borrowed | OwnershipMode::BorrowedMut)) {
            let id = self
                .proof
                .graph
                .local_loans
                .get(&root)
                .ok_or("source alias lacks its retained loan")?;
            let loan = self.proof.graph.loans.get(id.0).ok_or("source alias loan is absent")?;
            if source
                .as_ref()
                .is_none_or(|(source, through)| source != &loan.source || *through != loan.parent)
            {
                return Err("source alias initializer differs from its checked storage");
            }
            return self.place_evaluation(&assignment.value);
        }
        if mode.is_some_and(|mode| mode.mode == OwnershipMode::Owned)
            && let Some((source, _)) = &source
        {
            self.constrained.insert(source.root.clone());
        }
        self.expression(&assignment.value, true)?;
        if mode.is_some()
            || source.is_some_and(|(source, through)| through.is_some() || self.constrained.contains(&source.root))
        {
            self.constrained.insert(flow::Root::Binding(root.clone()));
        }
        self.name_write(root, assignment.binding, assignment.name_span)
    }

    /// Unpacking a call that carries a view in one tuple element evaluates the call; the view's name takes a borrow
    /// keyed to it, as a view local does, and the other names are new owners of their elements.
    pub(super) fn tuple_unpack(&mut self, unpack: &TupleUnpackStmt) -> Result<(), &'static str> {
        if !self.proof.graph.dependent_locals.is_empty()
            && let Some((source, through)) = self.place(&unpack.value)?
            && !self.proof.graph.stored_dependencies(&source).is_empty()
            && unpack.names.len() == unpack.name_spans.len()
            && unpack.names.iter().zip(&unpack.name_spans).all(|(name, &span)| {
                self.proof
                    .facts
                    .resolved_write_identity(span, name)
                    .is_some_and(|identity| identity.declaration_span == span)
            })
        {
            return self.unpack_stored_slots(unpack, &source, through);
        }
        let aggregate = self
            .proof
            .facts
            .selected_aggregate_view(crate::typechecker::ownership_contracts::builtins::view_call(&unpack.value).span)
            .is_some();
        let carried = unpack.name_spans.iter().zip(&unpack.names).any(|(&span, name)| {
            self.proof
                .facts
                .resolved_write_identity(span, name)
                .is_some_and(|identity| {
                    identity.declaration_span == span
                        && (self.proof.graph.local_loans.contains_key(identity)
                            || (aggregate && self.proof.graph.dependent_locals.contains_key(identity)))
                })
        });
        if !carried {
            return self.multiple_name_writes(&unpack.value, &unpack.names, &unpack.name_spans, unpack.binding);
        }
        self.expression(&unpack.value, false)?;
        let call = self.proof.view_call_span(&unpack.value);
        for (name, &span) in unpack.names.iter().zip(&unpack.name_spans) {
            let identity = self
                .proof
                .facts
                .resolved_write_identity(span, name)
                .ok_or("source unpacking lacks a canonical target")?
                .clone();
            match self.proof.graph.local_loans.get(&identity) {
                Some(id) => {
                    let loan = self
                        .proof
                        .graph
                        .loans
                        .get(id.0)
                        .ok_or("unpacked view has no result loan")?;
                    if loan.span != call {
                        return Err("unpacked view differs from its initializer call");
                    }
                }
                None => {
                    // Fresh aggregate views use the same initializer proof as whole bindings. A carrier extraction
                    // retains its existing source dependency, which its expression replay already validates.
                    let _ = self.proof.aggregate_view_local(&identity, &unpack.value)?;
                    self.known.insert(flow::Root::Binding(identity));
                }
            }
        }
        Ok(())
    }

    /// Replay one observation of a dependent tuple, followed by its per-slot reads and the checked name writes.
    fn unpack_stored_slots(
        &mut self,
        unpack: &TupleUnpackStmt,
        source: &flow::Place,
        through: Option<flow::LoanId>,
    ) -> Result<(), &'static str> {
        self.expression(&unpack.value, false)?;
        for (index, &span) in unpack.name_spans.iter().enumerate() {
            let mut slot = source.clone();
            slot.projection.push(flow::Projection::TupleSlot(index));
            self.access(span, &slot, through, flow::Access::Read)?;
        }
        self.name_writes(&unpack.names, &unpack.name_spans, unpack.binding)
    }

    /// Require the retained access to the exact place named by a destination.
    pub(super) fn name_write(
        &mut self,
        root: CanonicalSymbolId,
        binding_kind: BindingKind,
        span: HirSourceSpan,
    ) -> Result<(), &'static str> {
        if let Some(id) = self.proof.graph.local_loans.get(&root) {
            let loan = self
                .proof
                .graph
                .loans
                .get(id.0)
                .ok_or("source assignment alias loan is absent")?;
            return self.access(span, &loan.source, Some(*id), flow::Access::Write);
        }
        let declaration = root.declaration_span == span;
        let binding = flow::Root::Binding(root);
        let known = self.known.contains(&binding);
        self.known.insert(binding.clone());
        if declaration || known || matches!(binding_kind, BindingKind::Reassign) {
            self.access(
                span,
                &flow::Place {
                    root: binding,
                    projection: Vec::new(),
                },
                None,
                flow::Access::Replace,
            )?;
        }
        Ok(())
    }

    /// Check complete source access coverage of an independent value and its name destinations.
    pub(super) fn multiple_name_writes(
        &mut self,
        value: &Spanned<Expr>,
        names: &[String],
        spans: &[HirSourceSpan],
        binding: BindingKind,
    ) -> Result<(), &'static str> {
        self.expression(value, true)?;
        self.name_writes(names, spans, binding)
    }

    /// Validate destination writes after the assignment's selected value access has completed.
    fn name_writes(
        &mut self,
        names: &[String],
        spans: &[HirSourceSpan],
        binding: BindingKind,
    ) -> Result<(), &'static str> {
        for (name, &span) in names.iter().zip(spans) {
            let root = self
                .proof
                .facts
                .resolved_write_identity(span, name)
                .ok_or("source assignment name has no checked identity")?
                .clone();
            self.name_write(root, binding, span)?;
        }
        Ok(())
    }
}
