//! Declared native layout slots and their checked declaration references.

use std::sync::LazyLock;

use incan_lang::interop::RustVisibility;
use incan_lang::interop::metadata::RustStoredField;
use internal_models_bindings::{IntegerValue, Value};
use serde::{Deserialize, Serialize};

use crate::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};

static SCHEMA: LazyLock<Result<(Vec<u8>, Vec<u8>), String>> =
    LazyLock::new(|| crate::incan_call!(internal_models_bindings::native_storage_schema()));

/// One native slot's physical declaration and the exact records that its type reads.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NativeStoredField {
    /// Checked name, carrier and original source visibility of the slot.
    pub field: RustStoredField,
    /// Referenced type declarations, in producer order.
    pub type_records: Vec<LibraryDeclarationKey>,
}

/// The exact native storage model authenticated within the declaring class or enum row.
pub fn schema() -> Result<(&'static [u8], &'static [u8]), String> {
    SCHEMA
        .as_ref()
        .map(|(digest, selector)| (digest.as_slice(), selector.as_slice()))
        .map_err(Clone::clone)
}

/// Project each layout slot once into its declared typed group, with no intermediate metadata tree.
pub fn encode(fields: &[NativeStoredField]) -> Result<Vec<u8>, String> {
    let fields = fields
        .iter()
        .map(|slot| {
            let records = slot
                .type_records
                .iter()
                .map(|key| {
                    let kind = u64::try_from(key.kind.slot()).map_err(|error| error.to_string())?;
                    Ok(Value::Tuple(vec![
                        Value::Integer(IntegerValue::Unsigned(u128::from(kind))),
                        Value::Text(key.identity.clone()),
                    ]))
                })
                .collect::<Result<_, String>>()?;
            let variant = match &slot.field.variant {
                Some(name) => Value::Some(vec![Value::Text(name.clone())]),
                None => Value::NoneValue,
            };
            Ok(Value::Tuple(vec![
                variant,
                Value::Text(slot.field.name.clone()),
                Value::Text(slot.field.type_display.clone()),
                Value::Boolean(slot.field.visibility == RustVisibility::Public),
                Value::List(records),
            ]))
        })
        .collect::<Result<_, String>>()?;
    let mut encoded = schema()?.0.to_vec();
    encoded.extend(crate::incan_call!(internal_models_bindings::encode_native_storage(
        Value::List(fields)
    ))?);
    Ok(encoded)
}

/// Restore only the selected typed slot group. Unknown and earlier forms name both their observed and expected forms.
pub fn decode(encoded: &[u8]) -> Result<Vec<NativeStoredField>, String> {
    let (expected, _) = schema()?;
    let Some(row) = encoded.strip_prefix(expected) else {
        return Err(format!(
            "native storage fields have selected form {}; expected compiler.library.native-storage-fields/1 with form {}",
            crate::hex_text::hexlify(encoded.get(..32).unwrap_or(encoded)),
            crate::hex_text::hexlify(expected),
        ));
    };
    crate::incan_call!(internal_models_bindings::decode_native_storage(row.to_vec()))?
        .into_iter()
        .map(|slot| {
            let type_records = slot
                .type_records
                .into_iter()
                .map(|(kind, identity)| {
                    let slot = usize::try_from(kind).map_err(|error| error.to_string())?;
                    let kind = LibraryDeclarationKind::from_slot(slot).ok_or("unregistered native storage kind")?;
                    Ok(LibraryDeclarationKey { kind, identity })
                })
                .collect::<Result<_, String>>()?;
            Ok(NativeStoredField {
                field: RustStoredField {
                    variant: slot.variant,
                    name: slot.name,
                    type_display: slot.type_display,
                    visibility: if slot.exported {
                        RustVisibility::Public
                    } else {
                        RustVisibility::Restricted
                    },
                },
                type_records,
            })
        })
        .collect()
}
