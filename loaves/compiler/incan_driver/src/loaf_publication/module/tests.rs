//! The publication capsule retains ordinary package contracts without a second check.

use super::{Arc, BTreeMap, ParsedModule, PublicationFacts, TypeChecker, collect_checked_api_metadata};
use crate::loaf_publication::{CheckedApiMetadata, LibraryManifest, fs};
use crate::modules::collect_modules_detailed_with_session;
use crate::modules::source_surface_tests::unit;
use crate::session::{CompilationSession, RustFactsSetup};
use crate::unit::UnitKind;
use incan_frontend::typechecker::CheckedNamespaceInterface;

/// A library namespace carries checked exports, source defaults, API and native meanings through its typed capsule.
#[test]
fn publication_capsule_keeps_checked_package_facts() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let sources = root.path().join("src");
    fs::create_dir_all(&sources)?;
    fs::write(
        sources.join("main.incn"),
        "pub from provider import Item, value\nimport empty\nimport caps\n",
    )?;
    fs::write(
        sources.join("provider.incn"),
        "pub model Item:\n    pub size: int = 1\n\npub def value(item: Item = Item(), scale: float = 1.5) -> int:\n    return item.size\n\ndef main() -> int:\n    return 4294967296\n",
    )?;
    fs::write(sources.join("empty.incn"), "\"\"\"An empty library module.\"\"\"\n")?;
    fs::write(
        sources.join("caps.incn"),
        "pub capability network:\n    description = \"Send requests\"\n    scope:\n        address: str\n",
    )?;
    let mut unit = unit(root.path())?;
    unit.kind = UnitKind::Library;
    unit.program_checks = true;
    let rust = RustFactsSetup::default();
    let session = CompilationSession::for_checked_metadata(&unit, &rust).map_err(|error| error.message)?;
    let modules =
        collect_modules_detailed_with_session(unit.source.clone(), &session).map_err(|error| error.render_human())?;
    let mut publication = PublicationFacts::new(&unit.package);
    let mut results = Vec::new();
    let mut contributions = Vec::new();
    let analysis = session
        .analyze_unit_with_imports(
            &modules,
            Some(&unit.package),
            Arc::new(crate::modules::SourceModuleImports::new(
                &modules,
                session.own_standard_package(),
            )),
            false,
            &mut |module, checker, _| {
                let contribution = publication.visit_namespace(module, checker, module.file_path == unit.source);
                let result = verify_namespace(module, checker, contribution).map(|retained| {
                    contributions.push(retained);
                });
                results.push(result);
            },
        )
        .map_err(|error| error.render_human())?;
    assert_eq!(results.len(), modules.len());
    for result in results {
        result?;
    }
    let mut replayed = PublicationFacts::new(&unit.package);
    let mut reader = TypeChecker::new();
    reader.set_loaves(Arc::clone(session.loaves()));
    for contribution in contributions.iter().rev() {
        replayed.admit_module(contribution, &reader);
    }
    let entry = modules
        .iter()
        .find(|module| module.name == "main")
        .ok_or("missing library entry")?;
    let expected = publication.library_manifest(&modules, entry, &unit, &analysis, &[])?;
    let actual = replayed.library_manifest(&modules, entry, &unit, &analysis, &[])?;
    assert_eq!(
        actual, expected,
        "sparse publication changed the complete library manifest"
    );
    // The `main` without `pub` of a library module is that module's program entry, and no public export.
    let entries = expected.package_internal.as_ref().map(|section| {
        section
            .program_entries
            .iter()
            .map(|entry| (entry.module_path.join("."), entry.function.name.clone()))
            .collect::<Vec<_>>()
    });
    assert_eq!(entries, Some(vec![("provider".to_owned(), "main".to_owned())]));
    let entry = expected
        .package_internal
        .as_ref()
        .and_then(|section| section.program_entries.first())
        .ok_or("missing checked library entry")?;
    assert_eq!(entry.invalid_exit_status, Some(4294967296));
    assert!(
        !expected
            .exports
            .functions
            .iter()
            .any(|function| function.name == "main")
    );
    Ok(())
}

/// Admit the typed contribution and check the same source facts through the ordinary installable namespace.
fn verify_namespace(
    module: &ParsedModule,
    checker: &TypeChecker,
    contribution: Arc<incan_frontend::library_publication::ModulePublication>,
) -> Result<Arc<incan_frontend::library_publication::ModulePublication>, String> {
    verify_registry_fields(&contribution, checker)?;
    let expected = LibraryManifest::from_checked_exports("app", "0.1.0", &contribution.exports);
    let mut interface = CheckedNamespaceInterface::from_checked_with_publication(
        &module.name,
        &module.path_segments,
        &module.ast,
        checker,
        Some(contribution),
    )?
    .ok_or("library module did not produce an installable interface")?;
    let owner = incan_semantics_core::CompilerNodeId::declaration_span("provider", 0, 10);
    let meaning = incan_semantics_core::executable_representation::PreparedNativeMeaning {
        body: "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
        scope: "sha256:1111111111111111111111111111111111111111111111111111111111111111".into(),
        documentation: Some("source documentation".into()),
    };
    interface.complete_publication(BTreeMap::from([(owner.clone(), Arc::new(meaning.clone()))]))?;
    let root = interface
        .wire_value()
        .map_err(|why| format!("namespace projection: {why}"))?;
    let reopened =
        CheckedNamespaceInterface::from_wire_value(root).map_err(|why| format!("namespace restoration: {why}"))?;
    let retained = reopened
        .publication()
        .ok_or("reopened namespace lost its library contribution")?;
    assert_eq!(retained.module_path, module.path_segments);
    assert!(
        retained
            .exports
            .iter()
            .all(|export| Arc::ptr_eq(&export.identity.type_origins, &retained.export_origins)),
        "reopened exports duplicated their module's accepted origins"
    );
    assert_eq!(
        retained
            .native_meanings
            .iter()
            .find(|(id, _)| id == &owner)
            .map(|(_, proof)| proof.as_ref()),
        Some(&meaning)
    );
    assert_eq!(
        LibraryManifest::from_checked_exports("app", "0.1.0", &retained.exports),
        expected,
        "typed publication changed the ordinary checked export contract",
    );
    assert_eq!(retained.api, contribution_api(checker, module));
    let mut duplicate = retained.as_ref().clone();
    duplicate
        .native_meanings
        .push((owner.clone(), Arc::new(meaning.clone())));
    assert!(
        duplicate.to_bytes().is_err(),
        "duplicate native source owners were accepted"
    );
    let installed = reopened.installable()?;
    if module.name == "caps" {
        assert_eq!(retained.capabilities.len(), 1);
        let mut consumer = TypeChecker::new();
        consumer.set_current_module_path(Some(vec!["consumer".into()]));
        consumer.set_current_package_identity(Some("app".into()));
        consumer.install_dependency_interfaces(&[installed]);
        let tokens =
            incan_frontend::lexer::lex("from caps import network\n").map_err(|errors| format!("{errors:?}"))?;
        let source = incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        consumer
            .check_program(&source)
            .map_err(|errors| format!("{errors:?}"))?;
    }
    Ok(retained)
}

/// Compare against the same ordinary API producer used before the checker releases its source facts.
fn contribution_api(checker: &TypeChecker, module: &ParsedModule) -> CheckedApiMetadata {
    collect_checked_api_metadata(&module.ast, checker, module.path_segments.clone())
}

/// Exercise the capsule's transport of positioned registry metadata and its separately shared source owner types.
fn verify_registry_fields(
    contribution: &incan_frontend::library_publication::ModulePublication,
    checker: &TypeChecker,
) -> Result<(), String> {
    use incan_frontend::registry_metadata::{
        CheckedRegistryEntry, CheckedRegistryProvenance, CheckedRegistrySourceAnchor, CheckedRegistrySubjectKind,
        CheckedRegistryValue,
    };
    use incan_semantics_core::registry_value_types::{RegistryValueType, RegistryValueTypes};
    let mut value = contribution.clone();
    let types = Arc::new(RegistryValueTypes {
        key: RegistryValueType::Text,
        descriptor: RegistryValueType::Text,
    });
    let anchor = CheckedRegistrySourceAnchor {
        id: "registry-anchor".into(),
        start: 17,
        end: 29,
    };
    value.registries.entries.push(CheckedRegistryEntry {
        registry_identity: "fixture::catalog".into(),
        registry_public: true,
        key: CheckedRegistryValue::String("entry".into()),
        descriptor: CheckedRegistryValue::String("retained".into()),
        owner_types: Some(Arc::clone(&types)),
        subject_kind: CheckedRegistrySubjectKind::Function,
        subject_identity: "fixture::value".into(),
        registration_anchor: anchor.clone(),
        subject_anchor: anchor.clone(),
        provenance: CheckedRegistryProvenance::CheckedDeclaration,
        reexport_paths: Vec::new(),
    });
    value.registry_types.push(Some(Arc::clone(&types)));
    let retained = incan_frontend::library_publication::ModulePublication::from_bytes(&value.to_bytes()?)?;
    let mut publisher = PublicationFacts::new(&value.package);
    publisher.admit_module(&retained, checker);
    let published = publisher
        .registry_modules
        .last()
        .ok_or("registry contribution was dropped")?;
    assert_eq!(
        published.entries.last().map(|entry| &entry.registration_anchor),
        Some(&anchor)
    );
    assert_eq!(
        published.entries.last().and_then(|entry| entry.owner_types.as_ref()),
        Some(&types)
    );
    Ok(())
}
