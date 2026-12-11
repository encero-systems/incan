//! Select a plain checked list's native constructors and loans before executable demand.

use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    AggregateKind, Callee, Constant, HelperOp, Operand, Rvalue, Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{ListCallFacts, ListCallKind};

use crate::builtins::{APPEND_LIST, EMPTY_LIST, list_declaration};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::layout_types::native_source_type;
use crate::list_methods::list_contains_declaration;
use crate::lists::list_element;
use crate::nominal_frames::whole_slot;
use crate::operand_borrows::list_slice_declaration;
use crate::type_parameters::substitute;

/// Select operations whose native carriers are determined by a whole checked storage slot.
pub(crate) fn checked_list_call(statement: &Statement) -> Option<ListCallFacts> {
    let (local, kind, text_literal) = match &statement.kind {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Aggregate(AggregateKind::List, elements),
        } if elements.iter().all(|element| element.as_one().is_some()) => {
            let kind = if elements.is_empty() {
                ListCallKind::Empty
            } else {
                ListCallKind::Elements
            };
            let literal = elements
                .iter()
                .position(|element| matches!(element.as_one(), Some(Operand::Constant(Constant::Str(_)))));
            (whole_slot(place)?, kind, literal)
        }
        StatementKind::Call {
            callee: Callee::Helper(HelperOp::ListContains | HelperOp::ListNotContains),
            args,
            ..
        } => {
            let [haystack, needle] = args.as_slice() else {
                return None;
            };
            let literal = matches!(
                needle.as_one()?,
                Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_))
            );
            let Operand::Place(read) = haystack.as_one()? else {
                return None;
            };
            (whole_slot(&read.place)?, ListCallKind::Contains, literal.then_some(1))
        }
        _ => return None,
    };
    Some(ListCallFacts {
        local,
        kind,
        text_literal,
        start: statement.span.start,
    })
}

/// Retain the declarations emitted by the selected constructor or read, with concrete element storage.
pub(crate) fn declare_list_call(
    frame: &FrameSelection<'_>,
    call: &ListCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let local = frame
        .body
        .locals
        .get(call.local)
        .ok_or("list declaration lost its checked local")?;
    let source = substitute(&local.ty, &frame.body.type_parameters, frame.type_arguments)?;
    let native = native_source_type(
        &frame.program.constructors,
        &frame.module.nominal_declarations,
        &frame.module.enum_declarations,
        frame.unions,
        &source,
        intrinsics,
        frame.file,
    )?;
    let PlanType::List(leaf, depth) = &native else {
        return Ok(());
    };
    let element = list_element(leaf, *depth);
    let literal = call.text_literal.filter(|_| element == PlanType::String);
    if matches!(call.kind, ListCallKind::Contains) {
        if literal.is_some() {
            externals.push(FrameRuntimeCall::ConcatText.declare(span));
        }
        externals.push(list_slice_declaration(
            PlanType::ListRef(leaf.clone(), *depth),
            std::slice::from_ref(&element),
            false,
            span,
        )?);
        externals.push(list_contains_declaration(element, span)?);
        return Ok(());
    }
    externals.push(list_declaration(
        EMPTY_LIST,
        element.clone(),
        Vec::new(),
        native.clone(),
        span,
    ));
    if matches!(call.kind, ListCallKind::Elements) {
        if literal == Some(0) {
            externals.push(FrameRuntimeCall::ConcatText.declare(span));
        }
        externals.push(list_declaration(
            APPEND_LIST,
            element.clone(),
            vec![PlanType::ListMutRef(leaf.clone(), *depth), element],
            PlanType::Unit,
            span,
        ));
        if literal.is_some_and(|position| position > 0) {
            externals.push(FrameRuntimeCall::ConcatText.declare(span));
        }
    }
    Ok(())
}
