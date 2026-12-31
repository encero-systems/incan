//! Canonical stored-type selectors from checked types and their retained producer declarations.

use incan_lang::lang::stdlib::{self, stored_value as slots};
use incan_lang::lang::surface::constructors::{self, ConstructorId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_semantics_core::body_ir::{BodyIrModule, EnumDeclaration, NominalDeclaration, nominal_carrier_key};
use incan_semantics_core::record_identity::{CheckedRename, RecordIdentityAbsence, RecordPackageIdentity};
use incan_semantics_core::{
    CanonicalSymbolId, IncanPrimitiveType, IncanType, NumericTypeId, SemanticSourceTargetKind, SymbolOrigin,
};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::nominal_symbol;
use crate::plan_indices::{plan_index, table_position};
use crate::type_parameters::substitute;

/// Return the checked payload types of the intrinsic Result carrier in runtime alternative order.
pub(super) fn result_variants(ty: &IncanType) -> Option<[(&'static str, &IncanType); 2]> {
    let IncanType::Generic { base, args } = ty else {
        return None;
    };
    if collections::from_str(base) != Some(CollectionTypeId::Result) {
        return None;
    }
    let [success, failure] = args.as_slice() else {
        return None;
    };
    Some([
        (constructors::as_str(ConstructorId::Ok), success),
        (constructors::as_str(ConstructorId::Err), failure),
    ])
}

/// Pair a checked stored alternative with its native coordinate and full declared payload types.
pub(super) fn stored_variant_payload(
    declaration: &IncanType,
    enums: &[EnumDeclaration],
    owner: i64,
    name: &str,
) -> Result<(i64, Vec<IncanType>), String> {
    if let Some(layout) = enums.get(table_position(owner))
        && let Some((position, variant)) = layout
            .variants
            .iter()
            .enumerate()
            .find(|(_, variant)| variant.name == name)
    {
        return Ok((plan_index(position), variant.fields.clone()));
    }
    if let Some(variants) = result_variants(declaration)
        && let Some((position, (_, payload))) = variants
            .into_iter()
            .enumerate()
            .find(|(_, (variant, _))| *variant == name)
    {
        return Ok((plan_index(position), vec![payload.clone()]));
    }
    Err("stored variant is outside the checked layout".into())
}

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
    let mut remaining = usize::MAX;
    stored_type_with_budget(module, constructors, ty, &mut remaining)
}

/// Spell a selector under the enclosing structural-text allowance, stopping before oversized child expansion.
pub(super) fn stored_type_with_budget(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    ty: &IncanType,
    remaining: &mut usize,
) -> Result<String, StoredTypeUnavailable> {
    type_selector(module, constructors, ty, &[], remaining)
}

/// Reserve final selector bytes before visiting children; exhaustion supplies no partial selector.
fn charge_selector(remaining: &mut usize, bytes: usize) -> Result<(), StoredTypeUnavailable> {
    *remaining = remaining.checked_sub(bytes).ok_or(StoredTypeUnavailable::Unsupported)?;
    Ok(())
}

/// Spell a checked type's selector or report its refusal. `unwrapping` holds newtypes along the current path.
fn type_selector(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    ty: &IncanType,
    unwrapping: &[String],
    remaining: &mut usize,
) -> Result<String, StoredTypeUnavailable> {
    match ty {
        IncanType::Primitive(primitive) => {
            let text = primitive_selector(primitive).ok_or(StoredTypeUnavailable::Unsupported)?;
            charge_selector(remaining, text.len())?;
            Ok(text)
        }
        IncanType::Decimal { precision, scale } => {
            let text = format!("decimal<{precision},{scale}>");
            charge_selector(remaining, text.len())?;
            Ok(text)
        }
        IncanType::Tuple(elements) => {
            composite_selector(module, constructors, "tuple", elements, unwrapping, remaining)
        }
        IncanType::Named(name) => nominal_selector(module, constructors, name, &[], unwrapping, remaining),
        IncanType::Generic { base, args } => {
            if ty.is_union() {
                return composite_selector(module, constructors, "union", args, unwrapping, remaining);
            }
            let Some(kind) = collection_spelling(base) else {
                return nominal_selector(module, constructors, base, args, unwrapping, remaining);
            };
            composite_selector(module, constructors, kind, args, unwrapping, remaining)
        }
        _ => Err(StoredTypeUnavailable::Unsupported),
    }
}

/// Map the checked builtin vocabulary, refusing target-dependent integer widths.
pub(super) fn primitive_selector(primitive: &IncanPrimitiveType) -> Option<String> {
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
    remaining: &mut usize,
) -> Result<Vec<String>, StoredTypeUnavailable> {
    arguments
        .iter()
        .map(|argument| type_selector(module, constructors, argument, unwrapping, remaining))
        .collect()
}

/// Apply the canonical container grammar; unions sort by spelling digest, then spelling on a collision.
fn composite_selector(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    kind: &str,
    arguments: &[IncanType],
    unwrapping: &[String],
    remaining: &mut usize,
) -> Result<String, StoredTypeUnavailable> {
    charge_selector(remaining, kind.len())?;
    charge_selector(remaining, 2)?;
    charge_selector(remaining, arguments.len().saturating_sub(1))?;
    let names = selectors(module, constructors, arguments, unwrapping, remaining)?;
    Ok(composite_spelling(kind, names))
}

/// Build the canonical spelling of components with a deterministic order for unions.
pub(super) fn composite_spelling(kind: &str, names: Vec<String>) -> String {
    if kind == "union" {
        let mut keyed: Vec<(String, String)> = names
            .into_iter()
            .map(|name| (hex::encode(Sha256::digest(name.as_bytes())), name))
            .collect();
        keyed.sort();
        let ordered: Vec<String> = keyed.into_iter().map(|(_, name)| name).collect();
        return format!("union<{}>", ordered.join(","));
    }
    format!("{kind}<{}>", names.join(","))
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
    remaining: &mut usize,
) -> Result<String, StoredTypeUnavailable> {
    let Some(selection) = stored_nominal(module, constructors, base, arguments) else {
        return Err(StoredTypeUnavailable::Unsupported);
    };
    if let Some(referent) = reference_referent(&selection) {
        charge_selector(remaining, "ref<>".len())?;
        let target = type_selector(module, constructors, referent.as_ref(), unwrapping, remaining)?;
        return Ok(format!("ref<{target}>"));
    }
    match selection {
        StoredNominal::Fields(declaration, arguments)
            if declaration.canonical.kind == SemanticSourceTargetKind::Newtype =>
        {
            let carrier = selected_carrier(base, arguments);
            if unwrapping.contains(&carrier) || declaration.field_types.len() != 1 {
                return Err(StoredTypeUnavailable::Unsupported);
            }
            let inner = close_stored_slot(&declaration.field_types[0], &declaration.type_parameters, arguments)?;
            let mut nested = unwrapping.to_vec();
            nested.push(carrier);
            type_selector(module, constructors, &inner, &nested, remaining)
        }
        StoredNominal::Fields(declaration, arguments)
            if declaration.canonical.kind == SemanticSourceTargetKind::Model =>
        {
            declared_selector(
                module,
                constructors,
                StoredDeclaration::model(declaration),
                arguments,
                unwrapping,
                remaining,
            )
        }
        StoredNominal::Enum(declaration, arguments) => declared_selector(
            module,
            constructors,
            StoredDeclaration::enumeration(declaration),
            arguments,
            unwrapping,
            remaining,
        ),
        _ => Err(StoredTypeUnavailable::Unsupported),
    }
}

/// A selected checked declaration paired with the arguments that close its retained layout.
pub(super) enum StoredNominal<'a> {
    Fields(&'a NominalDeclaration, &'a [IncanType]),
    Enum(&'a EnumDeclaration, &'a [IncanType]),
}

/// Return the referent named by the standard database's closed reference carrier. A local model with the same
/// source name still follows the ordinary nominal selector route.
pub(super) fn reference_referent<'a>(nominal: &StoredNominal<'a>) -> Option<Cow<'a, IncanType>> {
    let StoredNominal::Fields(declaration, arguments) = nominal else {
        return None;
    };
    let SymbolOrigin::Package { library, module_path } = &declaration.canonical.origin else {
        return None;
    };
    if module_path.as_slice() != slots::DB_REFERENCE_MODULE
        || stdlib::find_namespace(stdlib::STDLIB_DB)?.package != Some(library.as_str())
    {
        return None;
    }
    match (declaration.canonical.declaration_name.as_str(), *arguments) {
        (slots::RETAINING_REVISION, [referent]) => Some(Cow::Borrowed(referent)),
        (slots::PAYLOAD_REF, []) => Some(Cow::Owned(IncanType::Primitive(IncanPrimitiveType::Bytes))),
        _ => None,
    }
}

/// Find exact closed and template layouts without resolving diagnostic or consumer-facing type names.
pub(super) fn stored_nominal<'a>(
    module: &'a BodyIrModule,
    constructors: &ConstructorIndex,
    base: &str,
    arguments: &'a [IncanType],
) -> Option<StoredNominal<'a>> {
    let carrier = selected_carrier(base, arguments);
    let owner = constructors.owners.get(&carrier).copied();
    for position in owner
        .into_iter()
        .chain(constructors.named.get(&carrier).into_iter().flatten().copied())
    {
        let declaration = &module.nominal_declarations[position];
        if declaration.carrier_name() == carrier
            && declaration.type_parameters.len() == declaration.native_type_arguments.len()
        {
            return Some(StoredNominal::Fields(declaration, &declaration.native_type_arguments));
        }
    }
    if let Some(position) = constructors.generic_owners.get(base) {
        let declaration = &module.nominal_declarations[*position];
        if declaration.type_parameters.len() == arguments.len() {
            return Some(StoredNominal::Fields(declaration, arguments));
        }
    }
    for declaration in &module.enum_declarations {
        if declaration.carrier_name() == carrier
            && declaration.type_parameters.len() == declaration.native_type_arguments.len()
        {
            return Some(StoredNominal::Enum(declaration, &declaration.native_type_arguments));
        }
        if nominal_carrier_key(&declaration.canonical).as_deref() == Some(base)
            && declaration.type_parameters.len() == arguments.len()
        {
            return Some(StoredNominal::Enum(declaration, arguments));
        }
    }
    None
}

/// Borrow a closed slot or substitute its own retained binders when only a template is available.
pub(super) fn close_stored_slot<'a>(
    ty: &'a IncanType,
    parameters: &[String],
    arguments: &[IncanType],
) -> Result<Cow<'a, IncanType>, StoredTypeUnavailable> {
    if parameters.is_empty() {
        Ok(Cow::Borrowed(ty))
    } else {
        substitute(ty, parameters, arguments)
            .map(Cow::Owned)
            .map_err(|_| StoredTypeUnavailable::Unsupported)
    }
}

/// Classify a canonical checked container before spelling either its selector or its shape.
pub(super) fn collection_spelling(base: &str) -> Option<&'static str> {
    Some(match collections::from_str(base.strip_prefix('$').unwrap_or(base))? {
        CollectionTypeId::List | CollectionTypeId::FrozenList => "list",
        CollectionTypeId::Set | CollectionTypeId::FrozenSet => "set",
        CollectionTypeId::Dict | CollectionTypeId::FrozenDict => "map",
        CollectionTypeId::Tuple => "tuple",
        CollectionTypeId::Option => "option",
        CollectionTypeId::Result => "result",
        CollectionTypeId::Generator => return None,
    })
}

/// Borrow the already-checked storage namespace and history of one selected layout.
pub(super) struct StoredDeclaration<'a> {
    kind: &'static str,
    pub(super) symbol: &'a CanonicalSymbolId,
    package: Option<&'a RecordPackageIdentity>,
    pub(super) rename: Option<&'a CheckedRename>,
    pub(super) absence: Option<RecordIdentityAbsence>,
}

impl<'a> StoredDeclaration<'a> {
    /// Read the checked identity inputs of a selected source model.
    pub(super) fn model(declaration: &'a NominalDeclaration) -> Self {
        Self {
            kind: "record",
            symbol: &declaration.canonical,
            package: declaration.record_package_identity.as_ref(),
            rename: declaration.renamed_from.as_ref(),
            absence: declaration.record_identity_absence,
        }
    }

    /// Read the checked identity inputs of a selected source enum.
    pub(super) fn enumeration(declaration: &'a EnumDeclaration) -> Self {
        Self {
            kind: "enum",
            symbol: &declaration.canonical,
            package: declaration.record_package_identity.as_ref(),
            rename: declaration.renamed_from.as_ref(),
            absence: declaration.record_identity_absence,
        }
    }

    /// Compute the checked declaration identity independently of any selected arguments.
    pub(super) fn identity(
        &self,
    ) -> Result<incan_semantics_core::record_identity::RecordMemberIdentity, StoredTypeUnavailable> {
        let namespace = self.package.ok_or_else(|| {
            self.absence.map_or(
                StoredTypeUnavailable::Unsupported,
                StoredTypeUnavailable::MissingIdentity,
            )
        })?;
        let module_path = match &self.symbol.origin {
            SymbolOrigin::Module(parts) => parts,
            SymbolOrigin::Package { module_path, .. } => module_path,
            _ => return Err(StoredTypeUnavailable::Unsupported),
        };
        Ok(namespace.declaration_identity(module_path, &self.symbol.declaration_name, self.rename))
    }
}

/// Hash the earliest checked namespace and qualified declaration name, then append closed type selectors.
fn declared_selector(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    declaration: StoredDeclaration<'_>,
    arguments: &[IncanType],
    unwrapping: &[String],
    remaining: &mut usize,
) -> Result<String, StoredTypeUnavailable> {
    let identity = declaration.identity()?;
    let selector = format!("{}@{}", declaration.kind, hex::encode(identity));
    charge_selector(remaining, selector.len())?;
    if arguments.is_empty() {
        return Ok(selector);
    }
    charge_selector(remaining, 2)?;
    charge_selector(remaining, arguments.len().saturating_sub(1))?;
    let names = selectors(module, constructors, arguments, unwrapping, remaining)?;
    Ok(format!("{selector}<{}>", names.join(",")))
}
