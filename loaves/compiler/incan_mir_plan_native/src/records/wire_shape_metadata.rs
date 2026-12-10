//! Native-plan representation of immutable shape tables selected by generated members.

use super::wire_layout_records::{
    read_field_lifecycle, read_field_metadata, wire_field_lifecycle, wire_field_metadata,
};
use crate::wire::{Wire, list, number, optional, read_list, read_optional, text, tuple_items};
use crate::{ShapeDeclaration, ShapeVariant, StoredShape, WirePositions};

/// Document the root and its flat declaration closure in the shape metadata alternative.
pub(super) const SHAPE_TABLE: &str = {
    // const concatenation uses literal arguments.
    concat!(
        "tuple<",
        "tuple<string,option<list<i64>>,list<string>,option<record@09ce24fbd695>,option<string>,option<string>,",
        "list<record@5bf188be5a4b>,",
        "list<tuple<string,list<i64>,list<string>,option<record@09ce24fbd695>,list<record@5bf188be5a4b>>>,",
        "option<string>>",
        ",list<",
        "tuple<string,option<list<i64>>,list<string>,option<record@09ce24fbd695>,option<string>,option<string>,",
        "list<record@5bf188be5a4b>,",
        "list<tuple<string,list<i64>,list<string>,option<record@09ce24fbd695>,list<record@5bf188be5a4b>>>,",
        "option<string>>",
        ">>",
    )
};

/// Encode the root and flat closure without duplicating declarations inside entries.
pub(super) fn wire_shape(shape: &StoredShape) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        wire_declaration(&shape.root)?,
        list(&shape.declarations, wire_declaration)?,
    ]))
}

/// Decode a selected shape table and its closure in stored selector order.
pub(super) fn read_shape(value: &Wire, positions: &WirePositions) -> Result<StoredShape, String> {
    let parts = tuple_items(value, 2)?;
    Ok(StoredShape {
        root: read_declaration(&parts[0], positions)?,
        declarations: read_list(&parts[1], |item| read_declaration(item, positions))?,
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
