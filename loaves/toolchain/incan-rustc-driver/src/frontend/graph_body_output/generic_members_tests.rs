//! A stored namespace that refuses the restore lowering needs is a miss: its module is returned to be checked again.

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

use incan_driver::modules::collect_modules_detailed_with_session;
use incan_driver::session::{CompilationSession, RustFactsSetup};
use incan_driver::unit::UnitDescription;
use incan_frontend::checker_records::{
    GraphBodyRecord, GraphBodyRecordSource, GraphBodyRecords, GraphNamespaceAdmission, GraphNamespaceHeader,
    GraphNamespaceInterface, GraphNamespaceRecord, RecordAdapterFault,
};
use incan_frontend::library_publication::ModulePublication;
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::typechecker::{ModuleDependencyInterface, TypeCheckInfo};
use incan_semantics_core::body_ir::{Block, Body, BodyIrModule, ScopeId, StringConversionContract};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    SymbolNamespace, SymbolOrigin,
};

use super::super::{GraphBodyOutput, ranked_executable_suffix};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REFUSAL: &str = "more than one declaration has the path";

/// The stored namespace of the entry module, whose every restore refuses as a package path that now resolves
/// ambiguously does.
#[derive(Debug)]
struct Ambiguous;

impl GraphNamespaceInterface for Ambiguous {
    fn belongs_to(&self, name: &str, _: &[String]) -> bool {
        name == "main"
    }

    fn restore(&self, _: &Arc<LoafIndex>) -> Result<(), String> {
        Err(REFUSAL.into())
    }

    fn installable(&self, _: &Arc<LoafIndex>) -> Result<Arc<ModuleDependencyInterface>, String> {
        Err(REFUSAL.into())
    }

    fn publication(&self, _: &Arc<LoafIndex>) -> Result<Option<Arc<ModulePublication>>, String> {
        Err(REFUSAL.into())
    }

    fn publication_type_info(&self, _: &Arc<LoafIndex>) -> Result<Option<Arc<TypeCheckInfo>>, String> {
        Err(REFUSAL.into())
    }

    fn lowering_member_owners(&self, _: &Arc<LoafIndex>) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        Err(REFUSAL.into())
    }
}

/// Records that offer only the header of the entry module, which no module imports, with the lowering input its kept
/// generic method was lowered with.
#[derive(Debug)]
struct OfferedEntry(CompilerNodeId);

impl GraphBodyRecordSource for OfferedEntry {
    fn read(&self, _: &str) -> Result<Option<GraphBodyRecord>, RecordAdapterFault> {
        Ok(None)
    }

    fn read_namespace(&self, _: &str) -> Result<Option<GraphNamespaceRecord>, RecordAdapterFault> {
        Ok(None)
    }

    fn read_namespace_header(&self, source: &str) -> Result<Option<GraphNamespaceAdmission>, RecordAdapterFault> {
        if !source.ends_with("main.incn") {
            return Ok(None);
        }
        Ok(Some(Arc::new(GraphNamespaceHeader {
            source: source.to_owned(),
            call_reads: Arc::default(),
            stored_callable_evidence: Arc::default(),
            warnings: Arc::default(),
            interface: Arc::new(Ambiguous) as Arc<dyn GraphNamespaceInterface>,
            package_roots: Arc::default(),
            package_paths: Arc::default(),
            resolved_rows: Default::default(),
            lowering_inputs: vec![(self.0.clone(), "witness".to_owned())].into(),
            planning: None,
        })))
    }
}

/// The lowered generic method `Box.wrap` of the entry module, called as `call`.
fn generic_method(call: &CompilerNodeId) -> Body {
    let identity = CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "app".into(),
            module_path: vec!["main".into()],
        },
        declaration_name: "wrap".into(),
        kind: SemanticSourceTargetKind::Method,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(10, 60),
    };
    Body {
        nominal_instantiation: Vec::new(),
        trait_default_instantiation: None,
        type_parameters: vec!["T".into()],
        decl_id: call.clone(),
        direct_call_id: call.clone(),
        canonical: Some(identity.clone()),
        implements: Vec::new(),
        name: "wrap".into(),
        span: identity.declaration_span,
        return_type: IncanType::Primitive(IncanPrimitiveType::Unit),
        checked_input_profile: None,
        explicit_input_bindings: Vec::new(),
        returned_view: None,
        callable_representation: None,
        named_type_identities: Default::default(),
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
    }
}

/// One module's lowered bodies, with nothing else declared.
fn lowered(module: &str, bodies: Vec<Body>) -> BodyIrModule {
    BodyIrModule {
        runtime_callable_bindings: Vec::new(),
        runtime_binding_scopes: Vec::new(),
        decorated_bindings: Vec::new(),
        entrypoint_effects: Vec::new(),
        program_entrypoints: Vec::new(),
        string_conversion_contract: StringConversionContract::Unselected,
        constant_declarations: Vec::new(),
        type_alias_declarations: Vec::new(),
        trait_declarations: Vec::new(),
        trait_implementations: Vec::new(),
        published_callables: Vec::new(),
        module_id: CompilerNodeId::module(module),
        loaf_callables: Vec::new(),
        native_union_declarations: Vec::new(),
        enum_declarations: Vec::new(),
        static_declarations: Vec::new(),
        nominal_declarations: Vec::new(),
        fieldless_enum_declarations: Vec::new(),
        value_enum_declarations: Vec::new(),
        bodies,
        inherited_receiver_bodies: Vec::new(),
    }
}

/// The entry module is kept from an earlier build and no checked module imports it, so checking restores nothing of
/// it. Its generic method is lowered again, and the restore lowering needs refuses: lowering returns the module with
/// the reason, to be checked again, and does not fail.
///
/// This is the only proof of the route: no edit reaches it in a real build, because an edit that changes what a stored
/// package path resolves to also retires the module that reads it, which is then checked before lowering restores it.
/// The refusal stays a miss, never a failed build, for a store that holds such a namespace anyway.
#[test]
fn a_kept_namespace_whose_restore_lowering_refuses_is_returned_to_be_checked() -> TestResult {
    let root = tempfile::tempdir()?;
    let project = incan_loaf_names::physical(root.path())?;
    let directory = project.join("src");
    fs::create_dir_all(&directory)?;
    fs::write(
        directory.join("main.incn"),
        concat!(
            "pub class Box:\n    pub def wrap[T](self, value: T) -> T:\n        return value\n\n\n",
            "def main() -> int:\n    return 1\n",
        ),
    )?;
    let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
    let record = internal_models_native::UnitRecord {
        kind: "program".into(),
        source: text(&directory.join("main.incn")),
        project_root: text(&project),
        source_root: text(&directory),
        package: "app".into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        ..Default::default()
    };
    let unit = UnitDescription::from_record(record, &project.join("main.unit")).map_err(|error| error.message)?;
    let rust = RustFactsSetup {
        caches: Vec::new(),
        local_headers: None,
    };
    let call = CompilerNodeId::declaration_span("main", 10, 60);
    let mut session = CompilationSession::for_checked_metadata(&unit, &rust).map_err(|error| error.message)?;
    session.set_graph_body_records(GraphBodyRecords::from_source(Arc::new(OfferedEntry(call.clone()))));
    let modules =
        collect_modules_detailed_with_session(unit.source.clone(), &session).map_err(|error| error.render_human())?;
    let analysis = session
        .analyze_unit(&modules, None, &mut |_, _| {})
        .map_err(|failure| format!("{:?}", failure.diagnostics.first().map(|error| &error.error.message)))?;
    let bodies = modules
        .iter()
        .map(|_| lowered("main", vec![generic_method(&call)]))
        .collect::<Vec<_>>();
    let output = project.join(format!("bodies{}", ranked_executable_suffix()));
    let collector = GraphBodyOutput::prepare(Some(output), project.clone(), false)?;
    let witnessed = vec![(call, "witness".to_owned())];
    let members = collector.selected_generic_members(&modules, &bodies, &analysis, &witnessed, session.loaves())?;
    assert!(members.selected.is_empty());
    assert_eq!(
        members.refused.into_iter().collect::<Vec<_>>(),
        vec![("src/main.incn".to_owned(), REFUSAL.to_owned())],
    );
    Ok(())
}
