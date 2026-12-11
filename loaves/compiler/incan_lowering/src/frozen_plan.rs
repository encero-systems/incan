//! Static frozen literals preserve the legacy carrier's lifetime and checked storage types.

use incan_mir_plan_native::{
    Constant, FrozenValue, ListLeaf, Operand, PlanType, RvalueKind, SourceSpan, TupleElement, assign as plan_assign,
    tuple_element_type,
};
use incan_semantics_core::body_ir::Constant as RustConstant;

use crate::frame::{Builder, read_place, temporary, text_literal};
use crate::layout_types::{native_source_type, stored_field_type};
use crate::numerics::numeric_constant;
use crate::plan_indices::table_position;

/// Recognize immutable static carriers whose read-only wrapper observations own no allocation.
pub fn frozen_observation_type(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::StaticText
            | PlanType::StaticBytes
            | PlanType::FrozenStr
            | PlanType::FrozenBytes
            | PlanType::FrozenCollection(..)
    )
}

/// Materialize a fresh checked static wrapper by value, without imposing Copy on its element type.
pub fn frozen_collection_literal(
    builder: &mut Builder,
    value: &RustConstant,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let RustConstant::FrozenAggregate(ty, elements) = value else {
        return Err("unsupported Body IR nonstatic frozen collection".to_owned());
    };
    let storage = aggregate_type(builder, ty)?;
    let values = frozen_elements(builder, &storage, elements)?;
    let output = temporary(builder, storage.clone(), span);
    builder.emit(plan_assign(
        output.clone(),
        RvalueKind::FrozenCollection(storage, values),
        span,
    ));
    Ok(read_place(output, true, span))
}

/// Use immutable slices for text and bytes in a baked collection, including inline tuple fields.
/// Nominals keep the physical layout of the owning declaration.
pub(crate) fn frozen_storage_type(ty: PlanType) -> PlanType {
    match ty {
        PlanType::String => PlanType::StaticText,
        PlanType::List(ListLeaf::U8, 1) => PlanType::StaticBytes,
        PlanType::Tuple(fields) => PlanType::Tuple(fields.into_iter().map(baked_tuple_field).collect()),
        other => other,
    }
}

/// Retain the checked tuple shape while selecting the backing for borrowed text and bytes.
fn baked_tuple_field(field: TupleElement) -> TupleElement {
    match field {
        TupleElement::String => TupleElement::StaticText,
        TupleElement::List(ListLeaf::U8, 1) => TupleElement::StaticBytes,
        TupleElement::Tuple(fields) => TupleElement::Tuple(fields.into_iter().map(baked_tuple_field).collect()),
        field => field,
    }
}

/// Turn the private static slices of a frozen collection's storage into the types its reads return.
pub(crate) fn frozen_read_type(storage: &PlanType) -> PlanType {
    match storage {
        PlanType::StaticText => PlanType::String,
        PlanType::StaticBytes => PlanType::List(ListLeaf::U8, 1),
        PlanType::Tuple(fields) => PlanType::Tuple(fields.iter().map(read_tuple_field).collect()),
        other => other.clone(),
    }
}

/// Keep tuple order and nominal handles while converting baked text and bytes to independent reads.
fn read_tuple_field(field: &TupleElement) -> TupleElement {
    match field {
        TupleElement::StaticText => TupleElement::String,
        TupleElement::StaticBytes => TupleElement::List(ListLeaf::U8, 1),
        TupleElement::Tuple(fields) => TupleElement::Tuple(fields.iter().map(read_tuple_field).collect()),
        field => field.clone(),
    }
}

/// Declare the native effects of turning a selected frozen value into its source read representation.
pub(crate) fn declare_frozen_read(
    stored: &PlanType,
    observed: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<incan_mir_plan_native::ExternalFunction>,
    effects: &mut Vec<incan_mir_plan_native::Callee>,
) {
    use incan_mir_plan_native::{Callee, CalleeKind, tuple_element_type};
    match (stored, observed) {
        (PlanType::StaticText, PlanType::String) => effects.push(Callee {
            kind: CalleeKind::FormatValue(PlanType::StaticText, false),
            span: span.clone(),
        }),
        (PlanType::StaticBytes, PlanType::List(ListLeaf::U8, 1)) => externals.push(own_static_bytes_declaration(span)),
        (PlanType::Tuple(stored), PlanType::Tuple(observed)) => {
            for (stored, observed) in stored.iter().zip(observed) {
                if stored != observed {
                    declare_frozen_read(
                        &tuple_element_type(stored),
                        &tuple_element_type(observed),
                        span,
                        externals,
                        effects,
                    );
                }
            }
        }
        _ => {}
    }
}

/// The shared native call that copies one immutable static byte view into an owned vector.
pub(crate) fn own_static_bytes_declaration(span: &SourceSpan) -> incan_mir_plan_native::ExternalFunction {
    incan_mir_plan_native::ExternalFunction {
        path: "incan_native_runtime::own_static_bytes".into(),
        type_arguments: vec![PlanType::StaticBytes],
        parameters: vec![PlanType::StaticBytes],
        return_type: PlanType::List(ListLeaf::U8, 1),
        span: span.clone(),
    }
}

/// Resolve the same carrier used by the frame, including closed enum and nominal arguments.
fn aggregate_type(builder: &Builder, ty: &incan_semantics_core::IncanType) -> Result<PlanType, String> {
    native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        ty,
        &builder.intrinsics,
        &builder.file,
    )
}

/// Translate the aggregate's retained values at the storage types selected by the native layout.
fn frozen_elements(builder: &Builder, ty: &PlanType, elements: &[RustConstant]) -> Result<Vec<FrozenValue>, String> {
    match ty {
        PlanType::FrozenCollection(_, fields) if !fields.is_empty() && elements.len().is_multiple_of(fields.len()) => {
            fields
                .iter()
                .cycle()
                .zip(elements)
                .map(|(ty, value)| frozen_value(builder, ty, value))
                .collect()
        }
        PlanType::Tuple(fields) if fields.len() == elements.len() => fields
            .iter()
            .zip(elements)
            .map(|(field, value)| frozen_value(builder, &tuple_element_type(field), value))
            .collect(),
        PlanType::Model(owner, _) => {
            let declaration = &builder.nominals()[table_position(*owner)];
            if declaration.field_types.len() != elements.len() {
                return Err("invalid Body IR baked model field count".into());
            }
            elements
                .iter()
                .enumerate()
                .map(|(slot, value)| {
                    let field = stored_field_type(
                        builder.constructors(),
                        builder.nominals(),
                        builder.enums(),
                        &builder.unions,
                        declaration,
                        slot,
                        &builder.intrinsics,
                    )?;
                    frozen_value(builder, &field, value)
                })
                .collect()
        }
        _ => Err("invalid Body IR baked aggregate layout".into()),
    }
}

/// Retain one literal in its enclosing type's storage, including an empty Option's checked carrier.
fn frozen_value(builder: &Builder, ty: &PlanType, value: &RustConstant) -> Result<FrozenValue, String> {
    Ok(match value {
        RustConstant::Int(value) => FrozenValue::Scalar(Constant::Int(*value)),
        RustConstant::Float(value) => FrozenValue::Scalar(Constant::Float(
            value.parse().map_err(|_| "invalid Body IR frozen float")?,
        )),
        RustConstant::TypedNumeric(value) => FrozenValue::Scalar(numeric_constant(value)?),
        RustConstant::Bool(value) => FrozenValue::Scalar(Constant::Bool(*value)),
        RustConstant::Unit => FrozenValue::Scalar(Constant::Unit),
        RustConstant::Str(value) | RustConstant::FrozenStr(value) => FrozenValue::Scalar(Constant::Text(value.clone())),
        RustConstant::Bytes(_) => FrozenValue::Bytes(frozen_byte_data(value)?),
        RustConstant::None => FrozenValue::Collection(ty.clone(), Vec::new()),
        RustConstant::FrozenAggregate(_, nested) => {
            FrozenValue::Collection(ty.clone(), frozen_elements(builder, ty, nested)?)
        }
        _ => return Err("unsupported Body IR frozen collection element".into()),
    })
}

/// Wrap checked static text only; dynamically allocated text cannot enter a FrozenStr carrier.
pub fn frozen_literal(builder: &mut Builder, value: &RustConstant, span: &SourceSpan) -> Result<Operand, String> {
    let Some(text) = literal_text(value) else {
        return Err("unsupported Body IR nonstatic FrozenStr literal".to_owned());
    };
    let output = temporary(builder, PlanType::FrozenStr, span);
    builder.emit(plan_assign(
        output.clone(),
        RvalueKind::FrozenText(text_literal(&text, span)),
        span,
    ));
    Ok(read_place(output, false, span))
}

/// Read literal bytes for text observation without discarding the constant's retained storage identity.
pub fn literal_text(value: &RustConstant) -> Option<String> {
    match value {
        RustConstant::Str(text) | RustConstant::FrozenStr(text) => Some(text.clone()),
        _ => None,
    }
}

/// Retain exact static byte data for the SDK's copyable frozen wrapper, without allocating an owned byte vector.
pub fn frozen_bytes_literal(builder: &mut Builder, value: &RustConstant, span: &SourceSpan) -> Result<Operand, String> {
    let values = frozen_byte_data(value)?;
    let output = temporary(builder, PlanType::FrozenBytes, span);
    builder.emit(plan_assign(output.clone(), RvalueKind::FrozenBytes(values), span));
    Ok(read_place(output, false, span))
}

/// Read byte data at one explicitly typed foreign boundary.
fn frozen_byte_data(value: &RustConstant) -> Result<Vec<i64>, String> {
    match value {
        RustConstant::Bytes(bytes) => Ok(bytes.iter().map(|byte| i64::from(*byte)).collect()),
        _ => Err("unsupported Body IR nonstatic FrozenBytes literal".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::{ListLeaf, PlanType, TupleElement, frozen_read_type, frozen_storage_type};

    /// Baked tuple fields use static text and bytes while ordinary element reads recover their checked value types.
    #[test]
    fn baked_tuple_reads_preserve_nested_shape() {
        let tuple = PlanType::Tuple(vec![
            TupleElement::String,
            TupleElement::Tuple(vec![TupleElement::List(ListLeaf::U8, 1), TupleElement::FrozenBytes]),
        ]);
        let storage = frozen_storage_type(tuple.clone());
        assert_eq!(
            storage,
            PlanType::Tuple(vec![
                TupleElement::StaticText,
                TupleElement::Tuple(vec![TupleElement::StaticBytes, TupleElement::FrozenBytes]),
            ])
        );
        assert_eq!(frozen_read_type(&storage), tuple);
    }
}
