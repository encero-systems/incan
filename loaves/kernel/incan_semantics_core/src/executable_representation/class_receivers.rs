//! Governed frames selected only when another unit inherits a class's receiver members.

use std::collections::{BTreeMap, BTreeSet};

use crate::body_ir::{Body, BodyIrModule, LoafCallable, LocalOrigin};
use crate::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace};

use super::{AdmittedDeclaration, ExecutableDeclaration, PublishedBodyRange, publication, surface_build::owned_by};

/// The exact checked receiver frames one public class lets a downstream class instantiate. Private helpers travel
/// under their original identities so the inherited bodies can reach them without widening the package API.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClassReceiverBodies {
    /// The public class that authorizes access to these governed bodies.
    pub owner: CanonicalSymbolId,
    /// Checked bodies that retain the declaring receiver and original member identities.
    pub bodies: Vec<Body>,
    /// Provider-linked call selections used from within the inherited bodies.
    pub callables: Vec<LoafCallable>,
}

impl ClassReceiverBodies {
    /// Validate the bundle's authority before the resolver makes any contained body available to lowering.
    pub(super) fn identity(&self) -> Option<&CanonicalSymbolId> {
        (self.owner.kind == SemanticSourceTargetKind::Class
            && self.bodies.iter().all(|body| declares_receiver(&self.owner, body))
            && super::valid_native_calls(&self.callables))
        .then_some(&self.owner)
    }
}

/// Checked source receiver members of a class, addressed in the one callable body inventory.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClassReceiverMembers {
    /// Class whose checked inheritance edge grants access to the members.
    pub owner: CanonicalSymbolId,
    /// Exact member identities and independently authenticated body ranges.
    pub members: BTreeMap<CanonicalSymbolId, PublishedBodyRange>,
    /// Native call selections retained by the member projections.
    pub callables: Vec<LoafCallable>,
}

impl ClassReceiverMembers {
    /// Validate the scope of the catalog before any member range can be read.
    pub(super) fn identity(&self) -> Option<&CanonicalSymbolId> {
        (self.owner.kind == SemanticSourceTargetKind::Class
            && self.members.keys().all(|member| declares_member(&self.owner, member))
            && super::valid_native_calls(&self.callables))
        .then_some(&self.owner)
    }

    /// Validate the checked receiver of a decoded member against the class that grants its use.
    pub fn admits(&self, body: &Body) -> bool {
        declares_receiver(&self.owner, body)
    }
}

/// The receiver fragments and their producer-only per-method facts; neither repeats executable bodies.
pub(super) type ReceiverProjection = (
    BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    BTreeMap<CanonicalSymbolId, super::ExecutableDeclarationFacts>,
);

/// Project the class's receiver members with the same checked publication audit as other caller-instantiable bodies.
/// A compiled declaration frame does not authorize reconstruction when its original body cannot be projected. An
/// ancestor of another package has its receiver members in that package's own section.
pub(super) fn project_receivers(
    modules: &[BodyIrModule],
    library: &str,
    public: &BTreeSet<CanonicalSymbolId>,
    candidates: &BTreeSet<CanonicalSymbolId>,
    unrepresentable: &BTreeSet<CanonicalSymbolId>,
) -> Result<ReceiverProjection, super::ExecutableRepresentationError> {
    let parents: BTreeMap<_, _> = modules
        .iter()
        .flat_map(|module| &module.nominal_declarations)
        .filter(|layout| layout.canonical.kind == SemanticSourceTargetKind::Class)
        .map(|layout| {
            (
                &layout.canonical,
                layout.class_inheritance.as_ref().map(|edge| &edge.parent),
            )
        })
        .collect();
    let mut reachable = BTreeSet::new();
    for mut owner in public.iter().filter(|identity| parents.contains_key(identity)) {
        while reachable.insert(owner) {
            let Some(parent) = parents.get(owner).copied().flatten() else {
                break;
            };
            owner = parent;
        }
    }
    let mut admitted = BTreeMap::new();
    let mut body_facts = BTreeMap::new();
    for module in modules {
        let native_callables = module.loaf_callables.iter().collect::<Vec<_>>();
        for owner in &module.nominal_declarations {
            if !reachable.contains(&owner.canonical) || !owned_by(&owner.canonical, library) {
                continue;
            }
            let mut collected = ClassReceiverBodies {
                owner: owner.canonical.clone(),
                bodies: Vec::new(),
                callables: Vec::new(),
            };
            let mut requirements = BTreeSet::from([owner.canonical.clone()]);
            for source in module
                .bodies
                .iter()
                .filter(|body| declares_receiver(&owner.canonical, body))
            {
                let Some(identity) = &source.canonical else { continue };
                if unrepresentable.contains(identity) {
                    continue;
                }
                let Ok((mut projected, required)) =
                    publication::project_callable(source, module, library, candidates, &native_callables, &mut None)
                else {
                    continue;
                };
                if !matches!(
                    &projected,
                    ExecutableDeclaration::Body(_) | ExecutableDeclaration::NativeBody { .. }
                ) {
                    continue;
                }
                let body_digest = super::surface_facts::declaration_digest(&mut projected)?;
                body_facts.insert(
                    identity.clone(),
                    super::ExecutableDeclarationFacts {
                        requirements: required.clone(),
                        body_digest,
                    },
                );
                match projected {
                    ExecutableDeclaration::Body(body) => collected.bodies.push(*body),
                    ExecutableDeclaration::NativeBody { body, callables } => {
                        collected.bodies.push(*body);
                        for callable in callables {
                            if !collected.callables.contains(&callable) {
                                collected.callables.push(callable);
                            }
                        }
                    }
                    _ => continue,
                }
                requirements.extend(required);
            }
            let receiver_members: BTreeSet<_> = collected
                .bodies
                .iter()
                .filter_map(|body| body.canonical.as_ref())
                .collect();
            requirements.retain(|identity| !receiver_members.contains(identity));
            let identity = owner.canonical.clone();
            admitted.insert(
                identity.clone(),
                AdmittedDeclaration {
                    declaration: ExecutableDeclaration::ClassReceiverBodies(collected),
                    requirements,
                },
            );
        }
    }
    Ok((admitted, body_facts))
}

/// A getter or instance method is in the physical declaration of the owner whose receiver its frame takes.
pub(super) fn declares_receiver(owner: &CanonicalSymbolId, body: &Body) -> bool {
    body.locals
        .first()
        .is_some_and(|local| matches!(local.origin, LocalOrigin::Receiver { .. }))
        && body
            .canonical
            .as_ref()
            .is_some_and(|identity| declares_member(owner, identity))
}

/// Check the physical provenance of a member without reading its implementation.
fn declares_member(owner: &CanonicalSymbolId, identity: &CanonicalSymbolId) -> bool {
    matches!(
        identity.kind,
        SemanticSourceTargetKind::Method | SemanticSourceTargetKind::Property
    ) && identity.namespace == SymbolNamespace::Member
        && identity.scope_discriminant.is_none()
        && identity.origin == owner.origin
        && owner.declaration_span.start <= identity.declaration_span.start
        && identity.declaration_span.end <= owner.declaration_span.end
}
