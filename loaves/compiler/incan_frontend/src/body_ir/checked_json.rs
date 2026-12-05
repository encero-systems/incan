//! Source-local checked JSON selection projected only into Body IR reconstruction facts.

use super::{
    CollectionTypeId, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, TypeCheckInfo, ast, bodies,
    parameter_types,
};
use incan_semantics_core::{
    CanonicalSymbolId, RuntimeBuiltinType, SymbolNamespace, body_ir::NewtypeDeserialize, canonical_module_identity,
};

/// Retain a canonical local string hook or an unbounded identity-binder hook without changing legacy facts.
///
/// This is the single selection boundary for admission and nominal collection. Source parameter flags must agree
/// with the owned input contract even when normalized call bindings erase mutability. Consumer-side corruption
/// checks independently validate the retained hook body and closed contract before native serde is allowed.
/// `identity` is the declaration's checked identity, which keys its construction facts.
pub(super) fn checked_deserialize_selection(
    source: &ast::NewtypeDecl,
    identity: &CanonicalSymbolId,
    info: &TypeCheckInfo,
) -> Option<CanonicalSymbolId> {
    let facts = info.declarations.newtype_construction.get(identity)?;
    let selections = info.declarations.body_ir_newtype_derives.get(&source.name)?;
    if !selections
        .iter()
        .chain(facts.automatic_derives.iter())
        .any(|selection| selection == "serde::Deserialize")
    {
        return None;
    }
    let owner = info.declarations.named_type_identities.get(&source.name)?;
    let owner_module = canonical_module_identity(owner)?;
    if source.is_rusttype
        || owner.kind != SemanticSourceTargetKind::Newtype
        || owner.namespace != SymbolNamespace::OrdinaryLexical
        || owner.scope_discriminant.is_some()
        || owner.declaration_name != source.name
        || info.declarations.declaration_identities.get(&owner.declaration_span) != Some(owner)
        || facts.type_params
            != source
                .type_params
                .iter()
                .map(|parameter| parameter.name.clone())
                .collect::<Vec<_>>()
        || !facts.constraints.is_empty()
    {
        return None;
    }
    let parameter = parameter_types::checked_parameter_type(&facts.underlying, info, &facts.type_params);
    let owner_type = symbolic_owner(source, &parameter)?;
    let selected_name = facts.checked_constructor.as_ref()?;
    let hook = facts.checked_constructor_identity.as_ref()?;
    let method = source
        .methods
        .iter()
        .find(|method| method.node.name == *selected_name && method.span == hook.declaration_span)?;
    if hook.kind != SemanticSourceTargetKind::Method
        || hook.namespace != SymbolNamespace::Member
        || hook.declaration_name != *selected_name
        || canonical_module_identity(hook).as_deref() != Some(owner_module.as_str())
        || hook.origin != owner.origin
        || hook.declaration_span.start < owner.declaration_span.start
        || hook.declaration_span.end > owner.declaration_span.end
        || method.node.receiver.is_some()
        || method.node.receiver_binding.is_some()
        || method.node.trait_target.is_some()
        || !method.node.type_params.is_empty()
        || method.node.body.is_none()
    {
        return None;
    }
    if info
        .declarations
        .method_bindings_by_span
        .values()
        .filter(|binding| binding.identity.as_ref() == Some(hook))
        .count()
        != 1
    {
        return None;
    }
    let binding = info.declarations.method_bindings_by_span.get(&method.span)?;
    let [input] = binding.params.as_slice() else {
        return None;
    };
    if binding.identity.as_ref() != Some(hook)
        || binding.is_async
        || input.kind != ast::ParamKind::Normal
        || input.is_mut
        || input.has_default
        || method.node.params.len() != 1
        || method.node.params[0].node.kind != ast::ParamKind::Normal
        || method.node.params[0].node.is_mut
        || method.node.params[0].node.default.is_some()
        || parameter_types::checked_parameter_type(&input.ty, info, &facts.type_params) != parameter
    {
        return None;
    }
    let result = bodies::close_self_type(
        parameter_types::checked_parameter_type(&binding.return_type, info, &facts.type_params),
        &owner_type,
    );
    let expected = [
        owner_type,
        IncanType::NativeBuiltin(RuntimeBuiltinType::ValidationError),
    ];
    if result.collection_arguments(CollectionTypeId::Result) != Some(expected.as_slice()) {
        return None;
    }
    Some(hook.clone())
}

/// Keep this profile to str or one exact unbounded declaration binder; no inference is performed here.
fn symbolic_owner(source: &ast::NewtypeDecl, underlying: &IncanType) -> Option<IncanType> {
    match source.type_params.as_slice() {
        [] if underlying == &IncanType::Primitive(IncanPrimitiveType::Str) => {
            Some(IncanType::Named(source.name.clone()))
        }
        [parameter] if parameter.bounds.is_empty() && underlying == &IncanType::TypeVar(parameter.name.clone()) => {
            Some(IncanType::Generic {
                base: source.name.clone(),
                args: vec![underlying.clone()],
            })
        }
        _ => None,
    }
}
