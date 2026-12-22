//! Which declaration a saved member or builtin reference names, checked against its owner before it is reused.

use std::collections::BTreeMap;

use incan_semantics_core::stable_identity::{StableDeclarationContext, StableDeclarationId};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use super::types::next;
use super::{BodyLocal, NodeBindingError, Positions, read_number};
use crate::ast::Span;

/// Restore one member reference's exact declaring nominal before its later reference row consumes the identity.
pub(super) fn restore_identity_context(
    positions: &Positions,
    local: &mut BodyLocal,
    record_identities: &mut BTreeMap<String, CanonicalSymbolId>,
    span: Span,
    values: &mut std::slice::Iter<'_, String>,
) -> Result<(), NodeBindingError> {
    let identity = next(values)?.to_owned();
    let owner = positions.canonical_type(next(values)?)?;
    let binding_ordinal = u32::try_from(read_number(values)?).map_err(|_| NodeBindingError::MissingNode)?;
    let kind_text = next(values)?;
    let kind = SemanticSourceTargetKind::from_kind_str(kind_text);
    if kind.as_str() != kind_text
        || !matches!(
            kind,
            SemanticSourceTargetKind::Field
                | SemanticSourceTargetKind::Method
                | SemanticSourceTargetKind::Property
                | SemanticSourceTargetKind::Variant
        )
    {
        return Err(NodeBindingError::MissingNode);
    }
    let name = next(values)?;
    let canonical = match positions.canonical(&identity) {
        Ok(member) => member,
        Err(error) => {
            // Generated members share the nominal's anchor. An authored member missing from this activation
            // requires fresh checking, so accept nominal anchoring only with checked generation evidence.
            let generated = owner.generated_member(name, kind.clone());
            if local.calls.compiler_generated_member_identities.get(&generated) != Some(&owner) {
                return Err(error);
            }
            generated
        }
    };
    if canonical.declaration_name != name
        || canonical.kind != kind
        || positions.member_identity(&canonical, &owner, binding_ordinal)? != identity
        || record_identities
            .get(&identity)
            .is_some_and(|previous| previous != &canonical)
        || local
            .references
            .stable_declaration_contexts
            .insert(
                span,
                incan_semantics_core::CanonicalStableDeclarationContext { owner, binding_ordinal },
            )
            .is_some()
    {
        return Err(NodeBindingError::MissingNode);
    }
    record_identities.insert(identity, canonical);
    Ok(())
}

/// Bind one member to its checked enclosing declaration and collision-local ordinal.
pub(super) fn stable_member_identity(
    member: &CanonicalSymbolId,
    owner: &CanonicalSymbolId,
    binding_ordinal: u32,
) -> Result<String, NodeBindingError> {
    let owner = StableDeclarationId::from_canonical(owner, None, None).ok_or(NodeBindingError::MissingOwner)?;
    StableDeclarationId::from_canonical(member, None, Some(StableDeclarationContext { owner, binding_ordinal }))
        .map(|identity| identity.render_compact())
        .ok_or(NodeBindingError::MissingOwner)
}

/// Resolve an ordinary activation identity or one admitted by an earlier builtin method field in the same record.
pub(super) fn restored_identity(
    positions: &Positions,
    record_identities: &BTreeMap<String, CanonicalSymbolId>,
    identity: &str,
) -> Result<CanonicalSymbolId, NodeBindingError> {
    positions.canonical(identity).or_else(|error| {
        record_identities
            .get(identity)
            .or_else(|| positions.checker.symbols.record_rust_read(identity))
            .cloned()
            .ok_or(error)
    })
}

/// The builtin type's method a key names, while the compiler's registry still holds it.
pub(super) fn registry_method(key: &str) -> Option<CanonicalSymbolId> {
    let (owner, member) = key.strip_prefix("member/method:builtin::")?.split_once('.')?;
    let builtin = incan_lang::lang::builtins::method_from_parts(owner, member)?;
    let identity = crate::symbols::canonical_builtin_member_identity(builtin.owner(), builtin.member());
    let stable = StableDeclarationId::from_canonical(&identity, None, None)?;
    (stable.render_compact() == key).then_some(identity)
}

/// Admit a registry-validated builtin method identity for reference fields that follow it in canonical order.
pub(super) fn retain_builtin_method_identity(
    record_identities: &mut BTreeMap<String, CanonicalSymbolId>,
    builtin: incan_lang::lang::builtins::BuiltinMethodId,
) -> Result<(), NodeBindingError> {
    let canonical = crate::symbols::canonical_builtin_member_identity(builtin.owner(), builtin.member());
    retain_registry_identity(record_identities, canonical)
}

/// A checked builtin call can name a registry target without a physical lexical symbol.
pub(super) fn retain_registry_identity(
    record_identities: &mut BTreeMap<String, CanonicalSymbolId>,
    canonical: CanonicalSymbolId,
) -> Result<(), NodeBindingError> {
    let stable = StableDeclarationId::from_canonical(&canonical, None, None)
        .ok_or(NodeBindingError::MissingNode)?
        .render_compact();
    match record_identities.get(&stable) {
        Some(previous) if previous != &canonical => return Err(NodeBindingError::WrongOwner),
        Some(_) => {}
        None => {
            record_identities.insert(stable, canonical);
        }
    }
    Ok(())
}
