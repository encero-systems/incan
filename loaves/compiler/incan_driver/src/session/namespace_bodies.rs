//! Request-owned executable payloads of already admitted editable namespaces.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use incan_frontend::checker_records::{GraphBodyRecords, NamespaceCallTargets};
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
        targets: Option<Arc<dyn NamespaceCallTargets>>,
        loaded: Arc<OnceLock<Result<Arc<BodyIrModule>, CliDiagnosticFailure>>>,
    },
}

impl NamespaceBody {
    /// Select a source in the request-scoped graph without opening its executable frame.
    pub(super) fn selected(source: String, targets: Option<Arc<dyn NamespaceCallTargets>>) -> Self {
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
        })
    }
}

/// One verified executable payload and the prepared facts for its imported call rebinding.
pub(crate) struct RetainedNamespace {
    /// The exact authored namespace body selected in the request.
    pub(crate) body: Arc<BodyIrModule>,
    /// The independent canonical call roster supplied by the selected companion.
    pub(crate) call_targets: Option<Arc<[CanonicalSymbolId]>>,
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

    /// Open a single selected source for a checked fact whose existing reader needs executable Body IR.
    pub(super) fn open(&self, path: &Path) -> Result<Option<&BodyIrModule>, CliDiagnosticFailure> {
        self.entries
            .get(path)
            .map(|entry| entry.open(&self.records).map(Arc::as_ref))
            .transpose()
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
        GraphBodyRecord, GraphBodyRecordSource, GraphNamespaceRecord, RecordAdapterFault,
    };

    use super::{Arc, GraphBodyRecords, NamespaceBodies, NamespaceBody};

    /// Count executable address lookups without supplying either selected body.
    #[derive(Debug, Default)]
    struct MissingFrames(AtomicUsize);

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
}
