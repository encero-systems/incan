//! Checker-selected fail-fast newtype validation ingress, through local bodies or published Loaf signatures.

use super::args::fixed_elements;
use super::{BodyBuilder, CanonicalSymbolId, CollectionTypeId, CompilerNodeId, HirSourceSpan, IncanType, bir};
use crate::typechecker::FunctionBindingInfo;

impl BodyBuilder<'_, '_> {
    /// Replace explicit construction with its checked hook. Generic calls already record the raw owner or hook
    /// selected at the use. Missing facts cannot turn an installed hook into a raw construction.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn checked_newtype_construction(
        &mut self,
        name: &str,
        canonical: Option<&CanonicalSymbolId>,
        operands: &[bir::Operand],
        ty: &IncanType,
        call_span: super::ast::Span,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let identity = canonical.filter(|identity| identity.kind == super::SemanticSourceTargetKind::Newtype)?;
        if matches!(ty, IncanType::Generic { .. }) {
            let selected = self
                .type_info
                .calls
                .body_ir_generic_newtype_constructors
                .get(&call_span);
            return match (selected, operands) {
                (Some(selected), [_]) if selected == identity => None,
                (Some(hook), [value])
                    if self
                        .type_info
                        .declarations
                        .newtype_construction
                        .get(identity)
                        .and_then(|facts| facts.checked_constructor_identity.as_ref())
                        == Some(hook) =>
                {
                    Some(self.checked_newtype_hook(
                        name,
                        identity,
                        hook.clone(),
                        value.clone(),
                        ty.clone(),
                        scope,
                        span,
                        out,
                    ))
                }
                _ => Some(self.unsupported_operand(
                    "generic newtype without its checked construction".into(),
                    scope,
                    span,
                    out,
                )),
            };
        }
        if self.newtype_implementation.as_ref() == Some(identity) {
            return None;
        }
        // A newtype reached through its module path has no declaration in this lowering context, but its checked
        // construction facts are keyed by the same identity; either one admits the construction.
        let Some(facts) = self.type_info.declarations.newtype_construction.get(identity) else {
            self.local_nominal_declarations
                .values()
                .find(|declaration| &declaration.canonical == identity)?;
            return Some(self.unsupported_typed_operand(
                "newtype construction without checked ingress metadata".into(),
                ty.clone(),
                scope,
                span,
                out,
            ));
        };
        facts.checked_constructor.as_ref()?;
        let Some(hook) = facts.checked_constructor_identity.as_ref() else {
            return Some(self.unsupported_typed_operand(
                "checked-newtype constructor without a checked hook identity".into(),
                ty.clone(),
                scope,
                span,
                out,
            ));
        };
        let [operand] = operands else {
            return Some(self.unsupported_operand("checked-newtype constructor profile".into(), scope, span, out));
        };
        let hook = hook.clone();
        Some(self.checked_newtype_hook(name, identity, hook, operand.clone(), ty.clone(), scope, span, out))
    }

    /// Invoke exactly the hook selected by checking, then extract its Result with the admitted validation-failure
    /// primitive.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn checked_newtype_hook(
        &mut self,
        owner: &str,
        owner_identity: &CanonicalSymbolId,
        identity: CanonicalSymbolId,
        value: bir::Operand,
        ty: IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hook_name = identity.declaration_name.clone();
        let checked = self.checked_newtype_hook_call(owner, owner_identity, identity, value, &ty, scope, span, out);
        self.push_call_temp(
            bir::Callee::Helper(bir::HelperOp::NewtypeHookExtract),
            fixed_elements(vec![
                checked,
                bir::Operand::Constant(bir::Constant::Str(owner.to_owned())),
                bir::Operand::Constant(bir::Constant::Str(hook_name)),
            ]),
            ty,
            scope,
            span,
            true,
            out,
        )
    }

    /// Find a hook's exact checked signature, retaining a direct span only for declarations in this module.
    /// Imported signatures come from the checked construction facts of the owner's declaration and must carry the
    /// selected hook identity.
    fn checked_newtype_hook_binding(
        &self,
        owner: &CanonicalSymbolId,
        identity: &CanonicalSymbolId,
    ) -> Option<(Option<CompilerNodeId>, &FunctionBindingInfo)> {
        if incan_semantics_core::canonical_module_identity(identity).as_deref() == Some(self.module_identity) {
            let (span, binding) = self
                .type_info
                .declarations
                .method_bindings_by_span
                .iter()
                .find(|(_, binding)| binding.identity.as_ref() == Some(identity))?;
            return Some((
                Some(CompilerNodeId::declaration_at(self.module_identity, *span)),
                binding,
            ));
        }
        let binding = self
            .type_info
            .declarations
            .newtype_construction
            .get(owner)?
            .checked_constructor_binding
            .as_ref()
            .filter(|binding| binding.identity.as_ref() == Some(identity))?;
        Some((None, binding))
    }

    /// Call the canonical checked hook without choosing a failure strategy; its caller owns Result extraction.
    /// A published hook has no consumer-local declaration span. Its exact return carrier comes from the retained
    /// Loaf signature, and native metadata verifies the argument and result contract before the call is admitted.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn checked_newtype_hook_call(
        &mut self,
        owner: &str,
        owner_identity: &CanonicalSymbolId,
        identity: CanonicalSymbolId,
        value: bir::Operand,
        ty: &IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let (direct_call_id, returned) = if let Some((direct_call_id, binding)) =
            self.checked_newtype_hook_binding(owner_identity, &identity)
        {
            if binding.params.len() != 1 || binding.is_async {
                return self.unsupported_operand("checked-newtype hook signature".into(), scope, span, out);
            }
            (
                direct_call_id,
                self.checked_newtype_hook_result(&binding.return_type, ty),
            )
        } else if let Some(returned) = self.published_callable_return(&identity) {
            (None, returned.clone())
        } else {
            return self.unsupported_operand("checked-newtype hook without its declaration".into(), scope, span, out);
        };
        let Some([ok_type, _]) = returned.collection_arguments(CollectionTypeId::Result) else {
            return self.unsupported_operand("checked-newtype hook result carrier".into(), scope, span, out);
        };
        if ok_type != ty {
            return self.unsupported_operand("checked-newtype hook result carrier".into(), scope, span, out);
        }
        let hook_name = identity.declaration_name.clone();
        self.push_call_temp(
            bir::Callee::Function(bir::CallableTarget::Named(bir::NamedCallableTarget {
                argument_models: Vec::new(),
                receiver_type: Some(ty.clone()),
                trait_arguments: None,
                name: format!("{owner}.{hook_name}"),
                direct_call_id,
                canonical: Some(identity),
                builtin: None,
                type_args: Vec::new(),
                binding: bir::ArgumentBinding::resolved_positional(1),
            })),
            fixed_elements(vec![value]),
            returned,
            scope,
            span,
            false,
            out,
        )
    }

    /// Retain the checked Result channels, reusing the call's already applied owner for the canonical success slot.
    fn checked_newtype_hook_result(&self, returned: &crate::symbols::ResolvedType, owner: &IncanType) -> IncanType {
        let returned = super::bodies::close_self_type(self.checked_type(returned), owner);
        if let IncanType::Generic { base, args } = owner
            && let Some(
                [
                    IncanType::Generic {
                        base: declared,
                        args: parameters,
                    },
                    error,
                ],
            ) = returned.collection_arguments(CollectionTypeId::Result)
            && declared == base
            && parameters.len() == args.len()
        {
            return IncanType::Generic {
                base: incan_lang::lang::types::collections::as_str(CollectionTypeId::Result).to_owned(),
                args: vec![owner.clone(), error.clone()],
            };
        }
        returned
    }
}
