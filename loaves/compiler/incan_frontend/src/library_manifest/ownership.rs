//! Lossless ownership metadata and the refusal boundary for contracts this compiler cannot represent.

use super::{CanonicalIdentityExport, LibraryManifestError, TypeRef};
use crate::ownership_metadata::{CheckedOwnershipContract, OwnershipContract};
use incan_lang::lang::types::ownership::OwnershipMode;
use serde::{Deserialize, Serialize};

/// Explicit provider contracts are versioned independently from the container manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "contract", rename_all = "snake_case", deny_unknown_fields)]
pub enum OwnershipExport {
    /// A checked source contract projected through canonical package identities.
    Checked(OwnershipContract<TypeRef, CanonicalIdentityExport>),
    /// The projection could not represent a required identity; publication must refuse this sentinel.
    Unsupported,
}

/// Project source contracts without dropping a field identity the artifact cannot carry.
pub(crate) fn project(package: &str, contract: &CheckedOwnershipContract) -> OwnershipExport {
    match contract.try_map(
        |ty| {
            if representable_type(ty) {
                Ok(super::type_ref_from_resolved(ty))
            } else {
                Err(())
            }
        },
        |identity| CanonicalIdentityExport::from_canonical(package, identity).ok_or(()),
    ) {
        Ok(contract) => OwnershipExport::Checked(contract),
        Err(()) => OwnershipExport::Unsupported,
    }
}

/// Legacy manifests erase internal mutable references and unresolved types; an explicit contract must refuse them.
fn representable_type(ty: &crate::symbols::ResolvedType) -> bool {
    use crate::symbols::ResolvedType;
    match ty {
        ResolvedType::RefMut(_) | ResolvedType::Never | ResolvedType::CallSiteInfer | ResolvedType::Unknown => false,
        ResolvedType::Generic(_, children) | ResolvedType::Tuple(children) => children.iter().all(representable_type),
        ResolvedType::Function(parameters, result) => {
            parameters.iter().all(|parameter| representable_type(&parameter.ty)) && representable_type(result)
        }
        ResolvedType::FrozenDict(key, value) => representable_type(key) && representable_type(value),
        ResolvedType::FrozenList(inner)
        | ResolvedType::FrozenSet(inner)
        | ResolvedType::TypeToken(inner)
        | ResolvedType::Ref(inner) => representable_type(inner),
        _ => true,
    }
}

/// Rehydrate only explicit checked facts; this does not authorize invoking the imported callable.
pub(crate) fn hydrate(contract: &OwnershipExport) -> Result<CheckedOwnershipContract, LibraryManifestError> {
    let OwnershipExport::Checked(contract) = contract else {
        return Err(invalid("unrepresentable ownership projection"));
    };
    contract.try_map(
        |ty| Ok(super::resolved_type_from_manifest_type_ref(ty)),
        |identity| {
            identity
                .hydrate()
                .ok_or_else(|| invalid("ownership source field has no canonical declaration"))
        },
    )
}

/// Every published callable's checked contract, over the same public namespaces as [`has_contracts`], keyed by the
/// canonical identity a consumer's call selects: a function's published identity, paired with overloads in
/// declaration order as overload symbols pair them, and each method or property's own identity. A re-export carries its
/// target's contract, so that exact target must publish it. A contract that cannot be keyed is refused, never dropped.
pub(crate) fn exported_contracts(
    manifest: &super::LibraryManifest,
) -> Result<Vec<(incan_semantics_core::CanonicalSymbolId, CheckedOwnershipContract)>, LibraryManifestError> {
    let mut contracts = root_contracts(manifest)?;
    let Some(api) = &manifest.contract_metadata.api else {
        if manifest.exports.aliases.iter().any(|alias| {
            alias
                .projected_function
                .as_ref()
                .is_some_and(|function| function.ownership.is_some())
        }) {
            return Err(invalid(
                "a re-exported callable's ownership contract has no published declaration",
            ));
        }
        return Ok(contracts);
    };
    let mut reexported = Vec::new();
    for module in &api.modules {
        let mut overloads: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for declaration in &module.declarations {
            use crate::api_metadata::ApiDeclaration;
            if !crate::api_metadata::checked_api_declaration_is_public_namespace_member(declaration) {
                continue;
            }
            match declaration {
                ApiDeclaration::Function(function) => {
                    let slot = overloads.entry(function.name.as_str()).or_insert(0);
                    let index = *slot;
                    *slot += 1;
                    if let Some(export) = &function.ownership {
                        // The identity graph keys a module function by its declaring source path, as a consumer's
                        // import of it selects; overloads pair in declaration order.
                        let source_path = module
                            .module_path
                            .iter()
                            .cloned()
                            .chain(std::iter::once(function.name.clone()))
                            .collect::<Vec<_>>();
                        let identity = manifest
                            .contract_metadata
                            .identity_graph
                            .function_identities_for_source_path(&source_path)
                            .get(index)
                            .cloned()
                            .ok_or_else(|| invalid("ownership contract names no published function identity"))?;
                        contracts.push((identity, hydrate(export)?));
                    }
                    continue;
                }
                ApiDeclaration::Alias(alias) => {
                    reexported.extend(
                        alias
                            .projected_function
                            .iter()
                            .filter(|function| function.callable.ownership.is_some()),
                    );
                    continue;
                }
                _ => append_api_member_contracts(declaration, &mut contracts)?,
            }
        }
    }
    let contracts = unique_contracts(contracts)?;
    // A projection rewrites the callable's public name and anchor to the alias declaration while retaining the
    // terminal declaration path. Resolve that path through the authenticated identity graph, then require the exact
    // target to publish the same checked contract. A missing, ambiguous or tampered projection therefore stays
    // refused rather than borrowing another declaration's authority.
    let published = |projected: &crate::api_metadata::ApiProjectedFunction| {
        let Some(export) = &projected.callable.ownership else {
            return true;
        };
        let Ok(projected_contract) = hydrate(export) else {
            return false;
        };
        let identities = manifest
            .contract_metadata
            .identity_graph
            .function_identities_for_source_path(&projected.source_path);
        let [target] = identities.as_slice() else {
            return false;
        };
        contracts
            .iter()
            .any(|(identity, contract)| identity == target && contract == &projected_contract)
    };
    if !reexported.into_iter().all(published) {
        return Err(invalid(
            "a re-exported callable's ownership contract has no published declaration",
        ));
    }
    Ok(contracts)
}

/// Append each API member's stored contract once, under its checked callable identity.
fn append_api_member_contracts(
    declaration: &crate::api_metadata::ApiDeclaration,
    contracts: &mut Vec<(incan_semantics_core::CanonicalSymbolId, CheckedOwnershipContract)>,
) -> Result<(), LibraryManifestError> {
    use crate::api_metadata::ApiDeclaration;
    let methods = match declaration {
        ApiDeclaration::Model(owner) => owner.methods.as_slice(),
        ApiDeclaration::Class(owner) => owner.methods.as_slice(),
        ApiDeclaration::Trait(owner) => owner.methods.as_slice(),
        ApiDeclaration::Enum(owner) => owner.methods.as_slice(),
        ApiDeclaration::Newtype(owner) => owner.methods.as_slice(),
        _ => return Ok(()),
    };
    let properties = match declaration {
        ApiDeclaration::Model(owner) => owner.properties.as_slice(),
        ApiDeclaration::Class(owner) => owner.properties.as_slice(),
        ApiDeclaration::Trait(owner) => owner.properties.as_slice(),
        _ => &[],
    };
    for property in properties {
        if let Some(export) = &property.ownership {
            let identity = property
                .canonical
                .as_ref()
                .and_then(CanonicalIdentityExport::hydrate)
                .ok_or_else(|| invalid("ownership contract names no published property identity"))?;
            contracts.push((identity, hydrate(export)?));
        }
    }
    for method in methods {
        if let Some(export) = &method.ownership {
            let identity = method
                .canonical
                .as_ref()
                .and_then(CanonicalIdentityExport::hydrate)
                .ok_or_else(|| invalid("ownership contract names no published method identity"))?;
            contracts.push((identity, hydrate(export)?));
        }
    }
    Ok(())
}

/// Collapse contracts published more than once under one identity, refusing an identity whose contracts differ.
fn unique_contracts(
    contracts: Vec<(incan_semantics_core::CanonicalSymbolId, CheckedOwnershipContract)>,
) -> Result<Vec<(incan_semantics_core::CanonicalSymbolId, CheckedOwnershipContract)>, LibraryManifestError> {
    let mut unique = std::collections::BTreeMap::new();
    for (identity, contract) in contracts {
        match unique.entry(identity) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(contract);
            }
            std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &contract => {
                return Err(invalid("one published ownership identity has conflicting contracts"));
            }
            std::collections::btree_map::Entry::Occupied(_) => {}
        }
    }
    Ok(unique.into_iter().collect())
}

/// Root exports: functions paired with their published identities, and the methods and properties of every exported
/// type.
fn root_contracts(
    manifest: &super::LibraryManifest,
) -> Result<Vec<(incan_semantics_core::CanonicalSymbolId, CheckedOwnershipContract)>, LibraryManifestError> {
    let mut contracts = Vec::new();
    let mut overloads: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for function in &manifest.exports.functions {
        let slot = overloads.entry(function.name.as_str()).or_insert(0);
        let index = *slot;
        *slot += 1;
        let Some(export) = &function.ownership else {
            continue;
        };
        let identity = manifest
            .contract_metadata
            .identity_graph
            .function_identities_for_public_name(&function.name)
            .get(index)
            .cloned()
            .flatten()
            .ok_or_else(|| invalid("ownership contract names no published function identity"))?;
        contracts.push((identity, hydrate(export)?));
    }
    let methods = (manifest.exports.models.iter().flat_map(|model| &model.methods))
        .chain(manifest.exports.classes.iter().flat_map(|class| &class.methods))
        .chain(manifest.exports.traits.iter().flat_map(|trait_| &trait_.methods))
        .chain(manifest.exports.enums.iter().flat_map(|owner| &owner.methods))
        .chain(manifest.exports.newtypes.iter().flat_map(|owner| &owner.methods));
    for method in methods {
        let Some(export) = &method.ownership else {
            continue;
        };
        let identity = method
            .canonical
            .as_ref()
            .and_then(CanonicalIdentityExport::hydrate)
            .ok_or_else(|| invalid("ownership contract names no published method identity"))?;
        contracts.push((identity, hydrate(export)?));
    }
    for property in manifest
        .exports
        .models
        .iter()
        .flat_map(|owner| &owner.properties)
        .chain(manifest.exports.classes.iter().flat_map(|owner| &owner.properties))
        .chain(manifest.exports.traits.iter().flat_map(|owner| &owner.properties))
    {
        if let Some(export) = &property.ownership {
            let identity = property
                .canonical
                .as_ref()
                .and_then(CanonicalIdentityExport::hydrate)
                .ok_or_else(|| invalid("ownership contract names no published property identity"))?;
            contracts.push((identity, hydrate(export)?));
        }
    }
    Ok(contracts)
}

/// Validate the contract and its explicit type markers against one exact signature.
pub(crate) fn validate(
    contract: Option<&OwnershipExport>,
    params: &[super::ParamExport],
    result: &TypeRef,
    receiver: bool,
) -> Result<(), LibraryManifestError> {
    let mut marked = Vec::new();
    for (slot, parameter) in params.iter().enumerate() {
        markers(&parameter.ty, Some(slot), &mut Vec::new(), &mut marked);
    }
    markers(result, None, &mut Vec::new(), &mut marked);
    let Some(contract) = contract else {
        return if marked.is_empty() {
            Ok(())
        } else {
            Err(invalid("explicit ownership type is missing its contract metadata"))
        };
    };
    let OwnershipExport::Checked(contract) = contract else {
        return Err(invalid("unrepresentable ownership projection"));
    };
    contract.validate(params.len(), receiver).map_err(invalid)?;
    let expected: Vec<_> = contract
        .modes
        .iter()
        .map(|access| {
            (
                access.component.parameter,
                access.component.children.clone(),
                access.mode,
            )
        })
        .collect();
    if marked != expected {
        return Err(invalid("ownership type markers differ from checked access metadata"));
    }
    for access in &contract.modes {
        let mut root = match access.component.parameter {
            Some(slot) => params
                .get(slot)
                .ok_or_else(|| invalid("ownership parameter slot is absent"))?
                .ty
                .clone(),
            None => result.clone(),
        };
        let Some(TypeRef::Ownership { inner, .. }) = component(&mut root, &access.component.children) else {
            return Err(invalid("ownership component is not an explicit mode"));
        };
        if super::resolved_type_from_manifest_type_ref(inner)
            != super::resolved_type_from_manifest_type_ref(&access.underlying)
        {
            return Err(invalid("ownership underlying type differs from its checked signature"));
        }
    }
    if let Some(source) = &contract.result_source {
        for field in &source.fields {
            if field.kind != "field" || field.hydrate().is_none() {
                return Err(invalid("ownership source projection is not a canonical stored field"));
            }
        }
    }
    Ok(())
}

/// Add canonical markers only at components the checker explicitly identified; user lookalikes remain ordinary types.
pub(crate) fn mark_types(contract: Option<&OwnershipExport>, params: &mut [super::ParamExport], result: &mut TypeRef) {
    let Some(OwnershipExport::Checked(contract)) = contract else {
        return;
    };
    // Inner paths are rewritten first so outer replacement keeps every nested marker.
    for access in contract.modes.iter().rev() {
        let root = match access.component.parameter {
            Some(slot) => params.get_mut(slot).map(|parameter| &mut parameter.ty),
            None => Some(&mut *result),
        };
        let Some(target) = root.and_then(|root| component(root, &access.component.children)) else {
            continue;
        };
        if let TypeRef::Applied { args, .. } = target
            && args.len() == 1
        {
            let inner = args.remove(0);
            *target = TypeRef::Ownership {
                mode: access.mode,
                inner: Box::new(inner),
            };
        }
    }
}

/// Select a structural checked type component; no names are resolved at the artifact boundary.
fn component<'a>(ty: &'a mut TypeRef, path: &[usize]) -> Option<&'a mut TypeRef> {
    // Callable mutation is parameter metadata, not an extra semantic type child.
    let ty = match ty {
        TypeRef::MutParam { inner } | TypeRef::SignatureParam { inner, .. } => inner.as_mut(),
        other => other,
    };
    let Some((&index, rest)) = path.split_first() else {
        return Some(ty);
    };
    let child = match ty {
        TypeRef::Applied { args, .. } => args.get_mut(index),
        TypeRef::Tuple { elements } => elements.get_mut(index),
        TypeRef::Function { params, return_type } => {
            if index == params.len() {
                Some(return_type.as_mut())
            } else {
                params.get_mut(index)
            }
        }
        TypeRef::Ownership { inner, .. }
        | TypeRef::Ref { inner }
        | TypeRef::TypeToken { inner }
        | TypeRef::MutParam { inner }
            if index == 0 =>
        {
            Some(inner.as_mut())
        }
        _ => None,
    }?;
    component(child, rest)
}

/// Inventory explicit markers in exactly the checker's traversal order.
fn markers(
    ty: &TypeRef,
    parameter: Option<usize>,
    path: &mut Vec<usize>,
    output: &mut Vec<(Option<usize>, Vec<usize>, OwnershipMode)>,
) {
    if let TypeRef::MutParam { inner } | TypeRef::SignatureParam { inner, .. } = ty {
        markers(inner, parameter, path, output);
        return;
    }
    if let TypeRef::Ownership { mode, .. } = ty {
        output.push((parameter, path.clone(), *mode));
    }
    let children: Vec<&TypeRef> = match ty {
        TypeRef::Applied { args, .. } => args.iter().collect(),
        TypeRef::Tuple { elements } => elements.iter().collect(),
        TypeRef::Function { params, return_type } => {
            params.iter().chain(std::iter::once(return_type.as_ref())).collect()
        }
        TypeRef::Ownership { inner, .. }
        | TypeRef::Ref { inner }
        | TypeRef::TypeToken { inner }
        | TypeRef::MutParam { inner } => vec![inner],
        _ => Vec::new(),
    };
    for (index, child) in children.into_iter().enumerate() {
        path.push(index);
        markers(child, parameter, path, output);
        path.pop();
    }
}

/// Return a manifest-boundary refusal instead of silently defaulting an incomplete contract.
fn invalid(message: &str) -> LibraryManifestError {
    LibraryManifestError::Invalid(message.to_owned())
}

/// Every public namespace uses the same ownership gate, including checked API declarations absent from root exports.
pub(super) fn has_contracts(
    exports: &super::LibraryExports,
    api: Option<&crate::api_metadata::CheckedApiMetadataPackage>,
) -> bool {
    let mut functions = exports.functions.iter().chain(
        exports
            .aliases
            .iter()
            .filter_map(|alias| alias.projected_function.as_ref()),
    );
    if functions.any(|function| function.ownership.is_some()) {
        return true;
    }
    if exports
        .models
        .iter()
        .flat_map(|owner| &owner.properties)
        .chain(exports.classes.iter().flat_map(|owner| &owner.properties))
        .chain(exports.traits.iter().flat_map(|owner| &owner.properties))
        .any(|property| property.ownership.is_some())
    {
        return true;
    }
    if exports
        .models
        .iter()
        .flat_map(|owner| &owner.methods)
        .chain(exports.classes.iter().flat_map(|owner| &owner.methods))
        .chain(exports.traits.iter().flat_map(|owner| &owner.methods))
        .chain(exports.enums.iter().flat_map(|owner| &owner.methods))
        .chain(exports.newtypes.iter().flat_map(|owner| &owner.methods))
        .any(|method| method.ownership.is_some())
    {
        return true;
    }
    api.into_iter()
        .flat_map(|api| &api.modules)
        .flat_map(|module| &module.declarations)
        .any(|declaration| {
            api_signatures(declaration)
                .iter()
                .any(|signature| signature.0.is_some())
        })
}

/// One API callable's contract, source parameters, result and receiver presence.
type ApiSignature<'a> = (Option<&'a OwnershipExport>, &'a [super::ParamExport], &'a TypeRef, bool);

/// Shared callable inventory for API validation and executable admission; aliases preserve their checked projection.
fn api_signatures(declaration: &crate::api_metadata::ApiDeclaration) -> Vec<ApiSignature<'_>> {
    use crate::api_metadata::ApiDeclaration;
    let methods = match declaration {
        ApiDeclaration::Function(function) => {
            return vec![(
                function.ownership.as_ref(),
                &function.params,
                &function.return_type,
                false,
            )];
        }
        ApiDeclaration::Alias(alias) => {
            return alias
                .projected_function
                .iter()
                .map(|function| {
                    let callable = &function.callable;
                    (
                        callable.ownership.as_ref(),
                        callable.params.as_slice(),
                        &callable.return_type,
                        callable.receiver.is_some(),
                    )
                })
                .collect();
        }
        ApiDeclaration::Partial(partial) => return vec![(None, &partial.params, &partial.return_type, false)],
        ApiDeclaration::Model(owner) => &owner.methods,
        ApiDeclaration::Class(owner) => &owner.methods,
        ApiDeclaration::Trait(owner) => &owner.methods,
        ApiDeclaration::Enum(owner) => &owner.methods,
        ApiDeclaration::Newtype(owner) => &owner.methods,
        _ => return Vec::new(),
    };
    let properties = match declaration {
        ApiDeclaration::Model(owner) => owner.properties.as_slice(),
        ApiDeclaration::Class(owner) => owner.properties.as_slice(),
        ApiDeclaration::Trait(owner) => owner.properties.as_slice(),
        _ => &[],
    };
    methods
        .iter()
        .map(|method| {
            (
                method.ownership.as_ref(),
                method.params.as_slice(),
                &method.return_type,
                method.receiver.is_some(),
            )
        })
        .chain(
            properties
                .iter()
                .map(|property| (property.ownership.as_ref(), &[][..], &property.return_type, true)),
        )
        .collect()
}

/// API modules are not exempt from contract completeness just because their declaration is not a root export.
pub(super) fn validate_api(
    api: Option<&crate::api_metadata::CheckedApiMetadataPackage>,
    format: u32,
) -> Result<(), LibraryManifestError> {
    for declaration in api
        .into_iter()
        .flat_map(|api| &api.modules)
        .flat_map(|module| &module.declarations)
    {
        for (contract, params, result, receiver) in api_signatures(declaration) {
            validate_format(format, contract)?;
            validate(contract, params, result, receiver)?;
        }
    }
    Ok(())
}

/// Old readers ignore unknown JSON properties, so source-only dependencies need an explicit container capability.
pub(super) fn validate_format(format: u32, contract: Option<&OwnershipExport>) -> Result<(), LibraryManifestError> {
    if contract.is_some() && format != super::OWNERSHIP_MANIFEST_FORMAT {
        return Err(invalid("explicit ownership requires manifest format 7"));
    }
    Ok(())
}

impl super::LibraryManifest {
    /// A parsed provider may retain explicit contract metadata for tooling while executable admission stays refused.
    pub fn has_explicit_ownership_contracts(&self) -> bool {
        has_contracts(&self.exports, self.contract_metadata.api.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::{CheckedOwnershipContract, OwnershipExport, OwnershipMode, TypeRef, exported_contracts, project};
    use crate::library_exports::{CheckedExportKind, collect_checked_public_exports};
    use crate::library_manifest::{CheckedExportReplay, ExportIdentityProjection, LibraryManifest};
    use crate::{lexer, parser, typechecker::TypeChecker};

    /// Real checked source feeds provider metadata; the provider's returned view executes in its own package.
    fn source_export() -> Result<crate::library_exports::CheckedNamedExport, Box<dyn std::error::Error>> {
        let source = "pub def view(value: Borrowed[str], marker: Owned[int] = 0) -> Borrowed[str] from value:\n    return value\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some("provider".to_owned()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        collect_checked_public_exports(&program, &checker)
            .into_iter()
            .next()
            .ok_or_else(|| "missing checked export".into())
    }

    /// Real package exports retain property contracts through typed replay, manifest storage and an importing checker.
    fn property_manifest_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let provider_source = concat!(
            "pub trait Text:\n    property text -> Borrowed[str] from self\n\n",
            "pub model Label with Text:\n    pub label: str\n    pub count: int\n",
            "    pub property text -> Borrowed[str] from self.label:\n        return self.label\n",
        );
        let tokens = lexer::lex(provider_source).map_err(|why| format!("{why:?}"))?;
        let program = parser::parse(&tokens).map_err(|why| format!("{why:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some("viewlib".into()));
        checker.check_test_program(&program).map_err(|why| format!("{why:?}"))?;
        let concrete_mismatch = provider_source.replace("from self.label:", "from self:");
        let tokens = lexer::lex(&concrete_mismatch).map_err(|why| format!("{why:?}"))?;
        let invalid = parser::parse(&tokens).map_err(|why| format!("{why:?}"))?;
        let mut concrete = TypeChecker::new();
        let errors = concrete.check_test_program(&invalid).err().unwrap_or_default();
        assert!(errors.iter().any(|error| error.stable_code() == Some("INCAN-T0124")));
        let exports = collect_checked_public_exports(&program, &checker);
        let replayed = exports
            .iter()
            .map(|export| CheckedExportReplay::from_checked("viewlib", "1.0.0", export)?.to_checked())
            .collect::<Result<Vec<_>, _>>()?;
        let manifest =
            LibraryManifest::from_checked_exports("viewlib", "1.0.0", &replayed).round_trip_checked_interface()?;
        let contracts = exported_contracts(&manifest)?;
        assert_eq!(contracts.len(), 2, "model and abstract trait getter contracts");
        for (identity, contract) in &contracts {
            assert_eq!(identity.kind, incan_semantics_core::SemanticSourceTargetKind::Property);
            assert_eq!(
                checker.type_info().declarations.ownership_contracts.get(identity),
                Some(contract)
            );
            contract.validate(0, true)?;
        }
        let directory = tempfile::tempdir()?;
        manifest.write_checked_interface(&directory.path().join("viewlib.incnlib"))?;
        let loaves = std::sync::Arc::new(crate::loaf_index::LoafIndex::new([
            crate::loaf_index::LoafIndex::dependency("viewlib", "viewlib", directory.path())?,
        ])?);
        for (mutation, refused) in [
            ("", false),
            ("    value.count = 1\n", false),
            ("    value.label = \"changed\"\n", true),
        ] {
            let source = format!(
                "from pub::viewlib import Label\ndef main() -> None:\n    mut value = Label(label=\"hello\", count=0)\n    text = value.text\n{mutation}    println(text)\n"
            );
            let tokens = lexer::lex(&source).map_err(|why| format!("{why:?}"))?;
            let program = parser::parse(&tokens).map_err(|why| format!("{why:?}"))?;
            let mut consumer = TypeChecker::new();
            consumer.set_loaves(std::sync::Arc::clone(&loaves));
            let errors = consumer.check_test_program(&program).err().unwrap_or_default();
            assert_eq!(
                errors.iter().any(|error| error.stable_code() == Some("INCAN-T0126")),
                refused,
                "{errors:?}"
            );
            if !refused {
                assert!(errors.is_empty(), "{errors:?}");
            }
            let (_, body) = source.split_once('\n').ok_or("missing consumer body")?;
            let local = format!("{provider_source}\n{body}");
            let tokens = lexer::lex(&local).map_err(|why| format!("{why:?}"))?;
            let local = parser::parse(&tokens).map_err(|why| format!("{why:?}"))?;
            let mut checker = TypeChecker::new();
            checker.set_current_package_identity(Some("viewlib".into()));
            let local_errors = checker.check_test_program(&local).err().unwrap_or_default();
            let conflict = |errors: Vec<crate::diagnostics::CompileError>| {
                errors
                    .into_iter()
                    .filter(|error| error.stable_code() == Some("INCAN-T0126"))
                    .map(|error| error.message)
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                conflict(errors),
                conflict(local_errors),
                "local/imported conflict parity"
            );
        }
        Ok(())
    }

    /// Publication, replay and facade renaming retain source slots rather than reconstructing them from parameter
    /// names.
    #[test]
    fn provider_replay_preserves_ownership_and_renamed_parameters() -> Result<(), Box<dyn std::error::Error>> {
        property_manifest_roundtrip()?;
        let export = source_export()?;
        let replay = CheckedExportReplay::from_checked("provider", "1.0.0", &export)?;
        let serialized = serde_json::to_string(&replay)?;
        let replay: CheckedExportReplay = serde_json::from_str(&serialized)?;
        let mut recovered = replay.to_checked()?.renamed("forwarded_view");
        let target = vec!["provider".to_owned(), "view".to_owned()];
        recovered.identity = crate::library_exports::CheckedExportIdentity::reexport(target.clone(), target)
            .with_canonical(recovered.identity.canonical.clone());
        let CheckedExportKind::Function(function) = &mut recovered.kind else {
            return Err("wrong export kind".into());
        };
        function.params[0].name = Some("renamed_input".to_owned());
        let contract = function.ownership.as_ref().ok_or("lost contract")?;
        assert_eq!(
            contract.result_source.as_ref().ok_or("lost source")?.slot,
            crate::ownership_metadata::SourceSlot::Parameter(0)
        );
        let manifest = LibraryManifest::from_checked_exports("facade", "1.0.0", &[recovered]);
        let restored = manifest.round_trip_checked_interface()?;
        assert!(restored.has_explicit_ownership_contracts());
        assert_eq!(restored.exports.functions[0].params[0].name, "renamed_input");
        Ok(())
    }

    /// Same-name source overloads retain their own parameter and result-source contracts in API metadata.
    #[test]
    fn source_overloads_keep_their_canonical_ownership_contracts() -> Result<(), Box<dyn std::error::Error>> {
        let source = "pub def view(value: Borrowed[str], marker: Owned[int] = 0) -> Borrowed[str] from value:\n    return value\npub def view(prefix: str, value: Borrowed[str], marker: Owned[int] = 0) -> Borrowed[str] from value:\n    return value\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some("provider".into()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let api = crate::api_metadata::collect_checked_api_metadata(&program, &checker, Vec::new());
        assert_eq!(api.declarations.len(), 2);
        for (index, declaration) in api.declarations.iter().enumerate() {
            let crate::api_metadata::ApiDeclaration::Function(function) = declaration else {
                return Err("expected source function metadata".into());
            };
            let Some(OwnershipExport::Checked(contract)) = &function.ownership else {
                return Err("missing checked ownership".into());
            };
            assert_eq!(function.params.len(), index + 2);
            assert_eq!(
                contract.result_source.as_ref().ok_or("missing source")?.slot,
                crate::ownership_metadata::SourceSlot::Parameter(index)
            );
            assert_eq!(contract.modes[0].component.parameter, Some(index));
        }
        let exports = collect_checked_public_exports(&program, &checker);
        let mut manifest = LibraryManifest::from_checked_exports("provider", "1.0.0", &exports);
        manifest.contract_metadata.api = Some(crate::api_metadata::CheckedApiMetadataPackage {
            schema_version: crate::api_metadata::CHECKED_API_METADATA_SCHEMA_VERSION,
            package: None,
            modules: vec![api],
            public_namespaces: Vec::new(),
        });
        manifest.round_trip_checked_interface()?;
        Ok(())
    }

    /// A root facade alias carries the target function's checked contract, but its public name and anchor belong to
    /// the alias. Admission therefore follows the authenticated terminal source path and requires that exact target
    /// to publish the same contract.
    #[test]
    fn callable_reexport_uses_its_terminal_ownership_declaration() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = reexported_view_manifest()?;

        let contracts = exported_contracts(&manifest)?;
        assert_eq!(
            contracts.len(),
            1,
            "one terminal declaration owns the re-exported contract"
        );
        assert_eq!(contracts[0].0.declaration_name, "view");

        let restored = manifest.round_trip_checked_interface()?;
        assert_eq!(exported_contracts(&restored)?, contracts);
        let directory = tempfile::tempdir()?;
        restored.write_checked_interface(&directory.path().join("provider.incnlib"))?;
        let entry = crate::loaf_index::LoafIndex::dependency("provider", "provider", directory.path())?;
        let mut consumer = TypeChecker::new();
        consumer.set_loaves(std::sync::Arc::new(crate::loaf_index::LoafIndex::new([entry])?));
        let consumer_source = "from pub::provider import Notice, forwarded_view\ndef read(text: str) -> int:\n    borrowed = forwarded_view(text)\n    return len(borrowed)\ndef inspect(value: Notice) -> int:\n    return match value:\n        Notice.Empty => 0\n        Notice.One(number) => number\n        Notice.Three(first, second, third) => first + second + third\n";
        let consumer_tokens = lexer::lex(consumer_source).map_err(|errors| format!("{errors:?}"))?;
        let consumer_program = parser::parse(&consumer_tokens).map_err(|errors| format!("{errors:?}"))?;
        consumer
            .check_test_program(&consumer_program)
            .map_err(|errors| format!("{errors:?}"))?;

        assert_duplicate_and_missing_targets_are_refused(&manifest)?;
        assert_inconsistent_targets_are_refused(manifest)?;
        Ok(())
    }

    /// A provider whose root facade re-exports `views.view` as `forwarded_view`, with its checked API metadata and
    /// identity graph.
    fn reexported_view_manifest() -> Result<LibraryManifest, Box<dyn std::error::Error>> {
        use crate::api_metadata::{
            CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
            materialize_api_alias_projections, materialize_checked_api_public_namespaces,
        };

        const TARGET: &str = "pub enum Notice:\n    Empty\n    One(int)\n    Three(int, int, int)\npub def view(value: Borrowed[str], marker: Owned[int] = 0) -> Borrowed[str] from value:\n    return value\n";
        const FACADE: &str = "pub from loaf.views import Notice, view as forwarded_view\n";

        let target_tokens = lexer::lex(TARGET).map_err(|errors| format!("{errors:?}"))?;
        let target_program = parser::parse(&target_tokens).map_err(|errors| format!("{errors:?}"))?;
        let target_path = vec!["views".to_owned()];
        let mut target_checker = TypeChecker::new();
        target_checker.set_current_package_identity(Some("provider".into()));
        target_checker.set_current_module_path(Some(target_path.clone()));
        target_checker
            .check_test_program(&target_program)
            .map_err(|errors| format!("{errors:?}"))?;
        let target_exports = collect_checked_public_exports(&target_program, &target_checker);

        let facade_tokens = lexer::lex(FACADE).map_err(|errors| format!("{errors:?}"))?;
        let facade_program = parser::parse(&facade_tokens).map_err(|errors| format!("{errors:?}"))?;
        let facade_path = vec!["lib".to_owned()];
        let mut facade_checker = TypeChecker::new();
        facade_checker.set_current_package_identity(Some("provider".into()));
        facade_checker.set_current_module_path(Some(facade_path.clone()));
        facade_checker
            .check_test_program_with_imports(&facade_program, &[("views", &target_program)])
            .map_err(|errors| format!("{errors:?}"))?;
        let facade_exports = collect_checked_public_exports(&facade_program, &facade_checker);

        let mut api = CheckedApiMetadataPackage {
            schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
            package: None,
            modules: vec![
                collect_checked_api_metadata(&target_program, &target_checker, target_path.clone()),
                collect_checked_api_metadata(&facade_program, &facade_checker, facade_path.clone()),
            ],
            public_namespaces: Vec::new(),
        };
        materialize_api_alias_projections(&mut api.modules);
        materialize_checked_api_public_namespaces(&mut api)?;

        let mut manifest = LibraryManifest::from_checked_exports("provider", "1.0.0", &facade_exports);
        manifest.contract_metadata.identity_graph.extend_checked_api_exports(
            "provider",
            &api,
            &[(target_path, target_exports), (facade_path, facade_exports)],
        )?;
        manifest.contract_metadata.api = Some(api);
        Ok(manifest)
    }

    /// A second root identity for the same contract is returned once, but refused once its contract differs; a facade
    /// projection whose source path names no target is refused.
    fn assert_duplicate_and_missing_targets_are_refused(
        manifest: &LibraryManifest,
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::api_metadata::ApiDeclaration;

        let mut duplicate_contract = manifest.clone();
        let target_function = duplicate_contract
            .contract_metadata
            .api
            .as_ref()
            .and_then(|api| api.modules.iter().find(|module| module.module_path == ["views"]))
            .and_then(|module| {
                module.declarations.iter().find_map(|declaration| match declaration {
                    ApiDeclaration::Function(function) if function.name == "view" => Some(function.clone()),
                    _ => None,
                })
            })
            .ok_or("missing target declaration")?;
        duplicate_contract
            .exports
            .functions
            .push(crate::api_metadata::function_export_from_api(&target_function));
        let mut root_identity = duplicate_contract
            .contract_metadata
            .identity_graph
            .exports
            .iter()
            .find(|entry| {
                entry.source_path == ["views", "view"] && entry.projection == ExportIdentityProjection::Direct
            })
            .cloned()
            .ok_or("missing target identity")?;
        root_identity.public_name = "view".into();
        root_identity.public_path = vec!["provider".into(), "view".into()];
        duplicate_contract
            .contract_metadata
            .identity_graph
            .exports
            .push(root_identity);
        assert_eq!(
            exported_contracts(&duplicate_contract)?.len(),
            1,
            "one identity with the same contract is returned once"
        );
        let Some(OwnershipExport::Checked(contract)) = &mut duplicate_contract.exports.functions[0].ownership else {
            return Err("missing duplicate root ownership contract".into());
        };
        contract.result_source = None;
        assert!(exported_contracts(&duplicate_contract).is_err());

        let mut missing_target = manifest.clone();
        let projected = missing_target
            .contract_metadata
            .api
            .as_mut()
            .and_then(|api| api.modules.iter_mut().find(|module| module.module_path == ["lib"]))
            .and_then(|module| {
                module
                    .declarations
                    .iter_mut()
                    .find_map(|declaration| match declaration {
                        ApiDeclaration::Alias(alias) if alias.name == "forwarded_view" => {
                            alias.projected_function.as_mut()
                        }
                        _ => None,
                    })
            })
            .ok_or("missing facade projection")?;
        projected.source_path = vec!["missing".into(), "view".into()];
        assert!(exported_contracts(&missing_target).is_err());

        Ok(())
    }

    /// A target without its contract, an identity graph with two targets for one source path, and a facade projection
    /// whose contract differs from its target's are refused.
    fn assert_inconsistent_targets_are_refused(manifest: LibraryManifest) -> Result<(), Box<dyn std::error::Error>> {
        use crate::api_metadata::ApiDeclaration;

        let mut missing_contract = manifest.clone();
        let target = missing_contract
            .contract_metadata
            .api
            .as_mut()
            .and_then(|api| api.modules.iter_mut().find(|module| module.module_path == ["views"]))
            .and_then(|module| {
                module
                    .declarations
                    .iter_mut()
                    .find_map(|declaration| match declaration {
                        ApiDeclaration::Function(function) if function.name == "view" => Some(function),
                        _ => None,
                    })
            })
            .ok_or("missing target declaration")?;
        target.ownership = None;
        assert!(exported_contracts(&missing_contract).is_err());

        let mut ambiguous_target = manifest.clone();
        let mut duplicate = ambiguous_target
            .contract_metadata
            .identity_graph
            .exports
            .iter()
            .find(|entry| {
                entry.source_path == ["views", "view"] && entry.projection == ExportIdentityProjection::Direct
            })
            .cloned()
            .ok_or("missing target identity")?;
        let canonical = duplicate.canonical.as_mut().ok_or("missing target canonical")?;
        canonical.declaration_span.start += 1;
        canonical.declaration_span.end += 1;
        ambiguous_target
            .contract_metadata
            .identity_graph
            .exports
            .push(duplicate);
        assert!(exported_contracts(&ambiguous_target).is_err());

        let mut mismatched_contract = manifest;
        let projected = mismatched_contract
            .contract_metadata
            .api
            .as_mut()
            .and_then(|api| api.modules.iter_mut().find(|module| module.module_path == ["lib"]))
            .and_then(|module| {
                module
                    .declarations
                    .iter_mut()
                    .find_map(|declaration| match declaration {
                        ApiDeclaration::Alias(alias) if alias.name == "forwarded_view" => {
                            alias.projected_function.as_mut()
                        }
                        _ => None,
                    })
            })
            .ok_or("missing facade projection")?;
        let Some(OwnershipExport::Checked(contract)) = &mut projected.callable.ownership else {
            return Err("missing projected ownership contract".into());
        };
        contract.result_source = None;
        assert!(exported_contracts(&mismatched_contract).is_err());
        Ok(())
    }

    /// An older reader must refuse even a source-only contract with no explicit wrapper in its result type.
    #[test]
    fn source_only_contract_requires_new_provider_format() -> Result<(), Box<dyn std::error::Error>> {
        let mut export = source_export()?;
        let CheckedExportKind::Function(function) = &mut export.kind else {
            return Err("wrong export kind".into());
        };
        function.params[0].ty = crate::symbols::ResolvedType::Str;
        function.return_type = crate::symbols::ResolvedType::Str;
        function.ownership.as_mut().ok_or("missing contract")?.modes.clear();
        let manifest = LibraryManifest::from_checked_exports("provider", "1.0.0", &[export]);
        let restored = manifest.round_trip_checked_interface()?;
        assert_eq!(restored.manifest_format, super::super::OWNERSHIP_MANIFEST_FORMAT);
        let mut raw = super::super::wire::RawLibraryManifest::from_semantic(&manifest);
        raw.manifest_format = super::super::LIBRARY_MANIFEST_FORMAT;
        assert!(super::super::validation::validate_raw_manifest(&raw).is_err());
        Ok(())
    }

    /// A checked submodule cannot bypass provider contracts by omitting its declaration from root exports: a contract
    /// with no published identity refuses the consumer's import rather than letting its calls run unchecked.
    #[test]
    fn api_submodule_contracts_refuse_consumer_execution() -> Result<(), Box<dyn std::error::Error>> {
        use crate::api_metadata::{
            CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
            materialize_checked_api_public_namespaces,
        };
        let source = "pub def view(value: Borrowed[str], marker: Owned[int] = 0) -> Borrowed[str] from value:\n    return value\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some("provider".into()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let mut api = CheckedApiMetadataPackage {
            schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
            package: None,
            modules: vec![collect_checked_api_metadata(&program, &checker, vec!["views".into()])],
            public_namespaces: Vec::new(),
        };
        materialize_checked_api_public_namespaces(&mut api)?;
        let mut manifest = LibraryManifest::new("provider", "1.0.0");
        manifest.contract_metadata.api = Some(api);
        assert!(manifest.has_explicit_ownership_contracts());
        let directory = tempfile::tempdir()?;
        manifest.write_checked_interface(&directory.path().join("provider.incnlib"))?;
        let entry = crate::loaf_index::LoafIndex::dependency("provider", "provider", directory.path())?;
        let mut consumer = TypeChecker::new();
        consumer.set_loaves(std::sync::Arc::new(crate::loaf_index::LoafIndex::new([entry])?));
        let tokens = lexer::lex("from pub::provider.views import view\n").map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let errors = consumer
            .check_test_program(&program)
            .err()
            .ok_or("ownership provider admitted")?;
        assert!(
            errors.iter().any(|error| error.stable_code() == Some("INCAN-T0123")),
            "{errors:?}"
        );
        Ok(())
    }

    /// A callable's mut marker does not shift its explicit ownership component path.
    #[test]
    fn nested_mutable_callable_modes_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let source = "pub def accept(action: Callable[(mut Owned[str]) -> str]) -> None:\n    pass\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some("provider".into()));
        assert!(checker.check_test_program(&program).is_err());
        let exports = collect_checked_public_exports(&program, &checker);
        let manifest = LibraryManifest::from_checked_exports("provider", "1.0.0", &exports);
        let restored = manifest.round_trip_checked_interface()?;
        assert!(restored.has_explicit_ownership_contracts());
        Ok(())
    }

    /// Explicit contract publication must not inherit legacy shared-reference or unknown-type erasure.
    #[test]
    fn unrepresentable_inner_contract_is_refused() {
        use crate::ownership_metadata::{AccessMode, TypeComponent};
        use crate::symbols::ResolvedType;
        for underlying in [
            ResolvedType::RefMut(Box::new(ResolvedType::Str)),
            ResolvedType::Generic("list".into(), vec![ResolvedType::Unknown]),
        ] {
            let contract = CheckedOwnershipContract {
                schema_version: 1,
                modes: vec![AccessMode {
                    mode: OwnershipMode::Owned,
                    component: TypeComponent {
                        parameter: Some(0),
                        children: Vec::new(),
                    },
                    underlying,
                }],
                result_source: None,
            };
            assert!(matches!(project("provider", &contract), OwnershipExport::Unsupported));
        }
    }

    /// Dedicated frozen-container and type-token nodes retain modes just as generic and callable nodes do.
    #[test]
    fn compound_ownership_modes_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let source = "pub def inspect(a: FrozenList[Reference[str]], b: FrozenDict[str, Owned[int]], c: FrozenSet[Owned[int]], d: Type[Owned[int]]) -> None:\n    pass\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some("provider".into()));
        assert!(checker.check_test_program(&program).is_err());
        let exports = collect_checked_public_exports(&program, &checker);
        let manifest = LibraryManifest::from_checked_exports("provider", "1.0.0", &exports);
        let restored = manifest.round_trip_checked_interface()?;
        let contract = restored
            .exports
            .functions
            .first()
            .and_then(|function| function.ownership.as_ref())
            .ok_or("missing contract")?;
        let OwnershipExport::Checked(contract) = contract else {
            return Err("unsupported compound contract".into());
        };
        assert_eq!(contract.modes.len(), 4);
        Ok(())
    }

    /// Missing and unsupported contract schemas cannot turn marked types into ordinary generic parameters.
    #[test]
    fn incomplete_ownership_metadata_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let export = source_export()?;
        let mut manifest = LibraryManifest::from_checked_exports("provider", "1.0.0", &[export]);
        let contract = manifest.exports.functions[0]
            .ownership
            .take()
            .ok_or("missing published contract")?;
        assert!(manifest.validate_contract().is_err());
        manifest.exports.functions[0].ownership = Some(contract);
        let Some(OwnershipExport::Checked(contract)) = &mut manifest.exports.functions[0].ownership else {
            return Err("unsupported projection".into());
        };
        contract.modes[0].underlying = TypeRef::Named {
            name: "int".into(),
            origin: None,
        };
        assert!(manifest.validate_contract().is_err());
        let Some(OwnershipExport::Checked(contract)) = &mut manifest.exports.functions[0].ownership else {
            return Err("unsupported projection".into());
        };
        contract.schema_version = 99;
        assert!(manifest.validate_contract().is_err());
        Ok(())
    }
}
