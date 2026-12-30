//! Rust traits stored with the same checked callable, bound, and macro shapes as other native facts.

use std::sync::LazyLock;

use incan_lang::interop::metadata::{RustItemKind, RustTraitAssoc, RustTraitInfo};
use internal_models_bindings::{Description, Metadata, Value};
use serde::Serialize;

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_declaration_index::{decode_unsigned, unsigned};
use crate::library_native_function::{CALLABLE_LAYOUT, callable, read_callable};
use crate::library_native_macro_signature::{MACRO_LAYOUT, macro_fields, read_macro_fields};
use crate::library_trait_implementation::{
    BOUND_LAYOUT, encode_bounds, open_option, option, read_bound, strings, texts,
};

const ROOT: &[u8] = b"libtrt\0";
const DIGEST: &[u8] = b"digest";
const PATH: &[u8] = b"path__";
const SLOTS: &[u8] = b"slots_";
const SHAPE: &[u8] = b"trait_";

pub(crate) static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    let shape = format!(
        "tuple<boolean,option<boolean>,boolean,boolean,list<string>,{BOUND_LAYOUT},list<tuple<string,option<{CALLABLE_LAYOUT}>,option<string>>>,option<{MACRO_LAYOUT}>>"
    );
    model_description(
        ROOT,
        "compiler.library.rust-trait-signature/1",
        &[
            ModelField::new(DIGEST, "signature_digest", "binary"),
            ModelField::new(PATH, "path", "option<string>"),
            ModelField::new(SLOTS, "implementations", "list<u32>"),
            ModelField::new(SHAPE, "native_trait", &shape),
        ],
    )
});

/// Store one checked trait signature and only the ordinals of its implementation templates.
pub fn encode(
    path: Option<&str>,
    info: &RustTraitInfo,
    digest: &[u8; 32],
    implementations: &[u32],
) -> Result<Vec<u8>, String> {
    if info.implementations.len() != implementations.len() {
        return Err("native trait signature has mismatched implementation references".into());
    }
    let declaration = trait_value(info);
    encode_graph_row(
        ROOT,
        &DESCRIPTION,
        vec![
            required_value(DIGEST, Value::Binary(digest.to_vec())),
            required_value(PATH, option(path.map(|path| Value::Text(path.to_owned())))),
            required_value(
                SLOTS,
                Value::List(implementations.iter().map(|&slot| unsigned(u64::from(slot))).collect()),
            ),
            required_value(SHAPE, declaration),
        ],
    )
}

/// Project the trait surface once, independently of its implementation inventory.
pub(crate) fn trait_value(info: &RustTraitInfo) -> Value {
    Value::Tuple(vec![
        Value::Boolean(info.is_in_prelude),
        option(info.is_auto_trait.map(Value::Boolean)),
        Value::Boolean(info.compiler_provided),
        Value::Boolean(info.implementation_templates_complete),
        texts(&info.type_params),
        encode_bounds(&info.bounds),
        Value::List(info.items.iter().map(associated_item).collect()),
        option(
            info.derive_macro
                .as_ref()
                .map(|derive| Value::Tuple(Vec::from(macro_fields(derive)))),
        ),
    ])
}

/// Own one associated declaration in the trait namespace, with callable and constant fields selected separately.
fn associated_item(item: &RustTraitAssoc) -> Value {
    let (name, signature, constant) = match item {
        RustTraitAssoc::Function { name, signature } => (name, Some(callable(signature)), None),
        RustTraitAssoc::TypeAlias { name } => (name, None, None),
        RustTraitAssoc::Constant { name, type_display } => (name, None, Some(Value::Text(type_display.clone()))),
    };
    Value::Tuple(vec![Value::Text(name.clone()), option(signature), option(constant)])
}

/// Recover the trait lookup projection and its template selectors without reading the referenced implementations.
pub fn read_metadata(bytes: Vec<u8>) -> Result<Metadata, String> {
    let values = decode_graph_row(&bytes, ROOT, &DESCRIPTION, 4)?;
    let Ok(
        [
            Value::Binary(digest),
            path,
            Value::List(slots),
            Value::Tuple(declaration),
        ],
    ) = <[Value; 4]>::try_from(values.into_iter().map(|field| field.value).collect::<Vec<_>>())
    else {
        return Err("invalid native trait signature fields".into());
    };
    let digest: [u8; 32] = digest
        .try_into()
        .map_err(|_| "invalid Rust trait signature digest width")?;
    let path = match open_option(path)? {
        None => None,
        Some(Value::Text(path)) => Some(path),
        _ => return Err("invalid Rust trait definition path".into()),
    };
    let implementation_slots = slots
        .into_iter()
        .map(|slot| u32::try_from(decode_unsigned(slot)?).map_err(|error| error.to_string()))
        .collect::<Result<_, _>>()?;
    crate::library_fact_values::project(&TraitProjection {
        path,
        kind: RustItemKind::Trait(read_trait(declaration)?),
        signature_digest: crate::hex_text::hexlify(&digest),
        implementation_slots,
    })
}

/// Decode the checked trait shape, leaving the implementation inventory for its owning record reader.
pub(crate) fn read_trait(fields: Vec<Value>) -> Result<RustTraitInfo, String> {
    let Ok(
        [
            Value::Boolean(is_in_prelude),
            is_auto_trait,
            Value::Boolean(compiler_provided),
            Value::Boolean(implementation_templates_complete),
            type_params,
            Value::List(bounds),
            Value::List(items),
            derive_macro,
        ],
    ) = <[Value; 8]>::try_from(fields)
    else {
        return Err("invalid native trait fields".into());
    };
    let is_auto_trait = match open_option(is_auto_trait)? {
        None => None,
        Some(Value::Boolean(classification)) => Some(classification),
        _ => return Err("invalid native auto-trait classification".into()),
    };
    let derive_macro = open_option(derive_macro)?
        .map(|value| {
            let Value::Tuple(fields) = value else {
                return Err("invalid associated Rust derive".into());
            };
            let Ok([Value::List(forms), Value::List(derived)]) = <[Value; 2]>::try_from(fields) else {
                return Err("invalid associated Rust derive fields".into());
            };
            read_macro_fields(forms, derived)
        })
        .transpose()?;
    Ok(RustTraitInfo {
        is_in_prelude,
        is_auto_trait,
        compiler_provided,
        implementation_templates_complete,
        type_params: strings(type_params)?,
        bounds: bounds.into_iter().map(read_bound).collect::<Result<_, _>>()?,
        items: items.into_iter().map(read_item).collect::<Result<_, _>>()?,
        implementations: Vec::new(),
        derive_macro,
    })
}

/// Restore the one associated item named by the selected trait member.
fn read_item(value: Value) -> Result<RustTraitAssoc, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid native trait member".into());
    };
    let Ok([Value::Text(name), signature, constant]) = <[Value; 3]>::try_from(fields) else {
        return Err("invalid native trait member fields".into());
    };
    match (open_option(signature)?, open_option(constant)?) {
        (Some(signature), None) => Ok(RustTraitAssoc::Function {
            name,
            signature: read_callable(signature)?,
        }),
        (None, Some(Value::Text(type_display))) => Ok(RustTraitAssoc::Constant { name, type_display }),
        (None, None) => Ok(RustTraitAssoc::TypeAlias { name }),
        _ => Err("invalid native trait member alternative".into()),
    }
}

/// The established Rust lookup fields reconstructed from the compact trait signature.
#[derive(Serialize)]
struct TraitProjection {
    path: Option<String>,
    kind: RustItemKind,
    signature_digest: String,
    implementation_slots: Vec<u32>,
}
