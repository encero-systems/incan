//! Give the checked Loaf callables that a unit selects to its native lowering, under their published identities.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use incan_frontend::executable_resolution::{PublishedCallableLease, PublishedCallableRanges};
use incan_lowering::{
    BodyCustody, BodyReaders, CheckedExecutableIdentity, NamespaceBodyDemand, NamespaceExecutableSource,
    RecordedLayouts, ResidentExecutables,
};
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{Body, BodyIrModule, DefaultComputation};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use internal_models_native::namespace_nominal_records::NominalFrameFacts;

/// Attach the checked Loaf implementations that checking already decoded.
pub(super) fn install_resident_loaf_receipts(
    program: &mut super::CheckedProgram,
    recorded: &mut RecordedLayouts,
) -> Result<(), String> {
    let published = &mut program.dependencies.checked_callables;
    for module in &mut program.modules[..program.own] {
        if let Some((nominals, executables)) = PublishedExecutables::detach(module, published)? {
            recorded.install_dependency_frames(module.module_id.path(), nominals, Arc::new(executables))?;
        }
    }
    Ok(())
}

/// A checked dependency's bodies, each callable under the publication that supplied it.
#[derive(Debug)]
struct PublishedExecutables {
    leases: BTreeMap<CanonicalSymbolId, PublishedCallableLease>,
    bodies: ResidentExecutables,
}

impl PublishedExecutables {
    /// Move the module's implementations into their native owner, each under the publication that supplied it, and
    /// return the nominal facts that their declarations keep.
    fn detach(
        module: &mut BodyIrModule,
        published: &mut PublishedCallableRanges,
    ) -> Result<Option<(Vec<NominalFrameFacts>, Self)>, String> {
        let mut leases = BTreeMap::new();
        for (frame, _) in module.executable_roles() {
            let callable = frame
                .canonical
                .as_ref()
                .ok_or("linked checked body has no canonical owner")?;
            if leases.contains_key(callable) {
                continue;
            }
            let lease = published.take(callable).ok_or_else(|| {
                format!(
                    "checked Loaf callable has no published implementation range: {}",
                    callable.render_compact()
                )
            })?;
            leases.insert(callable.clone(), lease);
        }
        if leases.is_empty() {
            return Ok(None);
        }
        let nominals = incan_lowering::namespace_nominal_frames(module);
        let bodies = ResidentExecutables::detach(module.executable_roles_mut(), BodyCustody::Lowering)?;
        Ok(Some((nominals, Self { leases, bodies })))
    }
}

impl NamespaceExecutableSource for PublishedExecutables {
    /// Authorize the checked role included in the existing selected Loaf range.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        self.bodies.includes(frame, role)
    }

    /// Name the implementation by the manifest and range that published it.
    fn identity<'a>(&'a self, frame: &Body) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        self.identity_for_role(frame, CheckedBodyRole::Callable)
    }

    /// Use the same admitted publication digest for every selected role in that extent.
    fn identity_for_role<'a>(
        &'a self,
        frame: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        if !self.bodies.includes(frame, role)? {
            return Ok(None);
        }
        let lease = frame.canonical.as_ref().and_then(|callable| self.leases.get(callable));
        Ok(lease.map(|lease| {
            let (manifest, implementation) = lease.identity();
            CheckedExecutableIdentity::Loaf {
                manifest,
                implementation,
            }
        }))
    }

    /// Count the readers of the range that published the implementation.
    fn count_readers(&self, frame: &Body, role: CheckedBodyRole, readers: BodyReaders) -> Result<(), String> {
        self.bodies.count_readers(frame, role, readers)
    }

    /// Use the original Loaf implementation for the demanded frame while preserving prepared signatures.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        self.bodies.demand(frame, demand)
    }

    /// Source defaults already belong to the retained declaration.
    fn source_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        self.bodies.source_default(frame, slot)
    }
}
