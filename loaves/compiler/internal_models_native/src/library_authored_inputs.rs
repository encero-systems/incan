//! Read the Oven unit key's exact authored sources at the checked Loaf boundary.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use internal_models_bindings::{Description, Value};

use crate::crumb_rows::{ModelField, model_description};
use crate::graph_crumb_fields::decode_graph_row;

const ROOT: &[u8] = b"libsrc\0";
const FILES: &[u8] = b"files_";
const MODEL: &str = "compiler.library.authored-source-inputs/1";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        MODEL,
        &[ModelField::new(FILES, "files", "list<tuple<string,binary>>")],
    )
});

/// Open the exact, ordered source paths and SHA-256 digests selected by one library unit key.
pub fn decode(bytes: &[u8]) -> Result<BTreeMap<String, [u8; 32]>, String> {
    let mut fields = decode_graph_row(bytes, ROOT, &DESCRIPTION, 1)?;
    let Some(Value::List(files)) = fields.pop().map(|field| field.value) else {
        return Err("invalid authored source receipt list".into());
    };
    let mut sources = BTreeMap::new();
    for entry in files {
        let Value::Tuple(fields) = entry else {
            return Err("invalid authored source receipt pair".into());
        };
        let Ok([Value::Text(path), Value::Binary(digest)]) = <[Value; 2]>::try_from(fields) else {
            return Err("invalid authored source receipt path or digest".into());
        };
        if !is_canonical_relative(&path) || sources.last_key_value().is_some_and(|(previous, _)| previous >= &path) {
            return Err("authored source receipt paths must be relative, ordered and distinct".into());
        }
        let digest = digest
            .try_into()
            .map_err(|_| "invalid authored source receipt digest width")?;
        sources.insert(path, digest);
    }
    if sources.is_empty() {
        return Err("checked Loaf publication has no authored source input evidence".into());
    }
    Ok(sources)
}

/// Whether `path` is a canonical producer-relative path on every host: names joined by `/`, none of them empty, `.`
/// or `..`, and none holding `\` or `:`, which Windows reads as a separator, a drive or a stream.
pub(crate) fn is_canonical_relative(path: &str) -> bool {
    path.split('/')
        .all(|part| !matches!(part, "" | "." | "..") && !part.contains(['\\', ':']))
}

#[cfg(test)]
mod tests {
    use super::is_canonical_relative;

    /// A relative path is canonical only in the one spelling every host reads alike.
    #[test]
    fn a_canonical_relative_path_has_one_spelling_on_every_host() {
        for path in ["src/main.incn", "lib.incn", "a/b/c.incn"] {
            assert!(is_canonical_relative(path), "{path}");
        }
        for path in [
            "",
            "/src/a.incn",
            "src//a.incn",
            "./a.incn",
            "../a.incn",
            r"..\x",
            r"C:\x",
            "C:/x",
            r"a\..\b",
            "a.incn:stream",
        ] {
            assert!(!is_canonical_relative(path), "{path}");
        }
    }
}
