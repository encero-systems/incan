//! The editor document a check returns: only on request, checked or authored by the root module's own check, absent
//! when the module never reached its checker, and the same for the same bytes, retained checks included.

use std::fs;
use std::path::Path;

use incan_frontend::checker_records::GraphBodyRecords;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{RetainedModuleChecks, check_unit_with_retained_modules};
use crate::session::RustFactsSetup;
use crate::unit::UnitDescription;

/// The module the root imports.
const PROVIDER: &str = "pub def helper() -> int:\n    return 1\n";
/// A root that checks.
const CHECKED: &str =
    "from provider import helper\n\npub def total() -> int:\n    return helper()\n\ndef main() -> None:\n    total()\n";
/// A root whose own check fails.
const AUTHORED: &str = "from provider import helper\n\ndef overlay_wrong_type() -> int:\n    return \"wrong\"\n\ndef \
                        main() -> None:\n    helper()\n";

/// A two-module program in `dir` whose root module is `main`, described as Oven describes it; an editor's unit
/// names a checked context.
fn program(dir: &Path, main: &str, editor: bool) -> Result<UnitDescription, String> {
    fs::write(dir.join("provider.incn"), PROVIDER).map_err(|error| error.to_string())?;
    fs::write(dir.join("main.incn"), main).map_err(|error| error.to_string())?;
    let mut unit = json!({
        "schema": "incan.unit/1", "source": dir.join("main.incn"), "project_root": dir, "source_root": dir,
        "package": "editor_document", "version": "0.1.0", "profile": "debug", "declared_features": [],
        "active_features": [], "loaves": [], "rust_crates": [], "contract_models": [], "c_headers": [],
        "externs": [], "search": [], "rust_abi": [],
    });
    if editor {
        unit["checked_context"] = json!("editor-document-test");
    }
    UnitDescription::parse(unit.to_string().as_bytes(), &dir.join("main.unit")).map_err(|error| error.message)
}

/// The check's JSON report, asking for the document or not, through the editor's retained checks when given.
fn report(
    unit: &UnitDescription,
    document: bool,
    retained: Option<&mut RetainedModuleChecks>,
) -> Result<Value, String> {
    let rust = RustFactsSetup {
        caches: Vec::new(),
        source: None,
    };
    let (output, _) = check_unit_with_retained_modules(unit, &rust, GraphBodyRecords::default(), retained, document)
        .map_err(|error| error.message)?;
    let json = output.json.ok_or("the check produced no report")?;
    serde_json::from_str(&json).map_err(|error| error.to_string())
}

/// Whether `document` binds the `nth` appearance of `token` in `source` to a declaration named `name`.
fn binds(document: &Value, source: &str, token: &str, nth: usize, name: &str) -> bool {
    let Some((start, _)) = source.match_indices(token).nth(nth) else {
        return false;
    };
    document["occurrences"].as_array().is_some_and(|occurrences| {
        occurrences.iter().any(|occurrence| {
            occurrence["span"]["start"] == json!(start)
                && occurrence["span"]["end"] == json!(start + token.len())
                && occurrence["identity"]["declaration_name"] == json!(name)
        })
    })
}

/// A passing root yields its checked document; a root whose own check fails yields the authored one, without
/// previews; asking for nothing leaves the report as it was; a parse error yields no document.
#[test]
fn the_root_check_decides_the_document() -> Result<(), String> {
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let dir = scratch.path();

    let checked = report(&program(dir, CHECKED, false)?, true, None)?;
    assert_eq!(checked["ok"], json!(true));
    let document = &checked["editor_document"];
    assert_eq!(document["schema"], json!("incan.editor-document/1"));
    assert_eq!(document["state"], json!("checked"));
    assert_eq!(document["module_path"], json!(["main"]));
    assert_eq!(document["loaves_digest"].as_str().map(str::len), Some(64));
    assert_eq!(
        document["source_sha256"],
        json!(format!("{:x}", Sha256::digest(CHECKED)))
    );
    assert!(binds(document, CHECKED, "helper", 0, "helper"));
    assert!(binds(document, CHECKED, "helper", 1, "helper"));
    assert!(
        document["previews"]
            .as_array()
            .is_some_and(|previews| !previews.is_empty())
    );
    assert!(document["sources"].as_array().is_some_and(|sources| {
        sources.iter().any(|source| {
            source["origin"] == json!({"module": ["provider"]})
                && source["path"]
                    .as_str()
                    .is_some_and(|path| path.ends_with("/provider.incn"))
        })
    }));

    let mut plain = report(&program(dir, CHECKED, false)?, false, None)?;
    assert!(plain.get("editor_document").is_none());
    let mut requested = checked.clone();
    requested.as_object_mut().map(|report| report.remove("editor_document"));
    plain.as_object_mut().map(|report| report.remove("editor_document"));
    assert_eq!(plain, requested);

    let authored = report(&program(dir, AUTHORED, false)?, true, None)?;
    assert_eq!(authored["ok"], json!(false));
    let document = &authored["editor_document"];
    assert_eq!(document["state"], json!("authored"));
    assert_eq!(document["previews"], json!([]));
    assert!(binds(document, AUTHORED, "overlay_wrong_type", 0, "overlay_wrong_type"));
    assert!(binds(document, AUTHORED, "helper", 1, "helper"));

    let broken = report(&program(dir, "def broken(:\n", false)?, true, None)?;
    assert_eq!(broken["ok"], json!(false));
    assert!(broken.get("editor_document").is_none());
    Ok(())
}

/// The same bytes give the same document: from two fresh checks, and from an editor's second check, whose retained
/// checks would otherwise stand in for the root module.
#[test]
fn the_same_bytes_give_the_same_document() -> Result<(), String> {
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let dir = scratch.path();
    let fresh = report(&program(dir, CHECKED, false)?, true, None)?["editor_document"].to_string();
    assert_eq!(
        fresh,
        report(&program(dir, CHECKED, false)?, true, None)?["editor_document"].to_string()
    );

    let editor = program(dir, CHECKED, true)?;
    let mut retained = RetainedModuleChecks::default();
    for _ in 0..2 {
        let document = report(&editor, true, Some(&mut retained))?["editor_document"].to_string();
        assert_eq!(document, fresh);
    }
    Ok(())
}
