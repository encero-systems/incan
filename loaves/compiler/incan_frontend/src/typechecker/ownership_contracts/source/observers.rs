//! Source access for display and length operations.

use incan_lang::lang::builtins::BuiltinFnId;
use incan_lang::lang::types::collections::{self, CollectionTypeId};

use super::{Access, Builder, Event, Expr, LoanId, Place, ResolvedType, Span, Spanned, Unavailable};
use crate::ast::{CallArg, FStringFormat, FStringPart, Receiver};

/// One evaluated receiver and the loans that must survive until its selected hook executes.
struct HookReceiver {
    place: Place,
    loan: LoanId,
    dependencies: Vec<LoanId>,
    access: Access,
}

impl Builder<'_> {
    /// Apply checked length dispatch or observe the written builtin operands in order.
    pub(super) fn observer_call(
        &mut self,
        builtin: BuiltinFnId,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let mut operands = Vec::new();
        let mut dependencies = Vec::new();
        let mut display = Vec::new();
        for argument in arguments {
            let (CallArg::Positional(value) | CallArg::Named(_, value)) = argument else {
                return Err(Unavailable {
                    span,
                    reason: "observer argument expansion is not projected".into(),
                });
            };
            if builtin == BuiltinFnId::Len {
                if self.checker.type_info.selected_length_input_call(span).is_some() {
                    return self.apply_call(Some(value), &[], span, incoming);
                }
                if self
                    .checker
                    .type_info
                    .rust
                    .checked_calls
                    .get(&span)
                    .is_some_and(|call| {
                        matches!(
                            call.parameters.first().map(|parameter| &parameter.ty),
                            Some(ResolvedType::Ref(_))
                        )
                    })
                {
                    let (incoming, receiver) =
                        self.prepare_hook_receiver(value, span, Receiver::Immutable, incoming)?;
                    return Ok(self.invoke_hook(receiver, span, incoming));
                }
                if !self.observer_type(value).is_some_and(builtin_length) {
                    return Err(Unavailable {
                        span: value.span,
                        reason: "observer may invoke an unprojected display or length operation".into(),
                    });
                }
            } else if let Some(receiver) = self.selected_display_receiver(value) {
                let (outgoing, receiver) = self.prepare_hook_receiver(value, span, receiver, incoming)?;
                incoming = outgoing;
                display.push((value.span, receiver));
                continue;
            } else if !self.observer_type(value).is_some_and(observable_display) {
                return Err(Unavailable {
                    span: value.span,
                    reason: "observer may invoke an unprojected display or length operation".into(),
                });
            }
            incoming = self.builtin_read_operand(value, incoming, &mut operands, &mut dependencies)?;
        }
        for (span, receiver) in display {
            incoming = self.invoke_hook(receiver, span, incoming);
        }
        let incoming = self.finish_operation(span, operands, incoming)?;
        Ok(self.finish_value_inputs(span, dependencies, incoming))
    }

    /// Execute each checked display hook at its interpolation and keep structural reads live through formatting.
    pub(super) fn formatted_text(
        &mut self,
        parts: &[FStringPart],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let mut operands = Vec::new();
        let mut dependencies = Vec::new();
        for part in parts {
            let FStringPart::Expr { expr, format } = part else {
                continue;
            };
            if matches!(format, FStringFormat::Display)
                && let Some(receiver) = self.selected_display_receiver(expr)
            {
                let (outgoing, receiver) = self.prepare_hook_receiver(expr, expr.span, receiver, incoming)?;
                incoming = self.invoke_hook(receiver, expr.span, outgoing);
                continue;
            }
            // Debug formatting takes a shared reference even when its checked type uses a native formatter.
            if !matches!(format, FStringFormat::Debug)
                && (matches!(format, FStringFormat::Unsupported(_)) || !self.observes_display(expr))
            {
                return Err(Unavailable {
                    span: expr.span,
                    reason: "formatting needs selected display-hook access facts".into(),
                });
            }
            incoming = self.builtin_read_operand(expr, incoming, &mut operands, &mut dependencies)?;
        }
        let incoming = self.finish_operation(span, operands, incoming)?;
        Ok(self.finish_value_inputs(span, dependencies, incoming))
    }

    /// Builtin structural formatting and native Rust formatting observe the value through shared access.
    /// Authored hooks are selected separately before entering this route.
    fn observes_display(&self, value: &Spanned<Expr>) -> bool {
        self.observer_type(value)
            .is_some_and(|ty| observable_display(ty) || self.checker.rust_identity_for_type(ty).is_some())
    }

    /// Use the selected source display declaration and the receiver slot its method resolution already retained.
    fn selected_display_receiver(&self, value: &Spanned<Expr>) -> Option<Receiver> {
        let facts = &self.checker.type_info;
        let selected = facts.calls.source_display_methods.get(&value.span)?;
        let site = Span::new(value.span.end, value.span.start).with_expansion(value.span.expansion);
        let call = facts.protocols.explicit_input_calls.get(&site)?;
        (call.callee == *selected && call.parameters.is_empty())
            .then_some(call.receiver)
            .flatten()
    }

    /// A zero-argument hook lends its receiver until the call. A computed receiver has temporary storage and
    /// its own retained dependencies, just as it does for an explicitly written method call.
    fn prepare_hook_receiver(
        &mut self,
        value: &Spanned<Expr>,
        span: Span,
        receiver: Receiver,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, HookReceiver), Unavailable> {
        let (source, mut result) = self.borrowed_call_input(value, span, incoming)?;
        result
            .loans
            .extend_from_slice(self.graph.stored_dependencies(&source.place));
        let place = source.place.clone();
        let mutable = receiver == Receiver::Mutable;
        let loan = self.call_loan(source, mutable, mutable, value.span);
        let incoming = self.event(result.incoming, Event::Borrow(loan), value.span);
        Ok((
            incoming,
            HookReceiver {
                place,
                loan,
                dependencies: result.loans,
                access: if mutable { Access::Write } else { Access::Read },
            },
        ))
    }

    /// Use the selected receiver and its retained sources at the hook's invocation position.
    fn invoke_hook(&mut self, receiver: HookReceiver, span: Span, incoming: Vec<usize>) -> Vec<usize> {
        let incoming = self.finish_value_inputs(span, receiver.dependencies, incoming);
        self.event(
            incoming,
            Event::Access {
                place: receiver.place,
                access: receiver.access,
                through: Some(receiver.loan),
            },
            span,
        )
    }

    /// A borrowed operand exposes its checked carrier's type to the builtin.
    fn observer_type(&self, value: &Spanned<Expr>) -> Option<&ResolvedType> {
        let mut ty = self.checker.type_info.expr_type(value.span)?;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
            ty = inner;
        }
        Some(ty)
    }
}

/// Builtin lengths cover text and owned and frozen collection storage without inspecting any element.
fn builtin_length(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Str
        | ResolvedType::FrozenStr
        | ResolvedType::Bytes
        | ResolvedType::FrozenBytes
        | ResolvedType::FrozenList(_)
        | ResolvedType::FrozenDict(..)
        | ResolvedType::FrozenSet(_) => true,
        ResolvedType::Generic(name, _) => matches!(
            collections::from_str(name),
            Some(CollectionTypeId::List | CollectionTypeId::Dict | CollectionTypeId::Set)
        ),
        _ => false,
    }
}

/// Structural display reaches only builtin formatting if all its components can. A checked decimal uses
/// builtin formatting for its digits regardless of precision and scale.
fn observable_display(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Numeric(_) => true,
        ResolvedType::Generic(..) if crate::typechecker::helpers::decimal_shape(ty).is_some() => true,
        ResolvedType::Ref(inner)
        | ResolvedType::RefMut(inner)
        | ResolvedType::FrozenList(inner)
        | ResolvedType::FrozenSet(inner) => observable_display(inner),
        ResolvedType::FrozenDict(key, value) => observable_display(key) && observable_display(value),
        ResolvedType::Tuple(items) => items.iter().all(observable_display),
        ResolvedType::Generic(name, arguments) => {
            matches!(
                collections::from_str(name),
                Some(
                    CollectionTypeId::List
                        | CollectionTypeId::Dict
                        | CollectionTypeId::Set
                        | CollectionTypeId::Option
                        | CollectionTypeId::Result
                )
            ) && arguments.iter().all(observable_display)
        }
        _ => super::call_results::primitive_display(ty),
    }
}
