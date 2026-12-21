//! Index the checked result carriers of declarations before mutating their consumers.

use super::{BTreeMap, CanonicalSymbolId, ContextDeclarations, Identities, IncanType, NominalLookup, bir};

/// One declaring frame's checked result and only the canonical bindings needed to interpret that result.
pub(in crate::body_ir) struct ReturnCarrier {
    pub(super) ty: IncanType,
    pub(super) identities: Identities,
    pub(super) holds_callable: bool,
}

impl ReturnCarrier {
    /// Read the declared result of one callable frame.
    pub(in crate::body_ir) fn of(body: &bir::Body) -> Self {
        Self {
            ty: body.return_type.clone(),
            holds_callable: !body.is_async
                && body
                    .callable_representation
                    .as_ref()
                    .is_some_and(|representation| representation.closure_holding_return),
            identities: return_type_identities(&body.return_type, &body.named_type_identities),
        }
    }
}

/// The results of a module's own callables and of the callables its context declares.
pub(super) struct ReturnCarriers<'a> {
    own: BTreeMap<CanonicalSymbolId, ReturnCarrier>,
    context: &'a ContextDeclarations<'a>,
}

impl ReturnCarriers<'_> {
    /// The result of a selected callable. The module's own declaration comes first.
    pub(super) fn get(&self, callable: &CanonicalSymbolId) -> Option<&ReturnCarrier> {
        self.own.get(callable).or_else(|| self.context.result(callable))
    }
}

/// Snapshot only declaration-owned return facts before mutating this module's execution frames.
///
/// A callable's complete canonical map can contain thousands of unrelated bindings. Keeping its `Arc` here makes the
/// later per-body `Arc::make_mut` copy that whole map. The return type needs only its own nominal leaves, so the index
/// owns that bounded projection and leaves the frame's canonical map uniquely owned.
pub(super) fn return_carriers<'a>(
    module: &bir::BodyIrModule,
    context: &'a ContextDeclarations<'a>,
) -> ReturnCarriers<'a> {
    let own = module
        .callable_declaration_frames()
        .filter_map(|body| Some((body.canonical.clone()?, ReturnCarrier::of(body))))
        .collect();
    ReturnCarriers { own, context }
}

/// Project only the canonical bindings reachable from one declared return type.
fn return_type_identities(ty: &IncanType, source: &dyn NominalLookup) -> Identities {
    let mut selected = Identities::new();
    retain_return_type_identities(ty, source, &mut selected);
    selected
}

/// Retain exactly the spellings read by contextual type qualification, without inventing carrier bindings.
pub(super) fn retain_return_type_identities(ty: &IncanType, source: &dyn NominalLookup, selected: &mut Identities) {
    let mut select = |name: &str| {
        if !selected.contains_key(name)
            && let Some(identity) = source.binding(name)
        {
            selected.insert(name.to_owned(), identity.clone());
        }
    };
    match ty {
        IncanType::Named(name) => select(name),
        IncanType::Generic { base, args } => {
            select(base);
            for argument in args {
                retain_return_type_identities(argument, source, selected);
            }
        }
        IncanType::Tuple(items) => {
            for item in items {
                retain_return_type_identities(item, source, selected);
            }
        }
        IncanType::Ref(inner) | IncanType::RefMut(inner) | IncanType::TypeToken(inner) => {
            retain_return_type_identities(inner, source, selected);
        }
        IncanType::NativeArray { element, .. } => retain_return_type_identities(element, source, selected),
        IncanType::Function { params, return_type } => {
            for parameter in params {
                retain_return_type_identities(&parameter.ty, source, selected);
            }
            retain_return_type_identities(return_type, source, selected);
        }
        _ => {}
    }
}

/// Report whether the return index leaves every local frame's canonical map with its original owners.
#[cfg(test)]
pub(in crate::body_ir) fn return_index_keeps_identity_maps_borrowed(module: &bir::BodyIrModule) -> bool {
    let original = module
        .bodies
        .iter()
        .map(|body| std::sync::Arc::strong_count(&body.named_type_identities))
        .collect::<Vec<_>>();
    let context = ContextDeclarations::default();
    let returns = return_carriers(module, &context);
    let borrowed = module
        .bodies
        .iter()
        .zip(original)
        .all(|(body, count)| std::sync::Arc::strong_count(&body.named_type_identities) == count);
    std::hint::black_box(&returns.own);
    borrowed
}
