//! The ordinary compiled declarations of inherited members on an exported class.

use std::collections::{BTreeMap, BTreeSet};

use crate::body_ir::{Body, BodyIrModule, LocalOrigin, NominalDeclaration, class_callable_identity};
use crate::{CanonicalSymbolId, CompilerNodeId, IncanType, canonical_module_identity};

use super::{AdmittedDeclaration, DeclarationCoverage, ExecutableDeclaration, publication};

/// Publish one declaration-only ABI frame per inherited implementation on a concrete class. The original source
/// identity still selects receiver templates. Its compiled Parent item retains the Parent signature.
pub(super) fn project_class_callables(
    modules: &[BodyIrModule],
    library: &str,
    candidates: &BTreeSet<CanonicalSymbolId>,
    admitted: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    coverage: &mut BTreeMap<CanonicalSymbolId, DeclarationCoverage>,
) {
    let layouts = modules.iter().flat_map(|module| &module.nominal_declarations);
    for owner in layouts.filter(|owner| owner.class_inheritance.is_some()) {
        let Some(edge) = &owner.class_inheritance else { continue };
        let Some(mut nominal) = admitted.remove(&owner.canonical) else {
            continue;
        };
        let mut published = BTreeSet::new();
        for entry in &edge.methods {
            let identity = class_callable_identity(&owner.canonical, &entry.implementation);
            if identity == entry.implementation || !published.insert(identity.clone()) {
                continue;
            }
            let source = modules
                .iter()
                .find_map(|module| source_member(module, &entry.implementation).map(|body| (module, body)));
            let Some((module, body)) = source else { continue };
            let Ok((mut declaration, requirements)) =
                publication::project_compiled_frame(body, module, library, candidates)
            else {
                continue;
            };
            let ExecutableDeclaration::CompiledCallableFrame { frame, .. } = &mut declaration else {
                continue;
            };
            if !retarget_frame(frame, owner, &identity) {
                continue;
            }
            nominal.requirements.insert(identity.clone());
            coverage.insert(
                identity.clone(),
                DeclarationCoverage::Uncovered(super::CoverageReason::RequiredDeclarationUnavailable),
            );
            admitted.insert(
                identity,
                AdmittedDeclaration {
                    declaration,
                    requirements,
                },
            );
        }
        admitted.insert(owner.canonical.clone(), nominal);
    }
}

/// Find the original checked receiver declaration, including the selected template of another compiled provider.
fn source_member<'a>(module: &'a BodyIrModule, identity: &CanonicalSymbolId) -> Option<&'a Body> {
    module
        .bodies
        .iter()
        .chain(module.inherited_receiver_bodies.iter().map(std::sync::Arc::as_ref))
        .find(|body| {
            body.canonical.as_ref() == Some(identity)
                && body.type_parameters.is_empty()
                && body
                    .locals
                    .first()
                    .is_some_and(|local| matches!(local.origin, LocalOrigin::Receiver { .. }))
        })
}

/// Project the compiled specialization's receiver and frame identity without republishing its executable statements.
fn retarget_frame(frame: &mut Body, owner: &NominalDeclaration, identity: &CanonicalSymbolId) -> bool {
    if !owner.type_parameters.is_empty() {
        return false;
    }
    let Some(module) = canonical_module_identity(identity) else {
        return false;
    };
    let Some(parameter) = frame.params.first_mut() else {
        return false;
    };
    let Some(local) = frame.locals.get_mut(parameter.local.index()) else {
        return false;
    };
    let carrier = owner.carrier_name();
    let ty = IncanType::Named(carrier.clone());
    local.ty = ty.clone();
    parameter.ty = ty;
    std::sync::Arc::make_mut(&mut frame.named_type_identities)
        .make_mut()
        .insert(carrier, owner.canonical.clone());
    let declaration = CompilerNodeId::declaration_at(&module, identity.declaration_span);
    frame.decl_id = declaration.clone();
    frame.direct_call_id = declaration;
    frame.canonical = Some(identity.clone());
    frame.span = identity.declaration_span;
    if let Some(profile) = &mut frame.checked_input_profile {
        profile.owner = identity.clone();
    }
    true
}
