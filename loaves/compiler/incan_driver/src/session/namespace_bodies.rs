//! Request-owned executable payloads of already admitted editable namespaces.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use incan_frontend::checker_records::{GraphBodyRecords, NamespaceDeclarationUse, NamespacePlanningSource};
use incan_frontend::parsed_module::ParsedModule;
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::BodyIrModule;

use crate::diagnostics::CliDiagnosticFailure;

/// One selected namespace. Owning a selected address does not open its executable payload.
#[derive(Clone, Debug)]
pub(super) enum NamespaceBody {
    /// The compiler already received the body during admission.
    Ready(Arc<BodyIrModule>),
    /// The selected header names an executable frame that may be needed later.
    Selected {
        source: String,
        targets: Option<Arc<dyn NamespacePlanningSource>>,
        loaded: Arc<OnceLock<Result<Arc<BodyIrModule>, CliDiagnosticFailure>>>,
        declarations: Arc<OnceLock<Result<BodyIrModule, CliDiagnosticFailure>>>,
    },
}

impl NamespaceBody {
    /// Select a source in the request-scoped graph without opening its executable frame.
    pub(super) fn selected(source: String, targets: Option<Arc<dyn NamespacePlanningSource>>) -> Self {
        Self::Selected {
            source,
            targets,
            loaded: Arc::default(),
            declarations: Arc::default(),
        }
    }

    /// Borrow the exact checked body, sharing its first result across request consumers.
    fn open(&self, records: &GraphBodyRecords) -> Result<&Arc<BodyIrModule>, CliDiagnosticFailure> {
        match self {
            Self::Ready(body) => Ok(body),
            Self::Selected { source, loaded, .. } => loaded
                .get_or_init(|| super::admitted_namespace_body(records, source).map(|record| Arc::new(record.body_ir)))
                .as_ref()
                .map_err(Clone::clone),
        }
    }

    /// Resolve the imported call roster separately from the executable payload it can later relocate.
    fn for_lowering(&self, records: &GraphBodyRecords) -> Result<RetainedNamespace, CliDiagnosticFailure> {
        let call_targets = match self {
            Self::Selected {
                source,
                targets: Some(targets),
                ..
            } => Some(targets.read_targets().map_err(|why| {
                super::namespace_body_refusal(format!("graph namespace `{source}` planning companion refused: {why}"))
            })?),
            _ => None,
        };
        Ok(RetainedNamespace {
            body: Arc::clone(self.open(records)?),
            call_targets,
            executable: None,
        })
    }

    /// Lend the declaration projection when the reader is supplied by the selected planning companion.
    fn declarations(&self) -> Result<Option<&BodyIrModule>, CliDiagnosticFailure> {
        let Self::Selected {
            source,
            targets: Some(planning),
            declarations,
            ..
        } = self
        else {
            return Ok(None);
        };
        declarations
            .get_or_init(|| read_declarations(planning.as_ref(), source, NamespaceDeclarationUse::ReceiverInheritance))
            .as_ref()
            .map(Some)
            .map_err(Clone::clone)
    }

    /// Transfer the authored declarations and keep an unopened exact executable handle for the native planner.
    fn into_planning(
        self,
        records: &Arc<GraphBodyRecords>,
        source_import: bool,
    ) -> Result<RetainedNamespace, CliDiagnosticFailure> {
        let Self::Selected {
            source,
            targets: Some(planning),
            declarations,
            ..
        } = self
        else {
            return self.for_lowering(records);
        };
        let call_targets = planning
            .read_targets()
            .map_err(|why| preparation_refusal(&source, &why))?;
        let body = if source_import || declarations.get().is_some() {
            match Arc::try_unwrap(declarations) {
                Ok(declarations) => declarations.into_inner().unwrap_or_else(|| {
                    read_declarations(planning.as_ref(), &source, NamespaceDeclarationUse::SourceImports)
                }),
                Err(declarations) => declarations
                    .get_or_init(|| {
                        read_declarations(planning.as_ref(), &source, NamespaceDeclarationUse::SourceImports)
                    })
                    .clone(),
            }
        } else {
            planning
                .read_plan_roster()
                .map_err(|why| preparation_refusal(&source, &why))
        }?;
        Ok(RetainedNamespace {
            body: Arc::new(body),
            call_targets: Some(call_targets),
            executable: Some(DeferredNamespace {
                source,
                records: Arc::clone(records),
                body: OnceLock::new(),
            }),
        })
    }
}

/// Read a declaration projection without turning a malformed selected companion into a cold source rebuild.
fn read_declarations(
    planning: &dyn NamespacePlanningSource,
    source: &str,
    demand: NamespaceDeclarationUse,
) -> Result<BodyIrModule, CliDiagnosticFailure> {
    planning
        .read_declarations(demand)
        .map_err(|why| preparation_refusal(source, &why))
}

/// Keep preparation refusals attached to the authenticated source identity.
fn preparation_refusal(source: &str, why: &str) -> CliDiagnosticFailure {
    super::namespace_body_refusal(format!("graph namespace `{source}` planning companion refused: {why}"))
}

/// The request's exact executable selection, opened and authenticated at most once.
#[derive(Debug)]
pub struct DeferredNamespace {
    source: String,
    records: Arc<GraphBodyRecords>,
    body: OnceLock<Result<BodyIrModule, CliDiagnosticFailure>>,
}

impl DeferredNamespace {
    /// Lend the authored executable only when a consumer names a fresh frame it needs to lower.
    pub fn demand(&self, reason: &str, owner: &str) -> Result<&BodyIrModule, CliDiagnosticFailure> {
        self.body
            .get_or_init(|| {
                let _span = tracing::trace_span!(
                    target: "incan::invocation", "incan_driver::demand_namespace_body",
                    module = self.source.as_str(), reason, owner,
                )
                .entered();
                super::admitted_namespace_body(&self.records, &self.source).map(|record| record.body_ir)
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl Drop for DeferredNamespace {
    /// Return the original decoded value to resident retention after all lowering borrowers release it.
    fn drop(&mut self) {
        if let Some(Ok(mut module)) = self.body.take() {
            self.records.retain_namespace(&self.source, &mut module);
        }
    }
}

/// One verified declaration or executable contribution, with authority for its imported call locators.
pub(crate) struct RetainedNamespace {
    /// The exact authored namespace body selected in the request.
    pub(crate) body: Arc<BodyIrModule>,
    /// The independent canonical call roster supplied by the selected companion.
    pub(crate) call_targets: Option<Arc<[CanonicalSymbolId]>>,
    /// The exact payload to open only at an executable lowering consumer.
    pub(crate) executable: Option<DeferredNamespace>,
}

/// The request's admitted source roster and its reader for exact executable frames.
#[derive(Clone, Debug)]
pub(super) struct NamespaceBodies {
    /// Admitted source paths and the exact frame authorized for each.
    pub(super) entries: BTreeMap<PathBuf, NamespaceBody>,
    /// The immutable graph view selected for this request.
    pub(super) records: Arc<GraphBodyRecords>,
}

impl NamespaceBodies {
    /// Whether checking admitted this source from the pinned graph selection.
    pub(super) fn contains(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
    }

    /// Lend the preparation reader without opening the namespace's executable frame.
    pub(super) fn planning(&self, path: &Path) -> Option<&Arc<dyn NamespacePlanningSource>> {
        match self.entries.get(path)? {
            NamespaceBody::Selected { targets, .. } => targets.as_ref(),
            NamespaceBody::Ready(_) => None,
        }
    }

    /// Open a single selected source for a checked fact whose existing reader needs executable Body IR.
    pub(super) fn open(&self, path: &Path) -> Result<Option<&BodyIrModule>, CliDiagnosticFailure> {
        self.entries
            .get(path)
            .map(|entry| entry.open(&self.records).map(Arc::as_ref))
            .transpose()
    }

    /// Lend declarations to inheritance checks without opening independently selected executable statements.
    pub(super) fn declarations(&self, path: &Path) -> Result<Option<&BodyIrModule>, CliDiagnosticFailure> {
        let Some(namespace) = self.entries.get(path) else {
            return Ok(None);
        };
        match namespace.declarations()? {
            Some(declarations) => Ok(Some(declarations)),
            None => namespace.open(&self.records).map(Arc::as_ref).map(Some),
        }
    }

    /// Transfer the selected native planning inventory in collected-module order.
    pub(super) fn take_planning_modules(
        &mut self,
        modules: &[ParsedModule],
        imports: &crate::modules::SourceModuleImports,
    ) -> Result<Vec<Option<RetainedNamespace>>, CliDiagnosticFailure> {
        let restored: Vec<_> = modules.iter().map(|module| self.contains(&module.file_path)).collect();
        let (_, source_imports) = imports.checker_dependencies(&restored);
        modules
            .iter()
            .zip(source_imports)
            .map(|(module, source_import)| {
                self.entries
                    .remove(&module.file_path)
                    .map(|entry| entry.into_planning(&self.records, source_import.is_some()))
                    .transpose()
            })
            .collect()
    }

    /// Supply the selected bodies to the current native preparation boundary in collected-module order.
    pub(super) fn read_admitted_namespace_bodies(
        &self,
        modules: &[ParsedModule],
    ) -> Result<Vec<Option<RetainedNamespace>>, CliDiagnosticFailure> {
        let _span = tracing::trace_span!(
            target: "incan::invocation",
            "incan_driver::read_admitted_namespace_bodies",
            modules = self.entries.len(),
        )
        .entered();
        modules
            .iter()
            .map(|module| {
                self.entries
                    .get(&module.file_path)
                    .map(|entry| entry.for_lowering(&self.records))
                    .transpose()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use incan_frontend::checker_records::{
        GraphBodyRecord, GraphBodyRecordSource, GraphNamespaceRecord, NamespaceDeclarationUse, NamespacePlanningSource,
        NamespacePreparationRecord, RecordAdapterFault,
    };
    use incan_semantics_core::{CanonicalSymbolId, body_ir::BodyIrModule};

    use super::{Arc, GraphBodyRecords, NamespaceBodies, NamespaceBody};

    /// Count executable address lookups without supplying either selected body.
    #[derive(Debug, Default)]
    struct MissingFrames(AtomicUsize);

    /// Fixture with a declaration roster and a distinct executable address.
    #[derive(Debug, Default)]
    struct DeclarationReader(AtomicUsize, NamespacePreparationRecord);

    impl NamespacePlanningSource for DeclarationReader {
        /// These empty declaration modules do not import a callable.
        fn read_targets(&self) -> Result<Arc<[CanonicalSymbolId]>, String> {
            Ok(Arc::default())
        }

        /// Count the declaration reads independently of executable address lookups.
        fn read_declarations(&self, _demand: NamespaceDeclarationUse) -> Result<BodyIrModule, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(BodyIrModule::declarations_only("main".into()))
        }

        /// Supply the empty planner inventory independently of signature and executable requests.
        fn read_plan_roster(&self) -> Result<BodyIrModule, String> {
            Ok(BodyIrModule::declarations_only("main".into()))
        }

        /// The fixture's empty namespace has no checked requirements.
        fn read_preparation(&self) -> Result<&NamespacePreparationRecord, String> {
            Ok(&self.1)
        }
    }

    impl GraphBodyRecordSource for MissingFrames {
        /// These requests have no per-owner Body IR.
        fn read(&self, _identity: &str) -> Result<Option<GraphBodyRecord>, RecordAdapterFault> {
            Ok(None)
        }

        /// Record the one request that actually opens a missing namespace frame.
        fn read_namespace(&self, _source: &str) -> Result<Option<GraphNamespaceRecord>, RecordAdapterFault> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(None)
        }
    }

    /// An admitted source is visible before a body read, and a refused exact frame is never retried in that request.
    #[test]
    fn admitted_namespace_reads_only_the_requested_frame() {
        let reader = Arc::new(MissingFrames::default());
        let namespaces = NamespaceBodies {
            records: Arc::new(GraphBodyRecords::from_source(reader.clone())),
            entries: ["main.incn", "peer.incn"]
                .into_iter()
                .map(|source| (source.into(), NamespaceBody::selected(source.into(), None)))
                .collect(),
        };
        assert!(namespaces.contains(Path::new("main.incn")));
        assert!(namespaces.contains(Path::new("peer.incn")));
        assert_eq!(reader.0.load(Ordering::Relaxed), 0);
        assert!(namespaces.open(Path::new("main.incn")).is_err());
        assert!(namespaces.open(Path::new("main.incn")).is_err());
        assert_eq!(reader.0.load(Ordering::Relaxed), 1);
    }

    /// Receiver validation and native preparation share declarations before a Plan miss opens the executable.
    #[test]
    fn admitted_declarations_leave_the_executable_unopened() -> Result<(), String> {
        let reader = Arc::new(MissingFrames::default());
        let records = Arc::new(GraphBodyRecords::from_source(reader.clone()));
        let declarations = Arc::new(DeclarationReader::default());
        let namespace = NamespaceBody::selected("main.incn".into(), Some(declarations.clone()));
        let module = namespace
            .declarations()
            .map_err(|error| error.render_human())?
            .ok_or("namespace declarations are absent")?;
        assert_eq!(module.module_id.path(), "main");
        let prepared = namespace
            .into_planning(&records, true)
            .map_err(|error| error.render_human())?;
        assert_eq!(declarations.0.load(Ordering::Relaxed), 1);
        assert_eq!(reader.0.load(Ordering::Relaxed), 0);
        let executable = prepared.executable.ok_or("selected executable address was lost")?;
        assert!(executable.demand("ordinary Plan miss", "fixture").is_err());
        assert!(executable.demand("new generic instance", "fixture").is_err());
        assert_eq!(reader.0.load(Ordering::Relaxed), 1);
        Ok(())
    }
}
