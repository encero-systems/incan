//! Portable graph source anchors and export-local links; semantic identities are never reconstructed here.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::GraphArtifactError;
use crate::{CodegraphHeaderRecord, CodegraphRecord};

/// Scope export-local links to the graph's package and version.
pub(super) fn identity_scope(header: &CodegraphHeaderRecord) -> String {
    header
        .package
        .as_ref()
        .map(|package| {
            format!(
                "{}@{}",
                package.name.as_deref().unwrap_or_default(),
                package.version.as_deref().unwrap_or_default()
            )
        })
        .unwrap_or_default()
}

/// Replace a physical source root in a Rust occurrence or another export-local ID.
pub(super) fn physical_identity(id: &str, root: &Path, scope: &str) -> Option<String> {
    let root = root.is_absolute().then(|| root.to_string_lossy())?;
    id.contains(root.as_ref())
        .then(|| scoped_identity(scope, id.replace(root.as_ref(), "@loaf").as_bytes()))
}

/// Hash one normalized identity using the artifact's established scope separator.
fn scoped_identity(scope: &str, identity: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(scope.as_bytes());
    digest.update([0]);
    digest.update(identity);
    format!("graph:{:x}", digest.finalize())
}

/// Map declarations from compiler-proven span-free identities and make every other local linkage opaque. File and
/// call occurrence IDs remain export-local. An ID containing an absolute producer root is rewritten for portability.
pub(super) fn identities(
    records: &[CodegraphRecord],
    root: &Path,
) -> Result<BTreeMap<String, String>, GraphArtifactError> {
    let scope = records
        .iter()
        .find_map(|record| match record {
            CodegraphRecord::Header(header) if header.package.is_some() => Some(identity_scope(header)),
            _ => None,
        })
        .unwrap_or_default();
    identities_in_scope(records, root, &scope)
}

/// Resolve the rewritten IDs in a set of link targets under an already selected package scope.
pub(super) fn identities_in_scope(
    records: &[CodegraphRecord],
    root: &Path,
    scope: &str,
) -> Result<BTreeMap<String, String>, GraphArtifactError> {
    let mut result = BTreeMap::new();
    for record in records {
        let value = serde_json::to_value(record)?;
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            continue;
        };
        let identity = match record {
            CodegraphRecord::Declaration(declaration)
                if declaration.language == crate::CodegraphLanguage::Incan && declaration.stable_identity.is_some() =>
            {
                Some(scoped_identity(
                    scope,
                    &serde_json::to_vec(&declaration.stable_identity)?,
                ))
            }
            _ => physical_identity(id, root, scope),
        };
        if let Some(identity) = identity {
            result.insert(id.to_owned(), identity);
        } else {
            result.remove(id);
        }
    }
    Ok(result)
}

/// Relativize a source anchor lexically, including legitimate shared sources outside a Loaf's own directory.
fn relative(root: &Path, path: &str) -> String {
    let path = Path::new(path);
    if !path.is_absolute() {
        return path.to_string_lossy().into_owned();
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            component => normalized.push(component.as_os_str()),
        }
    }
    let path = normalized.as_path();
    let mut base = root;
    let mut prefix = PathBuf::new();
    while !path.starts_with(base) {
        let Some(parent) = base.parent() else {
            return path.to_string_lossy().into_owned();
        };
        base = parent;
        prefix.push("..");
    }
    let suffix = path.strip_prefix(base).unwrap_or(path);
    let result = prefix.join(suffix);
    if result.as_os_str().is_empty() {
        ".".into()
    } else {
        result.to_string_lossy().into_owned()
    }
}

/// Transform only graph path fields and source spans; user-authored strings in registry values stay intact.
fn source_paths(value: &mut Value, root: &Path, restore: bool) {
    match value {
        Value::Array(values) => {
            for value in values {
                source_paths(value, root, restore);
            }
        }
        Value::Object(fields) => {
            let source_span = fields.contains_key("start_line") && fields.contains_key("end_line");
            let file_record = fields.get("record").and_then(Value::as_str) == Some("file");
            for (key, value) in fields {
                if ((source_span && key == "file")
                    || (file_record && key == "path")
                    || matches!(key.as_str(), "root_path" | "project_root" | "source_root"))
                    && value.is_string()
                {
                    if let Some(path) = value.as_str() {
                        *value = Value::String(if restore {
                            root.join(path).to_string_lossy().into_owned()
                        } else {
                            relative(root, path)
                        });
                    }
                } else if !matches!(key.as_str(), "value" | "metadata" | "attributes") {
                    source_paths(value, root, restore);
                }
            }
        }
        _ => {}
    }
}

/// Store Loaf-relative source anchors and replace only typed top-level graph linkage fields.
pub(super) fn portable(value: &mut Value, root: &Path, ids: &BTreeMap<String, String>) {
    source_paths(value, root, false);
    if let Some(fields) = value.as_object_mut() {
        for key in [
            "id",
            "file_id",
            "module_id",
            "owner_id",
            "target_id",
            "parent_id",
            "child_id",
            "declaration_id",
            "import_id",
            "source_id",
            // A checked C call's and facade's links name records of the same export; mapped like the others, a
            // reused export never carries the producing checkout's paths in them.
            "call_id",
            "binding_id",
            "owner_declaration_id",
            "facade_declaration_id",
            "bridge_declaration_id",
        ] {
            if let Some(value) = fields.get_mut(key)
                && let Some(mapped) = value.as_str().and_then(|id| ids.get(id))
            {
                *value = Value::String(mapped.clone());
            }
        }
        if let Some(Value::Array(links)) = fields.get_mut("raw_call_ids") {
            for link in links {
                if let Some(mapped) = link.as_str().and_then(|id| ids.get(id)) {
                    *link = Value::String(mapped.clone());
                }
            }
        }
    }
}

/// Rebase source anchors for presentation at the consumer's known Loaf source root; graph identities stay portable.
pub(super) fn restore(value: &mut Value, root: &Path) {
    source_paths(value, root, true);
}
