//! Native callable forwarding selected from complete checked standard adoptions.

use incan_lang::lang::callables;
use incan_mir_plan_native::{EnumDeclaration, PlanType};
use incan_semantics_core::body_ir::{BodyIrModule, callable_slot_owner};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};

use crate::classes::{frame_type, function_name, parameter_local_index};
use crate::decls::library_item;
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::plan_index;
use crate::trait_links::contains;

/// Require a canonical callable adoption and the checked ABI of its selected source method.
pub fn callable_methods(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    owner: usize,
    native_names: &[String],
    intrinsics: &[EnumDeclaration],
    unions: &[IncanType],
) -> Result<(String, Vec<PlanType>), String> {
    let declaration = &module.nominal_declarations[owner];
    if !native_names.contains(&declaration.name) || !library_item(declaration).is_empty() {
        return Ok((String::new(), Vec::new()));
    }
    let mut selected = None;
    for adoption in &declaration.trait_adoptions {
        if !standard_callable(&adoption.trait_identity) {
            continue;
        }
        let [IncanType::Function { params, return_type }] = adoption.arguments.as_slice() else {
            return Err("invalid Body IR native callable signature".into());
        };
        if selected.is_some() {
            return Err("ambiguous Body IR native callable adoption".into());
        }
        let Some([slot]) = adoption.methods.as_deref() else {
            return Err("invalid Body IR native callable slot count".into());
        };
        if callable_slot_owner(slot).as_ref() != Some(&adoption.trait_identity) {
            return Err("invalid Body IR native callable slot identity".into());
        }
        selected = Some((slot, params, return_type.as_ref()));
    }
    let Some((slot, params, result)) = selected else {
        return Ok((String::new(), Vec::new()));
    };
    let nominals = &module.nominal_declarations;
    let enums = &module.enum_declarations;
    let mut signature = Vec::with_capacity(params.len() + 1);
    for argument in params.iter().map(|parameter| &parameter.ty).chain([result]) {
        if !owned_type(argument) {
            return Err("unsupported Body IR borrowed or open native callable argument".into());
        }
        signature.push(native_source_type(
            constructors,
            nominals,
            enums,
            unions,
            argument,
            intrinsics,
            "",
        )?);
    }
    for implementation in &module.trait_implementations {
        if implementation.owner != declaration.canonical
            || &implementation.method != slot
            || &implementation.implementation == slot
        {
            continue;
        }
        for body in &module.bodies {
            if body.canonical.as_ref() != Some(&implementation.implementation)
                || !body.type_parameters.is_empty()
                || body.params.len() != signature.len()
            {
                continue;
            }
            let receiver = &body.locals[parameter_local_index(body, 0)];
            if frame_type(constructors, nominals, enums, receiver, intrinsics, "")?
                != PlanType::ModelRef(plan_index(owner), declaration.name.clone())
            {
                continue;
            }
            for (position, expected) in signature.iter().take(params.len()).enumerate() {
                let value = &body.locals[parameter_local_index(body, position + 1)];
                if frame_type(constructors, nominals, enums, value, intrinsics, "")? != *expected {
                    return Err("invalid Body IR native callable source input".into());
                }
            }
            let actual = native_source_type(
                constructors,
                nominals,
                enums,
                unions,
                &body.return_type,
                intrinsics,
                "",
            )?;
            if signature.last() != Some(&actual) {
                return Err("invalid Body IR native callable source result".into());
            }
            return Ok((function_name(module, body), signature));
        }
    }
    Err("unsupported Body IR unavailable native callable source body".into())
}

/// Only the artifact-backed standard declaration grants this native protocol, including through aliases.
fn standard_callable(identity: &CanonicalSymbolId) -> bool {
    if identity.kind != SemanticSourceTargetKind::Trait || identity.declaration_name != callables::NAME {
        return false;
    }
    match &identity.origin {
        SymbolOrigin::Package { library, module_path } => {
            library == callables::PACKAGE
                && module_path
                    .iter()
                    .map(String::as_str)
                    .eq(callables::MODULE_PATH[1..].iter().copied())
        }
        _ => false,
    }
}

/// Borrowed or open callback arguments need a separately represented lifetime contract and remain refused.
fn owned_type(ty: &IncanType) -> bool {
    match ty {
        IncanType::Ref(_) | IncanType::RefMut(_) | IncanType::TypeVar(_) | IncanType::SelfType | IncanType::Unknown => {
            false
        }
        IncanType::Generic { args, .. } => args.iter().all(owned_type),
        IncanType::Tuple(elements) => elements.iter().all(owned_type),
        _ => true,
    }
}
