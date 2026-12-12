//! Native-plan representation of immutable shape tables selected by generated members.

use super::schema_layout_records::{
    SHAPE_LAYOUT_RECORDS_STORED_LAYOUT_FIELD_LIFECYCLE, SHAPE_LAYOUT_RECORDS_STORED_LAYOUT_FIELD_METADATA,
};
use super::wire_layout_records::{
    read_field_lifecycle, read_field_metadata, wire_field_lifecycle, wire_field_metadata,
};
use crate::wire::{
    Schema, Shape, ShapeBody, Wire, field, list, number, optional, read_list, read_optional, read_wire, required, text,
    tuple_items, wire_fields, write_wire,
};
use crate::{ShapeDeclaration, ShapeVariant, StoredShape, WirePositions};

const SHAPE_ROOT: &[u8] = b"shptbl\x00";
/// Keep the root declaration and every declaration in its closure under the same typed layout.
macro_rules! declaration {
    () => {
        concat!(
            "tuple<string,option<list<i64>>,list<string>,option<record@09ce24fbd695>,option<string>,option<string>,",
            "list<record@5bf188be5a4b>,",
            "list<tuple<string,list<i64>,list<string>,option<record@09ce24fbd695>,list<record@5bf188be5a4b>>>,",
            "option<string>>",
        )
    };
}
static SHAPE_TABLE: Shape = Shape {
    selector: SHAPE_ROOT,
    path: "incan.native-plan/6.function_records.StoredShape",
    body: ShapeBody::Record(&[
        field(b"root__", "root", declaration!()),
        field(b"decls_", "declarations", concat!("list<", declaration!(), ">")),
    ]),
};
static SHAPE_SCHEMA: Schema = Schema::new(&[
    &SHAPE_LAYOUT_RECORDS_STORED_LAYOUT_FIELD_LIFECYCLE,
    &SHAPE_LAYOUT_RECORDS_STORED_LAYOUT_FIELD_METADATA,
    &SHAPE_TABLE,
]);

/// Encode the root and flat closure as a closed row so ordinary product dictionaries keep their original bytes.
pub(super) fn wire_shape(shape: &StoredShape) -> Result<Wire, String> {
    let value = Wire::Record(vec![
        required(b"root__", wire_declaration(&shape.root)?),
        required(b"decls_", list(&shape.declarations, wire_declaration)?),
    ]);
    Ok(Wire::Binary(write_wire(SHAPE_ROOT, &SHAPE_SCHEMA, value)?))
}

/// Decode a selected shape table and its closure in stored selector order.
pub(super) fn read_shape(value: &Wire, positions: &WirePositions) -> Result<StoredShape, String> {
    let Wire::Binary(bytes) = value.resolved() else {
        return Err("expected a stored shape row".into());
    };
    let row = read_wire(bytes, SHAPE_ROOT, &SHAPE_SCHEMA)?;
    let parts = wire_fields(&row, 2)?;
    Ok(StoredShape {
        root: read_declaration(&parts[1].value, positions)?,
        declarations: read_list(&parts[0].value, |item| read_declaration(item, positions))?,
    })
}

/// Use one declared slot order for transport, independently of native layout order.
fn wire_declaration(declaration: &ShapeDeclaration) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        Wire::Text(declaration.name.clone()),
        optional(&declaration.identity, |values| {
            list(values, |value| Ok(Wire::integer(*value)))
        })?,
        list(&declaration.renamed_from, |value| Ok(Wire::Text(value.clone())))?,
        optional(&declaration.renamed_from_lifecycle, wire_field_lifecycle)?,
        optional(&declaration.selector, |value| Ok(Wire::Text(value.clone())))?,
        optional(&declaration.spelling, |value| Ok(Wire::Text(value.clone())))?,
        list(&declaration.fields, wire_field_metadata)?,
        list(&declaration.variants, wire_variant)?,
        optional(&declaration.identity_absence, |value| Ok(Wire::Text(value.clone())))?,
    ]))
}

/// Project one declaration from its checked tuple.
fn read_declaration(value: &Wire, positions: &WirePositions) -> Result<ShapeDeclaration, String> {
    let parts = tuple_items(value, 9)?;
    Ok(ShapeDeclaration {
        name: text(&parts[0])?,
        identity: read_optional(&parts[1], |items| read_list(&items[0], number))?,
        renamed_from: read_list(&parts[2], text)?,
        renamed_from_lifecycle: read_optional(&parts[3], |items| read_field_lifecycle(&items[0], positions))?,
        selector: read_optional(&parts[4], |items| text(&items[0]))?,
        spelling: read_optional(&parts[5], |items| text(&items[0]))?,
        fields: read_list(&parts[6], |item| read_field_metadata(item, positions))?,
        variants: read_list(&parts[7], |item| read_variant(item, positions))?,
        identity_absence: read_optional(&parts[8], |items| text(&items[0]))?,
    })
}

/// Project one variant and its positional payloads.
fn wire_variant(variant: &ShapeVariant) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        Wire::Text(variant.name.clone()),
        list(&variant.identity, |value| Ok(Wire::integer(*value)))?,
        list(&variant.renamed_from, |value| Ok(Wire::Text(value.clone())))?,
        optional(&variant.renamed_from_lifecycle, wire_field_lifecycle)?,
        list(&variant.fields, wire_field_metadata)?,
    ]))
}

/// Decode one variant without interpreting the enumeration's runtime discriminant.
fn read_variant(value: &Wire, positions: &WirePositions) -> Result<ShapeVariant, String> {
    let parts = tuple_items(value, 5)?;
    Ok(ShapeVariant {
        name: text(&parts[0])?,
        identity: read_list(&parts[1], number)?,
        renamed_from: read_list(&parts[2], text)?,
        renamed_from_lifecycle: read_optional(&parts[3], |items| read_field_lifecycle(&items[0], positions))?,
        fields: read_list(&parts[4], |item| read_field_metadata(item, positions))?,
    })
}
