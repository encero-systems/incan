//! Portable graph source anchors and export-local links; semantic identities are never reconstructed here.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::GraphArtifactError;
use crate::CodegraphRecord;

/// Map only the links that need rewriting. File and call occurrence IDs remain export-local; their source anchors
/// live separately in Loaf-relative span fields.
pub(super) fn identities(
    records: &[CodegraphRecord],
    root: &Path,
) -> Result<BTreeMap<String, String>, GraphArtifactError> {
    let scope = records
        .iter()
        .find_map(|record| match record {
            CodegraphRecord::Header(header) => header.package.as_ref().map(|package| {
                format!(
                    "{}@{}",
                    package.name.as_deref().unwrap_or_default(),
                    package.version.as_deref().unwrap_or_default()
                )
            }),
            _ => None,
        })
        .unwrap_or_default();
    let root = root.to_string_lossy();
    let mut result = BTreeMap::new();
    for record in records {
        let Some(id) = linkage_id(record) else {
            continue;
        };
        let identity = match record {
            CodegraphRecord::Declaration(declaration)
                if declaration.language == crate::CodegraphLanguage::Incan && declaration.stable_identity.is_some() =>
            {
                serde_json::to_vec(&declaration.stable_identity)?
            }
            _ if id.contains(root.as_ref()) => id.replace(root.as_ref(), "@loaf").into_bytes(),
            _ => {
                // Preserve the last occurrence's decision even when it leaves a repeated ID unchanged.
                result.remove(id);
                continue;
            }
        };
        let mut digest = Sha256::new();
        digest.update(scope.as_bytes());
        digest.update([0]);
        digest.update(identity);
        result.insert(id.to_owned(), format!("graph:{:x}", digest.finalize()));
    }
    Ok(result)
}

/// Borrow the export-local link key directly from the record. The header has no link key.
fn linkage_id(record: &CodegraphRecord) -> Option<&str> {
    let id = match record {
        CodegraphRecord::Header(_) => return None,
        CodegraphRecord::File(record) => &record.id,
        CodegraphRecord::Namespace(record) => &record.id,
        CodegraphRecord::Module(record) => &record.id,
        CodegraphRecord::Declaration(record) => &record.id,
        CodegraphRecord::Import(record) => &record.id,
        CodegraphRecord::Export(record) => &record.id,
        CodegraphRecord::Reference(record) => &record.id,
        CodegraphRecord::Call(record) => &record.id,
        CodegraphRecord::Containment(record) => &record.id,
        CodegraphRecord::Diagnostic(record) => &record.id,
        CodegraphRecord::Registry(record) => &record.id,
        CodegraphRecord::CBinding(record) => &record.id,
        CodegraphRecord::CBindingCall(record) => &record.id,
        CodegraphRecord::CBindingFacade(record) => &record.id,
        CodegraphRecord::Capability(record) => &record.id,
    };
    Some(id)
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
