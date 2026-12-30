//! Replay checked builtin and ordinary method inputs in their source evaluation order.

use super::{CallArg, Expr, SourceAccesses, Spanned, flow};

impl SourceAccesses<'_, '_> {
    /// Validate one method call against its selected policy. A signature description has no evaluated inputs.
    pub(super) fn method_access(
        &mut self,
        expression: &Spanned<Expr>,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
        consume: bool,
    ) -> Result<(), &'static str> {
        if self
            .proof
            .facts
            .expressions
            .signature_reflections
            .contains_key(&expression.span)
        {
            return Ok(());
        }
        if super::super::super::builtin_calls::projected_constructor(self.proof.facts, expression.span) {
            return self.call_access(expression, receiver, arguments);
        }
        if self
            .proof
            .facts
            .resolved_identity(expression.span)
            .is_some_and(|identity| identity.kind == incan_semantics_core::SemanticSourceTargetKind::Variant)
        {
            for argument in arguments {
                let (CallArg::Positional(value) | CallArg::Named(_, value)) = argument else {
                    return Err("source access variant construction needs fixed payloads");
                };
                let transfer = self.place(value)?.is_some_and(|(place, through)| {
                    through.is_none()
                        && self
                            .proof
                            .graph
                            .permissions
                            .get(&place.root)
                            .is_some_and(|permission| permission.transferable)
                }) && !self.copy_value(value)?;
                if transfer && let Some((place, _)) = self.place(value)? {
                    self.constrained.insert(place.root);
                }
                self.expression(value, transfer)?;
            }
            return Ok(());
        }
        if let Some(receiver) = super::super::super::builtins::byte_slice_view(self.proof.facts, expression) {
            self.expression(receiver, false)?;
            return Ok(());
        }
        if super::super::super::builtin_calls::selects_inputs(self.proof.facts, expression) {
            return self.builtin_input_access(expression, receiver, arguments);
        }
        if let Some(iterator) =
            super::super::super::builtins::retained_iterator_method(self.proof.facts, expression.span)
        {
            return self.retained_iterator_call(receiver, arguments, iterator, expression.span, consume);
        }
        if let Some(writes) =
            super::super::super::builtins::builtin_place_method_writes(self.proof.facts, expression.span)
        {
            let source = self.place(receiver)?;
            if source.is_some() {
                self.place_evaluation(receiver)?;
            } else {
                self.expression(receiver, false)?;
            }
            for argument in arguments {
                let CallArg::Positional(value) = argument else {
                    return Err("source access needs positional builtin place method arguments");
                };
                self.expression(value, false)?;
            }
            let access = if writes {
                flow::Access::Write
            } else {
                flow::Access::Read
            };
            return match source {
                Some((place, through)) => self.access(expression.span, &place, through, access),
                None => self.fresh_builtin_receiver_access(receiver, expression.span, access),
            };
        }
        let invocation = self
            .proof
            .graph
            .invocations
            .get(&expression.span)
            .ok_or("source access method call has no checked invocation")?;
        if invocation.receiver_owned {
            // A native value receiver constrains its source just as an owned argument does. Replay the move the
            // producer retained even when this local had no earlier ownership annotation.
            if let Some((place, _)) = self.place(receiver)? {
                self.constrained.insert(place.root);
            }
            self.expression(receiver, true)?;
            return self.invocation_arguments(expression.span, Some(receiver), invocation, arguments);
        }
        if invocation.receiver.is_none() {
            if self.proof.facts.held_function_call_target(expression.span).is_some() {
                self.expression(receiver, false)?;
            }
            return self.invocation_arguments(expression.span, Some(receiver), invocation, arguments);
        }
        self.fresh_method_receiver(receiver, invocation)?;
        self.invocation_arguments(expression.span, Some(receiver), invocation, arguments)
    }

    /// Revalidate the ordinary input contract and each call-bounded callback environment. No invocation record is
    /// invented for a builtin; operand dependencies and callback loans remain independently authenticated.
    fn builtin_input_access(
        &mut self,
        expression: &Spanned<Expr>,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
    ) -> Result<(), &'static str> {
        for (input, value) in
            super::super::super::builtin_calls::inputs(self.proof.facts, receiver, arguments, expression.span)
                .enumerate()
        {
            if let Expr::Closure(_, body) = &value.node {
                self.builtin_callback(value, body)?;
            } else if self.closure_callee(value).is_some()
                && super::super::super::builtin_calls::takes_value(self.proof.facts, expression.span, input)
            {
                self.closure_invocation_accesses(value, value.span)?;
            } else {
                let consumes =
                    super::super::super::builtin_calls::takes_value(self.proof.facts, expression.span, input);
                self.expression(value, consumes)?;
            }
        }
        for (index, argument) in arguments.iter().enumerate() {
            let (CallArg::Positional(value) | CallArg::Named(_, value)) = argument else {
                return Err("builtin read has an unchecked expansion");
            };
            if matches!(value.node, Expr::Closure(..)) {
                let captures = self
                    .proof
                    .graph
                    .closures
                    .get(&value.span)
                    .ok_or("builtin callback has no checked capture record")?;
                let loans = captures.loans.iter().map(|(_, loan)| *loan).collect::<Vec<_>>();
                self.closure_capture_accesses(expression.span, &loans)?;
            } else if let Some(captures) = self.closure_callee(value)
                && super::super::super::builtin_calls::takes_value(self.proof.facts, expression.span, index + 1)
            {
                let loans = captures.loans.iter().map(|(_, loan)| *loan).collect::<Vec<_>>();
                self.closure_capture_accesses(expression.span, &loans)?;
            }
        }
        if super::super::super::source::call_results::retained_carrier_payload(self.proof.facts, expression.span) {
            self.terminal_dependencies(expression.span)?;
        }
        Ok(())
    }

    /// Match the callback's actual outer declarations with its complete retained capture set. Only this callback's
    /// syntax is traversed; parameter and global declarations do not become local capture dependencies.
    fn builtin_callback(&self, value: &Spanned<Expr>, body: &Spanned<Expr>) -> Result<(), &'static str> {
        let captures = self
            .proof
            .graph
            .closures
            .get(&value.span)
            .ok_or("builtin callback has no checked capture record")?;
        if captures.local.is_some() {
            return Err("inline builtin callback names a local destination");
        }
        let mut expected = std::collections::BTreeSet::new();
        crate::ast_walk::any_spanned_expr_in_expr(body, |_, span| {
            if let Some(identity) = self.proof.facts.resolved_identity(span)
                && self.known.contains(&flow::Root::Binding(identity.clone()))
            {
                expected.insert(identity);
            }
            false
        });
        let recorded = captures.captures.iter().collect::<std::collections::BTreeSet<_>>();
        if expected != recorded {
            return Err("builtin callback captures differ from its current source");
        }
        Ok(())
    }
}
