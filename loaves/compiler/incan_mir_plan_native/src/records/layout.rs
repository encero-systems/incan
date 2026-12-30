//! Retain every concrete native layout field, checked carrier type and generic instance request without deriving
//! storage or semantic identities during decoding.

use crate::plan::{EnumDeclaration, ModelDeclaration, ZipCarrier};
use crate::positions::WirePositions;
use crate::record_types::CheckedType;
use crate::records::wire_layout_records::{
    read_enum_declaration, read_model_declaration, read_zip_carrier, wire_enum_declaration, wire_model_declaration,
    wire_zip_carrier,
};
use crate::records::wire_layout_type_records::{
    StoredInstanceRequest, read_checked_type, read_stored_instance_request, wire_checked_type,
    wire_stored_instance_request,
};
use crate::records::wire_schema::{
    STORED_CALLABLE_DEFAULT_INSTANCE_SCHEMA, STORED_INSTANCE_REQUEST_SCHEMA, STORED_LAYOUT_CHECKED_TYPE_SCHEMA,
    STORED_LAYOUT_ENUM_DECLARATION_SCHEMA, STORED_LAYOUT_MODEL_DECLARATION_SCHEMA, STORED_LAYOUT_ZIP_CARRIER_SCHEMA,
};
use crate::types::SourceSpan;
use crate::wire::{
    Wire, borrowed_text, list, number, read_list, read_optional, read_wire, required, text, wire_fields, write_wire,
};

/// The root selector of one model layout.
const MODEL_ROOT: &[u8] = b"\x9c\xff\xb7\x00\xc4\x1f\x00";
/// The root selector of one enum layout.
const ENUM_ROOT: &[u8] = b"\x22x[\xf6\xa0\xa6\x00";
/// The root selector of one zip carrier.
const ZIP_ROOT: &[u8] = b">i\xa6U\x16 \x00";
/// The root selector of one whole checked carrier type.
const CHECKED_LAYOUT_ROOT: &[u8] = b"\xd3\x06\xf4\xa0\x6a\xec\x00";
/// The root selector of one generic instance request.
pub(super) const INSTANCE_REQUEST_ROOT: &[u8] = b"\x78\x18\xc1\xb2\x6b\x0b\x00";
/// A separate selector for the new request shape preserves ordinary instance records byte-for-byte.
pub(super) const CALLABLE_DEFAULT_INSTANCE_ROOT: &[u8] = b"\xce\x30\x4c\xfd\xe4\x96\x00";

/// One specialized parameter's checked provider of omitted callable arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallableDefaultSourceRecord {
    /// Zero-based parameter slot in the instantiated generic.
    pub slot: i64,
    /// Stable source declaration identity authenticated by the lowerer that restores the request.
    pub supplier: String,
    /// Ordered closed arguments of the supplied declaration.
    pub supplier_type_arguments: Vec<CheckedType>,
    /// The declaration's slots that this specialization can omit.
    pub omitted: Vec<i64>,
    /// Semantic digest of these exact default computations.
    pub witness: String,
    /// The exported provider item, where the supplier has no local implementation frame.
    pub provider_item: Option<String>,
}

/// A native generic request with declaration authority for defaulted callable slots.
pub struct CallableDefaultInstanceRecord {
    /// The stable generic declaration or qualified member instance.
    pub declaration: String,
    /// Ordered closed type arguments.
    pub arguments: Vec<CheckedType>,
    /// Generic parameters that use owned callable storage.
    pub owned_callable_slots: Vec<i64>,
    /// Whether this frame executes an undecorated original.
    pub original_callable: bool,
    /// The named items and checked defaults selected for this frame.
    pub default_sources: Vec<CallableDefaultSourceRecord>,
}

/// Encode complete model inventories in their native order.
pub fn encode_models(values: &[ModelDeclaration]) -> Result<Vec<Vec<u8>>, String> {
    values
        .iter()
        .map(|value| {
            write_wire(
                MODEL_ROOT,
                &STORED_LAYOUT_MODEL_DECLARATION_SCHEMA,
                wire_model_declaration(value)?,
            )
        })
        .collect()
}

/// Restore complete model inventories without checking or lowering source.
pub fn decode_models(values: &[Vec<u8>]) -> Result<Vec<ModelDeclaration>, String> {
    values
        .iter()
        .map(|value| {
            let row = read_wire(value, MODEL_ROOT, &STORED_LAYOUT_MODEL_DECLARATION_SCHEMA)?;
            read_model_declaration(&row, &WirePositions::preserve())
        })
        .collect()
}

/// Encode complete enum inventories in their native order.
pub fn encode_enums(values: &[EnumDeclaration]) -> Result<Vec<Vec<u8>>, String> {
    values
        .iter()
        .map(|value| {
            write_wire(
                ENUM_ROOT,
                &STORED_LAYOUT_ENUM_DECLARATION_SCHEMA,
                wire_enum_declaration(value)?,
            )
        })
        .collect()
}

/// Restore complete enum inventories without checking or lowering source.
pub fn decode_enums(values: &[Vec<u8>]) -> Result<Vec<EnumDeclaration>, String> {
    values
        .iter()
        .map(|value| {
            let row = read_wire(value, ENUM_ROOT, &STORED_LAYOUT_ENUM_DECLARATION_SCHEMA)?;
            read_enum_declaration(&row, &WirePositions::preserve())
        })
        .collect()
}

/// Encode complete zip-carrier inventories in their native order.
pub fn encode_zip_carriers(values: &[ZipCarrier]) -> Result<Vec<Vec<u8>>, String> {
    values
        .iter()
        .map(|value| write_wire(ZIP_ROOT, &STORED_LAYOUT_ZIP_CARRIER_SCHEMA, wire_zip_carrier(value)?))
        .collect()
}

/// Restore complete zip-carrier inventories without checking or lowering source.
pub fn decode_zip_carriers(values: &[Vec<u8>]) -> Result<Vec<ZipCarrier>, String> {
    values
        .iter()
        .map(|value| {
            let row = read_wire(value, ZIP_ROOT, &STORED_LAYOUT_ZIP_CARRIER_SCHEMA)?;
            read_zip_carrier(&row, &WirePositions::preserve())
        })
        .collect()
}

/// Authenticate a whole checked carrier type with its real closed native-plan wire schema.
pub fn encode_checked_layout(value: &CheckedType) -> Result<Vec<u8>, String> {
    write_wire(
        CHECKED_LAYOUT_ROOT,
        &STORED_LAYOUT_CHECKED_TYPE_SCHEMA,
        wire_checked_type(value)?,
    )
}

/// Restore the exact checked carrier admitted by its native-plan schema; malformed or earlier descriptions refuse.
pub fn decode_checked_layout(encoded: &[u8]) -> Result<CheckedType, String> {
    let row = read_wire(encoded, CHECKED_LAYOUT_ROOT, &STORED_LAYOUT_CHECKED_TYPE_SCHEMA)?;
    read_checked_type(&row, &WirePositions::preserve())
}

/// Retain the declaration identity, closed argument structures, callable slots and role together.
pub fn encode_instance_request(
    declaration: &str,
    arguments: &[CheckedType],
    slots: &[i64],
    original: bool,
) -> Result<Vec<u8>, String> {
    let stored = StoredInstanceRequest {
        declaration: declaration.to_owned(),
        arguments: arguments.to_vec(),
        owned_callable_slots: slots.to_vec(),
        original_callable: original,
    };
    write_wire(
        INSTANCE_REQUEST_ROOT,
        &STORED_INSTANCE_REQUEST_SCHEMA,
        wire_stored_instance_request(&stored)?,
    )
}

/// Restore only the compiler's exact stored generic request and checked argument types.
pub fn decode_instance_request(encoded: &[u8]) -> Result<(String, Vec<CheckedType>, Vec<i64>, bool), String> {
    let row = read_wire(encoded, INSTANCE_REQUEST_ROOT, &STORED_INSTANCE_REQUEST_SCHEMA)?;
    let stored = read_stored_instance_request(&row, &WirePositions::preserve())?;
    Ok((
        stored.declaration,
        stored.arguments,
        stored.owned_callable_slots,
        stored.original_callable,
    ))
}

/// Write a default-specialized request with the existing ordinary identity and its exact extra authority.
pub fn encode_callable_default_instance(record: CallableDefaultInstanceRecord) -> Result<Vec<u8>, String> {
    if record.default_sources.is_empty() {
        return Err("native callable default instance has no declaration sources".into());
    }
    let instance = StoredInstanceRequest {
        declaration: record.declaration,
        arguments: record.arguments,
        owned_callable_slots: record.owned_callable_slots,
        original_callable: record.original_callable,
    };
    write_wire(
        CALLABLE_DEFAULT_INSTANCE_ROOT,
        &STORED_CALLABLE_DEFAULT_INSTANCE_SCHEMA,
        Wire::Record(vec![
            required(b"\x5e\x8c\x03\xa9\x4c\x78", wire_stored_instance_request(&instance)?),
            required(
                b"\x03\x38\xc7\xb5\x82\xb1",
                list(&record.default_sources, wire_callable_default_source)?,
            ),
        ]),
    )
}

/// Read the default-specialized form with its exact referenced schema and complete source authority.
pub fn decode_callable_default_instance(encoded: &[u8]) -> Result<CallableDefaultInstanceRecord, String> {
    let row = read_wire(
        encoded,
        CALLABLE_DEFAULT_INSTANCE_ROOT,
        &STORED_CALLABLE_DEFAULT_INSTANCE_SCHEMA,
    )?;
    read_callable_default_instance(&row)
}

/// Project a default-specialized request after its exact root and declaration closure have been admitted.
pub(super) fn read_callable_default_instance(row: &Wire) -> Result<CallableDefaultInstanceRecord, String> {
    let fields = wire_fields(row, 2)?;
    let default_sources = read_list(&fields[0].value, read_callable_default_source)?;
    if default_sources.is_empty() {
        return Err("native callable default instance has no declaration sources".into());
    }
    let instance = read_stored_instance_request(&fields[1].value, &WirePositions::preserve())?;
    Ok(CallableDefaultInstanceRecord {
        declaration: instance.declaration,
        arguments: instance.arguments,
        owned_callable_slots: instance.owned_callable_slots,
        original_callable: instance.original_callable,
        default_sources,
    })
}

/// Encode a stable supplier, closed layout arguments and the default slots it can fulfill.
fn wire_callable_default_source(record: &CallableDefaultSourceRecord) -> Result<Wire, String> {
    let provider = match &record.provider_item {
        Some(item) => Wire::Some(vec![Wire::Text(item.clone())]),
        None => Wire::NoneValue,
    };
    Ok(Wire::Record(vec![
        required(b"\x65\x58\x83\x83\x31\xb7", Wire::integer(record.slot)),
        required(b"\x95\x5e\xd1\x0b\x73\xd6", Wire::Text(record.supplier.clone())),
        required(
            b"\x03\x69\xad\x2f\x39\x16",
            list(&record.supplier_type_arguments, wire_checked_type)?,
        ),
        required(
            b"\xf3\x49\x12\xa1\xd0\xfc",
            list(&record.omitted, |slot| Ok(Wire::integer(*slot)))?,
        ),
        required(b"\xba\x1c\x56\x6a\x4b\xad", Wire::Text(record.witness.clone())),
        required(b"\x96\xbd\xf6\x72\xf1\xa8", provider),
    ]))
}

/// Restore the declared fields in profile key order. The lowerer still authenticates all selections.
fn read_callable_default_source(value: &Wire) -> Result<CallableDefaultSourceRecord, String> {
    let fields = wire_fields(value, 6)?;
    let positions = WirePositions::preserve();
    Ok(CallableDefaultSourceRecord {
        supplier_type_arguments: read_list(&fields[0].value, |value| read_checked_type(value, &positions))?,
        slot: number(&fields[1].value)?,
        supplier: text(&fields[2].value)?,
        provider_item: read_optional(&fields[3].value, |values| text(&values[0]))?,
        witness: text(&fields[4].value)?,
        omitted: read_list(&fields[5].value, number)?,
    })
}

/// Allocation-free coordinates of a concrete layout declaration or field.
pub(crate) fn wire_source_span(value: &SourceSpan) -> Result<Wire, String> {
    Ok(Wire::Record(vec![
        required(b";\x9c5\x8f6\xf0", Wire::SourceFile(value.file.clone())),
        required(b"8\xa9\xc1\xe7!X", Wire::integer(value.line)),
        required(b"\x88\x1d_\xb6\x00\x90", Wire::integer(value.column)),
    ]))
}

/// Restore native shared-file storage through its owning constructor, after the read's coordinate mapping.
pub(crate) fn read_source_span(value: &Wire, positions: &WirePositions) -> Result<SourceSpan, String> {
    let fields = wire_fields(value, 3)?;
    let (file, line, column) = positions.apply(
        borrowed_text(&fields[1].value)?,
        number(&fields[0].value)?,
        number(&fields[2].value)?,
    )?;
    Ok(SourceSpan { file, line, column })
}
