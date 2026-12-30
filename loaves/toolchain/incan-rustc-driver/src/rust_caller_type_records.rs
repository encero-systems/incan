//! Preserve the complete generic nominal header in the caller's typed metadata.

use incan_frontend::library_manifest::{
    ImplementationTraitBoundExport, NativeUnionOwnerExport, NominalTypeOriginExport, TypeBoundExport, TypeParamExport,
    TypeRef,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SymbolNamespace, SymbolOrigin};

/// Move checked generic parameters into their shared concrete record models without a report projection.
pub(crate) fn parameters(values: &[TypeParamExport]) -> Result<Vec<internal_models::CallerTypeParameter>, String> {
    values
        .iter()
        .map(|value| {
            Ok(internal_models::CallerTypeParameter {
                name: value.name.clone(),
                bounds: value.bounds.iter().map(bound).collect::<Result<_, _>>()?,
            })
        })
        .collect()
}

/// Preserve every published bound fact, including inferred implementation headers and exact argument types.
fn bound(value: &TypeBoundExport) -> Result<internal_models::CallerTypeBound, String> {
    Ok(internal_models::CallerTypeBound {
        name: value.name.clone(),
        source_name: value.source_name.clone(),
        module_path: value.module_path.clone(),
        type_args: declarations(&value.type_args)?,
        inferred: value.inferred,
        implementation_type_params: value
            .implementation_type_params
            .iter()
            .map(|parameter| {
                Ok(internal_models::CallerImplementationParameter {
                    name: parameter.name.clone(),
                    bounds: parameter
                        .bounds
                        .iter()
                        .map(implementation_bound)
                        .collect::<Result<_, String>>()?,
                })
            })
            .collect::<Result<_, String>>()?,
    })
}

/// Keep implementation-associated equalities separate from the bound's ordinary type arguments.
fn implementation_bound(
    value: &ImplementationTraitBoundExport,
) -> Result<internal_models::CallerImplementationBound, String> {
    use incan_frontend::library_manifest::ImplementationTraitBoundOriginExport;
    let origin = match value.origin {
        ImplementationTraitBoundOriginExport::Standard => "standard",
        ImplementationTraitBoundOriginExport::RustCapability => "rust_capability",
        ImplementationTraitBoundOriginExport::SourceCallable => "source_callable",
    };
    Ok(internal_models::CallerImplementationBound {
        trait_path: value.trait_path.clone(),
        type_args: declarations(&value.type_args)?,
        origin: origin.into(),
        associated_types: value
            .associated_types
            .iter()
            .map(|associated| {
                Ok(internal_models::CallerAssociatedType {
                    name: associated.name.clone(),
                    types: vec![declaration(&associated.ty)?],
                })
            })
            .collect::<Result<_, String>>()?,
    })
}

/// Preserve the selected provider identity independently of its canonical declaration anchor.
fn package(value: &incan_frontend::loaf_index::LoafIdentity) -> internal_models::CallerPackage {
    internal_models::CallerPackage {
        name: value.name.clone(),
        version: value.version.clone(),
        digest: value.digest.clone(),
        features: value.feature_projection.iter().cloned().collect(),
    }
}

/// Retain a foreign nominal's exact artifact selection and public declaration.
fn nominal(value: &NominalTypeOriginExport) -> Result<internal_models::CallerNominalOrigin, String> {
    Ok(internal_models::CallerNominalOrigin {
        provider: package(&value.provider),
        canonical: crate::rust_caller::caller_anchor(&value.canonical)?,
    })
}

/// Preserve a semantic symbol, including module ownership and a scoped local discriminant when present.
fn symbol(value: &CanonicalSymbolId) -> Result<internal_models::CallerSymbol, String> {
    let (origin, library, module_path, path) = match &value.origin {
        SymbolOrigin::Module(path) => ("module", String::new(), path.clone(), Vec::new()),
        SymbolOrigin::Package { library, module_path } => ("package", library.clone(), module_path.clone(), Vec::new()),
        SymbolOrigin::RustCrate(path) => ("rust_crate", String::new(), Vec::new(), path.clone()),
        SymbolOrigin::Builtin => ("builtin", String::new(), Vec::new(), Vec::new()),
    };
    let namespace = match value.namespace {
        SymbolNamespace::OrdinaryLexical => "ordinary_lexical",
        SymbolNamespace::Member => "member",
        SymbolNamespace::ModulePath => "module_path",
    };
    let other_kind = match &value.kind {
        incan_semantics_core::SemanticSourceTargetKind::Other(name) => Some(name.clone()),
        _ => None,
    };
    Ok(internal_models::CallerSymbol {
        anchor: internal_models::CallerAnchor {
            namespace: namespace.into(),
            origin: origin.into(),
            library,
            module_path,
            path,
            declaration_name: value.declaration_name.clone(),
            kind: value.kind.as_str().into(),
            expansion: value.declaration_span.expansion.map(|bytes| bytes.to_vec()),
            start: value
                .declaration_span
                .start
                .try_into()
                .map_err(|_| "caller span exceeds its coordinate range")?,
            end: value
                .declaration_span
                .end
                .try_into()
                .map_err(|_| "caller span exceeds its coordinate range")?,
        },
        scope: value
            .scope_discriminant
            .map(|scope| i128::try_from(scope.0))
            .transpose()
            .map_err(|_| "caller scope exceeds its coordinate range")?,
        other_kind,
    })
}

/// Prepare one declaration node; its selected variant fills only the facts owned by that alternative.
fn declaration_node(kind: &str) -> internal_models::CallerDeclarationType {
    internal_models::CallerDeclarationType {
        kind: kind.into(),
        name: String::new(),
        origin: None,
        children: Vec::new(),
        parameters: Vec::new(),
        identity: None,
        union: Vec::new(),
        ownership: String::new(),
        parameter_name: None,
        parameter_kind: String::new(),
        has_default: false,
        is_mut: false,
    }
}

/// Project the exact declaration type alternatives; this is metadata, never a reconstructed native type identity.
fn declaration(value: &TypeRef) -> Result<internal_models::CallerDeclarationType, String> {
    let mut node = declaration_node("");
    match value {
        TypeRef::Named { name, origin } => {
            node.kind = "Named".into();
            node.name = name.clone();
            node.origin = origin.as_ref().map(nominal).transpose()?;
        }
        TypeRef::Applied { name, args, origin } => {
            node.kind = "Applied".into();
            node.name = name.clone();
            node.children = declarations(args)?;
            node.origin = origin.as_ref().map(nominal).transpose()?;
        }
        TypeRef::Function { params, return_type } => {
            node.kind = "Function".into();
            node.parameters = declarations(params)?;
            node.children = vec![declaration(return_type)?];
        }
        TypeRef::TypeToken { inner } => {
            node.kind = "TypeToken".into();
            node.children = vec![declaration(inner)?];
        }
        TypeRef::Tuple { elements } => {
            node.kind = "Tuple".into();
            node.children = declarations(elements)?;
        }
        TypeRef::TypeParam { name } => {
            node.kind = "TypeParam".into();
            node.name = name.clone();
        }
        TypeRef::SelfType => node.kind = "SelfType".into(),
        TypeRef::Ref { inner } => {
            node.kind = "Ref".into();
            node.children = vec![declaration(inner)?];
        }
        TypeRef::RustPath { path } => {
            node.kind = "RustPath".into();
            node.name = path.clone();
        }
        TypeRef::Unknown => node.kind = "Unknown".into(),
        TypeRef::NativeUnion(union) => {
            node.kind = "NativeUnion".into();
            node.union = vec![internal_models::CallerNativeUnion {
                owner: match &union.owner {
                    NativeUnionOwnerExport::ContainingArtifact => None,
                    NativeUnionOwnerExport::SelectedArtifact(value) => Some(package(value)),
                },
                rust_name: union.rust_name.clone(),
                members: declarations(&union.members)?,
                closure_members: union.closure_members.iter().map(semantic).collect::<Result<_, _>>()?,
                closure_items: union.closure_items.clone(),
                semantic_type: union
                    .semantic_type
                    .as_ref()
                    .map(semantic)
                    .transpose()?
                    .into_iter()
                    .collect(),
                local_nominals: union
                    .local_nominals
                    .iter()
                    .map(|(name, anchor)| Ok((name.clone(), crate::rust_caller::caller_anchor(anchor)?)))
                    .collect::<Result<_, String>>()?,
            }];
        }
        TypeRef::MutParam { inner } => {
            node.kind = "MutParam".into();
            node.children = vec![declaration(inner)?];
        }
        TypeRef::Ownership { mode, inner } => {
            node.kind = "Ownership".into();
            node.ownership = mode.as_str().into();
            node.children = vec![declaration(inner)?];
        }
        TypeRef::Trait { identity } => {
            node.kind = "Trait".into();
            node.identity = Some(symbol(identity)?);
        }
        TypeRef::SignatureParam {
            name,
            kind,
            has_default,
            is_mut,
            inner,
        } => {
            node.kind = "SignatureParam".into();
            node.parameter_name = name.clone();
            node.parameter_kind = match kind {
                incan_frontend::library_manifest::ParamKindExport::Normal => "normal",
                incan_frontend::library_manifest::ParamKindExport::RestPositional => "rest_positional",
                incan_frontend::library_manifest::ParamKindExport::RestKeyword => "rest_keyword",
                incan_frontend::library_manifest::ParamKindExport::PositionalOnly => "positional_only",
                incan_frontend::library_manifest::ParamKindExport::KeywordOnly => "keyword_only",
            }
            .into();
            node.has_default = *has_default;
            node.is_mut = *is_mut;
            node.children = vec![declaration(inner)?];
        }
    }
    Ok(node)
}

/// Project ordered declaration arguments once without reparsing a displayed signature.
fn declarations(values: &[TypeRef]) -> Result<Vec<internal_models::CallerDeclarationType>, String> {
    values.iter().map(declaration).collect()
}

/// Prepare one semantic node with no implicit alternative payload.
fn semantic_node(kind: &str) -> internal_models::CallerSemanticType {
    internal_models::CallerSemanticType {
        kind: kind.into(),
        name: String::new(),
        children: Vec::new(),
        parameters: Vec::new(),
        primitive: String::new(),
        numeric: String::new(),
        precision: 0,
        scale: 0,
        length: 0,
        mutable: false,
        send: false,
        sync: false,
        identity: None,
    }
}

/// Preserve checked semantic payloads carried by a producer-owned anonymous union.
fn semantic(value: &IncanType) -> Result<internal_models::CallerSemanticType, String> {
    use incan_semantics_core::IncanPrimitiveType;
    let mut node = semantic_node("");
    match value {
        IncanType::Never => node.kind = "Never".into(),
        IncanType::Primitive(value) => {
            node.kind = "Primitive".into();
            if let IncanPrimitiveType::Numeric(id) = value {
                node.primitive = "Numeric".into();
                node.numeric = format!("{id:?}");
            } else {
                node.primitive = format!("{value:?}");
            }
        }
        IncanType::Named(name) => {
            node.kind = "Named".into();
            node.name = name.clone();
        }
        IncanType::Generic { base, args } => {
            node.kind = "Generic".into();
            node.name = base.clone();
            node.children = args.iter().map(semantic).collect::<Result<_, _>>()?;
        }
        IncanType::Decimal { precision, scale } => {
            node.kind = "Decimal".into();
            node.precision = i128::from(*precision);
            node.scale = i128::from(*scale);
        }
        IncanType::Function { params, return_type } => {
            node.kind = "Function".into();
            node.children = vec![semantic(return_type)?];
            node.parameters = params
                .iter()
                .map(|parameter| {
                    Ok(internal_models::CallerSemanticParameter {
                        name: parameter.name.clone(),
                        types: vec![semantic(&parameter.ty)?],
                        kind: format!("{:?}", parameter.kind),
                        has_default: parameter.has_default,
                        is_partial_preset: parameter.is_partial_preset,
                        is_mut: parameter.is_mut,
                        native_owned: parameter.native_owned,
                        input_access: format!("{:?}", parameter.input_access),
                    })
                })
                .collect::<Result<_, String>>()?;
        }
        IncanType::TypeToken(inner) => {
            node.kind = "TypeToken".into();
            node.children = vec![semantic(inner)?];
        }
        IncanType::Tuple(elements) => {
            node.kind = "Tuple".into();
            node.children = elements.iter().map(semantic).collect::<Result<_, _>>()?;
        }
        IncanType::TypeVar(name) => {
            node.kind = "TypeVar".into();
            node.name = name.clone();
        }
        IncanType::SelfType => node.kind = "SelfType".into(),
        IncanType::Ref(inner) => {
            node.kind = "Ref".into();
            node.children = vec![semantic(inner)?];
        }
        IncanType::RefMut(inner) => {
            node.kind = "RefMut".into();
            node.children = vec![semantic(inner)?];
        }
        IncanType::RustInteropPath(path) => {
            node.kind = "RustInteropPath".into();
            node.name = path.clone();
        }
        IncanType::NativeBuiltin(value) => {
            node.kind = "NativeBuiltin".into();
            node.name = format!("{value:?}");
        }
        IncanType::Unsupported(reason) => {
            node.kind = "Unsupported".into();
            node.name = reason.clone();
        }
        IncanType::Infer => node.kind = "Infer".into(),
        IncanType::Unknown => node.kind = "Unknown".into(),
        IncanType::NativeArray { element, length } => {
            node.kind = "NativeArray".into();
            node.children = vec![semantic(element)?];
            node.length = i128::from(*length);
        }
        IncanType::NativeTraitObject { path, send, sync } => {
            node.kind = "NativeTraitObject".into();
            node.name = path.clone();
            node.send = *send;
            node.sync = *sync;
        }
        IncanType::NativePointer { mutable, pointee } => {
            node.kind = "NativePointer".into();
            node.mutable = *mutable;
            node.children = vec![semantic(pointee)?];
        }
        IncanType::NativeCChar => node.kind = "NativeCChar".into(),
        IncanType::Trait(identity) => {
            node.kind = "Trait".into();
            node.identity = Some(symbol(identity)?);
        }
    }
    Ok(node)
}
