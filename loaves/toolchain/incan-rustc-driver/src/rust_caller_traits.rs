//! Resolve checked source trait headers for open native publication.

use std::collections::{BTreeMap, BTreeSet};

use incan_frontend::api_metadata::ApiDeclaration;
use incan_frontend::library_manifest::{
    LibraryManifest, ParamExport, ParamKindExport, ReceiverExport, TypeBoundExport, TypeRef, VisitTypeRefs,
    resolved_type_from_manifest_type_ref,
};
use incan_frontend::typechecker::semantic_type_from_resolved;
use incan_lang::lang::stdlib;
use incan_lowering::{OpenSourceField, OpenSourceSlot, OpenSourceTrait};
use incan_semantics_core::{
    CanonicalSymbolId, IncanCallableParam, IncanCallableParamKind, IncanInputAccess, IncanType,
    SemanticSourceTargetKind, SymbolOrigin,
};

/// Use checked module identity to disambiguate source bounds and group their callable slots.
#[derive(Default)]
pub(crate) struct SourceTraits {
    names: BTreeMap<(Option<Vec<String>>, String), Option<CanonicalSymbolId>>,
    pub(crate) declarations: BTreeMap<CanonicalSymbolId, OpenSourceTrait>,
}

impl SourceTraits {
    /// Read source-local traits from the same API and identity graph that the caller uses.
    pub(crate) fn checked(manifest: &LibraryManifest) -> Self {
        let Some(api) = &manifest.contract_metadata.api else {
            return Self::default();
        };
        let mut traits = Self::default();
        for entry in &manifest.contract_metadata.identity_graph.exports {
            let Some(identity) = entry.canonical.as_ref().and_then(|identity| identity.hydrate()) else {
                continue;
            };
            if identity.kind != SemanticSourceTargetKind::Trait {
                continue;
            }
            let SymbolOrigin::Package { library, module_path } = &identity.origin else {
                continue;
            };
            if library != &manifest.name {
                continue;
            }
            traits.allow(Some(module_path.clone()), &identity.declaration_name, &identity);
            if let Some(path) = incan_semantics_core::canonical_module_identity(&identity) {
                traits.allow(
                    Some(path.split("::").map(str::to_owned).collect()),
                    &identity.declaration_name,
                    &identity,
                );
            }
            if entry.public_path.len() == 2 {
                traits.allow(None, &entry.public_name, &identity);
            }
            if let Some((path, name)) = standard_alias(&entry.public_path) {
                traits.allow(Some(path), name, &identity);
            }
        }
        for module in &api.modules {
            for item in &module.declarations {
                let ApiDeclaration::Trait(declaration) = item else {
                    continue;
                };
                let key = (Some(module.module_path.clone()), declaration.name.to_owned());
                let Some(Some(identity)) = traits.names.get(&key) else {
                    continue;
                };
                if declaration.type_params.iter().any(|binder| !binder.bounds.is_empty()) {
                    continue;
                }
                let slots = declaration
                    .methods
                    .iter()
                    .map(|method| {
                        let canonical = method.canonical.as_ref()?.hydrate()?;
                        if method.is_async
                            || !method.type_params.is_empty()
                            || !method.owner_type_param_bounds.is_empty()
                            || method.alias_of.is_some()
                        {
                            return None;
                        }
                        Some(OpenSourceSlot {
                            canonical,
                            name: method.name.clone(),
                            receiver: receiver(method.receiver.as_ref()),
                            inputs: method.params.iter().map(input).collect::<Option<_>>()?,
                            output: semantic_type(&method.return_type),
                            default: method.has_body,
                        })
                    })
                    .collect::<Option<Vec<_>>>();
                let supertraits = declaration
                    .supertraits
                    .iter()
                    .map(|bound| crate::rust_caller_open::native_bound(bound, &traits))
                    .collect::<Result<Vec<_>, _>>();
                if let (Some(slots), Ok(supertraits)) = (slots, supertraits) {
                    traits.declarations.insert(
                        identity.clone(),
                        OpenSourceTrait {
                            parameters: declaration
                                .type_params
                                .iter()
                                .map(|parameter| parameter.name.clone())
                                .collect(),
                            supertraits,
                            slots,
                            fields: declaration
                                .requires
                                .iter()
                                .map(|field| OpenSourceField {
                                    canonical: identity.generated_member(&field.name, SemanticSourceTargetKind::Field),
                                    ty: semantic_type(&field.ty),
                                })
                                .collect(),
                        },
                    );
                }
            }
        }
        traits
    }

    /// Retain the checked declaration only while every publication of this spelling agrees on that identity.
    fn allow(&mut self, module: Option<Vec<String>>, name: &str, identity: &CanonicalSymbolId) {
        self.names
            .entry((module, name.to_owned()))
            .and_modify(|previous| {
                if previous.as_ref() != Some(identity) {
                    *previous = None;
                }
            })
            .or_insert_with(|| Some(identity.clone()));
    }

    /// Select only traits used by the open headers and the supertraits those declarations need.
    pub(crate) fn take_selected(
        &mut self,
        declarations: &BTreeMap<CanonicalSymbolId, incan_lowering::OpenDeclaration>,
    ) -> BTreeMap<CanonicalSymbolId, OpenSourceTrait> {
        let mut paths = declarations
            .values()
            .flat_map(|declaration| &declaration.parameters)
            .flat_map(|parameter| &parameter.bounds)
            .map(|bound| bound.path.clone())
            .collect::<BTreeSet<_>>();
        let mut reachable = BTreeMap::new();
        let mut by_path = std::mem::take(&mut self.declarations)
            .into_iter()
            .map(|(identity, definition)| {
                (
                    incan_lowering::open_native_trait_path(&identity),
                    (identity, definition),
                )
            })
            .collect::<BTreeMap<_, _>>();
        while let Some(path) = paths.pop_first() {
            if let Some((identity, definition)) = by_path.remove(&path) {
                paths.extend(definition.supertraits.iter().map(|bound| bound.path.clone()));
                reachable.insert(identity, definition);
            }
        }
        reachable
    }

    /// Return the native path only for an unambiguous checked source trait the defining Loaf can materialize.
    pub(crate) fn bound(&self, bound: &TypeBoundExport) -> Option<String> {
        let key = (bound.module_path.clone(), bound.name.clone());
        let identity = self.names.get(&key)?.as_ref()?;
        self.declarations
            .contains_key(identity)
            .then(|| incan_lowering::open_native_trait_path(identity))
    }
}

/// Match a standard bound's checked source spelling to the selected standard package namespace.
fn standard_alias(public_path: &[String]) -> Option<(Vec<String>, &str)> {
    let [package, namespace, tail @ .., name] = public_path else {
        return None;
    };
    let namespace_spec = stdlib::find_namespace(namespace)?;
    if namespace_spec.package != Some(package.as_str()) || namespace_spec.typechecker_only {
        return None;
    }
    if !tail.is_empty() && !namespace_spec.submodules.contains(&tail.join(".").as_str()) {
        return None;
    }
    let path = [stdlib::STDLIB_ROOT.to_owned(), namespace.clone()]
        .into_iter()
        .chain(tail.iter().cloned())
        .collect();
    Some((path, name))
}

/// Use the API's actual receiver ownership, independent of the method's source spelling.
fn receiver(receiver: Option<&ReceiverExport>) -> Option<bool> {
    receiver.map(|receiver| matches!(receiver, ReceiverExport::Mutable))
}

/// Preserve checked passing modes and refuse omission or rest slots with a different Rust ABI.
fn input(parameter: &ParamExport) -> Option<IncanCallableParam> {
    if parameter.kind != ParamKindExport::Normal || parameter.has_default {
        return None;
    }
    let (reference, access) = match &parameter.ty {
        TypeRef::Ownership { mode, inner } => {
            use incan_lang::lang::types::ownership::OwnershipMode;
            let access = match mode {
                OwnershipMode::Owned => IncanInputAccess::Owned,
                OwnershipMode::Borrowed => IncanInputAccess::Shared,
                OwnershipMode::BorrowedMut | OwnershipMode::Reference => IncanInputAccess::Exclusive,
            };
            (inner.as_ref(), access)
        }
        reference => (reference, IncanInputAccess::Inferred),
    };
    Some(IncanCallableParam {
        name: Some(parameter.name.clone()),
        ty: semantic_type(reference),
        kind: IncanCallableParamKind::Normal,
        has_default: false,
        is_partial_preset: false,
        is_mut: parameter.is_mut,
        native_owned: false,
        input_access: access,
    })
}

/// Convert dependency bindings into canonical Body IR carriers before decoding a checked caller signature.
pub(crate) fn semantic_type(reference: &TypeRef) -> IncanType {
    let mut native = reference.clone();
    native.visit_type_refs(&mut |leaf| {
        if let TypeRef::Named { name, origin } | TypeRef::Applied { name, origin, .. } = leaf
            && let Some(identity) = origin.as_ref().and_then(|origin| origin.canonical.hydrate())
            && let Some(carrier) = incan_semantics_core::body_ir::nominal_carrier_key(&identity)
        {
            *name = carrier;
            *origin = None;
        }
    });
    semantic_type_from_resolved(&resolved_type_from_manifest_type_ref(&native))
}
