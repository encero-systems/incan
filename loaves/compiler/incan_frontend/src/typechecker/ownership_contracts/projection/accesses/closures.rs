//! Authenticate capture sources for bound and inline environments without executing their deferred bodies.

use super::{SourceAccesses, flow};
use crate::ast::{CallArg, Expr, Param, Spanned};
use incan_semantics_core::CanonicalSymbolId;

impl SourceAccesses<'_, '_> {
    /// A closure invocation owns its captured storage, just as the producer's captured-input preparation does.
    /// Source-resolved roots outside the closure's span are captures; statics keep their separate read-only policy.
    pub(super) fn constrain_captured_storage(&mut self) {
        for root in self.proof.graph.permissions.keys() {
            if self.proof.graph.captured_input(root) {
                self.constrained.insert(root.clone());
            }
        }
    }

    /// A returned callable holder uses its stored environment before argument evaluation and retains the same
    /// loans through completion. Its invocation must match the ordinary source call and dependency events.
    pub(super) fn stored_callable_invocation(
        &mut self,
        expression: &Spanned<Expr>,
        callee: &Spanned<Expr>,
        arguments: &[CallArg],
    ) -> Result<bool, &'static str> {
        // Callable-trait operators own their selected receiver access before the ordinary holder route.
        if !matches!(callee.node, Expr::Ident(_))
            || self.closure_callee(callee).is_some()
            || self
                .proof
                .facts
                .resolved_operator_call(expression.span)
                .is_some_and(|call| call.kind.is_callable())
        {
            return Ok(false);
        }
        let loans = self
            .proof
            .facts
            .resolved_identity(callee.span)
            .and_then(|identity| self.proof.graph.dependent_locals.get(identity));
        let Some(loans) = loans else { return Ok(false) };
        let loans = loans.clone();
        self.expression(callee, false)?;
        let invocation = self
            .proof
            .graph
            .invocations
            .get(&expression.span)
            .ok_or("stored callable has no checked invocation")?;
        self.invocation_arguments(expression.span, None, invocation, arguments)?;
        self.closure_capture_accesses(expression.span, &loans)?;
        Ok(true)
    }

    /// A bound environment must retain the exact local that receives its construction.
    pub(super) fn closure_binding(
        &self,
        root: &CanonicalSymbolId,
        value: &Spanned<Expr>,
        params: &[Spanned<Param>],
        body: &Spanned<Expr>,
    ) -> Result<(), &'static str> {
        let closure = self.closure_source(value, params, body)?;
        if closure.local.as_ref() != Some(root) {
            return Err("source closure binding differs from its checked local");
        }
        Ok(())
    }

    /// An inline owned input uses its independently validated construction accesses, with no invented local.
    pub(super) fn inline_closure(
        &self,
        value: &Spanned<Expr>,
        params: &[Spanned<Param>],
        body: &Spanned<Expr>,
    ) -> Result<(), &'static str> {
        if self.closure_source(value, params, body)?.local.is_some() {
            return Err("inline closure capture proof belongs to a bound environment");
        }
        Ok(())
    }

    /// Each retained capture must be a free value of this exact source closure. Flow validation checks its access
    /// and loan links; this check authenticates their lexical source instead of accepting an arbitrary record.
    fn closure_source(
        &self,
        value: &Spanned<Expr>,
        params: &[Spanned<Param>],
        body: &Spanned<Expr>,
    ) -> Result<&flow::ClosureCaptures, &'static str> {
        let closure = self
            .proof
            .graph
            .closures
            .get(&value.span)
            .ok_or("source closure has no checked captures")?;
        let free = crate::body_ir::free_vars::free_vars_in_closure_body(params, body, Some(self.proof.facts));
        if closure
            .captures
            .iter()
            .any(|capture| !free.contains(&capture.declaration_name))
        {
            return Err("source closure capture is not read by its closure");
        }
        Ok(closure)
    }
}
