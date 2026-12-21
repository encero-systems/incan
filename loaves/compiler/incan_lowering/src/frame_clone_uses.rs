//! Declare a model's selected clone operation from its checked receiver and layout.

use incan_lang::lang::surface::clone_methods::{CloneMethodId, as_str};
use incan_mir_plan_native::{
    Callee as NativeCallee, CalleeKind, EnumDeclaration, ExternalFunction, PlanType, SourceSpan,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, Body, Callee, Constant, Operand, OwnershipFact, Pattern, PlaceElem,
    ReflectionOperation, Rvalue, Statement, StatementKind,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType, RuntimeBuiltinType};
use internal_models_native::namespace_nominal_records::{CloneCallFacts, OwnedCloneFacts, OwnedCloneKind};

use crate::derived_methods::{clone_referent_type, is_derived_clone, owns_method};
use crate::frame_collection_uses::{checked_collection_fields_in, declare_collection_copy, selected_field_type};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::method_calls::{owner_fills_slot, owner_identity};

/// Lend each checked copy at an owned value boundary or an enum payload binding.
pub(crate) fn visit_owned_clones(
    body: &Body,
    statement: &Statement,
    guarded_match: bool,
    mut retain: impl FnMut(OwnedCloneFacts),
) {
    let start = statement.span.start;
    if !guarded_match
        && let StatementKind::Assign {
            rvalue: Rvalue::Match { arms, .. },
            ..
        } = &statement.kind
    {
        for arm in arms {
            visit_payload_copies(body, &arm.pattern, start, false, &mut retain);
        }
    }
    let mut visit = |operand: &Operand, kind, boundary| {
        if let Some(copy) = retain_owned_clone(body, operand, kind, start, boundary) {
            retain(copy);
        }
    };
    match &statement.kind {
        StatementKind::Assign {
            rvalue: Rvalue::ResultVariant(variant),
            ..
        } if body.returned_view.is_none() => {
            visit(&variant.payload, OwnedCloneKind::Value, CopyBoundary::Operand);
        }
        StatementKind::Assign {
            rvalue: Rvalue::Aggregate(AggregateKind::OptionSome, operands),
            ..
        } if body.returned_view.is_none() => {
            if let [operand] = operands.as_slice()
                && let Some(value) = operand.as_one()
            {
                visit(value, OwnedCloneKind::Value, CopyBoundary::Operand);
            }
        }
        StatementKind::Assign {
            rvalue: Rvalue::Aggregate(AggregateKind::List, elements),
            ..
        } => {
            for operand in elements.iter().filter_map(|element| element.as_one()) {
                visit(operand, OwnedCloneKind::Value, CopyBoundary::ListElement);
            }
        }
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(operand @ Operand::Place(read)),
        } if !read.place.projection.is_empty()
            && crate::nominal_frames::whole_slot(place).is_some_and(|slot| {
                body.locals
                    .get(slot)
                    .is_some_and(|local| local.ty == IncanType::Primitive(IncanPrimitiveType::Str))
            }) =>
        {
            // The checker can snapshot a text projection before formatting later operands.
            visit(operand, OwnedCloneKind::DisplayText, CopyBoundary::Operand);
        }
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(operand @ Operand::Place(read)),
        } if read.fact == OwnershipFact::Clone
            || read.fact == OwnershipFact::Borrow
                && crate::nominal_frames::whole_slot(place).is_some_and(|slot| can_own_nominal(body, slot)) =>
        {
            visit(operand, OwnedCloneKind::Value, CopyBoundary::Operand);
        }
        StatementKind::Return { value: Some(operand) } if body.returned_view.is_none() => {
            let kind = if body.return_type == IncanType::Primitive(IncanPrimitiveType::Str) {
                OwnedCloneKind::DisplayText
            } else {
                OwnedCloneKind::Value
            };
            let boundary = if moves_lent_parameter(body, operand) {
                CopyBoundary::MovedLoan
            } else {
                CopyBoundary::Operand
            };
            visit(operand, kind, boundary);
        }
        StatementKind::Assign {
            rvalue: Rvalue::Format(parts),
            ..
        } => {
            use incan_semantics_core::body_ir::{FormatPart, FormatStyle};
            for part in parts {
                if let FormatPart::Expr { operand, style } = part
                    && *style != FormatStyle::Debug
                {
                    visit(operand, OwnedCloneKind::DisplayText, CopyBoundary::Operand);
                }
            }
        }
        _ => {}
    }
}

/// Retain the checked copy of an evaluator's implicit owned return in that evaluator's declaration.
pub(crate) fn closure_result_copy(body: &Body, result: &Operand, start: usize) -> Option<OwnedCloneFacts> {
    retain_owned_clone(body, result, OwnedCloneKind::Value, start, CopyBoundary::Operand)
}

/// Retain a written argument's checked clone before a guarded call acquires its receiver.
pub(crate) fn guarded_argument_clone(body: &Body, argument: &ArgumentElement, start: usize) -> Option<OwnedCloneFacts> {
    let operand @ Operand::Place(read) = argument.as_one()? else {
        return None;
    };
    if read.fact != OwnershipFact::Clone {
        return None;
    }
    retain_owned_clone(body, operand, OwnedCloneKind::Value, start, CopyBoundary::Operand)
}

/// What a checked value boundary declares for itself, which decides the copies it retains as owned clones.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyBoundary {
    /// The boundary's own payload, store, or return operand declares the copy of a whole collection.
    Operand,
    /// A move out of a whole lent parameter still takes a copy at its owned destination.
    MovedLoan,
    /// A list literal element has no operand of its own, so the copy of a whole collection is retained here.
    ListElement,
}

/// Identify the exact source slot and canonical field path copied at a checked value boundary.
fn retain_owned_clone(
    body: &Body,
    operand: &Operand,
    kind: OwnedCloneKind,
    start: usize,
    boundary: CopyBoundary,
) -> Option<OwnedCloneFacts> {
    let Operand::Place(read) = operand else { return None };
    if !matches!(read.fact, OwnershipFact::Clone | OwnershipFact::Borrow)
        && !(boundary == CopyBoundary::MovedLoan && read.fact == OwnershipFact::Move)
        && !(kind == OwnedCloneKind::DisplayText
            && read.fact == OwnershipFact::Copy
            && !read.place.projection.is_empty())
    {
        return None;
    }
    let local = read.place.local_id()?.index();
    if read.place.projection.is_empty() && !can_own_nominal(body, local) {
        return None;
    }
    let projection = match read.place.projection.as_slice() {
        [PlaceElem::Deref, referent @ ..] => referent,
        projection => projection,
    };
    // A whole collection, held or lent, is copied by its boundary's own operand; only a list element retains it.
    if projection.is_empty()
        && kind == OwnedCloneKind::Value
        && boundary != CopyBoundary::ListElement
        && whole_collection(body, local)
    {
        return None;
    }
    let (prefix, tuple_slot) = match projection.split_last() {
        Some((
            PlaceElem::Field {
                name,
                canonical: None,
                structural: true,
            },
            prefix,
        )) => (prefix, Some(name.parse::<usize>().ok()?)),
        Some((PlaceElem::Index(index), []))
            if matches!(body.locals.get(local).map(|local| &local.ty), Some(IncanType::Tuple(_))) =>
        {
            let Operand::Constant(Constant::Int(index)) = index.as_ref() else {
                return None;
            };
            (&[][..], Some(usize::try_from(*index).ok()?))
        }
        _ => (projection, None),
    };
    Some(OwnedCloneFacts {
        local,
        fields: checked_collection_fields_in(prefix)?,
        tuple_slot,
        kind,
        start,
    })
}

/// A checked move out of a whole lent parameter still needs a copy at an owned destination.
pub(crate) fn moves_lent_parameter(body: &Body, operand: &Operand) -> bool {
    matches!(operand, Operand::Place(read) if read.place.projection.is_empty()
    && read.place.local_id().is_some_and(|local| body.params.iter().any(|parameter| {
        parameter.local == local
            && parameter.input_access != incan_semantics_core::IncanInputAccess::Owned
            && (parameter.mutable || parameter.input_access.is_shared())
    })))
}

/// Retain each nested binding that takes its own copy of a selected pattern payload.
fn visit_payload_copies(
    body: &Body,
    pattern: &Pattern,
    start: usize,
    moving_union_payload: bool,
    retain: &mut impl FnMut(OwnedCloneFacts),
) {
    match pattern {
        Pattern::Var(binding) => {
            let local = binding.local.index();
            if (matches!(binding.fact, OwnershipFact::Clone | OwnershipFact::Borrow)
                || moving_union_payload && binding.fact == OwnershipFact::Move)
                && can_own_payload(body, local)
            {
                retain(OwnedCloneFacts {
                    local,
                    fields: Vec::new(),
                    tuple_slot: None,
                    kind: OwnedCloneKind::Pattern,
                    start,
                });
            }
        }
        Pattern::Tuple(fields)
        | Pattern::Enum { fields, .. }
        | Pattern::Result { fields, .. }
        | Pattern::Or(fields) => {
            for field in fields {
                visit_payload_copies(body, field, start, false, retain);
            }
        }
        Pattern::UnionMember { fields, .. } => {
            for field in fields {
                visit_payload_copies(body, field, start, matches!(field, Pattern::Var(_)), retain);
            }
        }
        Pattern::Nominal { fields, .. } => {
            for (_, field) in fields {
                visit_payload_copies(body, field, start, false, retain);
            }
        }
        _ => {}
    }
}

/// Whether a checked value binding can take independent ownership of its payload.
fn can_own_payload(body: &Body, slot: usize) -> bool {
    can_own_nominal(body, slot)
        || body.locals.get(slot).is_some_and(|local| {
            matches!(
                &local.ty,
                IncanType::Primitive(IncanPrimitiveType::Str | IncanPrimitiveType::Bytes)
                    | IncanType::Tuple(_)
                    | IncanType::NativeBuiltin(RuntimeBuiltinType::ValidationError)
            )
        })
}

/// A checked list, dictionary, or set local, or a reference to one, whose copy is a native collection copy rather than
/// a nominal Clone.
fn whole_collection(body: &Body, slot: usize) -> bool {
    use incan_lang::lang::types::collections::CollectionTypeId;
    body.locals.get(slot).is_some_and(|local| {
        let held = match &local.ty {
            IncanType::Ref(referent) | IncanType::RefMut(referent) => referent.as_ref(),
            held => held,
        };
        [CollectionTypeId::List, CollectionTypeId::Dict, CollectionTypeId::Set]
            .into_iter()
            .any(|collection| held.collection_arguments(collection).is_some())
    })
}

/// Filter source locals that cannot own a nominal value even after closing the frame.
fn can_own_nominal(body: &Body, slot: usize) -> bool {
    body.locals.get(slot).is_some_and(|local| {
        matches!(
            &local.ty,
            IncanType::Named(_) | IncanType::TypeVar(_) | IncanType::Generic { .. } | IncanType::SelfType
        )
    })
}

/// Declare the linked, injected, or text copy selected by the checked boundary's storage.
pub(crate) fn declare_owned_clone(
    frame: &FrameSelection<'_>,
    clone: &OwnedCloneFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<Option<CalleeKind>, String> {
    let mut storage = selected_field_type(frame, clone.local, &clone.fields, intrinsics)?;
    if let Some(slot) = clone.tuple_slot {
        let tables = crate::models::PlaceTables {
            constructors: &frame.program.constructors,
            declarations: &frame.module.nominal_declarations,
            enums: &frame.module.enum_declarations,
            unions: frame.unions,
            intrinsics,
        };
        storage = crate::models::field_step_type(tables, &storage, &PlaceElem::structural_field(slot.to_string()))?;
    }
    if clone.kind == OwnedCloneKind::Pattern && declare_pattern_copy(&storage, span, externals)? {
        return Ok(None);
    }
    if clone.kind == OwnedCloneKind::Value
        && let PlanType::Tuple(fields) | PlanType::TupleRef(fields) | PlanType::TupleMutRef(fields) = storage
    {
        crate::frame_carrier_methods::declare_payload_copy(&PlanType::Tuple(fields), span, externals)?;
        return Ok(None);
    }
    // A collection written into a list literal, whole or through a field, is copied as a tuple slot is. Only a list
    // element retains a whole collection at a value boundary.
    if clone.kind == OwnedCloneKind::Value
        && (clone.tuple_slot.is_some() || !clone.fields.is_empty() || whole_collection(frame.body, clone.local))
        && let Some(declaration) = declare_collection_copy(&storage, span)?
    {
        externals.push(declaration);
        return Ok(None);
    }
    if clone.kind == OwnedCloneKind::DisplayText && crate::call_arguments::owned_collection(&storage) {
        if clone.fields.is_empty() && clone.tuple_slot.is_none() {
            externals.extend(declare_collection_copy(&storage, span)?);
        }
        return Ok(None);
    }
    Ok(declare_copy_carrier(frame, storage, clone.kind, span, externals))
}

/// Prepare the selected pattern binding's owned payload through the corresponding native copy contract.
pub(crate) fn declare_pattern_copy(
    storage: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<bool, String> {
    if *storage == PlanType::String {
        externals.push(FrameRuntimeCall::CloneText.declare(span));
    } else if crate::lists::is_owned_list(storage) || matches!(storage, PlanType::Tuple(_) | PlanType::ValidationError)
    {
        crate::frame_carrier_methods::declare_payload_copy(storage, span, externals)?;
    } else if crate::collections::is_collection(storage) && crate::collections::collection_owned(storage) == *storage {
        externals.extend(declare_collection_copy(storage, span)?);
    } else {
        return Ok(false);
    }
    Ok(true)
}

/// Declare ownership transfer from a selected native storage carrier, preserving linked Clone identity.
pub(crate) fn declare_copy_carrier(
    frame: &FrameSelection<'_>,
    storage: PlanType,
    kind: OwnedCloneKind,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Option<CalleeKind> {
    if matches!(storage, PlanType::String | PlanType::StringRef) && kind != OwnedCloneKind::Pattern {
        externals.push(FrameRuntimeCall::CloneText.declare(span));
    }
    if kind == OwnedCloneKind::DisplayText {
        return None;
    }
    match storage {
        PlanType::Model(owner, name) => Some(CalleeKind::CloneModel(owner, name)),
        PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) if kind == OwnedCloneKind::Value => {
            Some(CalleeKind::CloneModel(owner, name))
        }
        PlanType::Enum(owner, name) => declare_enum_clone(frame, owner, name, span, externals),
        PlanType::EnumRef(owner, name) | PlanType::EnumMutRef(owner, name) if kind == OwnedCloneKind::Value => {
            declare_enum_clone(frame, owner, name, span, externals)
        }
        _ => None,
    }
}

/// A compiled enum takes its Clone implementation through linked Rust metadata.
fn declare_enum_clone(
    frame: &FrameSelection<'_>,
    owner: i64,
    name: String,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Option<CalleeKind> {
    let linked = usize::try_from(owner)
        .ok()
        .and_then(|owner| frame.module.enum_declarations.get(owner))
        .is_some_and(|declaration| !crate::decls::library_enum_item(declaration).is_empty());
    if linked {
        externals.push(crate::builtin_calls::linked_enum_clone(owner, &name, span));
        None
    } else {
        Some(CalleeKind::CloneEnum(owner, name))
    }
}

/// Retain an exact Clone selection on a local or a canonical projection of its storage.
pub(crate) fn checked_clone(callee: &Callee, args: &[ArgumentElement], start: usize) -> Option<CloneCallFacts> {
    let (Callee::Method(target), [receiver]) = (callee, args) else {
        return None;
    };
    if target.intrinsic_carrier.is_some()
        || target.has_builtin_selection() && !target.has_valid_builtin_selection()
        || !matches!(target.operation, None | Some(ReflectionOperation::Builtin(_)))
    {
        return None;
    }
    let (trait_slot, checked_slot) = if target.builtin_clone().is_some()
        || target.builtin_option() == Some(incan_lang::lang::surface::option_methods::OptionMethodId::Clone)
    {
        (None, false)
    } else if is_derived_clone(target) {
        (
            Some(target.canonical.as_ref()?.clone()),
            target.trait_arguments.is_some(),
        )
    } else {
        return None;
    };
    let Operand::Place(read) = receiver.as_one()? else {
        return None;
    };
    Some(CloneCallFacts {
        local: read.place.local_id()?.index(),
        projection: crate::frame_clone_receiver::checked_projection(&read.place)?,
        trait_slot,
        checked_slot,
        start,
    })
}

/// Declare the native Clone selected after closing the receiver and excluding source-owned trait methods.
pub(crate) fn declare_clone(
    frame: &FrameSelection<'_>,
    call: &CloneCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<CalleeKind>, String> {
    let Some(storage) = crate::frame_clone_receiver::declare(frame, call, intrinsics, span, externals, effects)? else {
        return Ok(None);
    };
    let referent = clone_referent_type(&storage);
    let native = referent.as_ref().unwrap_or(&storage);
    let local_nominal = match native {
        PlanType::Model(..) => true,
        PlanType::Enum(index, _) => {
            *index >= 0 && crate::plan_indices::table_position(*index) < frame.module.enum_declarations.len()
        }
        _ => false,
    };
    if local_nominal {
        if let Some(slot) = &call.trait_slot {
            let owner = owner_identity(frame.module, native)?;
            if owner_fills_slot(frame.module, &owner, Some(slot))
                || referent.is_none()
                    && !call.checked_slot
                    && owns_method(frame.module, &owner, &[as_str(CloneMethodId::Clone)])
            {
                return Ok(None);
            }
        }
        if let PlanType::Enum(index, _) = native {
            let declaration = &frame.module.enum_declarations[crate::plan_indices::table_position(*index)];
            if !crate::decls::library_enum_item(declaration).is_empty() {
                externals.extend(crate::options::carrier_payload_clone_declaration(native, span)?);
                return Ok(None);
            }
            if !crate::decls::has_derive(&declaration.derives, incan_lang::lang::derives::DeriveId::Clone) {
                return Ok(None);
            }
        }
        return Ok(declare_copy_carrier(
            frame,
            native.clone(),
            OwnedCloneKind::Value,
            span,
            externals,
        ));
    }
    if *native == PlanType::String {
        externals.push(FrameRuntimeCall::CloneText.declare(span));
    } else if matches!(
        native,
        PlanType::Tuple(_)
            | PlanType::List(..)
            | PlanType::Set(_)
            | PlanType::Dict(..)
            | PlanType::Enum(..)
            | PlanType::FrozenCollection(..)
            | PlanType::ValidationError
    ) {
        crate::frame_carrier_methods::declare_payload_copy(native, span, externals)?;
    }
    Ok(None)
}
