//! Native-interface projections for computed storage and provider-owned generic layouts.

use super::wire_layout_type_records::{read_plan_type, wire_plan_type};
use crate::plan::{
    GenericEnumDeclaration, GenericEnumVariant, GenericLayoutField, GenericLayoutType, GenericModelDeclaration,
    StaticCell,
};
use crate::positions::WirePositions;
use crate::types::{SourceSpan, source_span};
use crate::wire::{
    Shape, ShapeBody, ShapeRevision, Wire, alternative, boolean_value, field, list, number, read_list, text,
    tuple_items, variant, wire_variant,
};

const PARAMETER: &[u8] = b"parame";
const CONCRETE: &[u8] = b"concre";
const APPLIED: &[u8] = b"applie";
const TUPLE: &[u8] = b"tuple_";
const FUNCTION: &[u8] = b"fnptr_";
const SHARED: &[u8] = b"shared";
const CALLABLE: &[u8] = b"callab";

/// A checked type expression in a provider's generic layout.
pub(super) static GENERIC_TYPE: Shape = Shape {
    selector: b"gentyp\0",
    path: "incan.native-plan/6.GenericLayoutType",
    body: ShapeBody::Enum(&[
        variant(
            PARAMETER,
            "Parameter",
            &[field(b"\x5f\xec\xeb\x66\xff\xc8", "0", "string")],
        ),
        variant(
            CONCRETE,
            "Concrete",
            &[field(b"\x5f\xec\xeb\x66\xff\xc8", "0", "enum@bf18bf9e46ed")],
        ),
        variant(
            APPLIED,
            "Applied",
            &[
                field(b"\x5f\xec\xeb\x66\xff\xc8", "0", "string"),
                field(b"\x6b\x86\xb2\x73\xff\x34", "1", "list<enum@67656e747970>"),
            ],
        ),
        variant(
            TUPLE,
            "Tuple",
            &[field(b"\x5f\xec\xeb\x66\xff\xc8", "0", "list<enum@67656e747970>")],
        ),
        variant(
            FUNCTION,
            "FunctionPointer",
            &[field(b"\x5f\xec\xeb\x66\xff\xc8", "0", "list<enum@67656e747970>")],
        ),
        variant(
            SHARED,
            "SharedReference",
            &[field(b"\x5f\xec\xeb\x66\xff\xc8", "0", "enum@67656e747970")],
        ),
    ]),
};

/// Extend generic layouts when a provider publishes a field with a callable view.
pub(super) const GENERIC_CALLABLE_REVISION: ShapeRevision = ShapeRevision {
    shape: &GENERIC_TYPE,
    alternatives: &[variant(
        CALLABLE,
        "CallableView",
        &[
            field(b"\x5f\xec\xeb\x66\xff\xc8", "0", "list<enum@67656e747970>"),
            field(b"\x6b\x86\xb2\x73\xff\x34", "1", "boolean"),
        ],
    )],
};

/// Serialize one static storage cell with the checked storage type and stable unit slot.
pub(super) fn wire_static(cell: &StaticCell) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        Wire::integer(cell.slot),
        wire_plan_type(&cell.ty)?,
        Wire::Text(cell.initializer.clone()),
        wire_span(&cell.span),
        Wire::Boolean(cell.module_completion),
    ]))
}

/// Restore the exact cell declaration expected by the native storage accessors.
pub(super) fn read_static(value: &Wire) -> Result<StaticCell, String> {
    let fields = tuple_items(value, 5)?;
    Ok(StaticCell {
        slot: number(&fields[0])?,
        ty: read_plan_type(&fields[1], &WirePositions::preserve())?,
        initializer: text(&fields[2])?,
        span: read_span(&fields[3])?,
        module_completion: boolean_value(&fields[4])?,
    })
}

/// Serialize a provider model with its binder order, field visibility and derive authority.
pub(super) fn wire_generic_model(model: &GenericModelDeclaration) -> Result<Wire, String> {
    let fields = list(&model.fields, |field| {
        Ok(Wire::Tuple(vec![
            Wire::Text(field.name.clone()),
            wire_generic_type(&field.ty)?,
            Wire::Boolean(field.public),
        ]))
    })?;
    Ok(Wire::Tuple(vec![
        Wire::Text(model.name.clone()),
        Wire::Text(model.source_name.clone()),
        text_list(&model.parameters),
        fields,
        text_list(&model.derives),
        wire_span(&model.span),
    ]))
}

/// Restore the provider's model declaration without instantiating or resolving a binder.
pub(super) fn read_generic_model(value: &Wire) -> Result<GenericModelDeclaration, String> {
    let fields = tuple_items(value, 6)?;
    Ok(GenericModelDeclaration {
        name: text(&fields[0])?,
        source_name: text(&fields[1])?,
        parameters: read_text_list(&fields[2])?,
        fields: read_list(&fields[3], |value| {
            let field = tuple_items(value, 3)?;
            Ok(GenericLayoutField {
                name: text(&field[0])?,
                ty: read_generic_type(&field[1])?,
                public: boolean_value(&field[2])?,
            })
        })?,
        derives: read_text_list(&fields[4])?,
        span: read_span(&fields[5])?,
    })
}

/// Serialize an enum's variants and their payloads in declaration order.
pub(super) fn wire_generic_enum(declaration: &GenericEnumDeclaration) -> Result<Wire, String> {
    let variants = list(&declaration.variants, |variant| {
        Ok(Wire::Tuple(vec![
            Wire::Text(variant.name.clone()),
            list(&variant.fields, wire_generic_type)?,
        ]))
    })?;
    Ok(Wire::Tuple(vec![
        Wire::Text(declaration.name.clone()),
        text_list(&declaration.parameters),
        variants,
        text_list(&declaration.derives),
        wire_span(&declaration.span),
    ]))
}

/// Restore all generic variant payloads under their original declaration.
pub(super) fn read_generic_enum(value: &Wire) -> Result<GenericEnumDeclaration, String> {
    let fields = tuple_items(value, 5)?;
    Ok(GenericEnumDeclaration {
        name: text(&fields[0])?,
        parameters: read_text_list(&fields[1])?,
        variants: read_list(&fields[2], |value| {
            let variant = tuple_items(value, 2)?;
            Ok(GenericEnumVariant {
                name: text(&variant[0])?,
                fields: read_list(&variant[1], read_generic_type)?,
            })
        })?,
        derives: read_text_list(&fields[3])?,
        span: read_span(&fields[4])?,
    })
}

/// Retain the checked type tree using the existing plan type for closed leaves.
pub(super) fn wire_generic_type(value: &GenericLayoutType) -> Result<Wire, String> {
    Ok(match value {
        GenericLayoutType::Parameter(name) => alternative(PARAMETER, vec![Wire::Text(name.clone())]),
        GenericLayoutType::Concrete(ty) => alternative(CONCRETE, vec![wire_plan_type(ty)?]),
        GenericLayoutType::Applied(name, types) => {
            alternative(APPLIED, vec![Wire::Text(name.clone()), list(types, wire_generic_type)?])
        }
        GenericLayoutType::Tuple(types) => alternative(TUPLE, vec![list(types, wire_generic_type)?]),
        GenericLayoutType::FunctionPointer(types) => alternative(FUNCTION, vec![list(types, wire_generic_type)?]),
        GenericLayoutType::SharedReference(referent) => alternative(SHARED, vec![wire_generic_type(referent)?]),
        GenericLayoutType::CallableView(signature, exclusive) => alternative(
            CALLABLE,
            vec![list(signature, wire_generic_type)?, Wire::Boolean(*exclusive)],
        ),
    })
}

/// Read a generic layout type against its declared alternative and positional payload.
pub(super) fn read_generic_type(value: &Wire) -> Result<GenericLayoutType, String> {
    let (identity, fields) = wire_variant(value)?;
    Ok(match (identity, fields) {
        (PARAMETER, [name]) => GenericLayoutType::Parameter(text(&name.value)?),
        (CONCRETE, [ty]) => GenericLayoutType::Concrete(read_plan_type(&ty.value, &WirePositions::preserve())?),
        (APPLIED, [name, types]) => {
            GenericLayoutType::Applied(text(&name.value)?, read_list(&types.value, read_generic_type)?)
        }
        (TUPLE, [types]) => GenericLayoutType::Tuple(read_list(&types.value, read_generic_type)?),
        (FUNCTION, [types]) => GenericLayoutType::FunctionPointer(read_list(&types.value, read_generic_type)?),
        (SHARED, [referent]) => GenericLayoutType::SharedReference(Box::new(read_generic_type(&referent.value)?)),
        (CALLABLE, [signature, exclusive]) => GenericLayoutType::CallableView(
            read_list(&signature.value, read_generic_type)?,
            boolean_value(&exclusive.value)?,
        ),
        _ => return Err("invalid native interface generic layout type".to_owned()),
    })
}

/// Preserve ordered names, including binder and derive order.
pub(super) fn text_list(values: &[String]) -> Wire {
    Wire::List(values.iter().cloned().map(Wire::Text).collect())
}

/// Restore an ordered textual table without coercion.
pub(super) fn read_text_list(value: &Wire) -> Result<Vec<String>, String> {
    read_list(value, text)
}

/// Preserve the original native diagnostic coordinates.
pub(super) fn wire_span(span: &SourceSpan) -> Wire {
    Wire::Tuple(vec![
        Wire::Text(span.file.as_str().to_owned()),
        Wire::integer(span.line),
        Wire::integer(span.column),
    ])
}

/// Restore the shared native file path and exact source position.
pub(super) fn read_span(value: &Wire) -> Result<SourceSpan, String> {
    let span = tuple_items(value, 3)?;
    Ok(source_span(&text(&span[0])?, number(&span[1])?, number(&span[2])?))
}
