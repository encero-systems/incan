//! Verify the retained sources and destinations of multi-target assignments.

use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};

use super::{SourceAccesses, flow};
use crate::ast::{BindingKind, Expr, Spanned, TupleUnpackStmt};

impl SourceAccesses<'_, '_> {
    /// Unpacking a call that carries a view in one tuple element evaluates the call; the view's name takes a borrow
    /// keyed to it, as a view local does, and the other names are new owners of their elements.
    pub(super) fn tuple_unpack(&mut self, unpack: &TupleUnpackStmt) -> Result<(), &'static str> {
        let carried = unpack.name_spans.iter().zip(&unpack.names).any(|(&span, name)| {
            self.proof
                .facts
                .resolved_write_identity(span, name)
                .is_some_and(|identity| {
                    identity.declaration_span == span && self.proof.graph.local_loans.contains_key(identity)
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
                    self.known.insert(flow::Root::Binding(identity));
                }
            }
        }
        Ok(())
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
        let binding = flow::Root::Binding(root);
        let known = self.known.contains(&binding);
        self.known.insert(binding.clone());
        if known || matches!(binding_kind, BindingKind::Reassign) {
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
