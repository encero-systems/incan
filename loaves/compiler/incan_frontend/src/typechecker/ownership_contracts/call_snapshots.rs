//! Caller-visible transfers that require an independent earlier argument value.

use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SemanticSourceTargetKind};

use super::{TypeCheckInfo, TypeChecker, builtins};
use crate::ast::{CallArg, DictEntry, Expr, ListEntry, Span, Spanned};
use crate::symbols::ResolvedType;

impl TypeChecker {
    /// Diagnose an unavailable snapshot using the same Copy and Clone capability as any owned use of a borrow.
    /// Authored shared and exclusive inputs already have their own loan rules.
    pub(in crate::typechecker) fn check_argument_snapshots(&mut self, call: &Spanned<Expr>) {
        let (arguments, declaration_order) = match &call.node {
            Expr::Call(callee, _, arguments) => {
                let callee = callee.bracket_callee().map_or(callee.as_ref(), |(_, base)| base);
                let direct = matches!(callee.node, Expr::Ident(_))
                    && self
                        .type_info
                        .resolved_identity(callee.span)
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Function);
                (arguments, direct)
            }
            Expr::MethodCall(_, _, _, arguments) | Expr::Constructor(_, arguments) => (arguments, false),
            _ => return,
        };
        if arguments.len() < 2 {
            return;
        }
        let inputs = self.type_info.snapshot_inputs(call.span, arguments, declaration_order);
        for (index, (expression, access)) in inputs.iter().enumerate() {
            if *access != IncanInputAccess::Inferred {
                continue;
            }
            let Some(ty) = self.type_info.expr_type(expression.span) else {
                continue;
            };
            if self.is_copy_type(ty) {
                continue;
            }
            if let Some(transfer) = self
                .type_info
                .later_argument_transfer(expression, inputs[index + 1..].iter().copied())
            {
                let ty = ty.clone();
                if self.borrowed_inner_needs_clone(&ty) {
                    self.errors.push(
                        crate::diagnostics::CompileError::type_error(
                            format!(
                                "This argument needs its own '{}', but the value cannot be cloned",
                                self.diagnostic_type(&ty)
                            ),
                            expression.span,
                        )
                        .with_primary_label("this earlier argument needs an independent value")
                        .with_related_span(transfer, "this later argument gives away its owner")
                        .with_hint(
                            "Clone the value explicitly if its type has a clone, or read it in a statement before the call",
                        )
                        .with_stable_code("INCAN-T0126"),
                    );
                }
            }
        }
    }
}

impl TypeCheckInfo {
    /// Bind supplied arguments to authored input access, preserving the selected surface's evaluation order.
    /// An ordinary unannotated slot conveys no information about what the callee does with its input.
    pub(super) fn snapshot_inputs<'a>(
        &self,
        span: Span,
        arguments: &'a [CallArg],
        declaration_order: bool,
    ) -> Vec<(&'a Spanned<Expr>, IncanInputAccess)> {
        let call = self.protocols.explicit_input_calls.get(&span);
        let params = call.map_or_else(
            || self.body_ir_call_site_callable_params(span).unwrap_or_default(),
            |call| call.parameters.as_slice(),
        );
        let mut inputs = TypeChecker::arguments_with_parameter_slots(params, arguments);
        if declaration_order && !params.iter().any(|param| param.kind != crate::ast::ParamKind::Normal) {
            inputs.sort_by_key(|(_, slot)| *slot);
        }
        let contract = call.and_then(|call| self.selected_input_contract(call).ok().flatten());
        inputs
            .into_iter()
            .map(|(value, slot)| {
                let access = match (call, slot) {
                    (Some(call), Some(slot)) => self.selected_input_access(call, contract, slot).ok(),
                    _ => None,
                };
                (value, access.unwrap_or(IncanInputAccess::Inferred))
            })
            .collect()
    }

    /// Find a subsequent argument that takes the earlier read's storage using only checked caller-visible facts.
    pub(crate) fn later_argument_transfer<'a>(
        &self,
        earlier: &Spanned<Expr>,
        later: impl IntoIterator<Item = (&'a Spanned<Expr>, IncanInputAccess)>,
    ) -> Option<Span> {
        let mut later = later.into_iter().peekable();
        if later.peek().is_none() {
            return None;
        }
        let mut projection = Vec::new();
        let root = self.argument_place(earlier, &mut projection)?;
        let overlaps = |value: &Spanned<Expr>| {
            if matches!(
                self.expr_type(value.span),
                Some(ResolvedType::Ref(_) | ResolvedType::RefMut(_))
            ) {
                return false;
            }
            let mut other = Vec::new();
            self.argument_place(value, &mut other) == Some(root)
                && other.len() <= projection.len()
                && projection
                    .iter()
                    .zip(other.iter())
                    .all(|(left, right)| left.is_none() || right.is_none() || left == right)
        };
        later.find_map(|(argument, access)| {
            self.argument_records_transfer(argument, access == IncanInputAccess::Owned, &overlaps)
                .then_some(argument.span)
        })
    }

    /// Identify storage by its checked binding and its written projections. Runtime indices conservatively overlap.
    fn argument_place<'a>(
        &self,
        expression: &'a Spanned<Expr>,
        projection: &mut Vec<Option<&'a str>>,
    ) -> Option<&CanonicalSymbolId> {
        match &expression.node {
            Expr::Ident(_) | Expr::SelfExpr => self.resolved_identity(expression.span).filter(|identity| {
                matches!(
                    identity.kind,
                    SemanticSourceTargetKind::Local
                        | SemanticSourceTargetKind::Parameter
                        | SemanticSourceTargetKind::Receiver
                )
            }),
            Expr::Paren(inner) => self.argument_place(inner, projection),
            Expr::Field(base, field) => {
                let root = self.argument_place(base, projection)?;
                projection.push(Some(field));
                Some(root)
            }
            Expr::Index(base, _) => {
                let root = self.argument_place(base, projection)?;
                projection.push(None);
                Some(root)
            }
            _ => None,
        }
    }

    /// Follow owned aggregate components and nested calls with authored owned inputs. A plain argument to an
    /// unannotated slot may lend its place, so passing a name to such a slot never establishes a transfer here.
    fn argument_records_transfer(
        &self,
        value: &Spanned<Expr>,
        owned: bool,
        overlaps: &impl Fn(&Spanned<Expr>) -> bool,
    ) -> bool {
        if owned && overlaps(value) {
            return true;
        }
        let component = |value: &Spanned<Expr>| self.argument_records_transfer(value, true, overlaps);
        match &value.node {
            Expr::Paren(inner) => self.argument_records_transfer(inner, owned, overlaps),
            Expr::Tuple(items) | Expr::Set(items) => items.iter().any(component),
            Expr::List(items) => items.iter().any(|item| match item {
                ListEntry::Element(value) => component(value),
                ListEntry::Spread(value) => self.argument_records_transfer(value, false, overlaps),
            }),
            Expr::Dict(items) => items.iter().any(|item| match item {
                DictEntry::Pair(key, value) => component(key) || component(value),
                DictEntry::Spread(value) => self.argument_records_transfer(value, false, overlaps),
            }),
            Expr::Call(_, _, arguments) | Expr::MethodCall(_, _, _, arguments) | Expr::Constructor(_, arguments) => {
                let constructs = builtins::carrier_construction(self, value).is_some()
                    || self.constructor_field_binding(value.span).is_some()
                    || self
                        .resolved_identity(value.span)
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Variant);
                if constructs {
                    arguments.iter().any(|argument| match argument {
                        CallArg::Positional(value) | CallArg::Named(_, value) => component(value),
                        _ => false,
                    })
                } else {
                    self.snapshot_inputs(value.span, arguments, false)
                        .iter()
                        .any(|(value, access)| {
                            self.argument_records_transfer(value, *access == IncanInputAccess::Owned, overlaps)
                        })
                }
            }
            _ => false,
        }
    }
}
