//! Compare optional owned and frozen text without changing either payload's storage or lifetime.

use incan_mir_plan_native::{
    BinaryOp, Carrier, EnumDeclaration, ExternalFunction, FieldProjection, Operand, Place, PlanType, RvalueKind,
    SourceSpan, TerminatorKind, UnaryOp, assign as plan_assign, carrier_position,
};

use crate::frame::{Builder, appended_field, place_type, read_place, temporary};
use crate::options::variant_condition;
use crate::plan_indices::{plan_index, table_position};

/// The two closed Option payloads that select borrowed heterogeneous text equality.
pub(crate) struct OptionalTextComparison<'a> {
    payloads: [&'a PlanType; 2],
}

impl<'a> OptionalTextComparison<'a> {
    /// Compare only differing Option layouts whose payloads both lend text to the same runtime operation.
    pub(crate) fn select(
        source_enums: usize,
        intrinsics: &'a [EnumDeclaration],
        [left, right]: [&PlanType; 2],
    ) -> Option<Self> {
        if left == right {
            return None;
        }
        Some(Self {
            payloads: [
                optional_text_payload(source_enums, intrinsics, left)?,
                optional_text_payload(source_enums, intrinsics, right)?,
            ],
        })
    }

    /// Declare the exact copied or borrowed carrier pair emitted only for two present payloads.
    pub(crate) fn declaration(&self, span: &SourceSpan) -> ExternalFunction {
        let parameters = self.payloads.map(text_argument_type).to_vec();
        ExternalFunction {
            loan_contract: Default::default(),
            path: crate::patterns::TEXT_PATTERN_EQUAL.to_owned(),
            type_arguments: parameters.clone(),
            parameters,
            return_type: PlanType::Bool,
            span: span.clone(),
        }
    }
}

/// Compare checked Option text carriers by tag and then by their borrowed text contents.
///
/// Only differing owned/frozen text layouts enter here. Matching carriers retain their native PartialEq path. Neither
/// payload is moved, copied into owned text, or converted into program-lifetime frozen storage.
pub fn optional_text_equality(
    builder: &mut Builder,
    left: &Place,
    right: &Place,
    negate: bool,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let left_type = place_type(&builder.locals, left);
    let right_type = place_type(&builder.locals, right);
    let Some(comparison) =
        OptionalTextComparison::select(builder.enums().len(), &builder.intrinsics, [&left_type, &right_type])
    else {
        return Ok(None);
    };
    let [first, second] = comparison.payloads.map(Clone::clone);
    let equality = comparison.declaration(span);
    // Inspect both variants before projecting either payload; None never exposes a field.
    let output = temporary(builder, PlanType::Bool, span);
    let left_present = variant_condition(builder, left, 1, span);
    let right_present = variant_condition(builder, right, 1, span);
    builder.emit(plan_assign(
        output.clone(),
        RvalueKind::Binary(BinaryOp::Equal, left_present.clone(), right_present.clone()),
        span,
    ));
    let check_payload = builder.new_block(span);
    let compare_payload = builder.new_block(span);
    let joined = builder.new_block(span);
    builder.finish(TerminatorKind::SwitchBool(left_present, joined, check_payload), span);
    builder.select(check_payload);
    builder.finish(TerminatorKind::SwitchBool(right_present, joined, compare_payload), span);
    builder.select(compare_payload);
    // Existing generic string equality accepts both a copyable frozen wrapper and a borrowed String.
    let mut first_projection = FieldProjection::new(0, first.clone());
    first_projection.variant = 1;
    let mut second_projection = FieldProjection::new(0, second.clone());
    second_projection.variant = 1;
    let first_field = appended_field(left, first_projection, span)?;
    let second_field = appended_field(right, second_projection, span)?;
    let (first_argument, _) = text_argument(builder, first_field, &first, span);
    let (second_argument, _) = text_argument(builder, second_field, &second, span);
    builder.claim_declared(equality, span)?.emit_result(
        builder,
        vec![first_argument, second_argument],
        output.clone(),
        span,
    )?;
    builder.finish(TerminatorKind::Goto(joined), span);
    builder.select(joined);
    if negate {
        let negated = temporary(builder, PlanType::Bool, span);
        builder.emit(plan_assign(
            negated.clone(),
            RvalueKind::Unary(UnaryOp::Not, read_place(output, false, span)),
            span,
        ));
        return Ok(Some(read_place(negated, false, span)));
    }
    Ok(Some(read_place(output, false, span)))
}

/// Admit only a retained intrinsic Option with one owned or frozen text payload.
fn optional_text_payload<'a>(
    source_enums: usize,
    intrinsics: &'a [EnumDeclaration],
    ty: &PlanType,
) -> Option<&'a PlanType> {
    let PlanType::Enum(owner, _) = ty else {
        return None;
    };
    if *owner < plan_index(source_enums) {
        return None;
    }
    let declaration = intrinsics.get(table_position(carrier_position(*owner)))?;
    if declaration.carrier != Carrier::Option {
        return None;
    }
    let [payload] = declaration.variants.get(1)?.fields.as_slice() else {
        return None;
    };
    matches!(payload, PlanType::String | PlanType::FrozenStr).then_some(payload)
}

/// Keep the same argument storage in the declaration and the emitted text loan.
fn text_argument_type(ty: &PlanType) -> PlanType {
    if *ty == PlanType::FrozenStr {
        PlanType::FrozenStr
    } else {
        PlanType::StringRef
    }
}

/// Copy a frozen wrapper or lend the original owned String, retaining the complete field projection.
pub fn text_argument(builder: &mut Builder, field: Place, ty: &PlanType, span: &SourceSpan) -> (Operand, PlanType) {
    let argument_type = text_argument_type(ty);
    if argument_type == PlanType::FrozenStr {
        return (read_place(field, false, span), argument_type);
    }
    let reference = temporary(builder, PlanType::StringRef, span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(field), span));
    (read_place(reference, false, span), argument_type)
}
