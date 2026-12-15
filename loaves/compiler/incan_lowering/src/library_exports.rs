//! Bind a compiled Loaf's checked declarations to their exact native items.

use incan_mir_plan_native::{GenericEnumDeclaration, GenericModelDeclaration, PlanExport};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{CanonicalSymbolId, IncanType, SymbolOrigin, encode_emitted_symbol};

use crate::classes::function_name;

/// Export every body and type a Loaf compiles at its crate root, under its checked stable identity.
///
/// A checked inherited receiver has its own compiled ABI identity. Other bodies emitted in several frames under
/// one identity have no single item. Generic nominal exports name their retained templates.
pub fn loaf_exports(
    context: &BodyIrModule,
    emitted: &[usize],
    declarations: &BodyIrModule,
    templates: &[GenericModelDeclaration],
    enum_templates: &[GenericEnumDeclaration],
) -> Vec<PlanExport> {
    let mut exports: Vec<PlanExport> = Vec::new();
    let mut ambiguous: Vec<String> = Vec::new();
    let derived_receivers: std::collections::BTreeMap<_, _> = context
        .nominal_declarations
        .iter()
        .filter(|owner| owner.class_inheritance.is_some() && owner.type_parameters.is_empty())
        .map(|owner| (owner.name.as_str(), owner))
        .collect();
    for position in emitted {
        let body = &context.bodies[*position];
        if let Some(identity) = &body.canonical
            && is_package_identity(identity)
        {
            let receiver = body.locals.first().and_then(|local| match (&local.origin, &local.ty) {
                (incan_semantics_core::body_ir::LocalOrigin::Receiver { .. }, IncanType::Named(name)) => {
                    derived_receivers.get(name.as_str())
                }
                _ => None,
            });
            let derived = receiver
                .map(|owner| incan_semantics_core::body_ir::class_callable_identity(&owner.canonical, identity));
            let Some(mut stable) = body.stable_callable_identity(receiver.map(|owner| &owner.canonical)) else {
                continue;
            };
            let declaration = derived.as_ref().unwrap_or(identity);
            stable.origin = declaration.origin.clone();
            let name = encode_emitted_symbol(&stable);
            if exports.iter().any(|export| export.name == name) {
                ambiguous.push(name);
            } else {
                exports.push(PlanExport {
                    name,
                    path: format!("crate::{}", function_name(context, body)),
                    declaration: Some(declaration.clone()),
                });
            }
        }
    }
    for declaration in &declarations.nominal_declarations {
        if !declaration.type_parameters.is_empty()
            && !templates.iter().any(|template| template.name == declaration.name)
        {
            continue;
        }
        if declaration.native_item.is_empty() && is_package_identity(&declaration.canonical) {
            if let Some(stable) = StableDeclarationId::from_canonical(&declaration.canonical, None, None) {
                exports.push(PlanExport {
                    name: encode_emitted_symbol(&stable),
                    path: format!("crate::{}", declaration.name),
                    declaration: Some(declaration.canonical.clone()),
                });
            }
        }
    }
    for declaration in &declarations.enum_declarations {
        if !declaration.type_parameters.is_empty()
            && !enum_templates
                .iter()
                .any(|template| template.name == declaration.carrier_name())
        {
            continue;
        }
        if declaration.native_item.is_empty() && is_package_identity(&declaration.canonical) {
            if let Some(stable) = StableDeclarationId::from_canonical(&declaration.canonical, None, None) {
                exports.push(PlanExport {
                    name: encode_emitted_symbol(&stable),
                    path: format!("crate::{}", declaration.name),
                    declaration: Some(declaration.canonical.clone()),
                });
            }
        }
    }
    exports
        .into_iter()
        .filter(|export| !ambiguous.contains(&export.name))
        .collect()
}

/// Whether a package declares `identity`, so a Loaf compiles it.
fn is_package_identity(identity: &CanonicalSymbolId) -> bool {
    matches!(identity.origin, SymbolOrigin::Package { .. })
}
