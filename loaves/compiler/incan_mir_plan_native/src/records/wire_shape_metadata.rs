//! Compact declaration and text-node tuples used solely by the file-level shape authority.

use super::wire_layout_records::{
    read_field_lifecycle, read_field_metadata, wire_field_lifecycle, wire_field_metadata,
};
use crate::wire::{Wire, list, number, optional, read_list, read_optional, text, tuple_items};
use crate::{ShapeDeclaration, ShapeText, ShapeTextNode, ShapeVariant, WirePositions};

/// Use one declared slot order for transport, independently of native layout order.
pub(super) fn wire_declaration(declaration: &ShapeDeclaration) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        Wire::Text(declaration.name.clone()),
        optional(&declaration.identity, |values| {
            list(values, |value| Ok(Wire::integer(*value)))
        })?,
        list(&declaration.renamed_from, |value| Ok(Wire::Text(value.clone())))?,
        optional(&declaration.renamed_from_lifecycle, wire_field_lifecycle)?,
        optional(&declaration.selector, |value| Ok(Wire::Text(value.clone())))?,
        optional(&declaration.spelling, |value| Ok(Wire::integer(*value)))?,
        list(&declaration.fields, wire_field_metadata)?,
        list(&declaration.variants, wire_variant)?,
        optional(&declaration.identity_absence, |value| Ok(Wire::Text(value.clone())))?,
        list(&declaration.reaches, |value| Ok(Wire::Text(value.clone())))?,
    ]))
}

/// Project one declaration from its checked tuple.
pub(super) fn read_declaration(value: &Wire, positions: &WirePositions) -> Result<ShapeDeclaration, String> {
    let parts = tuple_items(value, 10)?;
    Ok(ShapeDeclaration {
        name: text(&parts[0])?,
        identity: read_optional(&parts[1], |items| read_list(&items[0], number))?,
        renamed_from: read_list(&parts[2], text)?,
        renamed_from_lifecycle: read_optional(&parts[3], |items| read_field_lifecycle(&items[0], positions))?,
        selector: read_optional(&parts[4], |items| text(&items[0]))?,
        spelling: read_optional(&parts[5], |items| number(&items[0]))?,
        fields: read_list(&parts[6], |item| read_field_metadata(item, positions))?,
        variants: read_list(&parts[7], |item| read_variant(item, positions))?,
        identity_absence: read_optional(&parts[8], |items| text(&items[0]))?,
        reaches: read_list(&parts[9], text)?,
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

/// Project a compact, explicitly tagged operation; fields unused by a tag are required to be empty.
pub(super) fn wire_text_node(node: &ShapeTextNode) -> Result<Wire, String> {
    let (tag, prefix, separator, suffix, children): (_, &str, &str, &str, &[i64]) = match &node.value {
        ShapeText::Text(text) => (0, text, "", "", &[]),
        ShapeText::Sequence(prefix, separator, suffix, children) => (1, prefix, separator, suffix, children),
        ShapeText::Nominal(child) => (2, "", "", "", std::slice::from_ref(child)),
        ShapeText::Union(children) => (3, "", "", "", children),
        ShapeText::Unavailable => (4, "", "", "", &[]),
    };
    Ok(Wire::Tuple(vec![
        Wire::Text(node.key.clone()),
        Wire::integer(tag),
        Wire::Text(prefix.into()),
        Wire::Text(separator.into()),
        Wire::Text(suffix.into()),
        list(children, |child| Ok(Wire::integer(*child)))?,
    ]))
}

/// Refuse unknown operations and noncanonical tag payloads rather than guessing an older representation.
pub(super) fn read_text_node(value: &Wire) -> Result<ShapeTextNode, String> {
    let parts = tuple_items(value, 6)?;
    let key = text(&parts[0])?;
    let tag = number(&parts[1])?;
    let prefix = text(&parts[2])?;
    let separator = text(&parts[3])?;
    let suffix = text(&parts[4])?;
    let children = read_list(&parts[5], number)?;
    let empty_text = prefix.is_empty() && separator.is_empty() && suffix.is_empty();
    let value = match tag {
        0 if separator.is_empty() && suffix.is_empty() && children.is_empty() => ShapeText::Text(prefix),
        1 => ShapeText::Sequence(prefix, separator, suffix, children),
        2 if empty_text && children.len() == 1 => ShapeText::Nominal(children[0]),
        3 if empty_text => ShapeText::Union(children),
        4 if empty_text && children.is_empty() => ShapeText::Unavailable,
        _ => return Err("invalid shape text operation; rebuild the selected shape with the matching compiler".into()),
    };
    Ok(ShapeTextNode { key, value })
}
