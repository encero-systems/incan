//! Retain the source checker's Copy decisions independently of the ownership event graph.

use std::collections::HashMap;

use incan_lang::lang::derives::DeriveId;
use incan_semantics_core::CanonicalSymbolId;

use crate::ast::Span;
use crate::symbols::ResolvedType;
use crate::typechecker::derive_requirements::DeriveSupport;
use crate::typechecker::type_info::ProtocolArtifacts;
use crate::typechecker::{TypeCheckInfo, TypeChecker};

/// What a body's ownership graph reads from the declaration of one value type. A body can use a type it never names,
/// so these facts travel with its record and a restored body compares them with the current declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::typechecker) struct InputValueFacts {
    /// Reading a stored value copies it and leaves the source usable.
    pub(in crate::typechecker) copies: bool,
    /// A value can be cloned into storage of its own.
    pub(in crate::typechecker) clones: bool,
    /// A stored value keeps a borrow alive, directly or in a field.
    pub(in crate::typechecker) holds_borrow: bool,
    /// A stored value keeps a native loan alive: it is a reference or names a Rust type with lifetime parameters.
    pub(in crate::typechecker) holds_native_loan: bool,
}

impl TypeChecker {
    /// Whether a checked value can supply an ordinary callable's separate input when its source is still needed.
    /// This is the same Copy-or-Clone capability used when adapting an ordinary callable from a shared input.
    pub(super) fn can_supply_call_copy(&self, ty: &ResolvedType) -> bool {
        self.input_copy_value(ty) || self.is_clone_type(ty)
    }

    /// Require the ordinary argument's checked declaration to supply its copy. A generic name can be represented
    /// as a nominal placeholder during checking, so its active declaration bounds own the answer.
    pub(super) fn argument_has_checked_copy(&self, ty: &ResolvedType) -> bool {
        if self.generic_placeholder_name(ty).is_some() {
            return !self.type_parameter_without_clone(ty);
        }
        !matches!(ty, ResolvedType::Unknown | ResolvedType::CallSiteInfer) && self.can_supply_call_copy(ty)
    }

    /// Shared references copy their address and exclusive references transfer access. Other values use the one
    /// checked derive relation, including nominal, generic and native evidence; an unknown result is not Copy.
    pub(super) fn input_copy_value(&self, ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::Ref(_) => true,
            ResolvedType::RefMut(_) => false,
            ResolvedType::Tuple(items) => items.iter().all(|item| self.input_copy_value(item)),
            _ => matches!(self.derive_support(ty, DeriveId::Copy), DeriveSupport::Supported),
        }
    }

    /// Read one type's ownership facts in the active lexical type environment.
    fn input_value_facts(&self, ty: &ResolvedType) -> InputValueFacts {
        InputValueFacts {
            copies: self.input_copy_value(ty),
            clones: self.is_clone_type(ty),
            holds_borrow: self.type_holds_borrow(ty),
            holds_native_loan: self.type_holds_native_signature_loan(ty),
        }
    }

    /// Whether every value type a restored body's ownership graphs classified still has the recorded facts. The
    /// body's own type environment must be active, as it was when the facts were captured.
    pub(in crate::typechecker) fn recorded_input_values_hold(&self, protocols: &ProtocolArtifacts) -> bool {
        let mut decisions = protocols.explicit_input_copy.values().flatten();
        decisions.all(|(ty, facts)| self.input_value_facts(ty) == *facts)
    }

    /// Capture decisions while this exact body's lexical type environment is still active. Expression values,
    /// instantiated input slots and annotated local payloads are retained, so later validation never rebuilds
    /// nominal derive resolution from display names or substitutes native carrier copyability.
    pub(super) fn retain_input_copy_values(&mut self, owner: &CanonicalSymbolId, span: Span) {
        let expressions = self
            .type_info
            .expressions
            .expr_types
            .iter()
            .chain(self.type_info.expressions.body_ir_expr_types.iter())
            .filter(|(expression, _)| {
                expression.expansion == span.expansion && span.start <= expression.start && expression.end <= span.end
            })
            .map(|(_, ty)| ty);
        let parameters = self
            .type_info
            .protocols
            .explicit_input_calls
            .values()
            .filter(|call| !call.prospective_only && call.owner.as_ref() == Some(owner))
            .flat_map(|call| {
                call.parameters.iter().map(|parameter| {
                    if call.kind == super::InputCallKind::Indirect {
                        self.function_input_mode(&parameter.ty)
                            .map_or(&parameter.ty, |(_, value)| value)
                    } else {
                        &parameter.ty
                    }
                })
            });
        let locals = self
            .type_info
            .protocols
            .explicit_local_modes
            .values()
            .filter(|mode| &mode.owner == owner)
            .map(|mode| &mode.value_type);
        let mut decisions = HashMap::new();
        for ty in expressions.chain(parameters).chain(locals) {
            if !decisions.contains_key(ty) {
                decisions.insert(ty.clone(), self.input_value_facts(ty));
            }
        }
        self.type_info
            .protocols
            .explicit_input_copy
            .insert(owner.clone(), decisions);
    }
}

impl TypeCheckInfo {
    /// Require the exact body-owned checked decision. A missing legacy record or another type's Copy fact does
    /// not authorize either a copy or a move; record restoration must preserve this independent authority.
    pub(in crate::typechecker) fn checked_input_copy_value(
        &self,
        owner: &CanonicalSymbolId,
        ty: &ResolvedType,
    ) -> Result<bool, &'static str> {
        self.protocols
            .explicit_input_copy
            .get(owner)
            .and_then(|decisions| decisions.get(ty))
            .map(|facts| facts.copies)
            .ok_or("input value has no body-owned checked Copy decision")
    }
}
