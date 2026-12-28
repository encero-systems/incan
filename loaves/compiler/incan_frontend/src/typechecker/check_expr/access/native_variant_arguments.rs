//! Complete native variant payload expectations from peer arguments without treating native binders as source types.

use std::borrow::Cow;

use crate::typechecker::check_expr::calls::CallParameterSlots;

use super::{CallArg, HashMap, MethodCallSite, ResolvedType, RustVariantConstruction, TypeChecker};

impl TypeChecker {
    /// Check an owner-generic variant's arguments with the bindings its provisional peers supply. Missing native
    /// binders become inference holes in hints, so `Maybe(None)` cannot publish a foreign T as a determined payload.
    /// A declared owner already supplied its exact hints and takes the ordinary single-check route.
    pub(super) fn check_rust_variant_arguments<'a>(
        &mut self,
        call: &MethodCallSite<'_>,
        path: &str,
        construction: &RustVariantConstruction,
        provisional: &'a [ResolvedType],
    ) -> (Cow<'a, [ResolvedType]>, HashMap<String, ResolvedType>) {
        let mut bindings = HashMap::new();
        if construction.type_parameters.is_empty() || construction.expected_owner.is_some() {
            return (Cow::Borrowed(provisional), bindings);
        }
        let slots = CallParameterSlots::new(&construction.parameters);
        for (index, (arg, actual)) in call.args.iter().zip(provisional).enumerate() {
            if let Some(parameter) = variant_parameter(&slots, arg, index) {
                self.infer_type_param_bindings(parameter, actual, &mut bindings);
            }
        }
        let owner = variant_owner(path, construction, &bindings);
        let Some(hints) = self.rust_variant_construction(path, call.method, Some(&owner)) else {
            return (Cow::Borrowed(provisional), bindings);
        };
        let checked = self.check_call_arg_types_for_params(call.args, &hints.parameters);
        (Cow::Owned(checked), bindings)
    }

    /// Publish final peer and callback-result bindings at open literal or native factory descendants. This reuses the
    /// ordinary native argument boundary; complete arguments keep their previously checked storage and contracts.
    pub(super) fn retain_rust_variant_argument_context(
        &mut self,
        call: &MethodCallSite<'_>,
        path: &str,
        construction: &RustVariantConstruction,
        checked: &[ResolvedType],
        bindings: &HashMap<String, ResolvedType>,
    ) {
        if construction.type_parameters.is_empty()
            || construction.expected_owner.is_some()
            || !checked
                .iter()
                .any(|ty| self.rust_inference_value_has_open_native_binder(ty))
        {
            return;
        }
        let owner = variant_owner(path, construction, bindings);
        let Some(hints) = self.rust_variant_construction(path, call.method, Some(&owner)) else {
            return;
        };
        let slots = CallParameterSlots::new(&hints.parameters);
        for (index, (arg, actual)) in call.args.iter().zip(checked).enumerate() {
            if !self.rust_inference_value_has_open_native_binder(actual) {
                continue;
            }
            if let Some(parameter) = variant_parameter(&slots, arg, index) {
                self.contextual_rust_argument_type(Self::call_arg_expr(arg), actual, parameter);
            }
        }
    }
}

/// Bind an ordinary written payload to its declaration slot; unpacking keeps ordinary call validation's refusal.
fn variant_parameter<'a>(slots: &CallParameterSlots<'a>, argument: &CallArg, index: usize) -> Option<&'a ResolvedType> {
    match argument {
        CallArg::Positional(_) => slots.positional_type(index),
        CallArg::Named(name, _) => slots.keyword_type(&name.node),
        _ => None,
    }
}

/// Keep every unresolved owner argument explicit so neither a hint nor publication invents a source type parameter.
fn variant_owner(
    path: &str,
    construction: &RustVariantConstruction,
    bindings: &HashMap<String, ResolvedType>,
) -> ResolvedType {
    ResolvedType::Generic(
        path.to_owned(),
        construction
            .type_parameters
            .iter()
            .map(|name| bindings.get(name).cloned().unwrap_or(ResolvedType::Unknown))
            .collect(),
    )
}
