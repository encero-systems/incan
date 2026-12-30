//! Typed frame requests share one admission before their authenticated root selects the exact record contract.
//!
//! Ordinary and default-specialized instance rows keep their existing bytes. Declared-content rows carry independent
//! supplier fields and an optional checked-layout row; no semantic selections are made by this transport boundary.

use super::layout::{
    CALLABLE_DEFAULT_INSTANCE_ROOT, CallableDefaultInstanceRecord, INSTANCE_REQUEST_ROOT,
    read_callable_default_instance,
};
use super::wire_layout_type_records::read_stored_instance_request;
use super::wire_schema::{STORED_CALLABLE_DEFAULT_INSTANCE_SCHEMA, STORED_INSTANCE_REQUEST_SCHEMA};
use crate::positions::WirePositions;
use crate::record_types::CheckedType;
use crate::wire::{Schema, SchemaFamily, Shape, ShapeBody, Wire, WireField, field, required, write_wire};

/// Selects one supplier's declared-content facts.
const SUPPLIER: &[u8] = b"dcntnt\0";
/// Selects the owning frame's ordered effective-content witness.
const NATIVE: &[u8] = b"dnativ\0";
/// Identifies the declared-content contract.
const KIND: &[u8] = b"kind__";
/// Identifies the source-position-independent declaration name.
const NAME: &[u8] = b"name__";
/// Identifies the declaration's receiver and type closing.
const CLOSING: &[u8] = b"close_";
/// Identifies the parameter or field selected from the declaration.
const SLOT: &[u8] = b"slot__";
/// Identifies a semantic witness of supplied or effective content.
const WITNESS: &[u8] = b"proof_";
/// Identifies optional independently typed checked-layout bytes.
const SHAPE: &[u8] = b"shape_";

/// The complete source-witness contract, unchanged from the graph-row writer's description.
static SUPPLIER_SHAPE: Shape = Shape {
    selector: SUPPLIER,
    path: "incan.declared-content/1.supplier",
    body: ShapeBody::Record(&[
        field(KIND, "kind", "string"),
        field(NAME, "name", "string"),
        field(CLOSING, "closing", "string"),
        field(SLOT, "slot", "i64"),
        field(WITNESS, "witness", "string"),
        field(SHAPE, "shape", "option<binary>"),
    ]),
};

/// The native witness is a separate typed root rather than a synthetic supplier.
static NATIVE_SHAPE: Shape = Shape {
    selector: NATIVE,
    path: "incan.declared-content/1.native",
    body: ShapeBody::Record(&[field(WITNESS, "witness", "string")]),
};

/// Each written content row carries exactly its own description.
static SUPPLIER_SCHEMA: Schema = Schema::new(&[&SUPPLIER_SHAPE]);
/// The independent native witness carries no supplier description.
static NATIVE_SCHEMA: Schema = Schema::new(&[&NATIVE_SHAPE]);
/// Standalone content reads admit their two known contracts together without speculative decoding.
static CONTENT_FAMILY: SchemaFamily = SchemaFamily::new(&[(SUPPLIER, &SUPPLIER_SCHEMA), (NATIVE, &NATIVE_SCHEMA)]);
/// A frame's request list may contain any of these contracts; admission and backing are shared across dispatch.
static FRAME_REQUEST_FAMILY: SchemaFamily = SchemaFamily::new(&[
    (INSTANCE_REQUEST_ROOT, &STORED_INSTANCE_REQUEST_SCHEMA),
    (CALLABLE_DEFAULT_INSTANCE_ROOT, &STORED_CALLABLE_DEFAULT_INSTANCE_SCHEMA),
    (SUPPLIER, &SUPPLIER_SCHEMA),
    (NATIVE, &NATIVE_SCHEMA),
]);

/// One supplier's typed identity and content witness. Lowering validates the semantic meaning of these facts.
#[derive(Debug, PartialEq, Eq)]
pub struct DeclaredContentSupplierRecord {
    /// The content contract satisfied by this supplier.
    pub kind: String,
    /// A declaration name independent of physical source positions.
    pub name: String,
    /// The receiver and type arguments distinguishing this closed declaration.
    pub closing: String,
    /// The supplier's selected parameter or field.
    pub slot: usize,
    /// The source content's current semantic fingerprint.
    pub witness: String,
    /// Independently typed checked-layout Crumb bytes, present only for stored-shape suppliers.
    pub shape: Option<Vec<u8>>,
}

/// The two declared-content contracts carried beside executable frame requests.
#[derive(Debug, PartialEq, Eq)]
pub enum DeclaredContentRecord {
    /// A supplier whose source witness lowering must revalidate.
    Supplier(DeclaredContentSupplierRecord),
    /// The ordered effective-content witness authenticated by the owning complete product.
    Native(String),
}

/// One admitted request, selected by its exact typed root after a single envelope admission.
pub enum FrameRequestRecord {
    /// An ordinary generic instance or callback-carrier request, in its existing wire form.
    Instance {
        /// Checked declaration or carrier identity.
        declaration: String,
        /// Ordered checked type arguments.
        arguments: Vec<CheckedType>,
        /// Parameters whose callable storage is owned.
        owned_callable_slots: Vec<i64>,
        /// Whether this request executes the undecorated original.
        original_callable: bool,
    },
    /// An instance with separately retained default-source authority.
    CallableDefault(CallableDefaultInstanceRecord),
    /// A source supplier or effective native-content witness.
    DeclaredContent(DeclaredContentRecord),
}

/// Encode the typed supplier fields, moving owned strings and checked-layout bytes into the wire boundary.
///
/// Refuses a slot outside the signed i64 schema or a row exceeding the native-plan wire limits.
pub fn encode_declared_content_supplier(record: DeclaredContentSupplierRecord) -> Result<Vec<u8>, String> {
    let slot = i64::try_from(record.slot).map_err(|why| format!("declared-content slot exceeds i64: {why}"))?;
    let shape = record
        .shape
        .map_or(Wire::NoneValue, |bytes| Wire::Some(vec![Wire::Binary(bytes)]));
    write_wire(
        SUPPLIER,
        &SUPPLIER_SCHEMA,
        Wire::Record(vec![
            required(KIND, Wire::Text(record.kind)),
            required(NAME, Wire::Text(record.name)),
            required(CLOSING, Wire::Text(record.closing)),
            required(SLOT, Wire::integer(slot)),
            required(WITNESS, Wire::Text(record.witness)),
            required(SHAPE, shape),
        ]),
    )
}

/// Encode the independent native witness, with the one fingerprint copy required by the owned wire value.
pub fn encode_declared_content_native(native: &str) -> Result<Vec<u8>, String> {
    write_wire(
        NATIVE,
        &NATIVE_SCHEMA,
        Wire::Record(vec![required(WITNESS, Wire::Text(native.to_owned()))]),
    )
}

/// Admit a standalone content row once and move its owned fields by identity, refusing every other typed root.
pub fn decode_declared_content(encoded: &[u8]) -> Result<DeclaredContentRecord, String> {
    let (root, value) = CONTENT_FAMILY.read(encoded)?;
    read_content(value, root == 1)
}

/// Admit one frame request once against all known descriptions, then project only its selected root's contract.
///
/// The family reader requires the complete referenced dictionary of that root, rejecting inline, missing, repeated
/// or foreign declarations before projection. Unknown and earlier packed roots are refused without decoder retries.
pub fn decode_frame_request(encoded: &[u8]) -> Result<FrameRequestRecord, String> {
    let (root, value) = FRAME_REQUEST_FAMILY.read(encoded)?;
    match root {
        0 => {
            let record = read_stored_instance_request(&value, &WirePositions::preserve())?;
            Ok(FrameRequestRecord::Instance {
                declaration: record.declaration,
                arguments: record.arguments,
                owned_callable_slots: record.owned_callable_slots,
                original_callable: record.original_callable,
            })
        }
        1 => read_callable_default_instance(&value).map(FrameRequestRecord::CallableDefault),
        2 | 3 => read_content(value, root == 3).map(FrameRequestRecord::DeclaredContent),
        _ => Err("unrecognized native frame request root".into()),
    }
}

/// Project the selected content contract by field identity while moving its owned values without payload copies.
fn read_content(value: Wire, native: bool) -> Result<DeclaredContentRecord, String> {
    let fields = owned_fields(value, if native { 1 } else { 6 })?;
    let (mut kind, mut name, mut closing) = (None, None, None);
    let (mut slot, mut witness, mut shape) = (None, None, None);
    for field in fields {
        match field.identity.as_slice() {
            KIND if !native => kind = Some(owned_text(field.value)?),
            NAME if !native => name = Some(owned_text(field.value)?),
            CLOSING if !native => closing = Some(owned_text(field.value)?),
            SLOT if !native => slot = Some(read_slot(field.value)?),
            WITNESS => witness = Some(owned_text(field.value)?),
            SHAPE if !native => shape = Some(read_shape(field.value)?),
            _ => return Err("unrecognized declared-content field".into()),
        }
    }
    let witness = witness.ok_or("declared content is missing its witness")?;
    if native {
        return Ok(DeclaredContentRecord::Native(witness));
    }
    Ok(DeclaredContentRecord::Supplier(DeclaredContentSupplierRecord {
        kind: kind.ok_or("declared-content supplier is missing its kind")?,
        name: name.ok_or("declared-content supplier is missing its name")?,
        closing: closing.ok_or("declared-content supplier is missing its closing")?,
        slot: slot.ok_or("declared-content supplier is missing its slot")?,
        witness,
        shape: shape.ok_or("declared-content supplier is missing its shape field")?,
    }))
}

/// Take the exact admitted record fields; the required count also makes duplicated identities leave a missing fact.
fn owned_fields(value: Wire, count: usize) -> Result<Vec<WireField>, String> {
    match value {
        Wire::Record(fields) if fields.len() == count => Ok(fields),
        _ => Err("declared content has another record shape".into()),
    }
}

/// Move text from an owned admitted field without cloning its bytes.
fn owned_text(value: Wire) -> Result<String, String> {
    match value {
        Wire::Text(value) => Ok(value),
        _ => Err("declared-content field is not text".into()),
    }
}

/// Require a nonnegative slot fitting both the i64 wire contract and the host's index width.
fn read_slot(value: Wire) -> Result<usize, String> {
    let Wire::Signed(value) = value else {
        return Err("declared-content slot is not a signed integer".into());
    };
    let value = i64::try_from(value).map_err(|why| format!("declared-content slot exceeds i64: {why}"))?;
    usize::try_from(value).map_err(|why| format!("declared-content slot is not a valid index: {why}"))
}

/// Move optional checked-layout bytes without interpreting them or copying their payload.
fn read_shape(value: Wire) -> Result<Option<Vec<u8>>, String> {
    match value {
        Wire::NoneValue => Ok(None),
        Wire::Some(values) => match <[Wire; 1]>::try_from(values) {
            Ok([Wire::Binary(bytes)]) => Ok(Some(bytes)),
            _ => Err("declared-content shape is not optional binary storage".into()),
        },
        _ => Err("declared-content shape is not optional binary storage".into()),
    }
}

/// Exercise exact family closure checks with independently written malformed envelopes in the existing inventory case.
#[cfg(test)]
pub(crate) fn check_malformed_closures() -> Result<(), String> {
    static FOREIGN: Shape = Shape {
        selector: b"foregn\0",
        path: "incan.test/foreign-request",
        body: ShapeBody::Record(&[]),
    };
    static EXPECTED: Schema = Schema::new(&[&NATIVE_SHAPE, &SUPPLIER_SHAPE]);
    static FOREIGN_ONLY: Schema = Schema::new(&[&FOREIGN]);
    static FOREIGN_CLOSURE: Schema = Schema::new(&[&NATIVE_SHAPE, &FOREIGN]);
    static FAMILY: SchemaFamily = SchemaFamily::new(&[(NATIVE, &EXPECTED), (b"foregn\0", &FOREIGN_ONLY)]);

    // ---- Missing and foreign descriptions remain distinct refusals ----
    let native = encode_declared_content_native("x")?;
    assert_eq!(
        FAMILY.read(&native).err().as_deref(),
        Some("native plan request has another declaration closure")
    );
    let foreign = write_wire(
        NATIVE,
        &FOREIGN_CLOSURE,
        Wire::Record(vec![required(WITNESS, Wire::Text("x".into()))]),
    )?;
    assert_eq!(
        FAMILY.read(&foreign).err().as_deref(),
        Some("native plan request uses a description outside its root closure")
    );
    let extra = write_wire(
        NATIVE,
        &EXPECTED,
        Wire::Record(vec![required(WITNESS, Wire::Text("x".into()))]),
    )?;
    assert!(decode_frame_request(&extra).is_err());

    // ---- A repeated referenced description is refused before logical projection ----
    // This tiny unsealed fixture has one-byte counts and one 41-byte referenced description: mode, framed K, digest.
    // Insert its exact descriptor twice rather than asking the normal writer to accept an invalid dictionary.
    if native.get(..7) != Some(b"CRMB\x01\x01\0".as_slice())
        || native.get(8..11) != Some([1, 1, 7].as_slice())
        || native.get(7).is_none_or(|length| *length >= 87)
    {
        return Err("native witness fixture no longer has the expected compact envelope".into());
    }
    let descriptor = native.get(9..50).ok_or("native witness fixture is truncated")?;
    let mut repeated = native.clone();
    repeated.splice(50..50, descriptor.iter().copied());
    *repeated.get_mut(7).ok_or("missing envelope length")? += 41;
    *repeated.get_mut(8).ok_or("missing description count")? = 2;
    assert!(FAMILY.read(&repeated).is_err());
    Ok(())
}
