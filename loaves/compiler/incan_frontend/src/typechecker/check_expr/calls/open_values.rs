//! Close a selected factory's unbounded binders from checked uses of its exact result bindings.

use std::collections::HashMap;

use super::super::fill_open_result_parts;
use super::TypeChecker;
use super::body_ir_generics::{concrete, normalized};
use crate::ast::{Expr, Span, Spanned};
use crate::diagnostics::errors;
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::symbols::{FunctionInfo, MethodInfo, ResolvedType, TypeInfo};
use crate::typechecker::type_info::{BodyIrOpenCall, BodyIrOpenLiteralInput, BodyIrOpenValue};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

impl TypeChecker {
    /// Retain an independent binder scope only for an already selected source function with unbounded parameters.
    /// The ordinary checker owns arity and argument acceptance. A decorator factory already has its own inference
    /// context from the decorated function, so it has no lexical result group. Preserve binders already fixed by
    /// checked arguments or the result destination before the caller's generic frame leaves scope.
    pub(in crate::typechecker) fn retain_open_source_call(
        &mut self,
        info: &FunctionInfo,
        names: &[String],
        bindings: &HashMap<String, ResolvedType>,
        checked_bindings: &HashMap<String, ResolvedType>,
        span: Span,
        identity: Option<&CanonicalSymbolId>,
    ) {
        let Some(identity) = identity.filter(|identity| identity.kind == SemanticSourceTargetKind::Function) else {
            return;
        };
        if info.is_async
            || self.body_ir_decorator_factory_span == Some(span)
            || names.len() != info.type_params.len()
            || info.type_param_bound_details.values().any(|bounds| !bounds.is_empty())
        {
            return;
        }
        self.retain_open_call_group(identity, &info.return_type, names, bindings, checked_bindings, span);
    }

    /// Keep a selected receiver method's result in the same lexical settlement used for a source function.
    /// Decorator factories infer from their decorated declaration and have no lexical result group.
    pub(in crate::typechecker) fn retain_open_source_method(
        &mut self,
        method: &MethodInfo,
        result: &ResolvedType,
        bindings: &HashMap<String, ResolvedType>,
        checked_bindings: &HashMap<String, ResolvedType>,
        span: Span,
    ) {
        let Some(identity) = method
            .identity
            .as_ref()
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Method)
        else {
            return;
        };
        let names = &method.type_params;
        if method.is_async
            || method.receiver.is_none()
            || self.body_ir_decorator_factory_span == Some(span)
            || method
                .type_param_bound_details
                .values()
                .any(|bounds| !bounds.is_empty())
            || names.iter().all(|name| {
                bindings.get(name).is_some_and(|ty| self.factory_type_is_bound(ty))
                    || checked_bindings
                        .get(name)
                        .is_some_and(|ty| self.factory_type_is_bound(ty))
            })
        {
            return;
        }
        let receiver = bindings
            .iter()
            .filter(|(name, _)| !names.contains(name))
            .map(|(name, ty)| (name.clone(), ty.clone()))
            .collect();
        let result = substitute_resolved_type(result, &receiver);
        self.retain_open_call_group(identity, &result, names, bindings, checked_bindings, span);
    }

    /// Reuse lexical result inference for an intrinsic whose checked literal value still has open storage slots.
    /// Each selected call owns a fresh scope; only exact lexical aliases can supply its later destination.
    pub(in crate::typechecker::check_expr) fn retain_open_list_repeat(
        &mut self,
        value: &Spanned<Expr>,
        value_ty: &ResolvedType,
        span: Span,
    ) {
        if self.factory_type_is_bound(value_ty) || self.type_info.expressions.body_ir_open_values.contains_key(&span) {
            return;
        }
        let projections = self.literal_carrier_projections(value, value_ty);
        if projections.is_empty() {
            return;
        }
        let name = incan_lang::lang::surface::collection_helpers::full_name(
            incan_lang::lang::surface::collection_helpers::BuiltinCollectionHelperId::ListRepeat,
        )
        .to_owned();
        let result = crate::typechecker::helpers::list_ty(ResolvedType::TypeVar(name.clone()));
        let bindings = HashMap::from([(name.clone(), value_ty.clone())]);
        self.retain_open_call_group(
            &Self::list_repeat_identity(),
            &result,
            &[name],
            &bindings,
            &HashMap::new(),
            span,
        );
        let group = self.type_info.expressions.body_ir_open_values[&span].group;
        self.candidate_index_write(|checker| &mut checker.type_info.expressions.body_ir_open_calls, group);
        self.type_info.expressions.body_ir_open_calls[group].literal_input =
            Some(std::sync::Arc::new(BodyIrOpenLiteralInput {
                observed: value_ty.clone(),
                projections,
            }));
    }

    /// Allocate one independent binder scope for the exact selected call and its checked result template.
    fn retain_open_call_group(
        &mut self,
        identity: &CanonicalSymbolId,
        result: &ResolvedType,
        names: &[String],
        bindings: &HashMap<String, ResolvedType>,
        checked_bindings: &HashMap<String, ResolvedType>,
        span: Span,
    ) {
        if self.type_info.expressions.body_ir_open_values.contains_key(&span) {
            return;
        }
        let result = normalized(result, names, self);
        let mut executable = bindings.clone();
        let checked_parameters = names
            .iter()
            .enumerate()
            .filter_map(|(slot, name)| {
                let value = bindings
                    .get(name)
                    .filter(|ty| self.factory_type_is_bound(ty))
                    .or_else(|| checked_bindings.get(name).filter(|ty| self.factory_type_is_bound(ty)))?;
                executable.insert(name.clone(), value.clone());
                Some(slot)
            })
            .collect();
        let group = self.type_info.expressions.body_ir_open_calls.len();
        self.push_candidate_value(
            |checker| &mut checker.type_info.expressions.body_ir_open_calls,
            BodyIrOpenCall {
                span,
                target: identity.clone(),
                parameters: names.to_vec(),
                result: result.clone(),
                bindings: executable,
                checked_parameters,
                invalidated: false,
                settled: false,
                literal_input: None,
            },
        );
        self.candidate_map_write(|checker| &mut checker.type_info.expressions.body_ir_open_values, &span);
        self.type_info
            .expressions
            .body_ir_open_values
            .insert(span, BodyIrOpenValue { group, ty: result });
    }

    /// Tie one assignment to the initializer's existing binder scope, invalidating a reused lexical storage slot.
    pub(in crate::typechecker) fn bind_open_value(&mut self, value: Span, target: Span, name: &str) {
        let symbolic = self.type_info.expressions.body_ir_open_values.get(&value).cloned();
        self.bind_symbolic_value(symbolic, target, name);
    }

    /// Destructuring preserves the factory's shared binders while assigning a separate template to each tuple slot.
    pub(in crate::typechecker) fn bind_open_tuple_element(
        &mut self,
        value: Span,
        index: usize,
        target: Span,
        name: &str,
    ) {
        let symbolic = self.type_info.expressions.body_ir_open_values.get(&value);
        let symbolic = symbolic.and_then(|value| {
            let parts = match &value.ty {
                ResolvedType::Tuple(parts) => parts,
                ResolvedType::Generic(name, parts) if name == "Tuple" => parts,
                _ => return None,
            };
            Some(BodyIrOpenValue {
                group: value.group,
                ty: parts.get(index)?.clone(),
            })
        });
        self.bind_symbolic_value(symbolic, target, name);
    }

    /// A write cannot merge independent source calls merely because they reuse a name or binder spelling.
    fn bind_symbolic_value(&mut self, symbolic: Option<BodyIrOpenValue>, target: Span, name: &str) {
        let Some(identity) = self.type_info.resolved_write_identity(target, name).cloned() else {
            return;
        };
        self.candidate_map_write(
            |checker| &mut checker.type_info.expressions.body_ir_open_bindings,
            &identity,
        );
        if let Some(previous) = self.type_info.expressions.body_ir_open_bindings.remove(&identity) {
            self.candidate_index_write(
                |checker| &mut checker.type_info.expressions.body_ir_open_calls,
                previous.group,
            );
            self.type_info.expressions.body_ir_open_calls[previous.group].invalidated = true;
            if let Some(value) = &symbolic {
                self.candidate_index_write(
                    |checker| &mut checker.type_info.expressions.body_ir_open_calls,
                    value.group,
                );
                self.type_info.expressions.body_ir_open_calls[value.group].invalidated = true;
            }
            return;
        }
        if let Some(symbolic) = symbolic {
            self.type_info
                .expressions
                .body_ir_open_bindings
                .insert(identity, symbolic);
        }
    }

    /// Carry exact lexical aliases and selected nominal methods; constraints come from their checked signatures.
    pub(in crate::typechecker) fn retain_open_value_expression(&mut self, expression: &Spanned<Expr>) {
        let symbolic = match &expression.node {
            Expr::Ident(_) => self
                .type_info
                .resolved_identity(expression.span)
                .and_then(|identity| self.type_info.expressions.body_ir_open_bindings.get(identity))
                .cloned(),
            Expr::Paren(inner) => self.type_info.expressions.body_ir_open_values.get(&inner.span).cloned(),
            Expr::MethodCall(receiver, name, _, args) => self.open_method_value(receiver, name, args, expression.span),
            _ => None,
        };
        if let Some(symbolic) = symbolic {
            let group = symbolic.group;
            self.candidate_map_write(
                |checker| &mut checker.type_info.expressions.body_ir_open_values,
                &expression.span,
            );
            self.type_info
                .expressions
                .body_ir_open_values
                .insert(expression.span, symbolic);
            self.publish_open_value_group(group);
        }
    }

    /// Substitute only the receiver owner's binders into the already selected member declaration.
    fn open_method_value(
        &mut self,
        receiver: &Spanned<Expr>,
        name: &str,
        args: &[crate::ast::CallArg],
        span: Span,
    ) -> Option<BodyIrOpenValue> {
        let value = self
            .type_info
            .expressions
            .body_ir_open_values
            .get(&receiver.span)?
            .clone();
        let ResolvedType::Generic(owner, arguments) = &value.ty else {
            return None;
        };
        let (parameters, method) = match self.lookup_semantic_type_info(owner)? {
            TypeInfo::Newtype(info) => (&info.type_params, info.methods.get(name)?),
            TypeInfo::Model(info) => (&info.type_params, info.methods.get(name)?),
            TypeInfo::Class(info) => (&info.type_params, info.methods.get(name)?),
            _ => return None,
        };
        if !method.type_params.is_empty() || method.identity.as_ref() != self.type_info.resolved_identity(span) {
            return None;
        }
        let method = method.clone();
        let bindings = type_param_subst_map(parameters, arguments);
        let names = parameters.clone();
        for (expression, parameter) in Self::arguments_with_parameters(&method.params, args) {
            let expected = substitute_resolved_type(&normalized(&parameter?.ty, &names, self), &bindings);
            let actual = self.body_ir_checked_value_type(expression.span)?.clone();
            self.constrain_open_value(value.group, &expected, &actual, span);
        }
        let (_, result) = self.method_types_substituting_call_site_self(&method, &value.ty);
        let result = substitute_resolved_type(&normalized(&result, &names, self), &bindings);
        Some(BodyIrOpenValue {
            group: value.group,
            ty: result,
        })
    }

    /// Keep an await output in its operand's binder scope without treating independent task outputs as aliases.
    pub(in crate::typechecker) fn retain_open_await_value(&mut self, inner: Span, span: Span) {
        let value = self.type_info.expressions.body_ir_open_values.get(&inner).cloned();
        let Some(value) = value else {
            return;
        };
        if self.type_info.calls.body_ir_async_call_targets.contains_key(&inner) {
            let group = value.group;
            self.candidate_map_write(|checker| &mut checker.type_info.expressions.body_ir_open_values, &span);
            self.type_info.expressions.body_ir_open_values.insert(span, value);
            self.publish_open_value_group(group);
        }
    }

    /// Use ordinary checked destinations as constraints after all lexical references have been collected.
    pub(in crate::typechecker) fn constrain_open_value_destination(&mut self, span: Span, expected: &ResolvedType) {
        if let Some(value) = self.type_info.expressions.body_ir_open_values.get(&span).cloned() {
            self.constrain_open_value(value.group, &value.ty, expected, span);
        }
    }

    /// Constrain a result-only call from a branch destination that has separate checked evidence. An open call
    /// cannot settle itself merely because one of its binder names also exists in the enclosing function.
    pub(in crate::typechecker) fn constrain_open_branch_values(
        &mut self,
        values: &[(ResolvedType, Span)],
        result: &ResolvedType,
        contextual: bool,
    ) {
        let open = &self.type_info.expressions.body_ir_open_values;
        if open.is_empty() || !values.iter().any(|(_, span)| open.contains_key(span)) {
            return;
        }
        let witness = if contextual {
            result.clone()
        } else {
            let mut independent = values.iter().filter(|(ty, span)| {
                !matches!(ty, ResolvedType::Never | ResolvedType::Unknown) && !open.contains_key(span)
            });
            let Some((first, _)) = independent.next() else {
                return;
            };
            let mut witness = first.clone();
            for (ty, _) in independent {
                fill_open_result_parts(&mut witness, ty, false);
            }
            witness
        };
        for (_, span) in values {
            if let Some(value) = self.type_info.expressions.body_ir_open_values.get(span).cloned() {
                self.constrain_open_value_parts(value.group, &value.ty, &witness, *span);
            }
        }
    }

    /// Apply retained adaptation destinations and publish each complete lexical inference group.
    pub(in crate::typechecker) fn settle_open_value_destinations(&mut self) {
        self.check_work.open_value_settlements += 1;
        self.settle_body_open_values();
    }

    /// Settle one complete lexical owner from its checked destinations; no other body's state is consulted.
    pub(in crate::typechecker) fn settle_body_open_values(&mut self) {
        self.publish_body_ir_empty_collections();
        let destinations = self.type_info.expressions.value_destination_types.clone();
        for (span, actual) in destinations {
            if let Some(value) = self.type_info.expressions.body_ir_open_values.get(&span).cloned()
                && !self.type_info.expressions.body_ir_open_calls[value.group].settled
            {
                self.constrain_open_value(value.group, &value.ty, &actual, span);
            }
        }
        for group in 0..self.type_info.expressions.body_ir_open_calls.len() {
            if !self.type_info.expressions.body_ir_open_calls[group].settled {
                self.publish_open_value_group(group);
                self.refuse_unsettled_open_value(group);
                self.type_info.expressions.body_ir_open_calls[group].settled = true;
            }
        }
    }

    /// Report the first binder the existing lexical destinations and uses could not fix at the originating call.
    fn refuse_unsettled_open_value(&mut self, group: usize) {
        let call = &self.type_info.expressions.body_ir_open_calls[group];
        if call.invalidated || call.literal_input.is_some() {
            return;
        }
        let Some(parameter) = call.parameters.iter().enumerate().find_map(|(slot, name)| {
            (!call.checked_parameters.contains(&slot) && call.bindings.get(name).is_none_or(|ty| !concrete(ty)))
                .then_some(name)
        }) else {
            return;
        };
        let name = &call.target.declaration_name;
        let mut hint = format!("Write the type argument, as in `{name}[...](...)`");
        if !concrete(&substitute_resolved_type(&call.result, &call.bindings)) {
            hint.push_str(", or bind the result to an annotated name");
        }
        let error = errors::type_param_not_determined(name, parameter, "argument", call.span).with_hint(hint);
        let error = self.with_declared_type_param(error, Some(&call.target), parameter);
        self.errors.push(error);
    }

    /// Apply the shared checker unifier to one group's holes, refusing contradictory concrete constraints.
    fn constrain_open_value(&mut self, group: usize, expected: &ResolvedType, actual: &ResolvedType, span: Span) {
        if self.factory_type_is_bound(actual) {
            self.constrain_open_value_parts(group, expected, actual, span);
        }
    }

    /// Apply checked structural evidence, preserving holes in a complementary branch that supplies only some
    /// parts of the result. A binder is executable only once its own substituted value is fixed.
    fn constrain_open_value_parts(&mut self, group: usize, expected: &ResolvedType, actual: &ResolvedType, span: Span) {
        if self.type_info.expressions.body_ir_open_calls[group].invalidated {
            return;
        }
        let mut bindings = self.type_info.expressions.body_ir_open_calls[group].bindings.clone();
        let fixed_expected = substitute_resolved_type(expected, &bindings);
        let actual = normalized(actual, &[], self);
        let actual = self.literal_storage_template(expected, &actual).unwrap_or(&actual);
        if concrete(&fixed_expected) && !self.types_compatible(&fixed_expected, actual) {
            self.errors.push(self.type_mismatch(&fixed_expected, actual, span));
            self.candidate_index_write(|checker| &mut checker.type_info.expressions.body_ir_open_calls, group);
            self.type_info.expressions.body_ir_open_calls[group].invalidated = true;
            return;
        }
        self.infer_type_param_bindings(expected, actual, &mut bindings);
        let call = &self.type_info.expressions.body_ir_open_calls[group];
        let checked = call
            .parameters
            .iter()
            .enumerate()
            .filter_map(|(slot, name)| {
                let ty = bindings.get(name)?;
                (self.factory_type_is_bound(ty)
                    || (call.checked_parameters.contains(&slot) && call.bindings.get(name) == Some(ty)))
                .then_some(slot)
            })
            .collect();
        self.candidate_index_write(|checker| &mut checker.type_info.expressions.body_ir_open_calls, group);
        let call = &mut self.type_info.expressions.body_ir_open_calls[group];
        call.checked_parameters = checked;
        call.bindings = bindings;
        self.publish_open_value_group(group);
    }

    /// Publish complete agreed types through the existing checker-owned expression, binding and call contracts.
    fn publish_open_value_group(&mut self, group: usize) {
        let call = self.type_info.expressions.body_ir_open_calls[group].clone();
        if call.invalidated {
            if let Some(input) = &call.literal_input {
                for projection in &input.projections {
                    self.type_info.expressions.body_ir_expr_types.remove(&projection.span);
                }
            }
            for (span, value) in &self.type_info.expressions.body_ir_open_values {
                if value.group == group {
                    self.type_info.expressions.body_ir_expr_types.remove(span);
                }
            }
            for (identity, value) in &self.type_info.expressions.body_ir_open_bindings {
                if value.group == group {
                    if let Some(edits) = &mut self.candidate_edits {
                        edits.restore_map_entry(
                            |checker| &mut checker.type_info.expressions.body_ir_binding_types,
                            identity,
                            self.type_info.expressions.body_ir_binding_types.get(identity),
                        );
                    }
                    self.type_info.expressions.body_ir_binding_types.remove(identity);
                }
            }
            let span = call.span;
            self.type_info.calls.body_ir_call_type_arguments.remove(&span);
            self.type_info.calls.body_ir_call_result_types.remove(&span);
            return;
        }
        let arguments = call
            .parameters
            .iter()
            .enumerate()
            .map(|(slot, name)| {
                call.bindings
                    .get(name)
                    .filter(|ty| concrete(ty) || call.checked_parameters.contains(&slot))
                    .cloned()
            })
            .collect::<Option<Vec<_>>>();
        let Some(arguments) = arguments else {
            return;
        };
        for (span, value) in &self.type_info.expressions.body_ir_open_values {
            if value.group == group {
                let ty = substitute_resolved_type(&value.ty, &call.bindings);
                if concrete(&ty) || self.factory_type_is_bound(&ty) {
                    self.type_info.expressions.body_ir_expr_types.insert(*span, ty);
                }
            }
        }
        for (identity, value) in &self.type_info.expressions.body_ir_open_bindings {
            if value.group == group {
                let ty = substitute_resolved_type(&value.ty, &call.bindings);
                if concrete(&ty) || self.factory_type_is_bound(&ty) {
                    if let Some(edits) = &mut self.candidate_edits {
                        edits.restore_map_entry(
                            |checker| &mut checker.type_info.expressions.body_ir_binding_types,
                            identity,
                            self.type_info.expressions.body_ir_binding_types.get(identity),
                        );
                    }
                    self.type_info
                        .expressions
                        .body_ir_binding_types
                        .insert(identity.clone(), ty);
                }
            }
        }
        let span = call.span;
        if let Some(input) = &call.literal_input {
            if let Some(value) = arguments.first() {
                self.publish_open_literal_input(input, value);
                self.validate_list_repeat_result(span, &crate::typechecker::helpers::list_ty(value.clone()));
            }
        } else {
            self.type_info.calls.body_ir_call_type_arguments.insert(span, arguments);
        }
        self.type_info
            .calls
            .body_ir_call_result_types
            .insert(span, substitute_resolved_type(&call.result, &call.bindings));
    }

    /// Resolve a checked literal spine once from its complete value type. Validate every parent and slot before
    /// publishing any descendant; partial or incompatible evidence grants no executable literal storage.
    fn publish_open_literal_input(&mut self, input: &BodyIrOpenLiteralInput, value: &ResolvedType) {
        let mut storage = input.observed.clone();
        fill_open_result_parts(&mut storage, value, true);
        if !self.factory_type_is_bound(&storage) || !self.types_compatible(&storage, value) {
            return;
        }
        let mut types: Vec<&ResolvedType> = Vec::with_capacity(input.projections.len());
        for projection in &input.projections {
            let parent = match projection.parent {
                Some(index) => match types.get(index) {
                    Some(ty) => *ty,
                    None => return,
                },
                None => &storage,
            };
            let ty = match projection.slot {
                Some(slot) => {
                    let parts = parent.tuple_elements().or_else(|| match parent {
                        ResolvedType::Generic(_, parts) => Some(parts.as_slice()),
                        _ => None,
                    });
                    let Some(ty) = parts.and_then(|parts| parts.get(slot)) else {
                        return;
                    };
                    ty
                }
                None => parent,
            };
            types.push(ty);
        }
        for (projection, ty) in input.projections.iter().zip(types) {
            self.retain_body_ir_value_type(projection.span, ty.clone());
            self.validate_list_repeat_result(projection.span, ty);
        }
    }
}
