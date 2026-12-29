//! Receiver-only property signatures use the method ownership checker and canonical contract table.

use super::{Signature, TypeChecker};
use crate::ast::{PropertyDecl, Receiver, Span, Spanned};
use crate::symbols::ResolvedType;
use incan_semantics_core::SemanticSourceTargetKind;

impl TypeChecker {
    /// Collect property contracts before any caller body, using the already resolved declaration frame.
    pub(super) fn collect_property_ownership_headers(&mut self, properties: &[Spanned<PropertyDecl>]) {
        for property in properties {
            let Some(binding) = self
                .type_info
                .declarations
                .body_ir_property_bindings
                .get(&property.span)
            else {
                continue;
            };
            let Some(identity) = binding.callable.identity.clone() else {
                continue;
            };
            if identity.declaration_span != property.span
                || identity.declaration_name != property.node.name
                || identity.kind != SemanticSourceTargetKind::Property
                || !self.declared_in_current_module(&identity)
            {
                continue;
            }
            let signature = property_signature(&property.node, &binding.callable.return_type, &binding.receiver_type);
            if let Ok(Some(contract)) = self.checked_ownership_signature(&signature) {
                self.type_info
                    .declarations
                    .ownership_contracts
                    .insert(identity, contract);
            }
        }
    }

    /// Record the selected getter as a receiver-only invocation, then project its result by the method rule.
    pub(in crate::typechecker) fn checked_property_read_result(
        &mut self,
        result: &ResolvedType,
        span: Span,
    ) -> ResolvedType {
        let identity = self.type_info.resolved_identity(span).cloned();
        self.record_selected_method_input_call(identity.as_ref(), Some(Receiver::Immutable), &[], None, span);
        match self.ownership_call_value_result(identity.as_ref(), result, span) {
            Ok(value) => value.unwrap_or_else(|| result.clone()),
            Err(error) => {
                self.errors.push(error);
                ResolvedType::Unknown
            }
        }
    }

    /// Check the same header obligations as a method with immutable `self` and no explicit parameters.
    pub(in crate::typechecker) fn record_property_ownership(
        &mut self,
        property: &PropertyDecl,
        span: Span,
        result: &ResolvedType,
        receiver: &ResolvedType,
    ) {
        let identity =
            self.symbols
                .member_declaration_identity(&property.name, SemanticSourceTargetKind::Property, span);
        self.record_ownership_signature(identity, property_signature(property, result, receiver));
    }
}

/// Borrow the property's source syntax and checked types without copying its body or constructing a method AST.
fn property_signature<'a>(
    property: &'a PropertyDecl,
    result: &'a ResolvedType,
    receiver: &'a ResolvedType,
) -> Signature<'a> {
    Signature {
        parameters: &[],
        parameter_types: &[],
        result: &property.return_type,
        result_type: result,
        source: property.result_source.as_ref(),
        receiver: Some(("self", receiver)),
        receiver_mode: Some(Receiver::Immutable),
    }
}
