//! The checked source-trait declarations required by an open native interface.

use crate::plan::{OpenTrait, OpenTraitField, OpenTraitImplementation, OpenTraitMethod};
use crate::wire::{Wire, boolean_value, list, optional, read_list, read_optional, text, tuple_items};

use super::interface_tables::{read_generic_type, wire_generic_type};
use super::open_headers::{read_bound, wire_bound};

/// Retain the trait's checked declaration, signature scope and explicitly implemented slots.
pub(super) fn wire_open_trait(value: &OpenTrait) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        Wire::Text(value.name.clone()),
        list(&value.parameters, |name| Ok(Wire::Text(name.clone())))?,
        list(&value.supertraits, wire_bound)?,
        list(&value.methods, wire_slot)?,
        list(&value.fields, |field| {
            Ok(Wire::Tuple(vec![
                Wire::Text(field.name.clone()),
                wire_generic_type(&field.ty)?,
            ]))
        })?,
        list(&value.implementations, wire_adoption)?,
    ]))
}

/// Restore the same checked trait declaration without re-resolving its TypeRefs.
pub(super) fn read_open_trait(value: &Wire) -> Result<OpenTrait, String> {
    let [name, parameters, supertraits, methods, fields, implementations] = tuple_items(value, 6)? else {
        return Err("invalid open trait".into());
    };
    Ok(OpenTrait {
        name: text(name)?,
        parameters: read_list(parameters, text)?,
        supertraits: read_list(supertraits, read_bound)?,
        methods: read_list(methods, read_slot)?,
        fields: read_list(fields, |field| {
            let [name, ty] = tuple_items(field, 2)? else {
                return Err("invalid open trait field".into());
            };
            Ok(OpenTraitField {
                name: text(name)?,
                ty: read_generic_type(ty)?,
            })
        })?,
        implementations: read_list(implementations, read_adoption)?,
    })
}

/// Retain the receiver contract separately from the checked ordinary parameter slots.
fn wire_slot(value: &OpenTraitMethod) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        Wire::Text(value.name.clone()),
        optional(&value.receiver, |access| Ok(Wire::Boolean(*access)))?,
        list(&value.inputs, wire_generic_type)?,
        wire_generic_type(&value.output)?,
        optional(&value.default_body, |body| Ok(Wire::Text(body.clone())))?,
    ]))
}

/// Restore exactly one checked member, with its source default when one was published.
fn read_slot(value: &Wire) -> Result<OpenTraitMethod, String> {
    let [name, receiver, inputs, output, body] = tuple_items(value, 5)? else {
        return Err("invalid open trait member".into());
    };
    Ok(OpenTraitMethod {
        name: text(name)?,
        receiver: read_optional(receiver, |fields| boolean_value(&fields[0]))?,
        inputs: read_list(inputs, read_generic_type)?,
        output: read_generic_type(output)?,
        default_body: read_optional(body, |fields| text(&fields[0]))?,
    })
}

/// Retain the exact selected adopter and the canonical native functions filling its methods.
fn wire_adoption(value: &OpenTraitImplementation) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        wire_generic_type(&value.owner)?,
        list(&value.arguments, wire_generic_type)?,
        list(&value.methods, |(member, implementation)| {
            Ok(Wire::Tuple(vec![
                Wire::Text(member.clone()),
                Wire::Text(implementation.clone()),
            ]))
        })?,
        list(&value.fields, |field| Ok(Wire::Text(field.clone())))?,
    ]))
}

/// Restore the checked method dispatch table without specializing the adopter or its bodies.
fn read_adoption(value: &Wire) -> Result<OpenTraitImplementation, String> {
    let [owner, arguments, methods, fields] = tuple_items(value, 4)? else {
        return Err("invalid open trait implementation".into());
    };
    Ok(OpenTraitImplementation {
        owner: read_generic_type(owner)?,
        arguments: read_list(arguments, read_generic_type)?,
        methods: read_list(methods, |value| {
            let [member, body] = tuple_items(value, 2)? else {
                return Err("invalid open trait implementation member".into());
            };
            Ok((text(member)?, text(body)?))
        })?,
        fields: read_list(fields, text)?,
    })
}
