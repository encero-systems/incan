//! Lend selected Loaf callables from their original published implementation ranges.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::native_checked_ranges::CheckedRanges;
use incan_frontend::executable_resolution::{PublishedCallableFiles, PublishedCallableLease, PublishedCallableRanges};
use incan_frontend::loaf_index::LoafIndex;
use incan_lowering::{
    BodyExecution, CheckedExecutableIdentity, NamespaceBodyDemand, NamespaceExecutableSource, RecordedLayouts,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault, DefaultComputation, LoafCallable};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use internal_models_native::namespace_nominal_records::NominalFrameFacts;
use serde::{Deserialize, Serialize};

/// Published implementation handles aligned with one dependency module's declaration projection.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct NativeLoafReceipt(BTreeMap<CanonicalSymbolId, PublishedMember>);

/// One published callable range and the checked addresses of the roles it contains.
#[derive(Debug, Serialize, Deserialize)]
struct PublishedMember {
    roles: BTreeMap<CheckedBodyRole, CompilerNodeId>,
    lease: PublishedCallableLease,
}

type ResidentBodies = BTreeMap<CanonicalSymbolId, BTreeMap<CheckedBodyRole, BodyExecution>>;

/// Attach checked Loaf implementations already resident in the process that owns rustc.
///
/// The unit has already joined every module's checked callables into its entry module, so each dependency's frames are
/// projected against the entry's inventory.
pub(super) fn install_resident_loaf_receipts(
    program: &mut super::CheckedProgram,
    recorded: &mut RecordedLayouts,
) -> Result<BTreeMap<String, Arc<NativeLoafReceipt>>, String> {
    let published = &mut program.dependencies.checked_callables;
    let (dependencies, own) = program.modules.split_at_mut(program.own);
    let callables = program
        .entry
        .checked_sub(program.own)
        .and_then(|entry| own.get(entry))
        .map(|entry| entry.loaf_callables.as_slice())
        .ok_or("selected Body IR entry is missing")?;
    let mut receipts = BTreeMap::new();
    for module in dependencies {
        if let Some(selected) = NativeLoafReceipt::install_resident(module, callables, published, recorded)? {
            receipts.insert(module.module_id.path().to_owned(), selected);
        }
    }
    Ok(receipts)
}

impl NativeLoafReceipt {
    /// Name the package authorities whose checked implementations may request an instance product.
    pub(super) fn packages(&self) -> impl Iterator<Item = &str> {
        self.0.keys().filter_map(|member| match &member.origin {
            incan_semantics_core::SymbolOrigin::Package { library, .. } => Some(library.as_str()),
            _ => None,
        })
    }

    /// Select every body from its existing Loaf implementation authority before touching executable storage.
    fn select_members(module: &BodyIrModule, published: &mut PublishedCallableRanges) -> Result<Option<Self>, String> {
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
        Ok((!members.is_empty()).then_some(Self(members)))
    }

    /// Move the implementations already decoded during checking into their native owner without reopening a range.
    pub(super) fn install_resident(
        module: &mut BodyIrModule,
        callables: &[LoafCallable],
        published: &mut PublishedCallableRanges,
        recorded: &mut RecordedLayouts,
    ) -> Result<Option<Arc<Self>>, String> {
        let Some(receipt) = Self::select_members(module, published)? else {
            return Ok(None);
        };
        let nominals = incan_lowering::namespace_nominal_frames(module, callables);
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
        let receipt = Arc::new(receipt);
        Arc::clone(&receipt).install(module, nominals, PublishedInput::Resident(Mutex::new(bodies)), recorded)?;
        Ok(Some(receipt))
    }

    /// Reopen the same selected implementation authority in a fresh native process.
    pub(super) fn install_fresh(
        self,
        module: &BodyIrModule,
        nominals: Vec<NominalFrameFacts>,
        loaves: &LoafIndex,
        files: &Arc<Mutex<PublishedCallableFiles>>,
        recorded: &mut RecordedLayouts,
    ) -> Result<(), String> {
        {
            let mut selected = files.lock().map_err(|why| why.to_string())?;
            for member in self.0.values() {
                selected.admit(loaves, &member.lease)?;
            }
        }
        Arc::new(self).install(module, nominals, PublishedInput::Archive(Arc::clone(files)), recorded)
    }

    /// Contribute the exact selected Loaf extents to the deferred worker's range inventory.
    pub(super) fn stage(&self, loaves: &LoafIndex, ranges: &mut CheckedRanges) -> Result<(), String> {
        for member in self.0.values() {
            let (path, range) = member.lease.transport_range(loaves)?;
            ranges.add(path, range.offset, range.length, range.digest)?;
        }
        Ok(())
    }

    /// Attach the already selected dependency implementation directory under its governed range reader.
    pub(super) fn install_prepared(
        self,
        owner: &str,
        nominals: Vec<NominalFrameFacts>,
        segments: &Path,
        recorded: &mut RecordedLayouts,
    ) -> Result<(), String> {
        Arc::new(self).bind(
            owner,
            nominals,
            PublishedInput::Transferred(segments.to_owned()),
            recorded,
        )
    }

    /// Attach the exact publication to its checked declaration roster without opening any implementation.
    fn install(
        self: Arc<Self>,
        module: &BodyIrModule,
        nominals: Vec<NominalFrameFacts>,
        input: PublishedInput,
        recorded: &mut RecordedLayouts,
    ) -> Result<(), String> {
        if self.0.values().map(|member| member.roles.len()).sum::<usize>() != module.executable_roles().count()
            || module
                .executable_roles()
                .any(|(frame, role)| self.select(frame, role).is_none())
        {
            return Err("selected Loaf implementation addresses differ from their checked declarations".into());
        }
        self.bind(module.module_id.path(), nominals, input, recorded)
    }

    /// Share the positioned dependency directory and leave every executable unopened.
    fn bind(
        self: Arc<Self>,
        owner: &str,
        nominals: Vec<NominalFrameFacts>,
        input: PublishedInput,
        recorded: &mut RecordedLayouts,
    ) -> Result<(), String> {
        recorded.install_dependency_frames(
            owner,
            nominals,
            Arc::new(PublishedExecutables {
                receipt: self,
                input,
                opened: Mutex::default(),
                templates: Mutex::default(),
            }),
        )
    }

    /// Resolve a checked frame only at its matching canonical owner and original direct-call anchor.
    fn select<'a>(
        &'a self,
        frame: &Body,
        role: CheckedBodyRole,
    ) -> Option<(&'a CanonicalSymbolId, &'a PublishedMember)> {
        let (identity, member) = self.0.get_key_value(frame.canonical.as_ref()?)?;
        (member.roles.get(&role)? == &frame.direct_call_id).then_some((identity, member))
    }
}

/// A checked dependency's bodies and caches, owned by its native readers for the current invocation.
#[derive(Debug)]
struct PublishedExecutables {
    receipt: Arc<NativeLoafReceipt>,
    input: PublishedInput,
    opened: Mutex<ResidentBodies>,
    templates: Mutex<PublishedTemplates>,
}

/// Each reusable implementation is held under both its canonical declaration and its checked role.
type PublishedTemplates = BTreeMap<CanonicalSymbolId, BTreeMap<CheckedBodyRole, Result<BodyExecution, String>>>;

/// One checked implementation is already resident or opens from its original immutable address.
#[derive(Debug)]
enum PublishedInput {
    Resident(Mutex<ResidentBodies>),
    Archive(Arc<Mutex<PublishedCallableFiles>>),
    Transferred(PathBuf),
}

impl PublishedExecutables {
    /// Move one role out of the selected extent, opening a grouped publication at most once.
    fn take(
        &self,
        identity: &CanonicalSymbolId,
        member: &PublishedMember,
        role: CheckedBodyRole,
    ) -> Result<BodyExecution, String> {
        let mut bodies = match &self.input {
            PublishedInput::Resident(bodies) => bodies.lock(),
            _ => self.opened.lock(),
        }
        .map_err(|why| why.to_string())?;
        let take_role = |roles: &mut BTreeMap<_, _>| {
            roles.remove(&role).ok_or_else(|| {
                format!(
                    "Loaf implementation role {role:?} was already claimed: {}",
                    identity.render_compact()
                )
            })
        };
        if let Some(roles) = bodies.get_mut(identity) {
            return take_role(roles);
        }
        let selected = match &self.input {
            PublishedInput::Resident(_) => return Err("resident Loaf implementation was not admitted".into()),
            PublishedInput::Archive(files) => files
                .lock()
                .map_err(|why| why.to_string())?
                .take(identity, &member.lease)?,
            PublishedInput::Transferred(segments) => member.lease.read_transferred(segments, identity)?,
        };
        if selected.len() != member.roles.len()
            || selected.iter().any(|(role, body)| {
                body.canonical.as_ref() != Some(identity) || member.roles.get(role) != Some(&body.direct_call_id)
            })
        {
            return Err("published Loaf implementation differs from its admitted declaration roles".into());
        }
        let roles = bodies.entry(identity.clone()).or_insert_with(|| {
            selected
                .into_iter()
                .map(|(role, body)| (role, BodyExecution::from(body)))
                .collect()
        });
        take_role(roles)
    }
}

impl NamespaceExecutableSource for PublishedExecutables {
    /// Authorize the checked role included in the existing selected Loaf range.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        Ok(self.receipt.select(frame, role).is_some())
    }

    /// A live and reopened implementation supply the same independent manifest and range identity.
    fn identity<'a>(&'a self, frame: &Body) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        self.identity_for_role(frame, CheckedBodyRole::Callable)
    }

    /// Use the same admitted publication digest for every selected role in that extent.
    fn identity_for_role<'a>(
        &'a self,
        frame: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        Ok(self.receipt.select(frame, role).map(|(_, member)| {
            let (manifest, implementation) = member.lease.identity();
            CheckedExecutableIdentity::Loaf {
                manifest,
                implementation,
            }
        }))
    }

    /// Use the original Loaf implementation bytes for the demanded frame while preserving prepared signatures.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let role = demand.role();
        let (identity, member) = self
            .receipt
            .select(frame, role)
            .ok_or("selected Loaf frame has no implementation address")?;
        let read = || self.take(identity, member, role);
        let executable = if demand.shares_template(frame) {
            let mut templates = self.templates.lock().map_err(|why| why.to_string())?;
            if let Some(template) = templates.get(identity).and_then(|roles| roles.get(&role)) {
                template.clone()?
            } else {
                templates
                    .entry(identity.clone())
                    .or_default()
                    .entry(role)
                    .or_insert_with(read)
                    .clone()?
            }
        } else {
            read()?
        };
        Ok(executable.rejoin(frame, false))
    }

    /// Source defaults already belong to the independently transferred declaration.
    fn source_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        match frame.params.get(slot).map(|param| &param.default) {
            Some(CallableParamDefault::Source(default)) => Ok(Cow::Borrowed(default)),
            _ => Err("retained Loaf frame has no source default".into()),
        }
    }
}
