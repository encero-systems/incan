//! Request-owned executable payloads of already admitted editable namespaces.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use incan_frontend::checker_records::{
    GraphBodyRecords, NamespaceDeclarationUse, NamespacePlanningError, NamespacePlanningSource,
    NamespaceReceiverDemand, NamespaceReceiverRow,
};
use incan_frontend::parsed_module::ParsedModule;
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::executable_representation::visit_executable_namespace_scopes;

use crate::diagnostics::CliDiagnosticFailure;
use crate::typecheck::receiver_inheritance::ReceiverDeclaration;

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
    },
}

impl NamespaceBody {
    /// Select a source in the request-scoped graph without opening its executable frame.
    pub(super) fn selected(source: String, targets: Option<Arc<dyn NamespacePlanningSource>>) -> Self {
        Self::Selected {
            source,
            targets,
            loaded: Arc::default(),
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
    fn receiver_declaration(
        &self,
        demand: NamespaceReceiverDemand<'_>,
    ) -> Result<Option<Arc<NamespaceReceiverRow>>, CliDiagnosticFailure> {
        let Self::Selected {
            source,
            targets: Some(planning),
            ..
        } = self
        else {
            return Ok(None);
        };
        planning
            .read_receiver_declaration(demand)
            .map_err(|why| preparation_refusal(source, &why))
    }

    /// Transfer the authored declarations and keep an unopened exact executable handle for the native planner.
    fn into_planning(
        self,
        records: &Arc<GraphBodyRecords>,
        selected: &HashSet<&CanonicalSymbolId>,
    ) -> Result<RetainedNamespace, CliDiagnosticFailure> {
        let Self::Selected {
            source,
            targets: Some(planning),
            ..
        } = self
        else {
            return self.for_lowering(records);
        };
        let call_targets = planning
            .read_targets()
            .map_err(|why| preparation_refusal(&source, &why))?;
        let mut body = read_declarations(
            planning.as_ref(),
            &source,
            NamespaceDeclarationUse::NativePreparation(selected),
        )?;
        let mut scope_count = 0;
        visit_executable_namespace_scopes(&mut body, |_| scope_count += 1);
        Ok(RetainedNamespace {
            body: Arc::new(body),
            call_targets: Some(call_targets),
            executable: Some(DeferredNamespace { source, scope_count }),
        })
    }
}

/// Read a declaration projection without turning a malformed selected companion into a cold source rebuild.
fn read_declarations(
    planning: &dyn NamespacePlanningSource,
    source: &str,
    demand: NamespaceDeclarationUse<'_>,
) -> Result<BodyIrModule, CliDiagnosticFailure> {
    planning
        .read_declarations(demand)
        .map_err(|why| preparation_refusal(source, &why))
}

/// Keep preparation refusals attached to the authenticated source identity.
fn preparation_refusal(source: &str, why: &NamespacePlanningError) -> CliDiagnosticFailure {
    super::namespace_body_refusal(format!("graph namespace `{source}` planning companion refused: {why}"))
}

/// The request's checked source selection whose indexed executable is opened later by the native planner.
#[derive(Debug)]
pub struct DeferredNamespace {
    source: String,
    scope_count: usize,
}

impl DeferredNamespace {
    /// Name the project-relative source under the same graph snapshot that admitted its declarations.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Count all published scope attachments, including embedded bodies, before native layout placement moves owners.
    pub fn scope_count(&self) -> usize {
        self.scope_count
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
    /// Whether native preparation can observe a selected declaration companion.
    pub(super) fn has_planning(&self) -> bool {
        self.entries
            .values()
            .any(|entry| matches!(entry, NamespaceBody::Selected { targets: Some(_), .. }))
    }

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
    pub(super) fn declarations(
        &self,
        path: &Path,
        demand: NamespaceReceiverDemand<'_>,
    ) -> Result<Option<ReceiverDeclaration<'_>>, CliDiagnosticFailure> {
        let Some(namespace) = self.entries.get(path) else {
            return Ok(None);
        };
        if matches!(namespace, NamespaceBody::Selected { targets: Some(_), .. }) {
            namespace
                .receiver_declaration(demand)
                .map(|row| row.map(ReceiverDeclaration::Restored))
        } else {
            namespace
                .open(&self.records)
                .map(|body| Some(ReceiverDeclaration::Resident(body)))
        }
    }

    /// Transfer the selected native planning inventory in collected-module order.
    pub(super) fn take_planning_modules(
        &mut self,
        modules: &[ParsedModule],
        selected: &HashSet<&CanonicalSymbolId>,
    ) -> Result<Vec<Option<RetainedNamespace>>, CliDiagnosticFailure> {
        modules
            .iter()
            .map(|module| {
                self.entries
                    .remove(&module.file_path)
                    .map(|entry| entry.into_planning(&self.records, selected))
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

    use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
    use incan_frontend::checker_records::{
        GraphBodyRecord, GraphBodyRecordSource, GraphNamespaceRecord, NamespaceDeclarationUse, NamespacePlanningError,
        NamespacePlanningSource, NamespacePreparationRecord, NamespaceReceiverDemand, NamespaceReceiverRow,
        RecordAdapterFault,
    };
    use incan_frontend::typechecker::TypeChecker;
    use incan_frontend::typechecker::executable_frames::{
        ExecutableItemAddress, ExecutableScopeRecords, encode_namespace_plan_roster, open_namespace_plan_roster,
    };
    use incan_semantics_core::CanonicalSymbolId;
    use incan_semantics_core::body_ir::{BodyIrModule, native_enum_declaration};

    use super::{Arc, GraphBodyRecords, HashSet, NamespaceBodies, NamespaceBody};

    /// Count executable address lookups without supplying either selected body.
    #[derive(Debug, Default)]
    struct MissingFrames(AtomicUsize);

    /// Fixture with a declaration roster and a distinct executable address.
    #[derive(Debug, Default)]
    struct DeclarationReader {
        reads: AtomicUsize,
        preparation: NamespacePreparationRecord,
        roster: Vec<u8>,
        /// The roster's items by digest.
        items: std::collections::HashMap<String, Arc<[u8]>>,
    }

    impl NamespacePlanningSource for DeclarationReader {
        /// These empty declaration modules do not import a callable.
        fn read_targets(&self) -> Result<Arc<[CanonicalSymbolId]>, NamespacePlanningError> {
            Ok(Arc::default())
        }

        /// Count the declaration reads independently of executable address lookups.
        fn read_declarations(
            &self,
            demand: NamespaceDeclarationUse<'_>,
        ) -> Result<BodyIrModule, NamespacePlanningError> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            let items = self.items.clone();
            let supply = Arc::new(move |addresses: &[ExecutableItemAddress]| {
                addresses
                    .iter()
                    .map(|address| {
                        items
                            .get(&address.digest)
                            .cloned()
                            .ok_or_else(|| format!("missing roster item {}", address.digest))
                    })
                    .collect()
            });
            open_namespace_plan_roster(&self.roster, "main.incn", supply, demand, |_, _, _| {
                Err(NamespacePlanningError::Projection(
                    "the scalar fixture has no external nominal scope".into(),
                ))
            })
        }

        /// The fixture checks native preparation and has no receiver selector to answer.
        fn read_receiver_declaration(
            &self,
            _: NamespaceReceiverDemand<'_>,
        ) -> Result<Option<Arc<NamespaceReceiverRow>>, NamespacePlanningError> {
            Ok(None)
        }

        /// The fixture's empty namespace has no checked requirements.
        fn read_preparation(&self) -> Result<&NamespacePreparationRecord, NamespacePlanningError> {
            Ok(&self.preparation)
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
        let source = "def seed() -> int:\n    return 17\n\npub static VALUE: int = seed()\n";
        let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let ast = incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let path = vec!["main".into()];
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(path.clone()));
        checker.check_program(&ast).map_err(|errors| format!("{errors:?}"))?;
        let mut checked = build_body_ir_module(
            &ast,
            &path,
            checker.type_info(),
            &BodyIrContext {
                modules: ContextModules::default(),
                provider_operations: &ProviderOperationCatalog::new(),
                registry_package: None,
                library_package: None,
                include_inline_tests: false,
                stored_callable_contracts: None,
            },
        );
        let layout = native_enum_declaration("fixture::Choice", Vec::new(), vec![("A".into(), Vec::new())])
            .ok_or("missing fixture Rust enum identity")?;
        checked.enum_declarations.push(layout);
        let scopes = ExecutableScopeRecords::pack("main.incn", &mut checked, None)?;
        let roster = encode_namespace_plan_roster("main.incn", &mut checked, &scopes, &[], None)?;
        let items = roster
            .items
            .iter()
            .map(|bytes| {
                use sha2::Digest;
                (hex::encode(sha2::Sha256::digest(bytes)), Arc::from(bytes.as_slice()))
            })
            .collect();
        let declarations = Arc::new(DeclarationReader {
            roster: roster.directory,
            items,
            ..DeclarationReader::default()
        });
        let namespace = NamespaceBody::selected("main.incn".into(), Some(declarations.clone()));
        let mut prepared = namespace
            .into_planning(&records, &HashSet::new())
            .map_err(|error| error.render_human())?;
        assert_eq!(declarations.reads.load(Ordering::Relaxed), 1);
        assert_eq!(reader.0.load(Ordering::Relaxed), 0);
        let executable = prepared.executable.ok_or("selected executable address was lost")?;
        assert_eq!(executable.source(), "main.incn");
        let body = Arc::get_mut(&mut prepared.body).ok_or("planning did not transfer sole custody of the roster")?;
        assert!(body.enum_declarations.pop().is_some());
        assert_eq!(body.module_id.path(), "main");
        assert!(body.static_declarations.pop().is_some());
        // The layout and the computed initializer each own a scope alongside the function.
        assert_eq!(scopes.slots.len(), 3);
        assert_eq!(executable.scope_count(), scopes.slots.len());
        assert_eq!(reader.0.load(Ordering::Relaxed), 0);
        Ok(())
    }
}
