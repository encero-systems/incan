//! Declare checked model and collection comparisons from their two concrete input carriers.

use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{BinOp, Body, Operand, Rvalue, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{
    CheckedComparison, CollectionCallFacts, CollectionCallKind, FrameFieldRead,
};

use crate::equality::{collection_equality_declaration, equality_shape};
use crate::frame_collection_uses::{checked_collection_fields, selected_field_type};
use crate::function_frames::FrameSelection;
use crate::lists::{list_element, list_shape};
use crate::operand_borrows::list_slice_declaration;
use crate::slice_inputs::{slice_comparison_declaration, slice_element};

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
    let fields = [
        checked_collection_fields(&left.place)?,
        checked_collection_fields(&right.place)?,
    ];
    let left = left.place.local_id()?.index();
    let right = right.place.local_id()?.index();
    if [left, right].into_iter().any(|slot| {
        !body.locals.get(slot).is_some_and(|local| {
            matches!(
                &local.ty,
                IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Bytes)
                    | IncanType::Named(_)
                    | IncanType::Generic { .. }
                    | IncanType::TypeVar(_)
                    | IncanType::SelfType
                    | IncanType::Ref(_)
                    | IncanType::RefMut(_)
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
    let left = comparison_storage(selected_field_type(frame, left, left_fields, intrinsics)?);
    let right = comparison_storage(selected_field_type(frame, right, right_fields, intrinsics)?);
    if left == right && matches!(left, PlanType::Model(..)) {
        externals.push(crate::model_values::model_comparison_declaration(
            frame.program,
            &left,
            operator,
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
    let (Some(first), Some(second)) = (equality_shape(&left), equality_shape(&right)) else {
        return Ok(());
    };
    let equality = matches!(operator, BinOp::Eq | BinOp::Ne);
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

/// Shared model parameters lend the nominal itself to the structural trait operation.
fn comparison_storage(ty: PlanType) -> PlanType {
    match ty {
        PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => PlanType::Model(owner, name),
        other => other,
    }
}
