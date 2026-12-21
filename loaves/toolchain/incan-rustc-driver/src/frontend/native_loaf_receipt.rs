//! Give the checked Loaf callables that a unit selects to its native lowering, under their published identities.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use incan_frontend::executable_resolution::{PublishedCallableLease, PublishedCallableRanges};
use incan_lowering::{
    BodyExecution, CheckedExecutableIdentity, NamespaceBodyDemand, NamespaceExecutableSource, RecordedLayouts,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault, DefaultComputation};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use internal_models_native::namespace_nominal_records::NominalFrameFacts;

/// One published callable's identity and the checked addresses of the roles it contains.
#[derive(Debug)]
struct PublishedMember {
    roles: BTreeMap<CheckedBodyRole, CompilerNodeId>,
    lease: PublishedCallableLease,
}

type ResidentBodies = BTreeMap<CanonicalSymbolId, BTreeMap<CheckedBodyRole, BodyExecution>>;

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

/// A checked dependency's bodies and caches, owned by its native readers for the current invocation.
#[derive(Debug)]
struct PublishedExecutables {
    members: BTreeMap<CanonicalSymbolId, PublishedMember>,
    bodies: Mutex<ResidentBodies>,
    templates: Mutex<PublishedTemplates>,
}

/// Each reusable implementation is held under both its canonical declaration and its checked role.
type PublishedTemplates = BTreeMap<CanonicalSymbolId, BTreeMap<CheckedBodyRole, Result<BodyExecution, String>>>;

impl PublishedExecutables {
    /// Move the module's implementations into their native owner, each under the publication that supplied it, and
    /// return the nominal facts that their declarations keep.
    fn detach(
        module: &mut BodyIrModule,
        published: &mut PublishedCallableRanges,
    ) -> Result<Option<(Vec<NominalFrameFacts>, Self)>, String> {
        let mut members = BTreeMap::<_, PublishedMember>::new();
        for (frame, role) in module.executable_roles() {
            let member = frame
                .canonical
                .as_ref()
                .ok_or("linked checked body has no canonical owner")?;
            let anchor = frame.direct_call_id.clone();
            if let Some(selected) = members.get_mut(member) {
                if selected.roles.insert(role, anchor).is_some() {
                    return Err("multiple checked Loaf implementations have the same declaration role".into());
                }
                continue;
            }
            let lease = published.take(member).ok_or_else(|| {
                format!(
                    "checked Loaf callable has no published implementation range: {}",
                    member.render_compact()
                )
            })?;
            let roles = BTreeMap::from([(role, anchor)]);
            members.insert(member.clone(), PublishedMember { roles, lease });
        }
        if members.is_empty() {
            return Ok(None);
        }
        let nominals = incan_lowering::namespace_nominal_frames(module);
        let mut bodies = ResidentBodies::new();
        for (frame, role) in module.executable_roles_mut() {
            let member = frame
                .canonical
                .clone()
                .ok_or("linked checked body has no canonical owner")?;
            bodies
                .entry(member)
                .or_default()
                .insert(role, BodyExecution::detach(frame));
        }
        let executables = Self {
            members,
            bodies: Mutex::new(bodies),
            templates: Mutex::default(),
        };
        Ok(Some((nominals, executables)))
    }

    /// Resolve a checked frame only at its matching canonical owner and original direct-call anchor.
    fn select<'a>(
        &'a self,
        frame: &Body,
        role: CheckedBodyRole,
    ) -> Option<(&'a CanonicalSymbolId, &'a PublishedMember)> {
        let (identity, member) = self.members.get_key_value(frame.canonical.as_ref()?)?;
        (member.roles.get(&role)? == &frame.direct_call_id).then_some((identity, member))
    }

    /// Move one role out of its resident implementation.
    fn take(&self, identity: &CanonicalSymbolId, role: CheckedBodyRole) -> Result<BodyExecution, String> {
        self.bodies
            .lock()
            .map_err(|why| why.to_string())?
            .get_mut(identity)
            .and_then(|roles| roles.remove(&role))
            .ok_or_else(|| {
                format!(
                    "Loaf implementation role {role:?} was already claimed: {}",
                    identity.render_compact()
                )
            })
    }
}

impl NamespaceExecutableSource for PublishedExecutables {
    /// Authorize the checked role included in the existing selected Loaf range.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        Ok(self.select(frame, role).is_some())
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
        Ok(self.select(frame, role).map(|(_, member)| {
            let (manifest, implementation) = member.lease.identity();
            CheckedExecutableIdentity::Loaf {
                manifest,
                implementation,
            }
        }))
    }

    /// Use the original Loaf implementation for the demanded frame while preserving prepared signatures.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let role = demand.role();
        let (identity, _) = self
            .select(frame, role)
            .ok_or("selected Loaf frame has no implementation address")?;
        let executable = if demand.shares_template(frame) {
            let mut templates = self.templates.lock().map_err(|why| why.to_string())?;
            if let Some(template) = templates.get(identity).and_then(|roles| roles.get(&role)) {
                template.clone()?
            } else {
                templates
                    .entry(identity.clone())
                    .or_default()
                    .entry(role)
                    .or_insert_with(|| self.take(identity, role))
                    .clone()?
            }
        } else {
            self.take(identity, role)?
        };
        Ok(executable.rejoin(frame, false))
    }

    /// Source defaults already belong to the retained declaration.
    fn source_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        match frame.params.get(slot).map(|param| &param.default) {
            Some(CallableParamDefault::Source(default)) => Ok(Cow::Borrowed(default)),
            _ => Err("retained Loaf frame has no source default".into()),
        }
    }
}
