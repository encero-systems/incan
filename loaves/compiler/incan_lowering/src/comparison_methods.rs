//! Native trait bridges forward to the settled source argument ABI for each concrete layout.

use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::magic_methods::{self, ComparisonDunderId};
use incan_lang::lang::stdlib::STDLIB_PRIMITIVES_LOAF;
use incan_mir_plan_native::{EnumDeclaration, PlanType};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::{
    CanonicalSymbolId, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use crate::classes::function_name;
use crate::decls::{has_derive, library_enum_item, library_item};
use crate::function_frames::frame_parameter_type;
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::plan_index;

const ORDERING: [ComparisonDunderId; 4] = [
    ComparisonDunderId::Lt,
    ComparisonDunderId::Le,
    ComparisonDunderId::Gt,
    ComparisonDunderId::Ge,
];

/// Recognize a checked standard comparison method by its provider, never by its name alone.
pub fn standard_comparison_slot(identity: &CanonicalSymbolId, name: &str) -> bool {
    if identity.kind != SemanticSourceTargetKind::Method
        || identity.namespace != SymbolNamespace::Member
        || identity.declaration_name != name
    {
        return false;
    }
    match &identity.origin {
        SymbolOrigin::Module(path) => path.iter().map(String::as_str).eq(["std", "derives", "comparison"]),
        SymbolOrigin::Package { library, module_path } => {
            library == STDLIB_PRIMITIVES_LOAF && module_path.iter().map(String::as_str).eq(["derives", "comparison"])
        }
        _ => false,
    }
}

/// The checked owner's layout and the two native carriers a comparison body can take for its operand.
struct Owner<'a> {
    identity: &'a CanonicalSymbolId,
    value: PlanType,
    reference: PlanType,
    cloneable: bool,
}

/// Select a local model's comparison functions by its checked source witness and its concrete receiver.
pub fn comparison_functions(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    intrinsics: &[EnumDeclaration],
) -> Result<Vec<Vec<String>>, String> {
    module
        .nominal_declarations
        .iter()
        .enumerate()
        .map(|(index, declaration)| {
            let Some(witness) = &declaration.comparison_equality else {
                return Ok(Vec::new());
            };
            if !library_item(declaration).is_empty() {
                return Ok(Vec::new());
            }
            let index = plan_index(index);
            let owner = Owner {
                identity: &declaration.canonical,
                value: PlanType::Model(index, declaration.name.clone()),
                reference: PlanType::ModelRef(index, declaration.name.clone()),
                cloneable: has_derive(&declaration.derives, DeriveId::Clone),
            };
            comparison_symbols(constructors, module, &owner, Some(witness), intrinsics)
        })
        .collect()
}

/// Attach checked enum bridges, replacing the derives for comparison traits implemented by those bodies.
pub fn attach_enum_comparisons(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    declarations: &mut [EnumDeclaration],
    intrinsics: &[EnumDeclaration],
) -> Result<(), String> {
    for (index, declaration) in module.enum_declarations.iter().enumerate() {
        if !library_enum_item(declaration).is_empty() || !declaration.type_parameters.is_empty() {
            continue;
        }
        let owner = Owner {
            identity: &declaration.canonical,
            value: PlanType::Enum(plan_index(index), declaration.name.clone()),
            reference: PlanType::EnumRef(plan_index(index), declaration.name.clone()),
            cloneable: has_derive(&declaration.derives, DeriveId::Clone),
        };
        let symbols = comparison_symbols(constructors, module, &owner, None, intrinsics)?;
        if !symbols.is_empty() {
            declarations[index].comparison_methods = symbols;
            declarations[index].derives.retain(|derive| {
                !matches!(
                    derives::from_str(derive),
                    Some(DeriveId::PartialEq | DeriveId::Eq | DeriveId::PartialOrd | DeriveId::Ord)
                )
            });
        }
    }
    Ok(())
}

/// Resolve one checked source slot. Repeated records may represent different specializations of the same body.
fn selected_slot<'a>(
    module: &'a BodyIrModule,
    owner: &CanonicalSymbolId,
    slot: ComparisonDunderId,
) -> Result<Option<&'a CanonicalSymbolId>, String> {
    let name = magic_methods::comparison_as_str(slot);
    let mut candidates = module.trait_implementations.iter().filter(|implementation| {
        implementation.owner == *owner && standard_comparison_slot(&implementation.method, name)
    });
    let Some(first) = candidates.next() else {
        return Ok(None);
    };
    if candidates.any(|slot| slot.implementation != first.implementation) {
        return Err(format!("unsupported Body IR ambiguous native comparison slot {name}"));
    }
    Ok(Some(&first.implementation))
}

/// Retain equality when its source body lends or can copy the probe, plus the complete authored ordering surface.
fn comparison_symbols(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    owner: &Owner<'_>,
    witness: Option<&CanonicalSymbolId>,
    intrinsics: &[EnumDeclaration],
) -> Result<Vec<String>, String> {
    let Some(equality) = selected_slot(module, owner.identity, ComparisonDunderId::Eq)? else {
        return Ok(Vec::new());
    };
    if witness.is_some_and(|witness| witness != equality) {
        return Err("unsupported Body IR mismatched native equality witness".into());
    }
    let Some(symbol) = comparison_body(constructors, module, owner, equality, true, intrinsics)? else {
        return Ok(Vec::new());
    };
    let mut symbols = vec![symbol];
    if selected_slot(module, owner.identity, ComparisonDunderId::Lt)?.is_some() {
        for slot in ORDERING {
            let identity = selected_slot(module, owner.identity, slot)?
                .ok_or("unsupported Body IR missing native ordering slot")?;
            let symbol = comparison_body(constructors, module, owner, identity, false, intrinsics)?
                .ok_or("unsupported Body IR unavailable native ordering body")?;
            symbols.push(symbol);
        }
    }
    Ok(symbols)
}

/// Find the concrete source frame and validate the parameter ABI exactly as the frame and ordinary calls do.
fn comparison_body(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    owner: &Owner<'_>,
    identity: &CanonicalSymbolId,
    equality: bool,
    intrinsics: &[EnumDeclaration],
) -> Result<Option<String>, String> {
    let nominals = &module.nominal_declarations;
    let enums = &module.enum_declarations;
    for body in module
        .bodies
        .iter()
        .filter(|body| body.canonical.as_ref() == Some(identity))
    {
        let [receiver, operand] = body.params.as_slice() else {
            continue;
        };
        if !body.type_parameters.is_empty() || body.return_type != IncanType::Primitive(IncanPrimitiveType::Bool) {
            continue;
        }
        let parameter = |param| frame_parameter_type(constructors, nominals, enums, body, param, intrinsics, "");
        if parameter(receiver)? != owner.reference {
            continue;
        }
        let input = parameter(operand)?;
        if (input == owner.reference && equality) || (input == owner.value && owner.cloneable) {
            return Ok(Some(function_name(module, body)));
        }
        return Ok(None);
    }
    Ok(None)
}
