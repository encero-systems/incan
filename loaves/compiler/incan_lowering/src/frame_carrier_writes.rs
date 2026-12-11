//! Declare value preparation at checked Option and Result construction.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, SourceSpan};
use incan_semantics_core::body_ir::{AggregateKind, ResultVariantKind, Rvalue, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{
    CarrierWriteVariant, CollectionCallFacts, CollectionCallKind, FrameFieldRead, NativeOperandFacts,
};

use crate::frame_collection_uses::{checked_collection_fields, selected_field_type};
use crate::frame_native_operands::{checked_operand, declare_retained_operand};
use crate::function_frames::FrameSelection;
use crate::options::retained_carrier_layout;
use crate::result_carriers::construction_payload;

/// Retain the checked constructor kind, destination and payload without opening its executable value again.
pub(crate) fn checked_carrier_write(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Assign { place, rvalue } = &statement.kind else {
        return None;
    };
    let (variant, payload) = match rvalue {
        Rvalue::ResultVariant(variant)
            if variant.has_complete_canonical_types() && !crate::result_carriers::result_owns_literal_text(variant) =>
        {
            let selected = match variant.kind {
                ResultVariantKind::Ok => CarrierWriteVariant::Ok,
                ResultVariantKind::Err => CarrierWriteVariant::Err,
            };
            (selected, &variant.payload)
        }
        Rvalue::Aggregate(AggregateKind::OptionSome, fields) => {
            let [field] = fields.as_slice() else { return None };
            (CarrierWriteVariant::Some, field.as_one()?)
        }
        _ => return None,
    };
    Some(CollectionCallFacts {
        local: place.local_id()?.index(),
        kind: CollectionCallKind::CarrierWrite {
            fields: checked_collection_fields(place)?,
            variant,
            payload: checked_operand(0, payload)?,
        },
        start: statement.span.start,
        text_literal: None,
    })
}

/// Close the checked constructor's exact payload carrier and the operations that prepare the source.
pub(crate) fn declare_carrier_write(
    frame: &FrameSelection<'_>,
    local: usize,
    fields: &[FrameFieldRead],
    variant: CarrierWriteVariant,
    payload: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let target = selected_field_type(frame, local, fields, intrinsics)?;
    let Some((_, declaration)) = retained_carrier_layout(frame.program.enums.len(), intrinsics, &target) else {
        return Ok(());
    };
    let expected = construction_payload(declaration, variant)?;
    declare_retained_operand(frame, payload, expected, intrinsics, span, externals, effects)
}
