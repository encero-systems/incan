//! Checked Rust macro invocation forms and observed derive evidence.

use std::sync::LazyLock;

use incan_lang::interop::metadata::{RustExpandedDeriveTrait, RustItemKind, RustMacroForm, RustMacroInfo};
use internal_models_bindings::{Description, Metadata, Value};
use serde::Serialize;

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_declaration_index::{decode_unsigned, unsigned};
use crate::library_trait_implementation::{associated, open_option, option, read_associated};

const FORMAT: &[u8] = b"INCMAC01";
const ROOT: &[u8] = b"librmc\0";
const DERIVES: &[u8] = b"derive";
const DIGEST: &[u8] = b"digest";
const FORMS: &[u8] = b"forms_";
const PATH: &[u8] = b"path__";
const DERIVE_LAYOUT: &str = "list<tuple<string,list<tuple<string,string>>>>";
pub(crate) const MACRO_LAYOUT: &str = "tuple<list<u8>,list<tuple<string,list<tuple<string,string>>>>>";

pub(crate) static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    model_description(
        ROOT,
        "compiler.library.rust-macro-signature/1",
        &[
            ModelField::new(DERIVES, "expanded_traits", DERIVE_LAYOUT),
            ModelField::new(DIGEST, "signature_digest", "binary"),
            ModelField::new(FORMS, "forms", "list<u8>"),
            ModelField::new(PATH, "path", "option<string>"),
        ],
    )
});

/// Dispatch the independently typed macro shape within the shared function declaration family.
pub(crate) fn matches(bytes: &[u8]) -> bool {
    bytes.starts_with(FORMAT)
}

/// Publish the actual Rust macro's invocation authority and the derive traits it already proved.
pub fn encode(path: Option<&str>, signature: &RustMacroInfo, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
    let [forms, derived] = macro_fields(signature);
    let mut encoded = FORMAT.to_vec();
    encoded.extend(encode_graph_row(
        ROOT,
        &DESCRIPTION,
        vec![
            required_value(DERIVES, derived),
            required_value(DIGEST, Value::Binary(digest.to_vec())),
            required_value(FORMS, forms),
            required_value(PATH, option(path.map(|path| Value::Text(path.to_owned())))),
        ],
    )?);
    Ok(encoded)
}

/// Project the same macro authority when the trait namespace also owns a derive.
pub(crate) fn macro_fields(signature: &RustMacroInfo) -> [Value; 2] {
    let derived = signature.expanded_traits.iter().map(|derive| {
        Value::Tuple(vec![
            Value::Text(derive.path.clone()),
            associated(&derive.associated_type_bindings),
        ])
    });
    let forms = signature.forms.iter().map(|form| {
        unsigned(match form {
            RustMacroForm::Derive => 0,
            RustMacroForm::Attribute => 1,
        })
    });
    [Value::List(forms.collect()), Value::List(derived.collect())]
}

/// Restore the checked macro evidence under its predecessor semantic signature.
pub(crate) fn read_metadata(bytes: &[u8]) -> Result<Metadata, String> {
    let bytes = bytes
        .strip_prefix(FORMAT)
        .ok_or("invalid Rust macro signature profile")?;
    let fields = decode_graph_row(bytes, ROOT, &DESCRIPTION, 4)?;
    let Ok([Value::List(derived), Value::Binary(digest), Value::List(forms), path]) =
        <[Value; 4]>::try_from(fields.into_iter().map(|field| field.value).collect::<Vec<_>>())
    else {
        return Err("invalid Rust macro signature fields".into());
    };
    if digest.len() != 32 {
        return Err("invalid Rust macro signature digest width".into());
    }
    let path = match open_option(path)? {
        None => None,
        Some(Value::Text(path)) => Some(path),
        _ => return Err("invalid Rust macro definition path".into()),
    };
    crate::library_fact_values::project(&Predecessor {
        path,
        kind: RustItemKind::Macro(read_macro_fields(forms, derived)?),
        signature_digest: crate::hex_text::hexlify(&digest),
    })
}

/// Restore the same Rust macro facts from its own or its associated trait signature.
pub(crate) fn read_macro_fields(forms: Vec<Value>, derived: Vec<Value>) -> Result<RustMacroInfo, String> {
    let forms = forms
        .into_iter()
        .map(|form| match decode_unsigned(form)? {
            0 => Ok(RustMacroForm::Derive),
            1 => Ok(RustMacroForm::Attribute),
            _ => Err("invalid Rust macro invocation form".into()),
        })
        .collect::<Result<_, String>>()?;
    let expanded_traits = derived.into_iter().map(read_derive).collect::<Result<_, _>>()?;
    Ok(RustMacroInfo { forms, expanded_traits })
}

/// Open one observed derive implementation and its independently typed associated values.
fn read_derive(value: Value) -> Result<RustExpandedDeriveTrait, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid Rust macro derive evidence".into());
    };
    let Ok([Value::Text(path), associated]) = <[Value; 2]>::try_from(fields) else {
        return Err("invalid Rust macro derive fields".into());
    };
    Ok(RustExpandedDeriveTrait {
        path,
        associated_type_bindings: read_associated(associated)?,
    })
}

#[derive(Serialize)]
struct Predecessor {
    path: Option<String>,
    kind: RustItemKind,
    signature_digest: String,
}
