//! Contract-backed model emit (`--emit-model`): one canonical model bundle as formatted Incan model source or as its
//! bundle JSON, read from checked model metadata.
//!
//! The plain form prints the model from metadata Oven selected: a bundle JSON file, or the `.incnlib` a package's
//! checked source interface publishes. The selection form (`--emit-model --select`) reads a bundle file, a library
//! manifest, or a project's declared bundles in their declared order and validated as one set, and answers one
//! `incan.model-selection/1` line naming the selected model, its stable identity and its rendering, so the CLI and the
//! editor present the same bundle.

use std::path::Path;

use incan_frontend::contract_metadata::{
    CanonicalModelBundle, read_model_bundles_from_json, read_project_model_bundles,
};
use incan_frontend::library_manifest::LibraryManifest;
use incan_frontend::loaf_index::LIBRARY_MANIFEST_EXTENSION;

/// The schema of a selection answer.
const MODEL_SELECTION_SCHEMA: &str = "incan.model-selection/1";

/// The selection form's usage.
const SELECT_USAGE: &str = "usage: incan-rustc-driver --emit-model --select file PATH MODEL incan|json LABEL | \
                            --emit-model --select project ROOT debug|release MODEL incan|json LABEL [DECLARED...]";

/// Print the bundle `MODEL` names, by logical type name or stable model id, in `FORMAT` (`incan` or `json`). `LABEL`
/// names the inspected input in a refusal; it defaults to `PATH`. With `--select`, answer the selection instead.
pub(crate) fn emit(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if let [flag, selection @ ..] = arguments
        && flag == "--select"
    {
        return select(selection);
    }
    let (path, model, format, label) = match arguments {
        [path, model, format] => (path, model, format, path),
        [path, model, format, label] => (path, model, format, label),
        _ => return Err("usage: incan-rustc-driver --emit-model PATH MODEL incan|json [LABEL]".into()),
    };
    if format.as_str() != "incan" && format.as_str() != "json" {
        return Err(format!("model format is incan or json, got `{format}`").into());
    }
    let bundles = model_bundles(Path::new(path))?;
    print!("{}", render(selected(&bundles, model, label)?, format)?);
    Ok(())
}

/// Print one selection answer.
fn select(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", selection(arguments)?);
    Ok(())
}

/// Answer one selection: the model a bundle file, a library manifest or a project's declared bundles hold under
/// `MODEL`, with its stable identity, the input it came from, the declaring unit's profile and its rendering.
fn selection(arguments: &[String]) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let (input, bundles, profile, model, format, label) = match arguments {
        [kind, path, model, format, label] if kind == "file" => {
            let input = if is_manifest(Path::new(path)) {
                "manifest"
            } else {
                "file"
            };
            (input, model_bundles(Path::new(path))?, None, model, format, label)
        }
        [kind, root, profile, model, format, label, declared @ ..] if kind == "project" => {
            if profile != "debug" && profile != "release" {
                return Err(format!("the declaring profile is debug or release, got `{profile}`").into());
            }
            let bundles = read_project_model_bundles(Path::new(root), declared)?;
            ("project", bundles, Some(profile.as_str()), model, format, label)
        }
        _ => return Err(SELECT_USAGE.into()),
    };
    if format.as_str() != "incan" && format.as_str() != "json" {
        return Err(format!("model format is incan or json, got `{format}`").into());
    }
    let bundle = selected(&bundles, model, label)?;
    let answer = serde_json::json!({
        "schema": MODEL_SELECTION_SCHEMA,
        "model": bundle.logical_type_name,
        "stable_model_id": bundle.stable_model_id,
        "format": format,
        "profile": profile,
        "input": input,
        "rendered": render(bundle, format)?,
    });
    Ok(answer)
}

/// The bundle `model` names by logical type name or stable model id, or the refusal naming the available models.
fn selected<'bundles>(
    bundles: &'bundles [CanonicalModelBundle],
    model: &str,
    label: &str,
) -> Result<&'bundles CanonicalModelBundle, Box<dyn std::error::Error>> {
    if let Some(bundle) = bundles
        .iter()
        .find(|bundle| bundle.logical_type_name == model || bundle.stable_model_id.as_deref() == Some(model))
    {
        return Ok(bundle);
    }
    let mut available = bundles
        .iter()
        .map(|bundle| bundle.logical_type_name.clone())
        .collect::<Vec<_>>();
    available.sort();
    let listed = if available.is_empty() {
        "none".to_owned()
    } else {
        available.join(", ")
    };
    Err(format!("model `{model}` was not found in checked model metadata for {label} (available: {listed})").into())
}

/// A bundle as formatted Incan model source, or as its pretty bundle JSON and a newline.
fn render(bundle: &CanonicalModelBundle, format: &str) -> Result<String, Box<dyn std::error::Error>> {
    if format == "incan" {
        return Ok(bundle.emit_incan_model_source()?);
    }
    Ok(format!("{}\n", serde_json::to_string_pretty(bundle)?))
}

/// Whether a path names a library manifest.
fn is_manifest(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension == LIBRARY_MANIFEST_EXTENSION)
}

/// The canonical model bundles of a bundle JSON file, or of a library manifest's checked contract metadata.
fn model_bundles(path: &Path) -> Result<Vec<CanonicalModelBundle>, Box<dyn std::error::Error>> {
    if is_manifest(path) {
        return Ok(LibraryManifest::read_from_path(path)?
            .contract_metadata
            .models
            .model_bundles);
    }
    Ok(read_model_bundles_from_json(path)?)
}

#[cfg(test)]
mod tests {
    use super::selection;

    /// A bundle with the given stable model id (`null` for a Draft).
    fn bundle(name: &str, stable: &str) -> String {
        format!(
            "{{\"schema_version\": 1, \"stable_model_id\": {stable}, \"logical_type_name\": \"{name}\", \
             \"publishable\": {publishable}, \"fields\": [{{\"name\": \"id\", \"type\": \"int\"}}]}}",
            publishable = stable != "null"
        )
    }

    /// The arguments of one selection.
    fn arguments(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// Two direct bundle files differing only in their stable ids render the same model and answer their own ids; a
    /// Draft answers no id.
    #[test]
    fn direct_files_answer_their_own_identities() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("first.json");
        let second = root.path().join("second.json");
        let draft = root.path().join("draft.json");
        std::fs::write(&first, bundle("Order", "\"example.v1.Order\""))?;
        std::fs::write(&second, bundle("Order", "\"example.v2.Order\""))?;
        std::fs::write(&draft, bundle("Draft", "null"))?;
        let select = |path: &std::path::Path, model: &str| {
            let path = path.to_string_lossy().into_owned();
            selection(&arguments(&["file", &path, model, "incan", "label"]))
        };
        let one = select(&first, "Order")?;
        let two = select(&second, "Order")?;
        assert_eq!(one["rendered"], two["rendered"]);
        assert_eq!(one["stable_model_id"], "example.v1.Order");
        assert_eq!(two["stable_model_id"], "example.v2.Order");
        assert_eq!((one["input"].as_str(), one["profile"].is_null()), (Some("file"), true));
        assert!(select(&draft, "Draft")?["stable_model_id"].is_null());
        Ok(())
    }

    /// A project's declared bundles are one validated set: a model is selected by name or id with the declaring
    /// profile, duplicate names and an unsupported package version are refused, and a missing model names the rest.
    #[test]
    fn project_declarations_select_as_one_validated_set() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let directory = root.path().to_string_lossy().into_owned();
        std::fs::write(root.path().join("order.json"), bundle("Order", "\"example.Order\""))?;
        std::fs::write(root.path().join("item.json"), bundle("Item", "\"example.Item\""))?;
        std::fs::write(root.path().join("again.json"), bundle("Order", "\"example.Again\""))?;
        let package = "{\"schema_version\": 2, \"model_bundles\": []}";
        std::fs::write(root.path().join("package.json"), package)?;
        let project = |model: &str, declared: &[&str]| {
            let mut parts = vec!["project", &directory, "release", model, "json", "the project"];
            parts.extend_from_slice(declared);
            selection(&arguments(&parts))
        };
        let by_name = project("Item", &["order.json", "item.json"])?;
        let by_id = project("example.Item", &["order.json", "item.json"])?;
        assert_eq!(by_name, by_id);
        assert_eq!(
            (by_name["input"].as_str(), by_name["profile"].as_str()),
            (Some("project"), Some("release"))
        );
        assert!(
            by_name["rendered"]
                .as_str()
                .is_some_and(|rendered| rendered.ends_with("}\n"))
        );
        assert!(project("Order", &["order.json", "again.json"]).is_err());
        assert!(project("Order", &["order.json", "package.json"]).is_err());
        let missing = project("Gone", &["order.json"])
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(missing.contains("available: Order"), "{missing}");
        let package_file = root.path().join("package.json").to_string_lossy().into_owned();
        assert!(selection(&arguments(&["file", &package_file, "Order", "incan", "label"])).is_err());
        Ok(())
    }
}
