//! Value checking and transfer authority for explicit inputs of a function type.

use std::borrow::Cow;

use incan_lang::lang::types::ownership::{self, OwnershipMode};
use incan_semantics_core::IncanType;

use crate::symbols::{CallableParam, ResolvedType};
use crate::typechecker::{TypeCheckInfo, TypeChecker};

impl TypeChecker {
    /// Recover the value behind a canonical Owned input while keeping the function type's transfer contract.
    pub(in crate::typechecker) fn callable_owned_input<'ty>(&self, ty: &'ty ResolvedType) -> Option<&'ty ResolvedType> {
        let ResolvedType::Generic(name, arguments) = ty else {
            return None;
        };
        let [value] = arguments.as_slice() else { return None };
        (self.explicit_ownership_mode(name) == Some(OwnershipMode::Owned)).then_some(value)
    }

    /// Check function arguments against their value types. Preserve the original slots for ownership flow.
    pub(in crate::typechecker) fn callable_value_parameters<'a>(
        &self,
        parameters: &'a [CallableParam],
    ) -> Cow<'a, [CallableParam]> {
        let mut values = None;
        for (index, parameter) in parameters.iter().enumerate() {
            if let Some(value) = self.callable_owned_input(&parameter.ty) {
                values.get_or_insert_with(|| parameters.to_vec())[index].ty = value.clone();
            }
        }
        values.map_or(Cow::Borrowed(parameters), Cow::Owned)
    }
}

impl TypeCheckInfo {
    /// Confirm that this checked function input names the builtin Owned annotation after nominal qualification.
    pub(super) fn is_owned_function_input(&self, ty: &ResolvedType) -> bool {
        matches!(ty, ResolvedType::Generic(name, args)
            if args.len() == 1 && ownership::from_str(name) == Some(OwnershipMode::Owned))
            && matches!(self.semantic_type(ty), IncanType::Generic { base, .. }
                if ownership::from_str(&base) == Some(OwnershipMode::Owned))
    }
}
