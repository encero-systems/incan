//! Native metadata-only lookups under the closed Incan item model, without a declaration-cell byte wrapper.

use std::sync::{Arc, LazyLock};

use incan_lang::interop::metadata::{
    RustAutoTraitImpl, RustItemKind, RustItemMetadata, RustModuleChild, RustModuleChildKind, RustModuleInfo,
    RustThreadSafety, RustVisibility,
};
use internal_models_bindings::{
    Description, Value, ValueField, binary_message, create_budget, crumb_message, description_hash, empty_registry,
    read_record_at, write_encoded_rows,
};
use sha2::{Digest, Sha256};

use crate::crumb_rows::{admit_rows, required_value};
use crate::encoded_descriptions::encoded_descriptions;
use crate::library_declaration_index::{decode_unsigned, unsigned};
use crate::library_native_function as function;
use crate::library_native_macro_signature as macro_signature;
use crate::library_native_trait as native_trait;
use crate::library_native_type as native_type;
use crate::library_trait_implementation::{self as implementation, open_option, option, strings, texts};

const ROOT: &[u8] = b"libnit\0";
const MAXIMUM: i64 = 1_073_741_824;

struct Model {
    descriptions: Vec<Description>,
    dictionary: Arc<Vec<(Vec<u8>, bool)>>,
    digest: Vec<u8>,
    admission: crate::library_record_admission::RecordAdmission,
}

static MODEL: LazyLock<Result<Model, String>> = LazyLock::new(|| {
    // These are small immutable schema dependencies, prepared once per compiler generation, not item payloads.
    let descriptions = internal_models_bindings::native_item_descriptions(&vec![
        function::DESCRIPTION.clone(),
        native_type::DESCRIPTION.clone(),
        native_trait::DESCRIPTION.clone(),
        macro_signature::DESCRIPTION.clone(),
        implementation::DESCRIPTION.clone(),
    ])?;
    let mut budget = budget()?;
    let mut hash = Sha256::new_with_prefix(b"compiler.library.native-item-closure/2\0");
    for description in &descriptions {
        hash.update(
            description_hash(&description.metadata, &mut budget, false)
                .map_err(|error| crumb_message(&error))?
                .digest,
        );
    }
    Ok(Model {
        dictionary: encoded_descriptions(&descriptions)?,
        admission: crate::library_record_admission::RecordAdmission::prepare(ROOT, &descriptions)?,
        descriptions,
        digest: hash.finalize().to_vec(),
    })
});

/// The exact closed model identity that the containing archive authenticates before reading any item.
pub fn schema() -> Result<(&'static [u8], &'static [u8]), String> {
    let model = MODEL.as_ref().map_err(Clone::clone)?;
    Ok((&model.digest, ROOT))
}

/// Admit the actual closed item root and dictionary before its bytes can be published at a whole-record address.
pub(crate) fn admits_publication(bytes: &[u8]) -> Result<bool, String> {
    let model = MODEL.as_ref().map_err(Clone::clone)?;
    Ok(bytes
        .strip_prefix(model.digest.as_slice())
        .is_some_and(|row| model.admission.admits(row)))
}

/// Whether a canonical record is this source-position-free item model.
pub fn matches(bytes: &[u8]) -> Result<bool, String> {
    Ok(bytes.starts_with(schema()?.0))
}

/// Encode each extracted fact once, preserving all native alternatives even without a declaration key.
pub fn encode(item: &RustItemMetadata) -> Result<Vec<u8>, String> {
    let model = MODEL.as_ref().map_err(Clone::clone)?;
    let mut budget = budget()?;
    let registry = empty_registry(&mut budget).map_err(|error| crumb_message(&error))?;
    let row = internal_models_bindings::RowRecord {
        key: ROOT.to_vec(),
        value: Value::Record(vec![
            required_value(b"canpth", Value::Text(item.canonical_path.clone())),
            required_value(b"defpth", option(item.definition_path.clone().map(Value::Text))),
            required_value(b"public", Value::Boolean(item.visibility == RustVisibility::Public)),
            required_value(b"kind__", kind(&item.kind)),
        ]),
    };
    let mut bytes = model.digest.clone();
    bytes.extend(
        write_encoded_rows(&model.dictionary, &vec![row], &registry, false, &mut budget)
            .map_err(|error| crumb_message(&error))?,
    );
    Ok(bytes)
}

/// Admit only the current model, and project validated native display spellings before restoring domain values.
pub fn decode(bytes: &[u8], project: Option<&dyn Fn(&str) -> Option<String>>) -> Result<RustItemMetadata, String> {
    let model = MODEL.as_ref().map_err(Clone::clone)?;
    let row = bytes.strip_prefix(model.digest.as_slice()).ok_or_else(|| {
        format!(
            "native item format {} differs from selected form {}",
            crate::hex_text::hexlify(&bytes[..bytes.len().min(32)]),
            crate::hex_text::hexlify(&model.digest),
        )
    })?;
    let mut budget = budget()?;
    let rows = admit_rows(row, model.descriptions.clone(), MAXIMUM, &mut budget)?;
    if internal_models_bindings::row_count(&rows) != 1 {
        return Err("native item requires exactly one row".into());
    }
    let row = read_record_at(&rows, 0, &mut budget).map_err(|error| binary_message(&error))?;
    if row.key != ROOT {
        return Err("native item has another root selector".into());
    }
    let mut value = row.value;
    if let Some(project) = project {
        project_text(&mut value, project);
    }
    let Value::Record(fields) = value else {
        return Err("native item is not a record".into());
    };
    let [Value::Text(canonical_path), definition, Value::Boolean(public), kind] =
        take(fields, [b"canpth", b"defpth", b"public", b"kind__"])?
    else {
        return Err("invalid native item header".into());
    };
    Ok(RustItemMetadata {
        canonical_path,
        definition_path: open_option(definition)?.map(text).transpose()?,
        visibility: if public {
            RustVisibility::Public
        } else {
            RustVisibility::Restricted
        },
        kind: restore_kind(kind)?,
    })
}

/// The same cumulative allowance as the retired publication codec; a conversion must not reduce supported inputs.
fn budget() -> Result<internal_models_bindings::Budget, String> {
    create_budget(MAXIMUM, 16_777_216, 512).map_err(|error| crumb_message(&error))
}

/// Bind native alternatives to their declared selectors, leaving implementation templates as typed nested records.
fn kind(kind: &RustItemKind) -> Value {
    let (tag, fields): (&[u8], Vec<ValueField>) = match kind {
        RustItemKind::Module(info) => (
            b"module",
            vec![required_value(
                b"child_",
                Value::List(
                    info.children
                        .iter()
                        .map(|child| {
                            Value::Tuple(vec![
                                Value::Text(child.name.clone()),
                                unsigned(child_kind(child.kind_hint)),
                            ])
                        })
                        .collect(),
                ),
            )],
        ),
        RustItemKind::Type(info) => (
            b"type__",
            vec![
                required_value(b"kind__", option(Some(native_type::type_info(info, false)))),
                required_value(b"impls_", templates(&info.implemented_traits)),
            ],
        ),
        RustItemKind::Function(info) => (b"fn____", function_fields(info)),
        RustItemKind::Constant { type_display } => (
            b"const_",
            vec![required_value(b"type__", Value::Text(type_display.clone()))],
        ),
        RustItemKind::Trait(info) => (
            b"trait_",
            vec![
                required_value(b"trait_", native_trait::trait_value(info)),
                required_value(b"impls_", templates(&info.implementations)),
            ],
        ),
        RustItemKind::Macro(info) => {
            let [forms, derives] = macro_signature::macro_fields(info);
            (
                b"macro_",
                vec![required_value(b"derive", derives), required_value(b"forms_", forms)],
            )
        }
        RustItemKind::Unsupported { description } => (
            b"unsupp",
            vec![required_value(b"reason", Value::Text(description.clone()))],
        ),
        RustItemKind::ThreadSafety(info) => (
            b"thread",
            vec![
                required_value(b"params", texts(&info.type_params)),
                required_value(
                    b"deflts",
                    Value::List(
                        info.type_param_defaults
                            .iter()
                            .map(|text| option(text.clone().map(Value::Text)))
                            .collect(),
                    ),
                ),
                required_value(b"parts_", option(info.parts.as_deref().map(texts))),
                required_value(
                    b"impls_",
                    Value::List(
                        info.implementations
                            .iter()
                            .map(|proof| {
                                Value::Tuple(vec![
                                    template(&proof.template),
                                    Value::Boolean(proof.negative),
                                    Value::Boolean(proof.complete),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ],
        ),
    };
    Value::Enum(tag.to_vec(), fields)
}

/// Preserve the callable's exact field contracts without creating a temporary encoded function signature.
fn function_fields(info: &incan_lang::interop::metadata::RustFunctionSig) -> Vec<ValueField> {
    [
        b"async_", b"bounds", b"params", b"recvrs", b"return", b"typarm", b"unsafe",
    ]
    .into_iter()
    .zip(function::callable_fields(info))
    .map(|(key, value)| required_value(key, value))
    .collect()
}

/// One inline implementation owns its typed fields; declaration identities are already excluded by the domain type.
fn template(item: &incan_lang::interop::metadata::RustImplTemplate) -> Value {
    Value::Record(implementation::template_fields(item))
}

/// Project an owner's implementation inventory once, without an intermediate signature buffer per template.
fn templates(items: &[incan_lang::interop::metadata::RustImplementedTrait]) -> Value {
    Value::List(items.iter().map(|item| template(item)).collect())
}

/// Restore the selected closed native alternative, never falling back to an earlier metadata envelope.
fn restore_kind(value: Value) -> Result<RustItemKind, String> {
    let Value::Enum(tag, fields) = value else {
        return Err("native item kind is not a closed alternative".into());
    };
    Ok(match tag.as_slice() {
        b"module" => {
            let [children] = take(fields, [b"child_"])?;
            RustItemKind::Module(RustModuleInfo {
                children: list(children, |value| {
                    let [Value::Text(name), hint] = tuple(value)? else {
                        return Err("invalid native module child".into());
                    };
                    Ok(RustModuleChild {
                        name,
                        kind_hint: read_child_kind(decode_unsigned(hint)?)?,
                    })
                })?,
            })
        }
        b"type__" => {
            let [info, implementations] = take(fields, [b"kind__", b"impls_"])?;
            let mut info = native_type::read_type_info(open_option(info)?.ok_or("native item type is absent")?)?;
            info.implemented_traits = list(implementations, read_template)?;
            RustItemKind::Type(info)
        }
        b"fn____" => RustItemKind::Function(function::restore_fields(take(
            fields,
            [
                b"async_", b"bounds", b"params", b"recvrs", b"return", b"typarm", b"unsafe",
            ],
        )?)?),
        b"const_" => {
            let [display] = take(fields, [b"type__"])?;
            RustItemKind::Constant {
                type_display: text(display)?,
            }
        }
        b"trait_" => {
            let [value, implementations] = take(fields, [b"trait_", b"impls_"])?;
            let Value::Tuple(value) = value else {
                return Err("invalid native item trait".into());
            };
            let mut info = native_trait::read_trait(value)?;
            info.implementations = list(implementations, read_template)?;
            RustItemKind::Trait(info)
        }
        b"macro_" => {
            let [Value::List(derives), Value::List(forms)] = take(fields, [b"derive", b"forms_"])? else {
                return Err("invalid native item macro".into());
            };
            RustItemKind::Macro(macro_signature::read_macro_fields(forms, derives)?)
        }
        b"unsupp" => {
            let [reason] = take(fields, [b"reason"])?;
            RustItemKind::Unsupported {
                description: text(reason)?,
            }
        }
        b"thread" => {
            let [params, defaults, parts, implementations] =
                take(fields, [b"params", b"deflts", b"parts_", b"impls_"])?;
            RustItemKind::ThreadSafety(RustThreadSafety {
                type_params: strings(params)?,
                type_param_defaults: list(defaults, |value| open_option(value)?.map(text).transpose())?,
                parts: open_option(parts)?.map(strings).transpose()?,
                implementations: list(implementations, |value| {
                    let [template, Value::Boolean(negative), Value::Boolean(complete)] = tuple(value)? else {
                        return Err("invalid native auto-trait implementation".into());
                    };
                    Ok(RustAutoTraitImpl {
                        template: read_template(template)?,
                        negative,
                        complete,
                    })
                })?,
            })
        }
        _ => return Err("unknown selected native item alternative".into()),
    })
}

/// Materialize a nested template exactly once from its admitted fields.
fn read_template(value: Value) -> Result<incan_lang::interop::metadata::RustImplementedTrait, String> {
    let Value::Record(fields) = value else {
        return Err("invalid native item implementation".into());
    };
    implementation::restore_fields(fields).map(Into::into)
}

/// Read the fixed small field set by identity, independent of the schema dictionary's ordering.
fn take<const N: usize>(mut fields: Vec<ValueField>, keys: [&[u8]; N]) -> Result<[Value; N], String> {
    let mut values = Vec::with_capacity(N);
    for key in keys {
        let position = fields
            .iter()
            .position(|field| field.identity == key)
            .ok_or("missing native item field")?;
        values.push(fields.swap_remove(position).value);
    }
    if !fields.is_empty() {
        return Err("unexpected native item field".into());
    }
    values.try_into().map_err(|_| "invalid native item field count".into())
}

/// Restore an ordered native collection, transferring each field into its single domain owner.
fn list<T>(value: Value, mut read: impl FnMut(Value) -> Result<T, String>) -> Result<Vec<T>, String> {
    let Value::List(items) = value else {
        return Err("invalid native item list".into());
    };
    items.into_iter().map(&mut read).collect()
}

/// Accept the exact arity declared for one nested native item tuple.
fn tuple<const N: usize>(value: Value) -> Result<[Value; N], String> {
    let Value::Tuple(items) = value else {
        return Err("invalid native item tuple".into());
    };
    items.try_into().map_err(|_| "invalid native item tuple arity".into())
}

/// Accept a native spelling without coercing other scalar domains.
fn text(value: Value) -> Result<String, String> {
    match value {
        Value::Text(text) => Ok(text),
        _ => Err("invalid native item text".into()),
    }
}

/// A module summary carries the stable, closed child classification rather than its spelling.
fn child_kind(kind: RustModuleChildKind) -> u64 {
    match kind {
        RustModuleChildKind::Module => 0,
        RustModuleChildKind::Type => 1,
        RustModuleChildKind::Function => 2,
        RustModuleChildKind::Constant => 3,
        RustModuleChildKind::Trait => 4,
        RustModuleChildKind::Other => 5,
    }
}

/// Refuse unknown module-child tags within an explicitly selected current item.
fn read_child_kind(kind: u64) -> Result<RustModuleChildKind, String> {
    Ok(match kind {
        0 => RustModuleChildKind::Module,
        1 => RustModuleChildKind::Type,
        2 => RustModuleChildKind::Function,
        3 => RustModuleChildKind::Constant,
        4 => RustModuleChildKind::Trait,
        5 => RustModuleChildKind::Other,
        _ => return Err("unknown native module child kind".into()),
    })
}

/// Apply the consuming unit's validated name resolver directly to admitted text cells, leaving identities untouched.
fn project_text(value: &mut Value, project: &dyn Fn(&str) -> Option<String>) {
    match value {
        Value::Text(text) => {
            if let Some(name) = project(text) {
                *text = name;
            }
        }
        Value::Record(fields) | Value::Enum(_, fields) => fields
            .iter_mut()
            .for_each(|field| project_text(&mut field.value, project)),
        Value::List(items) | Value::Tuple(items) | Value::Some(items) => {
            items.iter_mut().for_each(|item| project_text(item, project))
        }
        _ => {}
    }
}

#[cfg(test)]
pub(crate) mod tests;
