//! Retain checked static factory owner arguments before legacy's Self projection erases their binders.

use std::collections::HashMap;

use super::TypeChecker;
use super::body_ir_generics::{concrete, normalized};
use crate::ast::{CallArg, Span};
use crate::resolved_type_subst::substitute_resolved_type;
use crate::symbols::{MethodInfo, ResolvedType, TypeInfo};
use crate::typechecker::helpers::decimal_shape;
use crate::typechecker::nominal_type_param_bounds::NominalTypeParamBounds;

impl TypeChecker {
    /// Retain a selected source static factory from its original owner signature and already checked context.
    /// Concrete callers close its owner; a provider's active declared binders remain explicit for specialization.
    /// A bare receiver's legacy `K = K` echo supplies no caller constraint and yields to a closed argument or result.
    /// Accepted context-typed aggregate arguments publish that same closed owner to Body IR after all bounds pass.
    /// Private bindings and Body IR tables keep legacy's open Self result and Rust inference unchanged.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn retain_body_ir_factory_owner(
        &mut self,
        method: &MethodInfo,
        receiver: &ResolvedType,
        args: &[CallArg],
        legacy: &HashMap<String, ResolvedType>,
        expected: Option<&ResolvedType>,
        span: Span,
    ) {
        // ---- Selected static declaration ----
        if method.receiver.is_some()
            || method.is_async
            || !method.type_params.is_empty()
            || method.identity.is_none()
            || self.type_info.resolved_identity(span) != method.identity.as_ref()
        {
            return;
        }
        let Some((owner, names, template)) = self.body_ir_factory_template(receiver) else {
            return;
        };
        let Some(declared) = self.body_ir_factory_declaration(&owner, method) else {
            return;
        };
        let (parameters, result) = self.method_types_substituting_call_site_self(&declared, &template);
        let result = normalized(&result, &names, self);
        let fixed = match &template {
            ResolvedType::Generic(_, arguments) => names
                .iter()
                .zip(arguments)
                .filter(|(_, argument)| factory_type_is_fixed(argument))
                .map(|(name, argument)| (name.clone(), argument.clone()))
                .collect::<HashMap<_, _>>(),
            _ => HashMap::new(),
        };

        // ---- Checked argument and destination constraints ----
        let mut bindings: HashMap<_, _> = legacy
            .iter()
            .filter(|(name, ty)| {
                self.factory_type_is_bound(ty)
                    && !matches!((receiver, ty), (ResolvedType::Named(_), ResolvedType::TypeVar(value)) if value == *name)
            })
            .map(|(name, ty)| (name.clone(), ty.clone()))
            .collect();
        if let Some(expected) = expected {
            self.infer_type_param_bindings(&result, &normalized(expected, &[], self), &mut bindings);
        }
        let mut closed_arguments = Vec::new();
        for (expression, parameter) in Self::arguments_with_parameter_types(&parameters, args) {
            let Some(actual) = self.body_ir_checked_value_type(expression.span) else {
                return;
            };
            let actual = normalized(actual, &[], self);
            let parameter = normalized(parameter, &names, self);
            // A context-typed aggregate can retain the factory's owner binder even after the destination closes it.
            // Apply only the bindings already proved by the destination or legacy inference before admission.
            let closed = substitute_resolved_type(&actual, &bindings);
            if closed != actual {
                closed_arguments.push((expression.span, closed.clone()));
            }
            let actual = closed;
            if !self.factory_type_is_bound(&actual) {
                return;
            }
            let constrained = substitute_resolved_type(&parameter, &fixed);
            if factory_type_is_fixed(&constrained) && !self.types_compatible(&constrained, &actual) {
                self.refuse_body_ir_factory_result(span);
                return;
            }
            self.infer_type_param_bindings(&parameter, &actual, &mut bindings);
            if !self.types_compatible(&substitute_resolved_type(&parameter, &bindings), &actual) {
                self.refuse_body_ir_factory_result(span);
                return;
            }
        }
        let arguments: Option<Vec<_>> = names
            .iter()
            .map(|name| bindings.get(name).filter(|ty| self.factory_type_is_bound(ty)).cloned())
            .collect();
        let Some(arguments) = arguments else {
            return;
        };

        // ---- Complete owner bounds and native result ----
        let bounds = self.body_ir_factory_owner_bounds(&owner);
        if bounds.iter().any(|(name, requirements)| {
            bindings.get(name).is_none_or(|actual| {
                requirements
                    .iter()
                    .any(|bound| !self.type_satisfies_explicit_bound_info(actual, bound, &bindings))
            })
        }) {
            return;
        }
        let output = substitute_resolved_type(&result, &bindings);
        if !self.factory_type_is_bound(&output)
            || expected.is_some_and(|expected| !self.types_compatible(&output, expected))
        {
            if self.factory_type_is_bound(&output) {
                self.refuse_body_ir_factory_result(span);
            }
            return;
        }
        for (span, actual) in closed_arguments {
            self.type_info.expressions.body_ir_expr_types.insert(span, actual);
        }
        self.type_info
            .calls
            .body_ir_factory_owner_types
            .insert(span, ResolvedType::Generic(owner, arguments.clone()));
        self.type_info.calls.body_ir_call_type_arguments.insert(span, arguments);
        // The call produces the declaration's value type, through the same projection as its checked expression type.
        let output = match method.identity.as_ref() {
            Some(identity) => self.returned_value_type(identity, &output),
            None => output,
        };
        self.type_info.calls.body_ir_call_result_types.insert(span, output);
    }

    /// Admit only fixed leaves and type parameters declared by the active frame, recursively through storage.
    /// Unknown placeholders and callee-owned binders cannot create an executable owner fact.
    pub(in crate::typechecker::check_expr) fn factory_type_is_bound(&self, ty: &ResolvedType) -> bool {
        if factory_type_is_fixed(ty) {
            return true;
        }
        match ty {
            ResolvedType::TypeVar(_) => self.active_type_param_name(ty).is_some(),
            ResolvedType::Generic(_, parts) | ResolvedType::Tuple(parts) => {
                parts.iter().all(|part| self.factory_type_is_bound(part))
            }
            ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner)
            | ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::TypeToken(inner) => self.factory_type_is_bound(inner),
            ResolvedType::FrozenDict(key, value) => {
                self.factory_type_is_bound(key) && self.factory_type_is_bound(value)
            }
            ResolvedType::Function(parameters, result) => {
                parameters
                    .iter()
                    .all(|parameter| self.factory_type_is_bound(&parameter.ty))
                    && self.factory_type_is_bound(result)
            }
            _ => false,
        }
    }

    /// Retain a checked factory contradiction once, clearing only supplemental native results. Legacy inference and
    /// signatures stay unchanged; neither nominal member propagation nor destination filling may reopen this call.
    pub(in crate::typechecker::check_expr) fn refuse_body_ir_factory_result(&mut self, span: Span) {
        let key = span;
        self.type_info.calls.body_ir_factory_result_conflicts.insert(key);
        self.type_info.calls.body_ir_call_result_types.remove(&key);
        self.type_info.calls.body_ir_factory_owner_types.remove(&key);
        self.type_info.calls.body_ir_call_type_arguments.remove(&key);
        self.type_info.expressions.body_ir_expr_types.remove(&key);
    }

    /// Read the exact selected factory's original owner signature. The ordinary call checker can already have
    /// substituted open receiver arguments into its local method copy; those holes cannot prove compatibility with
    /// a destination. This native-only snapshot keeps the original checked parameter constraints and identity.
    fn body_ir_factory_declaration(&self, owner: &str, selected: &MethodInfo) -> Option<MethodInfo> {
        let identity = selected.identity.as_ref()?;
        let (methods, overloads) = match self.lookup_semantic_type_info(owner)? {
            TypeInfo::Class(info) => (&info.methods, &info.method_overloads),
            TypeInfo::Model(info) => (&info.methods, &info.method_overloads),
            TypeInfo::Newtype(info) => (&info.methods, &info.method_overloads),
            _ => return None,
        };
        methods
            .values()
            .chain(overloads.values().flatten())
            .find(|method| method.identity.as_ref() == Some(identity))
            .cloned()
    }

    /// The declared bounds of a factory owner, with the provenance its declaration records.
    fn body_ir_factory_owner_bounds(&self, owner: &str) -> NominalTypeParamBounds {
        self.declared_nominal_bounds(owner).cloned().unwrap_or_default()
    }

    /// Restore a source nominal's declared owner binders; concrete receiver arguments remain fixed.
    fn body_ir_factory_template(&self, receiver: &ResolvedType) -> Option<(String, Vec<String>, ResolvedType)> {
        let (owner, actual) = match receiver {
            ResolvedType::Named(owner) => (owner, &[][..]),
            ResolvedType::Generic(owner, arguments) => (owner, arguments.as_slice()),
            _ => return None,
        };
        let names = match self.lookup_semantic_type_info(owner)? {
            TypeInfo::Class(info) => info.type_params.clone(),
            TypeInfo::Model(info) => info.type_params.clone(),
            TypeInfo::Newtype(info) => info.type_params.clone(),
            _ => return None,
        };
        if names.is_empty() || (!actual.is_empty() && actual.len() != names.len()) {
            return None;
        }
        let arguments = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                actual
                    .get(index)
                    .filter(|ty| concrete(ty))
                    .cloned()
                    .unwrap_or_else(|| ResolvedType::TypeVar(name.clone()))
            })
            .collect();
        let template = ResolvedType::Generic(owner.clone(), arguments);
        Some((owner.clone(), names, template))
    }
}

/// Whether a checked factory type has no unresolved source binder, while treating validated decimal precision and
/// scale arguments as const metadata rather than generic type variables.
fn factory_type_is_fixed(ty: &ResolvedType) -> bool {
    if concrete(ty) || decimal_shape(ty).is_some() {
        return true;
    }
    match ty {
        ResolvedType::Generic(_, parts) | ResolvedType::Tuple(parts) => parts.iter().all(factory_type_is_fixed),
        ResolvedType::Ref(inner)
        | ResolvedType::RefMut(inner)
        | ResolvedType::FrozenList(inner)
        | ResolvedType::FrozenSet(inner)
        | ResolvedType::TypeToken(inner) => factory_type_is_fixed(inner),
        ResolvedType::FrozenDict(key, value) => factory_type_is_fixed(key) && factory_type_is_fixed(value),
        ResolvedType::Function(parameters, result) => {
            parameters.iter().all(|parameter| factory_type_is_fixed(&parameter.ty)) && factory_type_is_fixed(result)
        }
        _ => false,
    }
}
