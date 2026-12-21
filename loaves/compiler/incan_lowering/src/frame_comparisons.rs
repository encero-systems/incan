//! Declare checked comparisons from their two concrete input carriers.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{BinOp, Body, Operand, Place, PlaceElem, Rvalue, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{
    CheckedComparison, CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind, FrameFieldRead,
    NativeCallFacts, NativeOperandFacts,
};

use crate::equality::{collection_equality_declaration, equality_shape};
use crate::frame_collection_uses::{checked_collection_fields_in, selected_field_type};
use crate::frame_runtime::{FrameRuntimeCall, ScalarFormatter};
use crate::function_frames::FrameSelection;
use crate::lists::{list_element, list_shape};
use crate::operand_borrows::list_slice_declaration;
use crate::operators::is_text_comparison_type;
use crate::slice_inputs::{slice_comparison_declaration, slice_element};
use crate::strings::CheckedTextHelper;

/// Retain canonical operand paths before closing the comparison through the native value contract.
pub(crate) fn checked_comparison(body: &Body, statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Assign {
        rvalue: Rvalue::BinaryOp(operator, Operand::Place(left), Operand::Place(right)),
        ..
    } = &statement.kind
    else {
        return None;
    };
    let comparison = CheckedComparison::from_operator(*operator)?;
    let fields = [comparison_fields(&left.place)?, comparison_fields(&right.place)?];
    let left = left.place.local_id()?.index();
    let right = right.place.local_id()?.index();
    if [left, right].into_iter().any(|slot| {
        !body.locals.get(slot).is_some_and(|local| {
            matches!(
                &local.ty,
                IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Bytes)
                    | IncanType::Decimal { .. }
                    | IncanType::Named(_)
                    | IncanType::Generic { .. }
                    | IncanType::Tuple(_)
                    | IncanType::TypeVar(_)
                    | IncanType::SelfType
                    | IncanType::Ref(_)
                    | IncanType::RefMut(_)
                    | IncanType::RustInteropPath(_)
            )
        })
    }) {
        return None;
    }
    let kind = if fields.iter().all(Vec::is_empty) {
        CollectionCallKind::Compare { right, comparison }
    } else {
        CollectionCallKind::ProjectedCompare {
            right,
            comparison,
            fields,
        }
    };
    Some(CollectionCallFacts {
        local: left,
        kind,
        text_literal: None,
        start: statement.span.start,
    })
}

/// A checked reference dereference selects the same storage the comparison lends.
fn comparison_fields(place: &Place) -> Option<Vec<FrameFieldRead>> {
    let fields = if let [PlaceElem::Deref, fields @ ..] = place.projection.as_slice() {
        fields
    } else {
        &place.projection
    };
    checked_collection_fields_in(fields)
}

/// Use both closed carriers to choose a model, sequence, or hash comparison contract.
pub(crate) fn declare_comparison(
    frame: &FrameSelection<'_>,
    inputs: [(usize, &[FrameFieldRead]); 2],
    operator: BinOp,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let [(left, left_fields), (right, right_fields)] = inputs;
    let left = selected_field_type(frame, left, left_fields, intrinsics)?;
    let right = selected_field_type(frame, right, right_fields, intrinsics)?;
    declare_closed_comparison(frame, [left, right], operator, intrinsics, span, externals)
}

/// Retain and compare the concrete values read through a checked sequence projection.
pub(crate) fn checked_indexed_comparison(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Assign {
        rvalue: Rvalue::BinaryOp(operator, left, right),
        ..
    } = &statement.kind
    else {
        return None;
    };
    let comparison = CheckedComparison::from_operator(*operator)?;
    let operands = [compared_operand(0, left)?, compared_operand(1, right)?];
    let indexed = operands.iter().find(|input| {
        matches!(
            input.access,
            CheckedOperandAccess::Index { .. }
                | CheckedOperandAccess::IndexedField { .. }
                | CheckedOperandAccess::Slice
        )
    })?;
    let CheckedTextInput::Local { slot, .. } = indexed.value else {
        return None;
    };
    if !operands.iter().all(|input| match input.value {
        CheckedTextInput::Local { .. } => matches!(
            input.access,
            CheckedOperandAccess::Direct
                | CheckedOperandAccess::Index { .. }
                | CheckedOperandAccess::IndexedField { .. }
                | CheckedOperandAccess::Slice
        ),
        CheckedTextInput::Literal | CheckedTextInput::Frozen => input.access == CheckedOperandAccess::Direct,
        CheckedTextInput::Other | CheckedTextInput::Static => false,
    }) {
        return None;
    }
    Some(CollectionCallFacts {
        local: slot,
        start: statement.span.start,
        text_literal: None,
        kind: CollectionCallKind::IndexedCompare { comparison, operands },
    })
}

/// Retain one compared operand, including a slice of an indexed path.
fn compared_operand(parameter: usize, operand: &Operand) -> Option<NativeOperandFacts> {
    crate::frame_native_operands::checked_operand(parameter, operand).or_else(|| {
        let Operand::Place(read) = operand else { return None };
        crate::frame_indexed_fields::checked_sliced_path(parameter, read)
    })
}

/// Declare each indexed read and close the comparison against the same materialized carriers.
pub(crate) fn declare_indexed_comparison(
    frame: &FrameSelection<'_>,
    (operands, borrow_operands): ([&NativeOperandFacts; 2], bool),
    operator: BinOp,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let mut carriers = Vec::with_capacity(2);
    for operand in operands {
        let slot = match operand.value {
            CheckedTextInput::Local { slot, .. } => slot,
            CheckedTextInput::Literal | CheckedTextInput::Frozen => {
                externals.push(FrameRuntimeCall::CloneTextSlice.declare(span));
                carriers.push(PlanType::String);
                continue;
            }
            _ => return Err("checked indexed comparison lost its operand slot".into()),
        };
        let ty = if let CheckedOperandAccess::IndexedField { borrowed } = operand.access {
            let Some(ty) = crate::frame_indexed_fields::declare_compared_field(
                frame,
                slot,
                operand,
                borrowed || borrow_operands,
                intrinsics,
                span,
                externals,
                effects,
            )?
            else {
                return Ok(());
            };
            ty
        } else if operand.access == CheckedOperandAccess::Payload {
            crate::frame_payload_reads::selected_payload_type(frame, slot, operand, intrinsics)?
        } else {
            let storage = selected_field_type(frame, slot, &operand.fields, intrinsics)?;
            if let CheckedOperandAccess::Index { key, borrowed } = operand.access {
                let Some(element) = crate::frame_indexed_fields::indexed_element_type(&storage) else {
                    return Ok(());
                };
                if (borrowed || borrow_operands)
                    && !matches!(
                        &storage,
                        PlanType::FrozenCollection(..) | PlanType::FrozenStr | PlanType::FrozenBytes | PlanType::String
                    )
                    && (equality_shape(&element).is_some() || matches!(element, PlanType::String | PlanType::Enum(..)))
                {
                    crate::frame_projected_aliases::declare_shared_index(
                        frame, &storage, key, intrinsics, span, externals,
                    )?;
                }
                element
            } else if operand.access == CheckedOperandAccess::Slice && !operand.indexed_field.is_empty() {
                // The operand's own read declares the indexed path and the copied slice.
                let Some(copied) = crate::frame_indexed_fields::sliced_path_type(frame, slot, operand, intrinsics)?
                else {
                    return Ok(());
                };
                copied
            } else if operand.access == CheckedOperandAccess::Slice {
                crate::element_places::slice_result_type(&storage)?
            } else {
                storage
            }
        };
        carriers.push(ty);
    }
    let inputs = carriers
        .try_into()
        .map_err(|_| "checked indexed comparison arity changed")?;
    declare_closed_comparison(frame, inputs, operator, intrinsics, span, externals)
}

/// Whether a standard comparison method on this closed receiver compares through the operator's own native contract:
/// text, a tuple or a collection. Lowering runs the operator on both, since neither carrier dispatches to a source
/// implementation.
pub(crate) fn compares_structurally(receiver: &PlanType) -> bool {
    is_text_comparison_type(receiver)
        || crate::operators::tuple_comparison_layout(receiver).is_some()
        || equality_shape(receiver).is_some()
}

/// Prepare the two loans a checked standard comparison method selects after its receiver closes to a carrier that
/// `compares_structurally`.
#[allow(clippy::too_many_arguments)] // The retained call names both ordered effect inventories.
pub(crate) fn declare_structural_dunder(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    receiver: usize,
    operator: BinOp,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let [right] = call.ordinary_operands() else {
        return Ok(());
    };
    let whole = NativeOperandFacts {
        parameter: 0,
        value: CheckedTextInput::Local {
            slot: receiver,
            clone: false,
        },
        fields: Vec::new(),
        access: CheckedOperandAccess::Direct,
        indexed_field: Vec::new(),
        payload_steps: Vec::new(),
    };
    let left = call.receiver_operand().unwrap_or(&whole);
    declare_indexed_comparison(
        frame,
        ([left, right], true),
        operator,
        intrinsics,
        span,
        externals,
        effects,
    )
}

/// Declare the element reads of a standard comparison method whose receiver closes to a number or a boolean.
///
/// Lowering compares the two values (`compare_scalars`): an indexed operand is read as any scalar element is read, a
/// lent slice through its element accessor and a vector through its element read, and an element's field through a
/// loan of the element.
#[allow(clippy::too_many_arguments)] // The retained call names both ordered effect inventories.
pub(crate) fn declare_scalar_dunder(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    receiver: usize,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let [right] = call.ordinary_operands() else {
        return Ok(());
    };
    let whole = NativeOperandFacts {
        parameter: 0,
        value: CheckedTextInput::Local {
            slot: receiver,
            clone: false,
        },
        fields: Vec::new(),
        access: CheckedOperandAccess::Direct,
        indexed_field: Vec::new(),
        payload_steps: Vec::new(),
    };
    let left = call.receiver_operand().unwrap_or(&whole);
    for operand in [left, right] {
        let CheckedTextInput::Local { slot, .. } = operand.value else {
            continue;
        };
        match operand.access {
            CheckedOperandAccess::IndexedField { .. } => {
                crate::frame_indexed_fields::declare_compared_field(
                    frame, slot, operand, false, intrinsics, span, externals, effects,
                )?;
            }
            CheckedOperandAccess::Index { .. } => {
                let storage = selected_field_type(frame, slot, &operand.fields, intrinsics)?;
                externals.extend(crate::frame_sequence_reads::scalar_list_index_declaration(
                    &storage, false, span,
                )?);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Close the shared structural operator contract after its operand storage is settled.
pub(crate) fn declare_closed_comparison(
    frame: &FrameSelection<'_>,
    inputs: [PlanType; 2],
    operator: BinOp,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let [left, right] = inputs.map(comparison_storage);
    if left == PlanType::Decimal && right == PlanType::Decimal {
        externals.push(crate::decimal_plan::decimal_comparison_declaration(operator, span)?);
        return Ok(());
    }
    if [&left, &right].into_iter().all(is_text_comparison_type)
        && let Some(helper) = CheckedTextHelper::for_comparison(operator)
    {
        for input in [&left, &right] {
            if *input == PlanType::StrRef {
                externals.push(FrameRuntimeCall::CloneTextSlice.declare(span));
            } else if *input == PlanType::FrozenStr {
                externals.extend(ScalarFormatter::for_type(input).map(|formatter| formatter.declare(span)));
            }
        }
        externals.push(helper.declare(span));
        return Ok(());
    }
    if left == right && matches!(left, PlanType::Model(..)) {
        externals.push(crate::model_values::model_comparison_declaration(
            frame.program,
            &left,
            operator,
            span,
        )?);
        return Ok(());
    }
    if left == right && matches!(left, PlanType::FrozenCollection(..)) && matches!(operator, BinOp::Eq | BinOp::Ne) {
        externals.push(crate::frozen_equality::frozen_comparison_declaration(
            &left,
            operator == BinOp::Ne,
            span,
        )?);
        return Ok(());
    }
    if left == right && matches!(left, PlanType::Enum(..)) {
        if let Some((declaration, _)) =
            crate::operators::enum_comparison_declaration(frame.program, intrinsics, &left, operator, span)?
        {
            externals.push(declaration);
        }
        return Ok(());
    }
    if matches!(operator, BinOp::Eq | BinOp::Ne)
        && let Some(comparison) = crate::optional_text_equality::OptionalTextComparison::select(
            frame.program.enums.len(),
            intrinsics,
            [&left, &right],
        )
    {
        externals.push(comparison.declaration(span));
        return Ok(());
    }
    if let Some((owned, reference)) = crate::operators::tuple_comparison_layout(&left) {
        if crate::operators::tuple_comparison_layout(&right).is_some_and(|(other, _)| other == owned) {
            externals.push(crate::operators::tuple_comparison_declaration(
                owned, reference, operator, span,
            ));
        }
        return Ok(());
    }
    let (Some(first), Some(second)) = (equality_shape(&left), equality_shape(&right)) else {
        return Ok(());
    };
    let equality = matches!(operator, BinOp::Eq | BinOp::Ne);
    if equality && crate::frozen_list_equality::supports_frozen_list_equality(&first, &second) {
        return crate::frozen_list_equality::declare_frozen_list_equality([first, second], span, externals);
    }
    if first != second || !equality && !matches!(first, PlanType::List(..)) {
        return Ok(());
    }
    if !equality || slice_element(&left).is_some() || slice_element(&right).is_some() {
        let Some((leaf, depth)) = list_shape(&first) else {
            return Ok(());
        };
        let element = list_element(&leaf, depth);
        for input in [&left, &right] {
            if slice_element(input).is_none() {
                externals.push(list_slice_declaration(
                    PlanType::ListRef(leaf.clone(), depth),
                    std::slice::from_ref(&element),
                    false,
                    span,
                )?);
            }
        }
        externals.push(slice_comparison_declaration(operator, element, span));
    } else {
        externals.push(collection_equality_declaration(&first, operator == BinOp::Ne, span)?);
    }
    Ok(())
}

/// Use the same nominal or carrier the executable observes through a shared loan.
fn comparison_storage(ty: PlanType) -> PlanType {
    match ty {
        PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => PlanType::Model(owner, name),
        PlanType::EnumRef(owner, name) => PlanType::Enum(owner, name),
        other => crate::frozen_equality::frozen_comparison_storage(other),
    }
}
