//! Select a checked collection's native operations before executable demand.

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    AggregateKind, Body, BuiltinFnId, CallableTarget, Callee, Constant, HelperOp, IterProtocol, Operand, OwnershipFact,
    Place, PlaceElem, Rvalue, Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{CollectionCallFacts, CollectionCallKind, FrameFieldRead};

use crate::builtins::{APPEND_LIST, EMPTY_LIST, list_declaration};
use crate::collections::{collection_declaration, collection_reference, dictionary_method_signature};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::layout_types::native_source_type;
use crate::list_methods::{list_contains_declaration, list_length_declaration};
use crate::lists::{list_element, list_shape};
use crate::models::{PlaceTables, field_step_type};
use crate::nominal_frames::whole_slot;
use crate::operand_borrows::list_slice_declaration;
use crate::owned_lists::{list_iterator_next, list_iterator_start};
use crate::plan_indices::plan_index;
use crate::type_parameters::substitute;

/// Retain the checked storage slot and canonical fields that determine the native collection operation.
pub(crate) fn checked_collection_call(
    body: &Body,
    statement: &Statement,
    taking: &[i64],
) -> Option<CollectionCallFacts> {
    let (local, kind, text_literal) = match &statement.kind {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Aggregate(AggregateKind::List, elements),
        } if elements.iter().all(|element| element.as_one().is_some()) => {
            let kind = if elements.is_empty() {
                CollectionCallKind::Empty
            } else {
                CollectionCallKind::Elements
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
            (
                whole_slot(&read.place)?,
                CollectionCallKind::Contains,
                literal.then_some(1),
            )
        }
        StatementKind::Call {
            callee: Callee::Function(CallableTarget::Named(target)),
            args,
            ..
        } if target.builtin == Some(BuiltinFnId::Len) => {
            let [value] = args.as_slice() else {
                return None;
            };
            let Operand::Place(read) = value.as_one()? else {
                return None;
            };
            if read.place.projection.is_empty() {
                return None;
            }
            let fields = checked_collection_fields(&read.place)?;
            (read.place.local_id()?.index(), CollectionCallKind::Length(fields), None)
        }
        StatementKind::Call {
            callee: Callee::Method(target),
            args,
            ..
        } if target.builtin_dict() == Some(DictMethodId::Get) => {
            let [receiver, key, default] = args.as_slice() else {
                return None;
            };
            let Operand::Place(read) = receiver.as_one()? else {
                return None;
            };
            let fields = checked_collection_fields(&read.place)?;
            let literal = [key.as_one()?, default.as_one()?]
                .iter()
                .position(|value| matches!(value, Operand::Constant(Constant::Str(_))));
            (
                read.place.local_id()?.index(),
                CollectionCallKind::DictionaryDefault(fields),
                literal.map(|index| index + 1),
            )
        }
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(Operand::Place(read)),
        } if !taking.is_empty() && read.fact == OwnershipFact::Move && whole_slot(&read.place).is_some() => {
            let local = whole_slot(place)?;
            (local, CollectionCallKind::IteratorStart, None)
        }
        StatementKind::IterNext {
            iterator: Operand::Place(read),
            protocol: IterProtocol::Builtin,
            ..
        } => (whole_slot(&read.place)?, CollectionCallKind::IteratorNext, None),
        _ => return None,
    };
    if kind.uses_iterator() {
        if !taking.contains(&(plan_index(local) + 1)) {
            return None;
        }
        body.locals
            .get(local)?
            .ty
            .collection_arguments(CollectionTypeId::List)?;
    }
    Some(CollectionCallFacts {
        local,
        kind,
        text_literal,
        start: statement.span.start,
    })
}

/// Lend each field's checker identity in projection order, leaving other projection kinds to their owner.
fn checked_collection_fields(place: &Place) -> Option<Vec<FrameFieldRead>> {
    place
        .projection
        .iter()
        .map(|projection| match projection {
            PlaceElem::Field {
                name,
                canonical: Some(identity),
                structural: false,
            } => Some(FrameFieldRead {
                name: name.clone(),
                identity: identity.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// Retain the declarations emitted by the selected constructor or read, with concrete element storage.
pub(crate) fn declare_collection_call(
    frame: &FrameSelection<'_>,
    call: &CollectionCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let local = frame
        .body
        .locals
        .get(call.local)
        .ok_or("collection declaration lost its checked local")?;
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
    if let CollectionCallKind::Length(fields) | CollectionCallKind::DictionaryDefault(fields) = &call.kind {
        let tables = PlaceTables {
            constructors: &frame.program.constructors,
            declarations: &frame.module.nominal_declarations,
            enums: &frame.module.enum_declarations,
            unions: frame.unions,
            intrinsics,
        };
        let selected = fields.iter().try_fold(native, |owner, field| {
            let projection = PlaceElem::field(field.name.clone(), Some(field.identity.clone()));
            field_step_type(tables, &owner, &projection)
        })?;
        if matches!(call.kind, CollectionCallKind::DictionaryDefault(_)) {
            if matches!(
                selected,
                PlanType::Dict(..) | PlanType::DictRef(..) | PlanType::DictMutRef(..)
            ) {
                let (operation, mut parameters, result) = dictionary_method_signature(&selected, DictMethodId::Get, 3)?;
                parameters.insert(0, collection_reference(&selected, false));
                if call.text_literal.is_some() {
                    externals.push(FrameRuntimeCall::ConcatText.declare(span));
                }
                externals.push(collection_declaration(&selected, &operation, parameters, result, span)?);
            }
        } else if let Some((leaf, depth)) = list_shape(&selected) {
            externals.push(list_length_declaration(leaf, depth, span));
        }
        return Ok(());
    }
    let PlanType::List(leaf, depth) = &native else {
        return Ok(());
    };
    match call.kind {
        CollectionCallKind::IteratorStart => {
            externals.push(list_iterator_start(leaf, *depth, span));
            return Ok(());
        }
        CollectionCallKind::IteratorNext => {
            externals.push(list_iterator_next(leaf, *depth, intrinsics, span)?);
            return Ok(());
        }
        _ => {}
    }
    let element = list_element(leaf, *depth);
    let literal = call.text_literal.filter(|_| element == PlanType::String);
    if matches!(call.kind, CollectionCallKind::Contains) {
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
    if matches!(call.kind, CollectionCallKind::Elements) {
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
