//! A program resolves its entry's frame from the project library that holds its entry module.

use std::collections::BTreeSet;
use std::fs;

use incan_frontend::executable_resolution::resolve_loaf_declarations;
use incan_frontend::library_manifest::{ExecutableRepresentationExport, LibraryManifest, PackageInternalExports};
use incan_semantics_core::body_ir::{Block, Body, BodyIrModule, ScopeId};
use incan_semantics_core::executable_representation::representation_version;
use incan_semantics_core::{CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType};
use sha2::{Digest, Sha256};

use super::CompilationSession;
use crate::loaf_publication::prepare_executable_surface;
use crate::unit::UnitDescription;

/// The project library `producer`, holding the entry module `app` whose `main` has no `pub`.
const LIBRARY: &str = "producer";
/// The project library linkage key selects the artifact, never its package identity.
const LINKAGE: &str = "producer_project_library";

/// Check the project declarations, distinguish source ownership from consumer requirements, and retain its entry.
fn checked_entry() -> Result<incan_frontend::library_manifest::ProgramEntryExport, Box<dyn std::error::Error>> {
    let source = concat!(
        "pub model Place:\n    pub name: str\n\n",
        "pub def home() -> str:\n    return \"h\"\n\n",
        "def main() -> None:\n    pass\n",
    );
    let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = incan_frontend::typechecker::TypeChecker::new();
    checker.set_current_package_identity(Some(LIBRARY.into()));
    checker.set_current_module_path(Some(vec!["app".to_owned()]));
    checker
        .check_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let path = vec!["app".to_owned()];
    let checked = [(path.as_slice(), checker.type_info())];
    assert!(crate::body_ir::checked_package_roots(&checked, Some(LIBRARY)).is_empty());
    let roots = crate::body_ir::checked_package_roots(&checked, None);
    for name in ["Place", "home", "main"] {
        assert!(roots.iter().any(|root| root.declaration_name == name), "missing {name}");
    }
    Ok(
        incan_frontend::api_metadata::checked_program_entry(&program, &checker, LIBRARY, vec!["app".to_owned()])
            .ok_or("no program entry")?,
    )
}

/// The checked body of the entry's `main`: no parameters, a unit result and no statements.
fn entry_body(identity: incan_semantics_core::CanonicalSymbolId) -> Body {
    Body {
        nominal_instantiation: Vec::new(),
        trait_default_instantiation: None,
        type_parameters: Vec::new(),
        decl_id: CompilerNodeId::declaration("app", "main"),
        direct_call_id: CompilerNodeId::declaration_span("app", 0, 10),
        canonical: Some(identity),
        implements: Vec::new(),
        name: "main".into(),
        span: HirSourceSpan::new(0, 10),
        return_type: IncanType::Primitive(IncanPrimitiveType::Unit),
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
    }
}

/// The library publishes its entry's `main` outside its public index. Only the program whose entry module that
/// library holds resolves it; another package's program naming the same library, and the package's own program
/// when the library does not list the entry, are refused as for any declaration the package does not publish.
#[test]
fn only_the_librarys_own_program_resolves_its_listed_entry() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let entry = checked_entry()?;
    let identity = entry.identity.hydrate().ok_or("entry identity does not hydrate")?;
    let owner = incan_semantics_core::canonical_module_identity(&identity).ok_or("missing entry module")?;
    let mut module = BodyIrModule::declarations_only(owner);
    module.bodies.push(entry_body(identity.clone()));
    fs::write(dir.join("app.incn"), "def main() -> None:\n    pass\n")?;
    let own = program(dir, LIBRARY, LINKAGE)?;
    let foreign_bound = program(dir, "consumer", LINKAGE)?;
    let foreign = program(dir, "consumer", "consumer")?;
    let requested = BTreeSet::from([identity]);
    let resolve = |unit: &UnitDescription| {
        let session = CompilationSession::new(unit)?;
        Ok::<_, Box<dyn std::error::Error>>(resolve_loaf_declarations(
            session.loaves(),
            &requested,
            &BTreeSet::new(),
        ))
    };
    for listed in [true, false] {
        let mut manifest = LibraryManifest::new(LIBRARY, "0.1.0");
        let mut section = PackageInternalExports::new();
        if listed {
            section = section.with_program_entries([&entry]);
        }
        manifest.package_internal = Some(section);
        let surface = prepare_executable_surface(&manifest, std::slice::from_ref(&module), false)?;
        manifest.contract_metadata.executable_representation = Some(ExecutableRepresentationExport {
            representation_version: representation_version(&surface.bytes)?,
            content_digest: hex::encode(Sha256::digest(&surface.bytes)),
            receiver_section: None,
        });
        fs::write(dir.join(format!("{LIBRARY}.incnbody")), &surface.bytes)?;
        manifest.write_checked_interface(&dir.join(format!("{LIBRARY}.incnlib")))?;
        if listed {
            let resolved = resolve(&own)??;
            // The entry's frame is read; this surface names no compiled item, so it adds no linked callable.
            assert_eq!(resolved.decoded_declarations, 1);
            let modules = resolved
                .modules
                .iter()
                .map(|module| module.module_id.path())
                .collect::<Vec<_>>();
            assert_eq!(modules, ["pub::producer::app"]);
            refused_entry(resolve(&foreign)?, "another package's program")?;
            refused_entry(
                resolve(&foreign_bound)?,
                "another package selecting the same linkage key",
            )?;
            let rust = super::RustFactsSetup {
                caches: Vec::new(),
                local_headers: None,
            };
            let (checked, _) = crate::check::check_unit(&own, &rust, Default::default())?;
            assert_eq!(checked.exit_code, 0, "{:?}", checked.human_message);
            let mut invalid = entry.clone();
            invalid.function.return_type = incan_frontend::library_manifest::TypeRef::Named {
                name: "str".into(),
                origin: None,
            };
            manifest.package_internal = Some(PackageInternalExports::new().with_program_entries([&invalid]));
            manifest.write_checked_interface(&dir.join(format!("{LIBRARY}.incnlib")))?;
            let (checked, _) = crate::check::check_unit(&own, &rust, Default::default())?;
            assert_eq!(checked.exit_code, 1);
            assert!(
                checked
                    .human_message
                    .as_deref()
                    .is_some_and(|message| { message.contains("return None, int, Result[None, E] or Result[int, E]") }),
                "{:?}",
                checked.human_message
            );
            invalid.function.return_type = incan_frontend::library_manifest::TypeRef::Named {
                name: "int".into(),
                origin: None,
            };
            invalid.invalid_exit_status = Some(4294967296);
            manifest.package_internal = Some(PackageInternalExports::new().with_program_entries([&invalid]));
            manifest.write_checked_interface(&dir.join(format!("{LIBRARY}.incnlib")))?;
            let (checked, _) = crate::check::check_unit(&own, &rust, Default::default())?;
            assert_eq!(checked.exit_code, 1);
            assert!(
                checked
                    .human_message
                    .as_deref()
                    .is_some_and(|message| { message.contains("exit status 4294967296 is outside the 32-bit range") }),
                "{:?}",
                checked.human_message
            );
        } else {
            refused_entry(resolve(&own)?, "an unlisted entry")?;
        }
    }
    Ok(())
}

/// Describe one executable with the selected project linkage and its independently declared package.
fn program(
    dir: &std::path::Path,
    package: &str,
    project_library: &str,
) -> Result<UnitDescription, Box<dyn std::error::Error>> {
    let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
    let unit = internal_models_native::UnitRecord {
        kind: "program".into(),
        source: text(&dir.join("app.incn")),
        project_root: text(dir),
        source_root: text(dir),
        package: package.into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        project_library: Some(project_library.into()),
        loaves: vec![internal_models_native::UnitLoafRecord {
            key: LINKAGE.into(),
            name: LIBRARY.into(),
            dir: text(dir),
            ..Default::default()
        }],
        ..Default::default()
    };
    Ok(UnitDescription::from_record(
        unit,
        &dir.join(format!("{package}.unit")),
    )?)
}

/// Refuse foreign or unlisted private entries through the ordinary missing-publication result.
fn refused_entry(
    outcome: Result<
        incan_frontend::executable_resolution::ResolvedExecutableModules,
        incan_frontend::executable_resolution::ExecutableResolutionError,
    >,
    case: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let Err(error) = outcome else {
        return Err(format!("{case}: the private `main` was resolved").into());
    };
    assert!(
        error.to_string().contains("publishes no executable representation"),
        "{case}: {error}"
    );
    Ok(())
}
