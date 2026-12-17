//! Rust trait implementations a source class fills with its own methods; rustc proves each implementation.

use incan_mir_plan_native::{
    EnumDeclaration, ErrorDiagnosticLayout, ModelDeclaration, NativeTraitAdoption, NativeTraitMethod,
};
use incan_semantics_core::body_ir::{BodyIrModule, LocalOrigin, NominalDeclaration};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

use crate::classes::function_name;
use crate::decls::library_item;
use crate::traits::is_lazy_method_body;
use crate::type_parameters::{Instance, request_instance};

/// Verify that the checked case owns the message frame and each selected upstream storage slot.
pub(crate) fn error_diagnostic_layout(
    module: &BodyIrModule,
    declaration: &NominalDeclaration,
) -> Result<Option<ErrorDiagnosticLayout>, String> {
    let Some(diagnostic) = &declaration.error_diagnostic else {
        return Ok(None);
    };
    let mut messages = module
        .bodies
        .iter()
        .filter(|body| body.canonical.as_ref() == Some(&diagnostic.message));
    let message = messages.next().ok_or("authored error has no checked message frame")?;
    if messages.next().is_some()
        || !message.type_parameters.is_empty()
        || message.params.len() != 1
        || !message
            .locals
            .first()
            .is_some_and(|local| matches!(local.origin, LocalOrigin::Receiver { mutable: false }))
    {
        return Err("unsupported authored error message frame".into());
    }
    let upstream_fields = diagnostic
        .upstream_fields
        .iter()
        .map(|field| {
            let slot = declaration
                .field_identities
                .iter()
                .position(|identity| identity == field)
                .ok_or("authored error upstream field is outside its layout")?;
            i64::try_from(slot).map_err(|_| "authored error upstream slot is out of range")
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(ErrorDiagnosticLayout {
        message: function_name(module, message),
        upstream_fields,
    }))
}

/// Schedule the lazy source methods called by native comparison and diagnostic implementations.
pub(crate) fn native_bridge_instances(
    context: &BodyIrModule,
    models: &[ModelDeclaration],
    enums: &[EnumDeclaration],
) -> Vec<Instance> {
    let bridge_bodies: std::collections::BTreeSet<&str> = models
        .iter()
        .flat_map(|model| {
            model.comparison_methods.iter().map(String::as_str).chain(
                model
                    .error_diagnostic
                    .iter()
                    .map(|diagnostic| diagnostic.message.as_str()),
            )
        })
        .chain(
            enums
                .iter()
                .flat_map(|item| item.comparison_methods.iter().map(String::as_str)),
        )
        .collect();
    let mut instances = Vec::new();
    for body in &context.bodies {
        if is_lazy_method_body(context, body) && bridge_bodies.contains(function_name(context, body).as_str()) {
            request_instance(&mut instances, body, Vec::new(), Vec::new(), false);
        }
    }
    instances
}

/// The Rust traits one class adopts, each with the planned method filling each trait method the class declares.
///
/// A class a linked Loaf declares, such as the project's shared library a test unit links, is that Loaf's compiled
/// item: the Loaf already implements its traits and its method bodies are linked calls, so it adopts nothing here, as
/// it plans no callable, iterator or comparison methods here either.
pub fn native_trait_adoptions(module: &BodyIrModule, owner: usize) -> Result<Vec<NativeTraitAdoption>, String> {
    let declaration = &module.nominal_declarations[owner];
    if !library_item(declaration).is_empty() {
        return Ok(Vec::new());
    }
    let mut adoptions = Vec::new();
    for adoption in &declaration.trait_adoptions {
        let SymbolOrigin::RustCrate(parts) = &adoption.trait_identity.origin else {
            continue;
        };
        let path = parts.join("::");
        let Some(slots) = &adoption.methods else {
            return Err("unsupported Body IR Rust trait adoption without its method slots".into());
        };
        let mut methods = Vec::new();
        for slot in slots {
            if let Some(function) = filling_function(module, &declaration.canonical, slot)? {
                methods.push(NativeTraitMethod {
                    name: slot.declaration_name.clone(),
                    function,
                });
            }
        }
        adoptions.push(NativeTraitAdoption { path, methods });
    }
    Ok(adoptions)
}

/// The planned function of the one concrete body filling this owner's slot; none keeps the trait's default.
fn filling_function(
    module: &BodyIrModule,
    owner: &CanonicalSymbolId,
    slot: &CanonicalSymbolId,
) -> Result<Option<String>, String> {
    for implementation in &module.trait_implementations {
        if implementation.owner != *owner || implementation.method != *slot {
            continue;
        }
        let mut selected = String::new();
        for body in &module.bodies {
            if body.canonical.as_ref() != Some(&implementation.implementation) {
                continue;
            }
            if !selected.is_empty() || !body.type_parameters.is_empty() {
                return Err("unsupported Body IR ambiguous or generic Rust trait method".into());
            }
            selected = function_name(module, body);
        }
        if selected.is_empty() {
            return Err("unsupported Body IR Rust trait method without its body".into());
        }
        return Ok(Some(selected));
    }
    Ok(None)
}
