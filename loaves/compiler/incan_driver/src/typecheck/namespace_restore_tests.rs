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

    /// Refuse demanded projection through the same deliberately unrestoreable test interface.
    fn derive_publication(
        &self,
        _: &Arc<LoafIndex>,
        _: &incan_frontend::ast::Program,
        _: &str,
        _: Vec<String>,
        _: &[String],
    ) -> Result<Option<incan_frontend::typechecker::CheckedNamespaceInterface>, String> {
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
    Arc<dyn GraphNamespaceInterface>,
    Arc<[(incan_semantics_core::CompilerNodeId, String)]>,
    &'static str,
    incan_semantics_core::IncanPrimitiveType,
    Option<i64>,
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
            invalid_exit_status: self.4,
            source: source.to_owned(),
            call_reads: Arc::default(),
            stored_callable_evidence: Arc::default(),
            warnings: Arc::default(),
            interface: Arc::clone(&self.0),
            package_roots: Arc::default(),
            package_paths: Arc::default(),
            resolved_rows: Default::default(),
            lowering_inputs: Arc::clone(&self.1),
            planning: Some(Arc::new(EntryRows(self.3.clone()))),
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
        Arc::clone(&base) as Arc<dyn GraphNamespaceInterface>,
        Arc::default(),
        "base.incn",
        incan_semantics_core::IncanPrimitiveType::Int,
        None,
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
        Arc::clone(&base) as Arc<dyn GraphNamespaceInterface>,
        lowered.into(),
        "main.incn",
        incan_semantics_core::IncanPrimitiveType::Int,
        None,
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

/// An entry restored from an ordinary module's namespace is checked against the selected program's ABI, without
/// installing that namespace's declaration tables or rechecking its body. A prior source-module request accepts the
/// same ordinary signature and cannot change the later program request's contract.
#[test]
fn a_reused_entry_keeps_the_same_signature_diagnostic() -> TestResult {
    use incan_semantics_core::IncanPrimitiveType::{Int, Str};
    for (source, output, invalid, expected) in [
        (
            "def main() -> str:\n    return \"text\"\n",
            Str,
            None,
            "return None, int, Result[None, E] or Result[int, E]",
        ),
        (
            "def main() -> int:\n    return 4294967296\n",
            Int,
            Some(4294967296),
            "exit status 4294967296",
        ),
    ] {
        let root = tempfile::tempdir()?;
        let directory = root.path().join("src");
        fs::create_dir_all(&directory)?;
        fs::write(directory.join("main.incn"), source)?;
        let unit = unit(root.path())?;
        let rust = RustFactsSetup {
            caches: Vec::new(),
            local_headers: None,
        };
        let mut session = CompilationSession::for_checked_metadata(&unit, &rust).map_err(|error| error.message)?;
        let lowered = vec![(
            incan_semantics_core::CompilerNodeId::declaration_span("main", 0, 1),
            "witness".into(),
        )];
        session.set_graph_body_records(GraphBodyRecords::from_source(Arc::new(OfferedHeader(
            Arc::new(Unrestorable::default()),
            lowered.into(),
            "main.incn",
            output,
            invalid,
        ))));
        let modules = collect_modules_detailed_with_session(unit.source.clone(), &session)
            .map_err(|error| error.render_human())?;
        let imports = Arc::new(crate::modules::SourceModuleImports::new(
            &modules,
            session.own_standard_package(),
        ));
        session
            .analyze_unit_keeping_checks_with_entry_contract(
                &modules,
                None,
                Arc::clone(&imports),
                false,
                crate::unit::ProgramEntryCheck::SourceModule,
                &mut |_, _, _| {},
            )
            .map_err(|failed| format!("source module refused a restored ordinary main: {:?}", failed.failure))?;
        let requested = session.analyze_unit_keeping_checks_with_entry_contract(
            &modules,
            None,
            imports,
            false,
            crate::unit::ProgramEntryCheck::Program(Arc::new(unit.source.clone())),
            &mut |_, _, _| {},
        );
        let Err(failure) = requested else {
            return Err(format!("a requested reused invalid entry was accepted: {source}").into());
        };
        assert_eq!(failure.failure.diagnostics.len(), 1);
        assert!(failure.failure.diagnostics[0].error.message.contains(expected));
        let checked = session.analyze_unit(&modules, None, &mut |_, _| {});
        let Err(failure) = checked else {
            return Err(format!("a reused invalid entry was accepted: {source}").into());
        };
        assert_eq!(failure.diagnostics.len(), 1);
        assert!(failure.diagnostics[0].error.message.contains(expected));
    }
    Ok(())
}

/// A selected entry's row supplier; any attempt to open unrelated declarations fails this fixture.
#[derive(Debug)]
struct EntryRows(incan_semantics_core::IncanPrimitiveType);

impl incan_frontend::checker_records::NamespacePlanningSource for EntryRows {
    /// Entry validation needs no call-target inventory.
    fn read_targets(
        &self,
    ) -> Result<Arc<[CanonicalSymbolId]>, incan_frontend::checker_records::NamespacePlanningError> {
        Err(incan_frontend::checker_records::NamespacePlanningError::Projection(
            "entry read all call targets".into(),
        ))
    }

    /// Entry validation must use its single indexed row.
    fn read_declarations(
        &self,
        _: incan_frontend::checker_records::NamespaceDeclarationUse<'_>,
    ) -> Result<incan_semantics_core::body_ir::BodyIrModule, incan_frontend::checker_records::NamespacePlanningError>
    {
        Err(incan_frontend::checker_records::NamespacePlanningError::Projection(
            "entry read the whole roster".into(),
        ))
    }

    /// Supply the checked signature under the exact selected declaration's authority.
    fn read_receiver_declaration(
        &self,
        demand: incan_frontend::checker_records::NamespaceReceiverDemand<'_>,
    ) -> Result<
        Option<Arc<incan_frontend::checker_records::NamespaceReceiverRow>>,
        incan_frontend::checker_records::NamespacePlanningError,
    > {
        use incan_frontend::checker_records::{NamespaceReceiverDemand, NamespaceReceiverRow};
        use incan_semantics_core::body_ir::{Block, Body, ScopeId};
        use incan_semantics_core::{CompilerNodeId, IncanType, SemanticSourceTargetKind};
        let NamespaceReceiverDemand::ProgramEntry {
            module_path,
            declaration,
            ..
        } = demand
        else {
            return Ok(None);
        };
        let identity = CanonicalSymbolId::module_declaration(
            module_path.to_vec(),
            "main",
            SemanticSourceTargetKind::Function,
            declaration,
        );
        Ok(Some(Arc::new(NamespaceReceiverRow::Body(Body {
            nominal_instantiation: Vec::new(),
            trait_default_instantiation: None,
            type_parameters: Vec::new(),
            decl_id: CompilerNodeId::declaration("main", "main"),
            direct_call_id: CompilerNodeId::declaration_span("main", declaration.start, declaration.end),
            canonical: Some(identity),
            implements: Vec::new(),
            name: "main".into(),
            span: declaration,
            return_type: IncanType::Primitive(self.0.clone()),
            callable_representation: None,
            checked_input_profile: None,
            explicit_input_bindings: Vec::new(),
            returned_view: None,
            named_type_identities: incan_semantics_core::body_ir::IdentityScope::share(Default::default()),
            locals: Vec::new(),
            params: Vec::new(),
            param_locals: Vec::new(),
            scopes: Vec::new(),
            block: Block {
                scope: ScopeId(0),
                stmts: Vec::new(),
            }
            .into(),
            runtime_requirements: Vec::new(),
            panic_facts: Vec::new(),
            is_async: false,
            retired_rust_facade_wire: None,
            native_attributes: Vec::new(),
        }))))
    }

    /// Entry validation needs no statement preparation facts.
    fn read_preparation(
        &self,
    ) -> Result<
        &incan_frontend::checker_records::NamespacePreparationRecord,
        incan_frontend::checker_records::NamespacePlanningError,
    > {
        Err(incan_frontend::checker_records::NamespacePlanningError::Projection(
            "entry read preparation facts".into(),
        ))
    }
}
