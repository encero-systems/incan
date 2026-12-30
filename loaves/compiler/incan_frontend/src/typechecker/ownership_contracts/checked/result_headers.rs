//! Select a returned view's storage from the declared result and source types.

use super::{
    CheckedOwnershipContract, CompileError, IncanInputAccess, ResolvedType, Signature, SourceSlot, TypeChecker,
};
use crate::ast::{Expr, Spanned};
use crate::ownership_metadata::{builtin_carrier_payload, owned_result_source, returned_view};

impl TypeChecker {
    /// Compare result dependencies for both method and property conformance. An implementation may narrow a
    /// receiver source to one of its fields, but cannot change the source slot or widen a promised field view.
    pub(in crate::typechecker) fn result_ownership_compatible(
        &self,
        expected: Option<&incan_semantics_core::CanonicalSymbolId>,
        found: Option<&incan_semantics_core::CanonicalSymbolId>,
    ) -> bool {
        let contract = |identity: Option<&incan_semantics_core::CanonicalSymbolId>| {
            identity.and_then(|identity| self.type_info.declarations.ownership_contracts.get(identity))
        };
        let expected = contract(expected).and_then(|contract| contract.result_source.as_ref());
        let found = contract(found).and_then(|contract| contract.result_source.as_ref());
        match (expected, found) {
            (None, None) => true,
            (Some(expected), Some(found)) => {
                expected.slot == found.slot
                    && found.fields.starts_with(&expected.fields)
                    && expected.aggregate == found.aggregate
            }
            _ => false,
        }
    }

    /// Compare a return's selected native signature with the declared physical carrier. The body flow still
    /// authenticates the source loan. Ordinary return checking continues to use the expression's source type.
    pub(in crate::typechecker) fn matches_declared_native_carrier(
        &self,
        mut value: &Spanned<Expr>,
        expected: &ResolvedType,
    ) -> bool {
        let contract = self
            .current_body_identity()
            .and_then(|owner| self.type_info.declarations.ownership_contracts.get(owner));
        if !returned_view(contract).is_ok_and(|view| {
            view.is_some_and(|view| {
                view.source.aggregate && builtin_carrier_payload(expected, view.component).is_some()
            })
        }) {
            return false;
        }
        while let Expr::Paren(inner) = &value.node {
            value = inner;
        }
        self.type_info
            .rust
            .checked_calls
            .get(&value.span)
            .is_some_and(|call| self.rust_trait_carriers_match(&call.return_type, expected))
    }

    /// Only a view of the source place itself can substitute that place for a returned payload. Compare the
    /// declaration's own types, before generic arguments are placed at any call site.
    pub(super) fn carrier_needs_reference_storage(
        &self,
        signature: &Signature<'_>,
        contract: &CheckedOwnershipContract,
        slot: &SourceSlot,
        held: &ResolvedType,
        returned: &ResolvedType,
    ) -> bool {
        let held = match slot {
            SourceSlot::Parameter(slot) if signature.source.is_some_and(|source| source.node.fields.is_empty()) => {
                contract
                    .modes
                    .iter()
                    .find(|mode| mode.component.parameter == Some(*slot) && mode.component.children.is_empty())
                    .map_or(held, |mode| &mode.underlying)
            }
            _ => held,
        };
        let returned = match signature.receiver {
            Some((_, receiver)) => self.substitute_self_in_resolved_type(returned.clone(), receiver),
            None => returned.clone(),
        };
        if self.type_info.same_checked_value_type(&returned, held) {
            return false;
        }
        let returned = self.expand_type_aliases(returned);
        let held = self.expand_type_aliases(held.clone());
        !self.type_info.same_checked_value_type(&returned, &held) && !self.rust_trait_carriers_match(&returned, &held)
    }

    /// A returned view needs a source that grants its access. Only a builtin carrier proved by its body may
    /// store a reference whose type differs from the source place. An abstract trait receiver defers concrete
    /// layout compatibility to each implementation; its declared result dependency is still checked here.
    pub(super) fn check_returned_view_header(
        &self,
        contract: &CheckedOwnershipContract,
        signature: &Signature<'_>,
    ) -> Result<(), CompileError> {
        let Some(source) = signature.source else { return Ok(()) };
        let unavailable = |reason| {
            CompileError::type_error(
                format!("Returned access cannot be proved: {reason}"),
                signature.result.span,
            )
            .with_stable_code("INCAN-T0123")
        };
        if let Some((_, dependency)) = owned_result_source(Some(contract)).map_err(unavailable)? {
            let source_type =
                Self::owned_result_source_type(contract, signature, &dependency.slot, source.node.binding.span)?;
            self.resolve_ownership_source_fields(&source_type, source)?;
            return Ok(());
        }
        let view = returned_view(Some(contract)).map_err(unavailable)?.ok_or_else(|| {
            Self::ownership_source_error(
                "A result source requires a Borrowed[T] or Reference[T] result",
                source.span,
            )
        })?;
        let carrier = builtin_carrier_payload(signature.result_type, view.component);
        if let Some(payload) = view.carried
            && carrier.is_none()
            && !signature
                .result_type
                .tuple_elements()
                .is_some_and(|elements| payload < elements.len())
        {
            return Err(Self::ownership_source_error(
                "A view inside a result must be a payload of a Result, the payload of an Option or an element of a tuple",
                signature.result.span,
            ));
        }
        let source_type = Self::view_source_type(
            contract,
            signature,
            &view.source.slot,
            view.access == IncanInputAccess::Exclusive,
            source.node.binding.span,
        )?;
        let (_, held) = self.resolve_ownership_source_fields(&source_type, source)?;
        // An abstract trait receiver has no concrete layout to compare yet. Its adopter must check a concrete
        // source and prove the body; conformance may narrow this receiver promise to one of the adopter's fields.
        if view.source.slot == SourceSlot::Receiver && source.node.fields.is_empty() && held == ResolvedType::SelfType {
            return Ok(());
        }
        if view.source.aggregate && carrier.is_some() {
            return Ok(());
        }
        let returned = match signature.receiver {
            Some((_, receiver)) => self.substitute_self_in_resolved_type(view.mode.underlying.clone(), receiver),
            None => view.mode.underlying.clone(),
        };
        if !self.types_compatible(&returned, &held) || !self.types_compatible(&held, &returned) {
            return Err(Self::ownership_source_error(
                &format!(
                    "Returned view type '{}' differs from its source's type '{}'",
                    self.diagnostic_type(&returned),
                    self.diagnostic_type(&held),
                ),
                signature.result.span,
            ));
        }
        Ok(())
    }
}
