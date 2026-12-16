//! Type-directed metadata survives publication under the same source callable spelling.

use crate::api_metadata::{
    CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
    collect_type_directed_api, materialize_checked_api_public_namespaces,
};
use crate::library_exports::collect_checked_public_exports;
use crate::library_manifest::LibraryManifest;
use crate::typechecker::TypeChecker;

const SOURCE: &str = r#"
pub type Positive = newtype int[gt=0]

def keep[F](func: F) -> F:
    return func

@keep
pub def cast(target: Type[int]) -> str:
    return "integer"

pub def cast(target: Type[Positive]) -> Positive:
    return Positive(1)

pub def mapped[T with int]() -> str:
    return "integer"

pub def mapped[T with Positive]() -> Positive:
    return Positive(1)
"#;

/// Exercise the checked manifest archive and its family reader rather than round-tripping JSON.
fn published_api() -> Result<CheckedApiMetadataPackage, Box<dyn std::error::Error>> {
    let source = crate::lexer::lex(SOURCE).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&source).map_err(|errors| format!("{errors:?}"))?;
    let module_path = vec!["lib".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_current_package_identity(Some("typed".into()));
    checker.set_current_module_path(Some(module_path.clone()));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&program, &checker);
    let module = collect_checked_api_metadata(&program, &checker, module_path.clone());
    let mut callable_api = Vec::new();
    let mut position = 0;
    collect_type_directed_api(&module, &exports, &checker, &mut position, &mut callable_api);
    let mut expected = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules: vec![module],
        callable_api,
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut expected)?;
    let mut manifest = LibraryManifest::from_checked_exports("typed", "0.1.0", &exports);
    manifest.contract_metadata.identity_graph.extend_checked_api_exports(
        "typed",
        &expected,
        &[(module_path, exports)],
    )?;
    manifest.contract_metadata.api = Some(expected.clone());
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("typed.incnlib");
    manifest.write_checked_interface(&path)?;
    let loaded = LibraryManifest::read_documented_from_path(&path)?
        .contract_metadata
        .api
        .ok_or("checked API missing")?;
    assert_eq!(loaded.callable_api, expected.callable_api);
    Ok(loaded)
}

/// A token parameter is flagged on each overload, including the overload for a distinct newtype.
#[test]
fn metadata_api_lists_type_token_overloads() -> Result<(), Box<dyn std::error::Error>> {
    let api = published_api()?;
    let cast = api
        .callable_api
        .iter()
        .filter(|entry| entry.anchor.ends_with("cast"))
        .collect::<Vec<_>>();
    assert_eq!(cast.len(), 2);
    assert_ne!(cast[0].position, cast[1].position);
    assert_eq!(cast[0].facts.type_token_parameters, ["target"]);
    assert_eq!(cast[1].facts.type_token_parameters, ["target"]);
    let json = serde_json::to_value(&api)?;
    assert_eq!(json["callable_api"][0]["source_callable_name"], "cast");
    assert!(
        json["callable_api"][0]["emitted_name"]
            .as_str()
            .is_some_and(|name| name != "cast")
    );
    Ok(())
}

/// Explicit mappings preserve the source bound and the checked result in the JSON rendered from a package.
#[test]
fn metadata_api_lists_return_mappings() -> Result<(), Box<dyn std::error::Error>> {
    let json = serde_json::to_value(published_api()?)?;
    let entries = json["callable_api"].as_array().ok_or("missing callable facts")?;
    let mapping = |position: usize| &entries[position]["return_mappings"][0];
    assert_eq!(mapping(2)["parameter"], "T");
    assert_eq!(mapping(2)["source"], "int");
    assert_eq!(mapping(2)["return_type"], "str");
    assert_eq!(mapping(3)["source"], "Positive");
    assert_eq!(mapping(3)["return_type"], "Positive");
    Ok(())
}

/// Overload diagnostics use the same source name as the published signatures, including when called via an alias.
#[test]
fn diagnostic_and_markdown_use_the_source_callable() -> Result<(), Box<dyn std::error::Error>> {
    let source = format!("{SOURCE}\nchosen = alias cast\n\ndef use_cast() -> None:\n    chosen(str)\n");
    let source = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&source).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    let errors = checker
        .check_test_program(&program)
        .err()
        .ok_or("expected an incompatible token diagnostic")?;
    let api = published_api()?;
    let names = api
        .modules
        .iter()
        .flat_map(|module| &module.declarations)
        .filter_map(|declaration| {
            let crate::api_metadata::ApiDeclaration::Function(function) = declaration else {
                return None;
            };
            (function.name == "cast")
                .then(|| crate::checked_document::api_markdown::format_api_function_signature(function))
        })
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 2);
    assert!(names.iter().all(|signature| signature.starts_with("def cast(")));
    assert!(
        errors.iter().any(|error| error.message.contains("'cast'")),
        "{errors:?}"
    );
    assert!(
        errors.iter().all(|error| !error.message.contains("__incan")),
        "{errors:?}"
    );
    Ok(())
}
