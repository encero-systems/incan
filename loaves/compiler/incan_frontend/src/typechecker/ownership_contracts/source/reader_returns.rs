//! Validate the source relationship of a returned lazy reader without replacing its source storage.

use super::retained_results::RetainedResult;
use super::{Builder, Expr, LoanId, Place, Root, Span, Spanned, Unavailable, view_error};
use incan_semantics_core::SemanticSourceTargetKind;
use std::collections::BTreeSet;

impl Builder<'_> {
    /// A parameter transfers storage to a reader only when its input contract owns it. Ordinary parameters may be
    /// borrowed by duckborrowing; an apparent last use in this body cannot transfer the caller's storage.
    pub(super) fn reader_can_take(&self, place: &Place, through: Option<LoanId>, owns_parameter: bool) -> bool {
        place.projection.is_empty()
            && through.is_none()
            && (owns_parameter || !self.reader_source_is_capture(&place.root))
            && self
                .graph
                .permissions
                .get(&place.root)
                .is_some_and(|permission| permission.transferable)
            && match &place.root {
                Root::Binding(root) if root.kind == SemanticSourceTargetKind::Parameter => {
                    owns_parameter || self.declared_constrained_inputs.contains(&place.root)
                }
                _ => true,
            }
    }

    /// Captures are declared outside this closure's complete source span. They belong to the callable environment,
    /// which the function type cannot name as a result source; a cursor cannot transfer them from a shared call.
    fn reader_source_is_capture(&self, root: &Root) -> bool {
        let Root::Binding(identity) = root else { return false };
        crate::closure_body::is_closure(&self.owner)
            && (identity.declaration_span.start < self.owner.declaration_span.start
                || identity.declaration_span.end > self.owner.declaration_span.end)
    }

    /// A generator expression's whole borrowed parameter is already materialized as owned storage by its existing
    /// lowering route. This is distinct from `.iter()`, which lends that parameter's list in place.
    pub(super) fn generator_parameter_snapshot(&self, expression: &Spanned<Expr>) -> bool {
        super::super::checked_graph_place(expression, &self.checker.type_info).is_some_and(|place| {
            self.static_effects.is_none() && place.projection.is_empty() && self.borrowed_inputs.contains(&place.root)
        })
    }

    /// Check every independent storage source once. Declared relationships use the existing result-source carrier;
    /// a parameter reader without one is refused at its declaration instead of publishing an independent result.
    /// Local readers still use the graph's last-use escape proof, which can move the complete owned list.
    pub(super) fn reader_return_sources(
        &mut self,
        expression: &Spanned<Expr>,
        loans: &[LoanId],
        declared: Option<&Place>,
    ) -> bool {
        // ---- Retained source loans ----
        let roots = loans
            .iter()
            .copied()
            .filter(|&loan| super::super::builtins::lazy_result_loan(&self.graph, &self.checker.type_info, loan))
            .map(|loan| super::super::flow::first_borrow(&self.graph, loan))
            .collect::<BTreeSet<_>>();
        let mut valid = true;
        for id in roots {
            let loan = &self.graph.loans[id.0];
            let Root::Binding(root) = &loan.source.root else {
                continue;
            };
            if declared.is_none()
                && super::super::builtins::retained_iterator_method(&self.checker.type_info, loan.span).is_none()
                && matches!(self.checker.type_info.expr_type(loan.span),
                    Some(super::ResolvedType::Generic(name, _)) if incan_lang::lang::types::collections::from_str(name)
                        == Some(incan_lang::lang::types::collections::CollectionTypeId::Generator))
            {
                continue;
            }

            // ---- Declared source relationship ----
            let source = super::super::report::display_place(&loan.source);
            let missing = match declared {
                Some(expected) => loan.source != *expected,
                None => {
                    matches!(
                        root.kind,
                        SemanticSourceTargetKind::Parameter | SemanticSourceTargetKind::Receiver
                    ) && !self.reader_can_take(&loan.source, loan.parent, false)
                        || self.reader_source_is_capture(&loan.source.root)
                }
            };
            if !missing {
                continue;
            }

            // ---- Refusal at the result boundary ----
            valid = false;
            let reader = match &expression.node {
                Expr::Ident(name) => format!("`{name}`"),
                _ => "the iterator".into(),
            };
            let reason = match declared {
                Some(expected) => format!(
                    "its declared source is `{}`",
                    super::super::report::display_place(expected)
                ),
                None => format!("`{}` does not declare this result's loan", self.owner.declaration_name),
            };
            self.view_errors.push(crate::diagnostics::CompileError::type_error(
                format!("{reader} cannot be returned: it reads `{source}`, but {reason}"), expression.span,
            ).with_stable_code("INCAN-T0001")
                .with_related_span(loan.span, format!("{reader} reads `{source}` in place from here"))
                .with_related_span(root.declaration_span, format!("`{source}` is an input to this body"))
                .with_hint(format!("Return the collected values first, or pass `{source}` as owned so the iterator can take its storage; a lending result must declare `from {}` with a borrowed input", root.declaration_name)));
        }
        valid
    }

    /// Evaluate each component once in source order. The returned value owns its components and retains their
    /// existing loans, including through nested carriers, without borrowing the aggregate's temporary storage.
    pub(super) fn retained_components<'value>(
        &mut self,
        values: impl Iterator<Item = &'value Spanned<Expr>>,
        incoming: Vec<usize>,
        escaping: bool,
    ) -> Result<RetainedResult, Unavailable> {
        let mut result = RetainedResult {
            incoming,
            loans: Vec::new(),
        };
        for value in values {
            let component = if let Some(component) = self.retained_result(value, result.incoming.clone(), escaping)? {
                component
            } else if let Some(component) = self.stored_result(value, result.incoming.clone())? {
                component
            } else {
                self.evaluate_input_value(value, result.incoming, true)?
            };
            result.incoming = component.incoming;
            result.loans.extend(component.loans);
        }
        Ok(result)
    }

    /// Evaluate a return against the body's declared result relation: a returned view, carried view or aggregate view
    /// must return its declared source, an owned dependency must return a value, and any other returned value escapes
    /// with its retained result loans. A return has no successors.
    pub(super) fn return_statement(
        &mut self,
        span: Span,
        value: Option<&Spanned<Expr>>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match (value, self.view.clone(), self.owned_source.clone()) {
            (Some(value), Some((_, source)), None) if let Some(expected) = self.returned_payload_type.clone() => {
                self.return_payload_reference(value, &expected, &source, incoming)?;
            }
            (Some(value), Some((exclusive, source)), None)
                if !self.view_component.is_empty() && self.view_carried.is_none() =>
            {
                self.aggregate_return(value, &self.view_component.clone(), exclusive, &source, incoming)?;
            }
            (Some(value), Some((exclusive, source)), None) => match self.view_carried {
                Some(payload) => self.carried_return(value, payload, exclusive, &source, incoming)?,
                None => {
                    self.view_return(value, exclusive, &source, incoming)?;
                }
            },
            (None, Some(_), None) => self.view_errors.push(view_error(
                "A returned view must return its declared source place",
                span,
            )),
            (Some(value), None, Some(source)) => {
                self.owned_return(value, &source, incoming)?;
            }
            (None, None, Some(_)) => {
                return Err(Unavailable {
                    span,
                    reason: "owned result dependency requires a returned value".into(),
                });
            }
            (Some(value), None, None) => {
                let mut expression = value;
                while let Expr::Paren(inner) = &expression.node {
                    expression = inner;
                }
                if matches!(expression.node, Expr::Closure(..) | Expr::Partial(_))
                    || self.bound_method_value(expression)
                {
                    self.return_closure(expression, incoming)?;
                } else if let Some(result) = self.retained_result(value, incoming.clone(), true)? {
                    self.escape_leaving_result(value, result)?;
                } else if let Some(result) = self.stored_result(value, incoming.clone())? {
                    self.escape_leaving_result(value, result)?;
                } else if self.owned_relation(value)?.is_some() || self.generic_result_slot(value).is_some() {
                    let result = self.evaluate_input_value(value, incoming, true)?;
                    self.escape_leaving_result(value, result)?;
                } else if self
                    .checker
                    .type_info
                    .expr_type(value.span)
                    .is_some_and(super::retained_results::holds_lazy_reader)
                {
                    let result = self.evaluate_input_value(value, incoming, true)?;
                    self.escape_leaving_result(value, result)?;
                } else {
                    self.leaving_value(value, incoming, false)?;
                }
            }
            (None, None, None) => {}
            (_, Some(_), Some(_)) => {
                return Err(Unavailable {
                    span,
                    reason: "result cannot be both a returned view and owned dependency".into(),
                });
            }
        }
        Ok(Vec::new())
    }
}
