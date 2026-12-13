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
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault, DefaultComputation};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use internal_models_native::namespace_nominal_records::NominalFrameFacts;
use serde::{Deserialize, Serialize};

/// Published implementation handles aligned with one dependency module's declaration projection.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct NativeLoafReceipt(BTreeMap<CanonicalSymbolId, (CompilerNodeId, PublishedCallableLease)>);

impl NativeLoafReceipt {
    /// Name the package authorities whose checked implementations may request an instance product.
    pub(super) fn packages(&self) -> impl Iterator<Item = &str> {
        self.0.keys().filter_map(|member| match &member.origin {
            incan_semantics_core::SymbolOrigin::Package { library, .. } => Some(library.as_str()),
            _ => None,
        })
    }

    /// Keep a dependency's original checked implementation addresses when the worker releases its bodies.
    pub(super) fn take(
        module: &mut BodyIrModule,
        published: &mut PublishedCallableRanges,
    ) -> Result<Option<Self>, String> {
        let receipt = Self::select_members(module, published)?;
        for (frame, _) in module.executable_roles_mut() {
            frame.block.stmts = Vec::new();
            frame.scopes = Vec::new();
            frame.panic_facts = Vec::new();
        }
        Ok(receipt)
    }

    /// Select every body from its existing Loaf implementation authority before touching executable storage.
    fn select_members(module: &BodyIrModule, published: &mut PublishedCallableRanges) -> Result<Option<Self>, String> {
        let mut members = BTreeMap::new();
        for (frame, role) in module.executable_roles() {
            let member = frame
                .canonical
                .as_ref()
                .ok_or("linked checked body has no canonical owner")?;
            if role != CheckedBodyRole::Callable {
                return Err(format!(
                    "checked Loaf body requires a published lease for {role:?}: {}",
                    member.render_compact()
                ));
            }
            let lease = published.take(member).ok_or_else(|| {
                format!(
                    "checked Loaf callable has no published implementation range: {}",
                    member.render_compact()
                )
            })?;
            if members
                .insert(member.clone(), (frame.direct_call_id.clone(), lease))
                .is_some()
            {
                return Err("multiple checked Loaf implementations have the same declaration".into());
            }
        }
        Ok((!members.is_empty()).then_some(Self(members)))
    }

    /// Move the implementations already decoded during checking into their native owner without reopening a range.
    pub(super) fn install_resident(
        module: &mut BodyIrModule,
        published: &mut PublishedCallableRanges,
        recorded: &mut RecordedLayouts,
    ) -> Result<Option<Arc<Self>>, String> {
        let Some(receipt) = Self::select_members(module, published)? else {
            return Ok(None);
        };
        let nominals = incan_lowering::namespace_nominal_frames(module);
        let bodies = module
            .executable_roles_mut()
            .filter_map(|(frame, _)| {
                let member = frame.canonical.clone()?;
                Some((member, BodyExecution::detach(frame)))
            })
            .collect();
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
            for (_, lease) in self.0.values() {
                selected.admit(loaves, lease)?;
            }
        }
        Arc::new(self).install(module, nominals, PublishedInput::Archive(Arc::clone(files)), recorded)
    }

    /// Contribute the exact selected Loaf extents to the deferred worker's range inventory.
    pub(super) fn stage(&self, loaves: &LoafIndex, ranges: &mut CheckedRanges) -> Result<(), String> {
        for (_, lease) in self.0.values() {
            let (path, range) = lease.transport_range(loaves)?;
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
        if self.0.len() != module.executable_roles().count()
            || module
                .executable_roles()
                .any(|(frame, role)| role != CheckedBodyRole::Callable || self.select(frame).is_none())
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
                templates: Mutex::default(),
            }),
        )
    }

    /// Resolve a checked frame only at its matching canonical owner and original direct-call anchor.
    fn select<'a>(&'a self, frame: &Body) -> Option<(&'a CanonicalSymbolId, &'a PublishedCallableLease)> {
        let (member, (direct, lease)) = self.0.get_key_value(frame.canonical.as_ref()?)?;
        (*direct == frame.direct_call_id).then_some((member, lease))
    }
}

/// A checked dependency's bodies and caches, owned by its native readers for the current invocation.
#[derive(Debug)]
struct PublishedExecutables {
    receipt: Arc<NativeLoafReceipt>,
    input: PublishedInput,
    templates: Mutex<BTreeMap<CanonicalSymbolId, Result<BodyExecution, String>>>,
}

/// One checked implementation is already resident or opens from its original immutable address.
#[derive(Debug)]
enum PublishedInput {
    Resident(Mutex<BTreeMap<CanonicalSymbolId, BodyExecution>>),
    Archive(Arc<Mutex<PublishedCallableFiles>>),
    Transferred(PathBuf),
}

impl PublishedInput {
    /// Move the resident body or read the same authenticated body in the fresh process.
    fn take(&self, member: &CanonicalSymbolId, lease: &PublishedCallableLease) -> Result<BodyExecution, String> {
        match self {
            Self::Resident(bodies) => bodies
                .lock()
                .map_err(|why| why.to_string())?
                .remove(member)
                .ok_or_else(|| format!("resident Loaf body was already claimed: {}", member.render_compact())),
            Self::Archive(files) => files
                .lock()
                .map_err(|why| why.to_string())?
                .take(member, lease)
                .map(BodyExecution::from),
            Self::Transferred(segments) => lease.read_transferred(segments, member).map(BodyExecution::from),
        }
    }
}

impl NamespaceExecutableSource for PublishedExecutables {
    /// Authorize only ordinary callable roles recorded in the existing selected Loaf.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        Ok(role == CheckedBodyRole::Callable && self.receipt.select(frame).is_some())
    }

    /// A live and reopened implementation supply the same independent manifest and range identity.
    fn identity<'a>(&'a self, frame: &Body) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        Ok(self.receipt.select(frame).map(|(_, lease)| {
            let (manifest, implementation) = lease.identity();
            CheckedExecutableIdentity::Loaf {
                manifest,
                implementation,
            }
        }))
    }

    /// Use the original Loaf implementation bytes for the demanded frame while preserving prepared signatures.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let (member, lease) = self
            .receipt
            .select(frame)
            .ok_or("selected Loaf frame has no implementation address")?;
        let read = || self.input.take(member, lease);
        let executable = if demand.shares_template(frame) {
            let mut templates = self.templates.lock().map_err(|why| why.to_string())?;
            if let Some(selected) = templates.get(member) {
                selected.clone()?
            } else {
                templates.entry(member.clone()).or_insert_with(read).clone()?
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
