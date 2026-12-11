//! Lend selected Loaf callables from their original published implementation ranges.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use incan_frontend::executable_resolution::{PublishedCallableFiles, PublishedCallableLease, PublishedCallableRanges};
use incan_frontend::loaf_index::LoafIndex;
use incan_lowering::{BodyExecution, NamespaceBodyDemand, NamespaceExecutableSource, RecordedLayouts};
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault, DefaultComputation};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use internal_models_native::namespace_nominal_records::NominalFrameFacts;
use serde::{Deserialize, Serialize};

/// Published implementation handles aligned with one dependency module's declaration projection.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct NativeLoafReceipt(BTreeMap<CanonicalSymbolId, (CompilerNodeId, PublishedCallableLease)>);

impl NativeLoafReceipt {
    /// Keep a dependency's original checked implementation addresses when the worker releases its bodies.
    pub(super) fn take(
        module: &mut BodyIrModule,
        published: &mut PublishedCallableRanges,
    ) -> Result<Option<Self>, String> {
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
        if members.is_empty() {
            return Ok(None);
        }
        for (frame, _) in module.executable_roles_mut() {
            frame.block.stmts = Vec::new();
            frame.scopes = Vec::new();
            frame.panic_facts = Vec::new();
        }
        Ok(Some(Self(members)))
    }

    /// Attach the exact publication to its transferred checked layout, without loading body bytes.
    pub(super) fn install(
        self,
        module: &BodyIrModule,
        nominals: Vec<NominalFrameFacts>,
        loaves: &Arc<LoafIndex>,
        files: &Arc<Mutex<PublishedCallableFiles>>,
        recorded: &mut RecordedLayouts,
    ) -> Result<(), String> {
        if self.0.len() != module.executable_roles().count()
            || module
                .executable_roles()
                .any(|(frame, role)| role != CheckedBodyRole::Callable || self.select(frame).is_none())
        {
            return Err("selected Loaf implementation addresses differ from their checked declarations".into());
        }
        recorded.install_dependency_frames(
            module.module_id.path(),
            nominals,
            Arc::new(PublishedExecutables {
                receipt: self,
                loaves: Arc::clone(loaves),
                files: Arc::clone(files),
                templates: Mutex::default(),
            }),
        )
    }

    /// Resolve a checked frame only at its matching canonical owner and original direct-call anchor.
    fn select<'a>(&'a self, frame: &'a Body) -> Option<(&'a CanonicalSymbolId, &'a PublishedCallableLease)> {
        let member = frame.canonical.as_ref()?;
        let (direct, lease) = self.0.get(member)?;
        (*direct == frame.direct_call_id).then_some((member, lease))
    }
}

/// A checked dependency's bodies and caches, owned by its native readers for the current invocation.
#[derive(Debug)]
struct PublishedExecutables {
    receipt: NativeLoafReceipt,
    loaves: Arc<LoafIndex>,
    files: Arc<Mutex<PublishedCallableFiles>>,
    templates: Mutex<BTreeMap<CanonicalSymbolId, Result<BodyExecution, String>>>,
}

impl NamespaceExecutableSource for PublishedExecutables {
    /// Authorize only ordinary callable roles recorded in the existing selected Loaf.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        Ok(role == CheckedBodyRole::Callable && self.receipt.select(frame).is_some())
    }

    /// Use the original Loaf implementation bytes for the demanded frame while preserving prepared signatures.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let (member, lease) = self
            .receipt
            .select(frame)
            .ok_or("selected Loaf frame has no implementation address")?;
        let read = || {
            self.files
                .lock()
                .map_err(|why| why.to_string())?
                .take(&self.loaves, member, lease)
                .map(BodyExecution::from)
        };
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
