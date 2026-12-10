//! Canonical stored-type selectors from checked types and their retained producer declarations.

use incan_semantics_core::body_ir::{BodyIrModule, EnumDeclaration, NominalDeclaration, nominal_carrier_key};
use incan_semantics_core::record_identity::{
    CheckedRename, RecordIdentityAbsence, RecordPackageIdentity, qualify_rename_name,
};
use incan_semantics_core::{
    CanonicalSymbolId, IncanPrimitiveType, IncanType, NumericTypeId, SemanticSourceTargetKind, SymbolOrigin,
};
use sha2::{Digest, Sha256};

use crate::native_type_identity::{ConstructorIndex, named_positions};
use crate::nominal_instances::nominal_symbol;
use crate::type_parameters::substitute;

/// Why a checked type cannot produce a closed storage selector.
pub enum StoredTypeUnavailable {
    /// The type has no closed representation in the storage grammar.
    Unsupported,
    /// A source model or enum has no persistent owning namespace.
    MissingIdentity(RecordIdentityAbsence),
}

/// Spell a stored type without reading diagnostic type names or expanding a nominal's fields.
pub fn stored_type(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    ty: &IncanType,
) -> Result<String, StoredTypeUnavailable> {
    type_selector(module, constructors, ty, &[])
}

/// Spell a checked type's selector or report its refusal. `unwrapping` holds newtypes along the current path.
fn type_selector(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    ty: &IncanType,
    unwrapping: &[String],
) -> Result<String, StoredTypeUnavailable> {
    match ty {
        IncanType::Primitive(primitive) => primitive_selector(primitive).ok_or(StoredTypeUnavailable::Unsupported),
        IncanType::Decimal { precision, scale } => Ok(format!("decimal<{precision},{scale}>")),
        IncanType::Tuple(elements) => composite_selector(module, constructors, "tuple", elements, unwrapping),
        IncanType::Named(name) => nominal_selector(module, constructors, name, &[], unwrapping),
        IncanType::Generic { base, args } => {
            if ty.is_union() {
                return composite_selector(module, constructors, "union", args, unwrapping);
            }
            let kind = match base.as_str() {
                "List" | "FrozenList" | "$FrozenList" => "list",
                "Set" | "FrozenSet" | "$FrozenSet" => "set",
                "Dict" | "FrozenDict" | "$FrozenDict" => "map",
                "Tuple" => "tuple",
                "Option" => "option",
                _ => return nominal_selector(module, constructors, base, args, unwrapping),
            };
            composite_selector(module, constructors, kind, args, unwrapping)
        }
        _ => Err(StoredTypeUnavailable::Unsupported),
    }
}

/// Map the checked builtin vocabulary, refusing target-dependent integer widths.
fn primitive_selector(primitive: &IncanPrimitiveType) -> Option<String> {
    let name = match primitive {
        IncanPrimitiveType::Bool => "boolean",
        IncanPrimitiveType::Int => "i64",
        IncanPrimitiveType::Float => "fp64",
        IncanPrimitiveType::Str | IncanPrimitiveType::FrozenStr => "string",
        IncanPrimitiveType::Bytes | IncanPrimitiveType::FrozenBytes => "binary",
        IncanPrimitiveType::Unit => "tuple<>",
        IncanPrimitiveType::Numeric(kind) => match kind {
            NumericTypeId::Bool => "boolean",
            NumericTypeId::I8 => "i8",
            NumericTypeId::I16 => "i16",
            NumericTypeId::I32 => "i32",
            NumericTypeId::I64 => "i64",
            NumericTypeId::I128 => "i128",
            NumericTypeId::U8 => "u8",
            NumericTypeId::U16 => "u16",
            NumericTypeId::U32 => "u32",
            NumericTypeId::U64 => "u64",
            NumericTypeId::U128 => "u128",
            NumericTypeId::F32 => "fp32",
            NumericTypeId::F64 => "fp64",
            NumericTypeId::ISize | NumericTypeId::USize => return None,
        },
    };
    Some(name.to_owned())
}

/// Spell each argument's selector in order, returning the first unavailable argument.
fn selectors(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    arguments: &[IncanType],
    unwrapping: &[String],
) -> Result<Vec<String>, StoredTypeUnavailable> {
    arguments
        .iter()
        .map(|argument| type_selector(module, constructors, argument, unwrapping))
        .collect()
}

/// Apply the canonical container grammar; unions sort by spelling digest, then spelling on a collision.
fn composite_selector(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    kind: &str,
    arguments: &[IncanType],
    unwrapping: &[String],
) -> Result<String, StoredTypeUnavailable> {
    let names = selectors(module, constructors, arguments, unwrapping)?;
    if kind == "union" {
        let mut keyed: Vec<(String, String)> = names
            .into_iter()
            .map(|name| (hex::encode(Sha256::digest(name.as_bytes())), name))
            .collect();
        keyed.sort();
        let ordered: Vec<String> = keyed.into_iter().map(|(_, name)| name).collect();
        return Ok(format!("union<{}>", ordered.join(",")));
    }
    Ok(format!("{kind}<{}>", names.join(",")))
}

/// The native carrier name of a nominal base closed over `arguments`, or the base itself when it takes none.
fn selected_carrier(base: &str, arguments: &[IncanType]) -> String {
    if arguments.is_empty() {
        return base.to_owned();
    }
    nominal_symbol(base, arguments)
}

/// Select a canonical retained carrier, never an equal display name or an import binding.
fn nominal_selector(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    base: &str,
    arguments: &[IncanType],
    unwrapping: &[String],
) -> Result<String, StoredTypeUnavailable> {
    let carrier = selected_carrier(base, arguments);
    if let Some(position) = constructors.owners.get(&carrier) {
        let declaration = &module.nominal_declarations[*position];
        if declaration.carrier_name() == carrier {
            return retained_nominal_selector(module, constructors, declaration, unwrapping);
        }
    }
    for position in named_positions(constructors, &carrier) {
        let declaration = &module.nominal_declarations[position];
        if declaration.carrier_name() == carrier {
            return retained_nominal_selector(module, constructors, declaration, unwrapping);
        }
    }
    // A checked use may refer to a published generic template whose native carrier stays provider-owned.
    if let Some(position) = constructors.generic_owners.get(base) {
        let declaration = &module.nominal_declarations[*position];
        if declaration.type_parameters.len() != arguments.len() {
            return Err(StoredTypeUnavailable::Unsupported);
        }
        if declaration.canonical.kind == SemanticSourceTargetKind::Newtype {
            if unwrapping.contains(&carrier) || declaration.field_types.len() != 1 {
                return Err(StoredTypeUnavailable::Unsupported);
            }
            let inner = substitute(&declaration.field_types[0], &declaration.type_parameters, arguments)
                .map_err(|_| StoredTypeUnavailable::Unsupported)?;
            let mut nested = unwrapping.to_vec();
            nested.push(carrier);
            return type_selector(module, constructors, &inner, &nested);
        }
        if declaration.canonical.kind != SemanticSourceTargetKind::Model {
            return Err(StoredTypeUnavailable::Unsupported);
        }
        return declared_selector(
            module,
            constructors,
            StoredDeclaration::model(declaration),
            arguments,
            unwrapping,
        );
    }
    for declaration in &module.enum_declarations {
        if declaration.carrier_name() == carrier {
            return declared_selector(
                module,
                constructors,
                StoredDeclaration::enumeration(declaration),
                &declaration.native_type_arguments,
                unwrapping,
            );
        }
        if nominal_carrier_key(&declaration.canonical).as_deref() == Some(base)
            && declaration.type_parameters.len() == arguments.len()
        {
            return declared_selector(
                module,
                constructors,
                StoredDeclaration::enumeration(declaration),
                arguments,
                unwrapping,
            );
        }
    }
    Err(StoredTypeUnavailable::Unsupported)
}

/// Use a retained closed model or transparent newtype; an open template has no closed selector.
fn retained_nominal_selector(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    declaration: &NominalDeclaration,
    unwrapping: &[String],
) -> Result<String, StoredTypeUnavailable> {
    if declaration.type_parameters.len() != declaration.native_type_arguments.len() {
        return Err(StoredTypeUnavailable::Unsupported);
    }
    let carrier = declaration.carrier_name();
    if declaration.canonical.kind == SemanticSourceTargetKind::Newtype {
        if unwrapping.contains(&carrier) || declaration.field_types.len() != 1 {
            return Err(StoredTypeUnavailable::Unsupported);
        }
        let mut nested = unwrapping.to_vec();
        nested.push(carrier);
        return type_selector(module, constructors, &declaration.field_types[0], &nested);
    }
    if declaration.canonical.kind != SemanticSourceTargetKind::Model {
        return Err(StoredTypeUnavailable::Unsupported);
    }
    declared_selector(
        module,
        constructors,
        StoredDeclaration::model(declaration),
        &declaration.native_type_arguments,
        unwrapping,
    )
}

/// Borrow the already-checked storage namespace and history of one selected layout.
struct StoredDeclaration<'a> {
    kind: &'static str,
    symbol: &'a CanonicalSymbolId,
    package: Option<&'a RecordPackageIdentity>,
    rename: Option<&'a CheckedRename>,
    absence: Option<RecordIdentityAbsence>,
}

impl<'a> StoredDeclaration<'a> {
    /// Read the checked identity inputs of a selected source model.
    fn model(declaration: &'a NominalDeclaration) -> Self {
        Self {
            kind: "record",
            symbol: &declaration.canonical,
            package: declaration.record_package_identity.as_ref(),
            rename: declaration.renamed_from.as_ref(),
            absence: declaration.record_identity_absence,
        }
    }

    /// Read the checked identity inputs of a selected source enum.
    fn enumeration(declaration: &'a EnumDeclaration) -> Self {
        Self {
            kind: "enum",
            symbol: &declaration.canonical,
            package: declaration.record_package_identity.as_ref(),
            rename: declaration.renamed_from.as_ref(),
            absence: declaration.record_identity_absence,
        }
    }
}

/// Hash the earliest checked namespace and qualified declaration name, then append closed type selectors.
fn declared_selector(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    declaration: StoredDeclaration<'_>,
    arguments: &[IncanType],
    unwrapping: &[String],
) -> Result<String, StoredTypeUnavailable> {
    let namespace = declaration.package.ok_or_else(|| {
        declaration.absence.map_or(
            StoredTypeUnavailable::Unsupported,
            StoredTypeUnavailable::MissingIdentity,
        )
    })?;
    let module_path = match &declaration.symbol.origin {
        SymbolOrigin::Module(parts) => parts,
        SymbolOrigin::Package { module_path, .. } => module_path,
        _ => return Err(StoredTypeUnavailable::Unsupported),
    };
    let name = CheckedRename::earliest_name(declaration.rename, &declaration.symbol.declaration_name);
    let path = qualify_rename_name(module_path, name);
    let registry = declaration
        .rename
        .and_then(|rename| rename.registry.as_deref())
        .unwrap_or(&namespace.registry_id);
    let package = declaration
        .rename
        .and_then(|rename| rename.package.as_deref())
        .unwrap_or(&namespace.scoped_name);
    let mut hasher = Sha256::new();
    for component in [registry, package, &path] {
        hasher.update(component.as_bytes());
        hasher.update(b"\x00");
    }
    let digest = hex::encode(hasher.finalize());
    let selector = format!("{}@{}", declaration.kind, &digest[..12]);
    let names = selectors(module, constructors, arguments, unwrapping)?;
    if names.is_empty() {
        return Ok(selector);
    }
    Ok(format!("{selector}<{}>", names.join(",")))
}
