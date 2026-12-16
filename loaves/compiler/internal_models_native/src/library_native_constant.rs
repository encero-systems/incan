//! Typed signatures for selected Rust constants and statics.

use std::sync::LazyLock;

use incan_lang::interop::RustItemKind;
use internal_models_bindings::{Description, Metadata, Value};
use serde::Serialize;

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_trait_implementation::{open_option, option};

const ROOT: &[u8] = b"librct\0";
const DIGEST: &[u8] = b"digest";
const PATH: &[u8] = b"path__";
const TYPE: &[u8] = b"type__";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        "compiler.library.rust-constant-signature/1",
        &[
            ModelField::new(DIGEST, "signature_digest", "binary"),
            ModelField::new(PATH, "path", "option<string>"),
            ModelField::new(TYPE, "type_display", "string"),
        ],
    )
});

/// Store the checked native type and its optional definition path while leaving value storage in its own field.
pub fn encode(path: Option<&str>, type_display: &str, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
    encode_graph_row(
        ROOT,
        &DESCRIPTION,
        vec![
            required_value(DIGEST, Value::Binary(digest.to_vec())),
            required_value(PATH, option(path.map(|path| Value::Text(path.to_owned())))),
            required_value(TYPE, Value::Text(type_display.to_owned())),
        ],
    )
}

/// Restore the predecessor projection used for display substitutions, native reopening, and semantic hashing.
pub fn read_metadata(bytes: Vec<u8>) -> Result<Metadata, String> {
    if !bytes.starts_with(b"CRMB\x01") {
        return crate::library_fact_values::read_embedded(bytes);
    }
    let fields = decode_graph_row(&bytes, ROOT, &DESCRIPTION, 3)?;
    let Ok([Value::Binary(digest), path, Value::Text(type_display)]) =
        <[Value; 3]>::try_from(fields.into_iter().map(|field| field.value).collect::<Vec<_>>())
    else {
        return Err("invalid Rust constant signature fields".into());
    };
    if digest.len() != 32 {
        return Err("invalid Rust constant signature digest width".into());
    }
    let path = match open_option(path)? {
        Some(Value::Text(path)) => Some(path),
        None => None,
        _ => return Err("invalid Rust constant definition path".into()),
    };
    crate::library_fact_values::project(&Predecessor {
        path,
        kind: RustItemKind::Constant { type_display },
        signature_digest: crate::hex_text::hexlify(&digest),
    })
}

#[derive(Serialize)]
struct Predecessor {
    path: Option<String>,
    kind: RustItemKind,
    signature_digest: String,
}
