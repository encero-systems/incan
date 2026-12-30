//! Typed optional Rust source bindings in declaration aliases.

use std::sync::LazyLock;

use internal_models_bindings::{Description, Metadata, Value};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_trait_implementation::{open_option, option};

const SELECTOR: &[u8] = b"librsb\0";
const PATH: &[u8] = b"path__";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        SELECTOR,
        "compiler.library.rust-source-binding/1",
        &[ModelField::new(PATH, "definition_path", "option<string>")],
    )
});

/// Preserve a known binding and authorize its independent read under the Rust alias declaration.
pub fn encode(binding: Option<&str>) -> Result<Vec<u8>, String> {
    encode_graph_row(
        SELECTOR,
        &DESCRIPTION,
        vec![required_value(
            PATH,
            option(binding.map(|binding| Value::Text(binding.to_owned()))),
        )],
    )
}

/// Carry the exact native definition spelling into the resolver without opening the full signature.
pub fn decode(bytes: Vec<u8>) -> Result<Option<String>, String> {
    match read_metadata(bytes)? {
        Metadata::Null => Ok(None),
        Metadata::Text(path) => Ok(Some(path)),
        _ => Err("invalid Rust definition path binding".into()),
    }
}

/// Restore the same logical text or absence used by the predecessor when hashing an alias declaration.
pub(crate) fn read_metadata(bytes: Vec<u8>) -> Result<Metadata, String> {
    let fields = decode_graph_row(&bytes, SELECTOR, &DESCRIPTION, 1)?;
    let field = fields
        .into_iter()
        .next()
        .ok_or("missing Rust definition path binding")?;
    match open_option(field.value)? {
        None => Ok(Metadata::Null),
        Some(Value::Text(path)) => Ok(Metadata::Text(path)),
        _ => Err("invalid stored Rust definition path binding".into()),
    }
}
