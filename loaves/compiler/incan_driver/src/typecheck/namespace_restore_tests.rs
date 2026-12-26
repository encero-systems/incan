//! A reused namespace that cannot be restored is checked again from its source instead of failing the check.

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use incan_frontend::checker_records::{
    GraphBodyRecord, GraphBodyRecordSource, GraphBodyRecords, GraphNamespaceAdmission, GraphNamespaceHeader,
    GraphNamespaceInterface, GraphNamespaceRecord, RecordAdapterFault,
};
use incan_frontend::library_publication::ModulePublication;
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::typechecker::{ModuleDependencyInterface, TypeCheckInfo};
use incan_semantics_core::CanonicalSymbolId;

use crate::modules::collect_modules_detailed_with_session;
use crate::modules::source_surface_tests::unit;
use crate::session::{CompilationSession, RustFactsSetup};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The stored namespace of the offered module, whose restore refuses as an overloaded package path that resolves
/// ambiguously does.
#[derive(Debug, Default)]
struct Unrestorable {
    attempts: AtomicUsize,
}

impl Unrestorable {
    /// Count one restore attempt and refuse it.
    fn refuse<T>(&self) -> Result<T, String> {
        self.attempts.fetch_add(1, Ordering::Relaxed);
        Err("a package path names more than one declaration".into())
    }
}

impl GraphNamespaceInterface for Unrestorable {
    fn belongs_to(&self, _: &str, _: &[String]) -> bool {
        // The records offer it for the one module they name.
        true
    }

    fn restore(&self, _: &Arc<LoafIndex>) -> Result<(), String> {
        self.refuse()
    }

    fn installable(&self, _: &Arc<LoafIndex>) -> Result<Arc<ModuleDependencyInterface>, String> {
        self.refuse()
    }

    fn publication(&self, _: &Arc<LoafIndex>) -> Result<Option<Arc<ModulePublication>>, String> {
        self.refuse()
    }

    fn publication_type_info(&self, _: &Arc<LoafIndex>) -> Result<Option<Arc<TypeCheckInfo>>, String> {
        self.refuse()
    }

    fn lowering_member_owners(&self, _: &Arc<LoafIndex>) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        self.refuse()
    }
}

/// Records that offer only the header of the module whose file the last field names, as an unchanged module is
/// offered after an edit elsewhere, with the lowering inputs its kept bodies were lowered with.
#[derive(Debug)]
struct OfferedHeader(
    Arc<Unrestorable>,
    Arc<[(incan_semantics_core::CompilerNodeId, String)]>,
    &'static str,
);

impl GraphBodyRecordSource for OfferedHeader {
    fn read(&self, _: &str) -> Result<Option<GraphBodyRecord>, RecordAdapterFault> {
        Ok(None)
    }

    fn read_namespace(&self, _: &str) -> Result<Option<GraphNamespaceRecord>, RecordAdapterFault> {
        Ok(None)
    }

    fn read_namespace_header(&self, source: &str) -> Result<Option<GraphNamespaceAdmission>, RecordAdapterFault> {
        if !source.ends_with(self.2) {
            return Ok(None);
        }
        Ok(Some(Arc::new(GraphNamespaceHeader {
            source: source.to_owned(),
            call_reads: Arc::default(),
            stored_callable_evidence: Arc::default(),
            warnings: Arc::default(),
            interface: Arc::clone(&self.0) as Arc<dyn GraphNamespaceInterface>,
            package_roots: Arc::default(),
            package_paths: Arc::default(),
            resolved_rows: Default::default(),
            lowering_inputs: Arc::clone(&self.1),
            planning: None,
        })))
    }
}

/// `helper` is checked and reads `base`, whose stored namespace cannot be restored: `base` is checked again from its
/// source, and the program checks without an error.
#[test]
fn a_reused_namespace_that_cannot_be_restored_is_checked_again() -> TestResult {
    let root = tempfile::tempdir()?;
    let directory = root.path().join("src");
    fs::create_dir_all(&directory)?;
    for (name, source) in [
        (
            "main.incn",
            "from helper import total\n\ndef main() -> int:\n    return total()\n",
        ),
        (
            "helper.incn",
            "from base import Base\n\npub def total() -> int:\n    return Base(value=1).value\n",
        ),
        ("base.incn", "pub model Base:\n    pub value: int\n"),
    ] {
        fs::write(directory.join(name), source)?;
    }
    let unit = unit(root.path())?;
    let rust = RustFactsSetup {
        caches: Vec::new(),
        local_headers: None,
    };
    let mut session = CompilationSession::for_checked_metadata(&unit, &rust).map_err(|error| error.message)?;
    let base = Arc::new(Unrestorable::default());
    session.set_graph_body_records(GraphBodyRecords::from_source(Arc::new(OfferedHeader(
        Arc::clone(&base),
        Arc::default(),
        "base.incn",
    ))));
    let modules =
        collect_modules_detailed_with_session(unit.source.clone(), &session).map_err(|error| error.render_human())?;
    let errors = match session.analyze_unit(&modules, None, &mut |_, _| {}) {
        Ok(_) => Vec::new(),
        Err(failure) => failure
            .diagnostics
            .iter()
            .map(|error| error.error.message.clone())
            .collect(),
    };
    assert_eq!(errors, Vec::<String>::new());
    assert_eq!(
        base.attempts.load(Ordering::Relaxed),
        1,
        "the stored namespace was not restored once"
    );
    Ok(())
}

/// The entry module `main` is kept with lowering inputs, and no checked module imports it: checking opens nothing of
/// its stored namespace. Lowering restores what it reads when it reads it.
#[test]
fn a_reused_namespace_no_checked_module_reads_is_not_restored_by_checking() -> TestResult {
    let root = tempfile::tempdir()?;
    let directory = root.path().join("src");
    fs::create_dir_all(&directory)?;
    for (name, source) in [
        (
            "main.incn",
            "from base import Base\n\ndef main() -> int:\n    return Base(value=1).value\n",
        ),
        ("base.incn", "pub model Base:\n    pub value: int\n"),
    ] {
        fs::write(directory.join(name), source)?;
    }
    let unit = unit(root.path())?;
    let rust = RustFactsSetup {
        caches: Vec::new(),
        local_headers: None,
    };
    let mut session = CompilationSession::for_checked_metadata(&unit, &rust).map_err(|error| error.message)?;
    let base = Arc::new(Unrestorable::default());
    let lowered = vec![(
        incan_semantics_core::CompilerNodeId::declaration_span("main", 0, 1),
        "witness".to_owned(),
    )];
    session.set_graph_body_records(GraphBodyRecords::from_source(Arc::new(OfferedHeader(
        Arc::clone(&base),
        lowered.into(),
        "main.incn",
    ))));
    let modules =
        collect_modules_detailed_with_session(unit.source.clone(), &session).map_err(|error| error.render_human())?;
    if let Err(failure) = session.analyze_unit(&modules, None, &mut |_, _| {}) {
        let messages = failure.diagnostics.iter().map(|error| error.error.message.clone());
        return Err(messages.collect::<Vec<_>>().join("; ").into());
    }
    assert_eq!(
        base.attempts.load(Ordering::Relaxed),
        0,
        "checking restored a namespace no checked module reads"
    );
    Ok(())
}
