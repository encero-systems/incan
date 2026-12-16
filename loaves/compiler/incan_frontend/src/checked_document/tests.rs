//! The editor document a checker yields: each occurrence priority on its exact token, the private-function flag, the
//! checked previews and their withholding, and the same document for the same bytes.

use std::path::PathBuf;

use incan_syntax::editor_document::{DocumentState, EditorDocument, Occurrence, PreviewKind};

use super::editor_document;
use crate::diagnostics::{CompileError, SourcePositionIndex};
use crate::parsed_module::ParsedModule;
use crate::typechecker::TypeChecker;
use crate::{lexer, parser};

/// A private function, its call, a local's declaration, a write to it and a read of it, and a public function.
const SOURCE: &str = "def private_helper() -> int:\n    return 1\n\npub def total() -> int:\n    mut count = \
                      private_helper()\n    count = count + 1\n    return count\n";

/// Check `source` as the module `main`: its document, and whether the check passed.
fn document_of(source: &str) -> Result<(EditorDocument, Result<(), Vec<CompileError>>), String> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let ast = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let module = ParsedModule {
        name: "main".into(),
        path_segments: vec!["main".into()],
        file_path: PathBuf::from("main.incn"),
        physical_import_path: None,
        source_positions: SourcePositionIndex::new(source),
        source: source.to_string(),
        ast,
        gated_exports: Vec::new(),
    };
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    let result = checker.check_test_program(&module.ast);
    Ok((editor_document(&module, &checker), result))
}

/// The occurrences exactly on the `nth` appearance of `token` in `source`.
fn on<'a>(document: &'a EditorDocument, source: &str, token: &str, nth: usize) -> Vec<&'a Occurrence> {
    let Some((start, _)) = source.match_indices(token).nth(nth) else {
        return Vec::new();
    };
    document
        .occurrences
        .iter()
        .filter(|occurrence| occurrence.span.start == start && occurrence.span.end == start + token.len())
        .collect()
}

/// A reference, a top-level binding, a write target and a declaration's name each sit on their own token with the
/// priority the editor's lookup order gives them, and only the private function's name is flagged.
#[test]
fn occurrences_keep_the_editor_lookup_order() -> Result<(), String> {
    let (document, result) = document_of(SOURCE)?;
    result.map_err(|errors| format!("{errors:?}"))?;
    assert_eq!(document.state, DocumentState::Checked);
    let declared = on(&document, SOURCE, "private_helper", 0);
    let helper = declared
        .iter()
        .find(|occurrence| occurrence.priority == 1)
        .ok_or_else(|| format!("no binding on the private function's name: {declared:?}"))?;
    assert!(helper.private_function);
    assert_eq!(helper.identity.declaration_name, "private_helper");
    let call = on(&document, SOURCE, "private_helper", 1);
    assert!(
        call.iter()
            .any(|occurrence| occurrence.priority == 0 && occurrence.identity == helper.identity),
        "{call:?}"
    );
    assert!(call.iter().all(|occurrence| !occurrence.private_function));
    let written = on(&document, SOURCE, "count", 1);
    let local = written
        .iter()
        .find(|occurrence| occurrence.priority == 2)
        .ok_or_else(|| format!("no write target on the assignment: {written:?}"))?;
    let read = on(&document, SOURCE, "count", 2);
    assert!(
        read.iter()
            .any(|occurrence| occurrence.priority == 0 && occurrence.identity == local.identity),
        "{read:?}"
    );
    let total = on(&document, SOURCE, "total", 0);
    assert!(!total.is_empty());
    assert!(total.iter().all(|occurrence| !occurrence.private_function));
    assert!(
        document
            .previews
            .iter()
            .any(|preview| preview.kind == PreviewKind::Api && preview.markdown.contains("total"))
    );
    Ok(())
}

/// Check that a rich invocation and a function item read publish the parameters the checker accepted.
#[test]
fn rich_callable_editor_surfaces_preserve_the_checked_signature() -> Result<(), String> {
    let source = r#"def render(text: str, /, *, limit: int = 2) -> str:
    return text

def run() -> str:
    held = render
    first = render("hello", limit=3)
    return held(first)
"#;
    let (document, result) = document_of(source)?;
    result.map_err(|errors| format!("{errors:?}"))?;
    let expected = "(text: str, /, *, limit: int = ...) -> str";
    let call = document
        .callable_surfaces
        .iter()
        .find(|site| site.arguments.is_some() && site.label.starts_with("render("))
        .ok_or("missing checked render invocation")?;
    assert_eq!(call.label, format!("render{expected}"));
    assert_eq!(call.parameters, ["text: str", "limit: int = ..."]);
    assert!(document.callable_surfaces.iter().any(|site| site.label == expected));
    assert!(document.into_authored().callable_surfaces.is_empty());
    Ok(())
}

/// A module whose check failed keeps the failing checker's occurrences and withholds every checked preview.
#[test]
fn an_authored_document_keeps_facts_and_withholds_previews() -> Result<(), String> {
    let source = "pub def overlay_wrong_type() -> int:\n    return \"wrong\"\n";
    let (document, result) = document_of(source)?;
    assert!(result.is_err());
    let authored = document.into_authored();
    assert_eq!(authored.state, DocumentState::Authored);
    assert!(authored.previews.is_empty());
    assert!(!on(&authored, source, "overlay_wrong_type", 0).is_empty());
    Ok(())
}

/// Two checks of the same bytes give byte-identical documents, which read back unchanged.
#[test]
fn the_same_bytes_give_the_same_document() -> Result<(), String> {
    let encode = |document: &EditorDocument| serde_json::to_string(document).map_err(|error| error.to_string());
    let first = encode(&document_of(SOURCE)?.0)?;
    assert_eq!(first, encode(&document_of(SOURCE)?.0)?);
    let decoded: EditorDocument = serde_json::from_str(&first).map_err(|error| error.to_string())?;
    assert_eq!(encode(&decoded)?, first);
    Ok(())
}

/// A Loaf's public modules carry their declarations with the detail and hover markdown an import shows, and the index
/// names the digest the program's documents name.
#[test]
fn a_loaf_index_lists_public_modules_with_their_members() -> Result<(), Box<dyn std::error::Error>> {
    use super::editor_loaves::{editor_loaves, loaves_digest};
    use crate::api_metadata::{
        CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
        materialize_checked_api_public_namespaces,
    };
    use crate::library_exports::collect_checked_public_exports;
    use crate::library_manifest::LibraryManifest;
    use crate::loaf_index::LoafIndex;
    use incan_syntax::editor_loaves::MemberKind;

    let package = "words";
    let path = vec!["text".to_owned()];
    let source = "pub def shout(word: str) -> str:\n    return word\n";
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let declarations = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut provider = TypeChecker::new();
    provider.set_current_package_identity(Some(package.into()));
    provider.set_current_module_path(Some(path.clone()));
    provider
        .check_test_program(&declarations)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&declarations, &provider);
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules: vec![collect_checked_api_metadata(&declarations, &provider, path.clone())],
        callable_api: Vec::new(),
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api)?;
    let mut manifest = LibraryManifest::new(package, "1.0.0");
    manifest
        .contract_metadata
        .identity_graph
        .extend_checked_api_exports(package, &api, &[(path, exports)])?;
    manifest.contract_metadata.api = Some(api);
    let directory = tempfile::tempdir()?;
    manifest.write_checked_interface(&directory.path().join(format!("{package}.incnlib")))?;
    let index = LoafIndex::new([LoafIndex::dependency("words", package, directory.path())?])?;

    let loaves = editor_loaves(&index);
    assert_eq!(loaves.digest, loaves_digest(&index));
    let module_path = ["pub", "words", "text"].map(str::to_owned);
    let loaf = loaves
        .owner_of(&module_path)
        .ok_or("the dependency owns no `pub::words` path")?;
    assert_eq!(loaf.binding_root, ["pub", "words"].map(str::to_owned));
    let module = loaf
        .module(&["text".to_owned()])
        .ok_or("the public module is missing")?;
    let shout = module
        .members
        .iter()
        .find(|member| member.name == "shout")
        .ok_or("the public function is missing")?;
    assert_eq!(shout.kind, MemberKind::Function);
    assert_eq!(shout.detail, "public declaration of pub::words.text");
    assert!(
        shout
            .markdown
            .as_deref()
            .is_some_and(|markdown| markdown.contains("shout"))
    );
    Ok(())
}

/// Checked editor data includes the full type-token overload set for its source name and callable alias.
#[test]
fn editor_type_directed_alias_keeps_both_overloads() -> Result<(), String> {
    let source = r#"type Positive = newtype int

def cast(target: Type[int]) -> str:
    return "integer"

def cast(target: Type[Positive]) -> Positive:
    return Positive(1)

safe_cast = alias cast

def consume() -> str:
    return safe_cast(int)
"#;
    let (document, result) = document_of(source)?;
    result.map_err(|errors| format!("{errors:?}"))?;
    let group = document
        .type_directed_callables
        .iter()
        .find(|group| group.name == "safe_cast")
        .ok_or("missing alias overloads")?;
    assert_eq!(group.source_name, "cast");
    assert_eq!(group.signatures.len(), 2);
    assert!(
        group
            .signatures
            .iter()
            .any(|signature| signature.contains("Type[Positive]"))
    );
    assert!(group.signatures.iter().all(|signature| signature.starts_with("cast(")));
    Ok(())
}

/// An earlier source error leaves the observed overload set available and marks its completeness as unknown.
#[test]
fn editor_type_directed_overloads_are_marked_after_errors() -> Result<(), String> {
    let source = r#"def cast(target: Type[int]) -> str:
    return "integer"

def cast(target: Type[str]) -> str:
    return "string"

def invalid() -> int:
    return "wrong"
"#;
    let (document, result) = document_of(source)?;
    assert!(result.is_err());
    let authored = document.into_authored();
    let group = authored
        .type_directed_callables
        .iter()
        .find(|group| group.name == "cast")
        .ok_or("missing partial overload information")?;
    assert!(group.degraded);
    Ok(())
}
