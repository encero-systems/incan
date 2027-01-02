//! The closed file-level authority codec and bounded semantic references used by native products.

use super::schema_layout_records::{
    SHAPE_LAYOUT_RECORDS_STORED_LAYOUT_FIELD_LIFECYCLE, SHAPE_LAYOUT_RECORDS_STORED_LAYOUT_FIELD_METADATA,
};
use super::wire_shape_metadata::{read_declaration, read_text_node, wire_declaration, wire_text_node};
use crate::WirePositions;
use crate::shape_authority::{ShapeAuthority, ShapeReference, ShapeSelection};
use crate::wire::{
    Schema, Shape, ShapeBody, Wire, field, list, number, optional, read_list, read_optional, read_wire, required,
    tuple_items, wire_fields, write_wire,
};

const ROOT: &[u8] = b"shauth\0";
macro_rules! declaration {
    () => {
        concat!(
            "tuple<string,option<list<i64>>,list<string>,option<record@09ce24fbd695>,option<string>,option<i64>,",
            "list<record@5bf188be5a4b>,",
            "list<tuple<string,list<i64>,list<string>,option<record@09ce24fbd695>,list<record@5bf188be5a4b>>>,",
            "option<string>,list<string>>",
        )
    };
}
static AUTHORITY: Shape = Shape {
    selector: ROOT,
    path: "incan.native-plan/16.function_records.ShapeAuthority",
    body: ShapeBody::Record(&[
        field(
            b"nodes_",
            "nodes",
            "list<tuple<string,i64,string,string,string,list<i64>>>",
        ),
        field(b"decls_", "declarations", concat!("list<", declaration!(), ">")),
        field(
            b"select",
            "selections",
            "list<tuple<i64,option<list<i64>>,option<list<i64>>,binary>>",
        ),
    ]),
};
static SCHEMA: Schema = Schema::new(&[
    &SHAPE_LAYOUT_RECORDS_STORED_LAYOUT_FIELD_LIFECYCLE,
    &SHAPE_LAYOUT_RECORDS_STORED_LAYOUT_FIELD_METADATA,
    &AUTHORITY,
]);

/// Factor a retained publication's authority into the staging request without rerunning its function producer.
/// The original publication and its evidence remain untouched; only this request's transport envelope changes.
pub fn factor_retained_shape_authority(
    encoded: &[u8],
    shapes: &mut crate::shape_authority::ShapeAuthorityBuilder,
) -> Result<Vec<u8>, String> {
    let (mut record, function) = super::plan_function::take_plan_function_record(encoded.to_vec())?;
    if super::plan_function::plan_function_digest(function.0.as_bytes(), &record.requests)? != record.digest {
        return Err("INCAN-NATIVE-SHAPE-AUTHORITY: retained publication digest differs from its body; rebuild the native request".into());
    }
    record.function = super::function::factor_product_shapes(function.0.as_bytes(), shapes)?;
    record.digest = super::plan_function::plan_function_digest(&record.function, &record.requests)?;
    super::plan_function::encode_plan_function_record(&record)
}

/// Encode one complete current authority; every declaration and graph node occurs only once in this payload.
pub fn encode_shape_authority(authority: &ShapeAuthority) -> Result<Vec<u8>, String> {
    if authority.nodes.is_empty() && authority.declarations.is_empty() && authority.selections.is_empty() {
        return Ok(Vec::new());
    }
    let value = Wire::Record(vec![
        required(b"nodes_", list(&authority.nodes, wire_text_node)?),
        required(b"decls_", list(&authority.declarations, wire_declaration)?),
        required(b"select", list(&authority.selections, wire_selection)?),
    ]);
    write_wire(ROOT, &SCHEMA, value)
}

/// Admit the exact current authority before exposing its local references; no earlier-form reader exists.
pub fn decode_shape_authority(bytes: &[u8]) -> Result<ShapeAuthority, String> {
    if bytes.is_empty() {
        return Ok(ShapeAuthority::default());
    }
    let value = read_wire(bytes, ROOT, &SCHEMA)?;
    let fields = wire_fields(&value, 3)?;
    ShapeAuthority::from_parts(
        read_list(&fields[1].value, read_text_node)?,
        read_list(&fields[0].value, |value| {
            read_declaration(value, &WirePositions::preserve())
        })?,
        read_list(&fields[2].value, read_selection)?,
    )
}

/// Keep a callee's selected semantic digest inside the bytes its product extent authenticates.
pub(crate) fn wire_reference(reference: ShapeReference) -> Wire {
    Wire::Binary(reference.digest.to_vec())
}

/// Require one exact-width current semantic reference, independent of file-local authority insertion order.
pub(crate) fn read_reference(value: &Wire) -> Result<ShapeReference, String> {
    let Wire::Binary(bytes) = value.resolved() else {
        return Err(
            "INCAN-NATIVE-SHAPE-AUTHORITY: native product shape reference is not binary; rebuild the native request"
                .into(),
        );
    };
    let digest = bytes
        .as_slice()
        .try_into()
        .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: native shape reference has another digest extent; rebuild the native request")?;
    Ok(ShapeReference { digest })
}

/// Preserve one exact root/closure ordering and the digest expected by referring functions.
fn wire_selection(selection: &ShapeSelection) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        Wire::integer(selection.root),
        optional(&selection.declarations, |values| {
            list(values, |index| Ok(Wire::integer(*index)))
        })?,
        optional(&selection.nodes, |values| {
            list(values, |index| Ok(Wire::integer(*index)))
        })?,
        Wire::Binary(selection.digest.to_vec()),
    ]))
}

/// Require the exact digest width before admitting selection ordinals into their file authority.
fn read_selection(value: &Wire) -> Result<ShapeSelection, String> {
    let fields = tuple_items(value, 4)?;
    let Wire::Binary(digest) = fields[3].resolved() else {
        return Err(
            "INCAN-NATIVE-SHAPE-AUTHORITY: native shape authority selection has no digest; rebuild the native request"
                .into(),
        );
    };
    Ok(ShapeSelection {
        root: number(&fields[0])?,
        declarations: read_optional(&fields[1], |items| read_list(&items[0], number))?,
        nodes: read_optional(&fields[2], |items| read_list(&items[0], number))?,
        digest: digest
            .as_slice()
            .try_into()
            .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: native shape selection digest has another width; rebuild the native request")?,
    })
}
