//! Portable graph source anchors and export-local links; semantic identities are never reconstructed here.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::{Component, MAIN_SEPARATOR, Path, PathBuf};

use incan_loaf_names::path_spelling::physical_spelling;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::GraphArtifactError;
use crate::CodegraphRecord;

/// Map declarations from compiler-proven span-free identities and make every other local linkage opaque. File and
/// call occurrence IDs remain export-local. An ID containing an absolute producer root is rewritten for portability.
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
    // Record IDs spell their files with `/` between components, so the root is matched in that spelling.
    let physical_root = root.is_absolute().then(|| incan_loaf_names::portable(root));
    // A stable identity names one declaration, except overloads whose source signature cannot be projected, such as
    // one naming a `rusttype`: they share every field. Each such overload adds its collision-local ordinal in export
    // order, which stays put while the overloads keep their order.
    // An alias shares its target's stable identity too, and is keyed by where it is declared instead.
    let stable = records
        .iter()
        .map(|record| stable_declaration(record, physical_root.as_deref()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut shared = BTreeMap::<&[u8], usize>::new();
    for identity in stable.iter().flatten() {
        *shared.entry(identity).or_default() += 1;
    }
    let mut ordinals = BTreeMap::<&[u8], usize>::new();
    let mut result = BTreeMap::new();
    for (record, stable) in records.iter().zip(&stable) {
        let value = serde_json::to_value(record)?;
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            continue;
        };
        let mut digest = Sha256::new();
        digest.update(scope.as_bytes());
        digest.update([0]);
        match stable {
            Some(stable) => {
                digest.update(stable);
                if shared.get(stable.as_slice()).is_some_and(|count| *count > 1) {
                    let ordinal = ordinals.entry(stable.as_slice()).or_default();
                    digest.update(format!("\0overload:{ordinal}"));
                    *ordinal += 1;
                }
            }
            None => {
                let Some(root) = physical_root.as_deref().filter(|root| id.contains(*root)) else {
                    result.insert(id.to_owned(), id.to_owned());
                    continue;
                };
                digest.update(id.replace(root, "@loaf"));
            }
        }
        result.insert(id.to_owned(), format!("graph:{:x}", digest.finalize()));
    }
    Ok(result)
}

/// The edit-stable basis of an Incan declaration's graph ID: its serialized stable identity, or an alias's own module
/// and name, since the identity an alias carries is the one of the declaration it resolves to.
fn stable_declaration(
    record: &CodegraphRecord,
    physical_root: Option<&str>,
) -> Result<Option<Vec<u8>>, GraphArtifactError> {
    Ok(match record {
        CodegraphRecord::Declaration(alias)
            if alias.language == crate::CodegraphLanguage::Incan && alias.kind == crate::ALIAS_DECLARATION_KIND =>
        {
            let module = match physical_root {
                Some(root) => alias.module_id.replace(root, "@loaf"),
                None => alias.module_id.clone(),
            };
            Some(format!("{}\0{module}\0{}", alias.kind, alias.name).into_bytes())
        }
        CodegraphRecord::Declaration(declaration)
            if declaration.language == crate::CodegraphLanguage::Incan && declaration.stable_identity.is_some() =>
        {
            Some(serde_json::to_vec(&declaration.stable_identity)?)
        }
        _ => None,
    })
}

/// Relativize a source anchor lexically, including legitimate shared sources outside a Loaf's own directory, and
/// spell it with `/` between components on every host. A source that shares no ancestor with the root, one on
/// another Windows drive, has no relative form and is refused: a portable graph never stores the producer's
/// absolute path. The root has no verbatim prefix, so a Windows source loses its own before the two are compared.
fn relative(root: &Path, path: &str) -> Result<String, GraphArtifactError> {
    let spelled = physical_spelling(path, MAIN_SEPARATOR).unwrap_or(Cow::Borrowed(path));
    let source = Path::new(spelled.as_ref());
    if !source.is_absolute() {
        return Ok(incan_loaf_names::portable(source));
    }
    let mut normalized = PathBuf::new();
    for component in source.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            component => normalized.push(component.as_os_str()),
        }
    }
    let source = normalized.as_path();
    let mut base = root;
    let mut prefix = PathBuf::new();
    while !source.starts_with(base) {
        let Some(parent) = base.parent() else {
            return Err(GraphArtifactError::Unrelated {
                path: path.to_owned(),
                root: root.display().to_string(),
            });
        };
        base = parent;
        prefix.push("..");
    }
    let suffix = source.strip_prefix(base).unwrap_or(source);
    let result = prefix.join(suffix);
    Ok(if result.as_os_str().is_empty() {
        ".".into()
    } else {
        incan_loaf_names::portable(&result)
    })
}

/// A stored source anchor rebased at `root` on a host whose separator is `separator`: the root's text, then each
/// stored name, every one after `separator`. A stored `.` is the root itself. An empty root asks for the portable
/// record: the anchor stays as it is stored, with `/` on every host, so that a re-encoded graph is the same graph on
/// each of them. An absolute anchor, which a graph written before sources on another drive were refused can hold,
/// keeps its own names, a network one with both its leading separators. A drive alone keeps the separator after its
/// colon, without which Windows reads that drive's current folder.
fn restored(root: &str, stored: &str, separator: char) -> String {
    if root.is_empty() {
        return stored.to_owned();
    }
    let absolute = stored.starts_with('/') || stored.as_bytes().get(1) == Some(&b':');
    let mut names = stored.split('/');
    let mut path = if stored.starts_with("//") {
        separator.to_string()
    } else if absolute {
        names.next().unwrap_or_default().to_owned()
    } else {
        root.trim_end_matches(['/', separator]).to_owned()
    };
    for name in names.filter(|name| !name.is_empty() && *name != ".") {
        path.push(separator);
        path.push_str(name);
    }
    let drive_alone = separator == '\\' && path.len() == 2 && path.ends_with(':');
    if path.is_empty() || drive_alone {
        path.push(separator);
    }
    path
}

/// Transform only graph path fields and source spans with `rewrite`; user-authored strings in registry values stay
/// intact.
fn source_paths<E>(value: &mut Value, rewrite: &mut impl FnMut(&str) -> Result<String, E>) -> Result<(), E> {
    match value {
        Value::Array(values) => {
            for value in values {
                source_paths(value, rewrite)?;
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
                        *value = Value::String(rewrite(path)?);
                    }
                } else if !matches!(key.as_str(), "value" | "metadata" | "attributes") {
                    source_paths(value, rewrite)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Store Loaf-relative source anchors and replace only typed top-level graph linkage fields.
pub(super) fn portable(
    value: &mut Value,
    root: &Path,
    ids: &BTreeMap<String, String>,
) -> Result<(), GraphArtifactError> {
    source_paths(value, &mut |path| relative(root, path))?;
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
    Ok(())
}

/// Rebase source anchors for presentation at the consumer's known Loaf source root; graph identities stay portable.
pub(super) fn restore(value: &mut Value, root: &Path) {
    let root = root.to_string_lossy();
    let Ok(()) = source_paths(value, &mut |path| {
        Ok::<_, Infallible>(restored(&root, path, MAIN_SEPARATOR))
    });
}

#[cfg(test)]
mod tests {
    use super::{GraphArtifactError, relative, restored};
    use std::path::Path;

    /// A restored anchor is one spelling of the host's own: the root, then every stored name after the host's
    /// separator, never a mix of the stored `/` and the root's `\`.
    #[test]
    fn a_restored_anchor_is_spelled_with_the_host_separator() {
        assert_eq!(
            restored(r"C:\work\app", "src/a/b.incn", '\\'),
            r"C:\work\app\src\a\b.incn"
        );
        assert_eq!(
            restored(r"C:\work\app\", "../shared/x.incn", '\\'),
            r"C:\work\app\..\shared\x.incn"
        );
        assert_eq!(restored(r"C:\work\app", ".", '\\'), r"C:\work\app");
        assert_eq!(restored(r"C:\work\app", "D:/lib/x.incn", '\\'), r"D:\lib\x.incn");
        assert_eq!(restored(r"C:\", ".", '\\'), r"C:\");
        assert_eq!(restored(r"C:\", "src/a.incn", '\\'), r"C:\src\a.incn");
        assert_eq!(restored(r"C:\work\app", "D:/", '\\'), r"D:\");
        assert_eq!(
            restored(r"\\server\share\app", "src/a.incn", '\\'),
            r"\\server\share\app\src\a.incn"
        );
        assert_eq!(
            restored(r"C:\work\app", "//server/share/x.incn", '\\'),
            r"\\server\share\x.incn"
        );
        assert_eq!(restored("/work/app", "src/a.incn", '/'), "/work/app/src/a.incn");
        assert_eq!(restored("/work/app", ".", '/'), "/work/app");
        assert_eq!(restored("/", "src/a.incn", '/'), "/src/a.incn");
        assert_eq!(restored("/work/app", "/elsewhere/a.incn", '/'), "/elsewhere/a.incn");
        assert_eq!(restored("", "src/a.incn", '/'), "src/a.incn");
        assert_eq!(restored("", ".", '/'), ".");
        assert_eq!(restored("", "../x.incn", '\\'), "../x.incn");
        assert_eq!(restored("", ".", '\\'), ".");
        assert_eq!(restored("", "D:/lib/x.incn", '\\'), "D:/lib/x.incn");
    }

    /// A source that shares an ancestor with the root is stored relative to it; on Unix every absolute source does.
    #[cfg(unix)]
    #[test]
    fn a_source_is_stored_relative_to_the_root() -> Result<(), GraphArtifactError> {
        let root = Path::new("/work/app");
        assert_eq!(relative(root, "/work/app/src/a.incn")?, "src/a.incn");
        assert_eq!(relative(root, "/work/shared/x.incn")?, "../shared/x.incn");
        assert_eq!(relative(root, "/work/app")?, ".");
        Ok(())
    }

    /// A Windows source is stored relative to the root in every spelling of its drive, the verbatim one that a
    /// resolved path has included.
    #[cfg(windows)]
    #[test]
    fn a_verbatim_source_is_stored_relative_to_the_root() -> Result<(), GraphArtifactError> {
        let root = Path::new(r"C:\work\app");
        for source in [
            r"C:\work\app\src\a.incn",
            r"\\?\C:\work\app\src\a.incn",
            r"c:\work\app\src\a.incn",
        ] {
            assert_eq!(relative(root, source)?, "src/a.incn", "{source}");
        }
        assert_eq!(relative(root, r"\\?\C:\work\shared\x.incn")?, "../shared/x.incn");
        assert_eq!(relative(root, r"\\?\C:\work\app")?, ".");
        let share = Path::new(r"\\server\share\app");
        assert_eq!(relative(share, r"\\?\UNC\server\share\app\a.incn")?, "a.incn");
        Ok(())
    }

    /// A Windows source on another drive than the root has no relative form and is refused rather than stored with
    /// the producer's absolute path.
    #[cfg(windows)]
    #[test]
    fn a_source_on_another_drive_is_refused() {
        let refused = relative(Path::new(r"C:\work\app"), r"D:\lib\x.incn");
        assert!(
            matches!(refused, Err(GraphArtifactError::Unrelated { .. })),
            "{refused:?}"
        );
    }
}
