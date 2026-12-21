//! Declare checker-selected collection methods before opening a frame's executable.

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::list_methods::ListMethodId;
use incan_lang::lang::surface::set_methods::SetMethodId;
use incan_mir_plan_native::{Callee as NativeCallee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Body, Callee, Constant, HelperOp, Operand, OwnershipFact, PlaceElem, Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedCollectionMethod, CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind,
    CollectionMethodFacts, NativeOperandFacts,
};

use crate::callable_item_declarations::StoredItemUses;
use crate::closure_evaluator::LiftedDeclaration;
use crate::collections::{
    collection_arguments, collection_declaration, collection_insert_declaration, collection_reference,
    dictionary_method_signature,
};
use crate::frame_collection_uses::{
    checked_collection_fields_in, checked_text_input, declare_collection_copy, declare_text_input, selected_field_type,
};
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::lists::list_shape;
use crate::nominal_frames::whole_slot;
use crate::plan_indices::plan_index;

/// Retain the checked method, receiver and arguments independently of their emitted operand types.
pub(crate) fn checked_collection_method(body: &Body, statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Call {
        callee,
        args,
        destination,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let method = match callee {
        Callee::Method(target) => {
            if let Some(method) = target.builtin_list() {
                CheckedCollectionMethod::List(method)
            } else if let Some(method) = target.builtin_dict() {
                CheckedCollectionMethod::Dictionary(method)
            } else {
                CheckedCollectionMethod::Set(target.builtin_set()?)
            }
        }
        Callee::Helper(HelperOp::ListContains | HelperOp::ListNotContains) => {
            CheckedCollectionMethod::List(ListMethodId::Contains)
        }
        Callee::Helper(HelperOp::DictContainsKey | HelperOp::DictNotContainsKey) => {
            CheckedCollectionMethod::Dictionary(DictMethodId::ContainsKey)
        }
        Callee::Helper(HelperOp::SetContains | HelperOp::SetNotContains) => {
            CheckedCollectionMethod::Set(SetMethodId::Contains)
        }
        _ => return None,
    };
    let (receiver, inputs) = args.split_first()?;
    let Operand::Place(read) = receiver.as_one()? else {
        return None;
    };
    // A membership helper whose haystack the collection builtin reads, including through a loan, is that builtin.
    if method == CheckedCollectionMethod::List(ListMethodId::Contains)
        && matches!(callee, Callee::Helper(_))
        && crate::frame_collection_uses::checked_collection_loan_fields(body, &read.place).is_some()
    {
        return None;
    }
    let projected_inputs = inputs
        .iter()
        .enumerate()
        .filter_map(|(slot, input)| {
            let operand = input.as_one()?;
            if stores_arguments(method)
                && let Some(facts) = crate::frame_native_operands::checked_whole_callable_operand(body, slot, operand)
            {
                return Some(facts);
            }
            let facts = crate::frame_native_operands::checked_operand(slot, operand)?;
            (facts.access != CheckedOperandAccess::Direct
                || !facts.fields.is_empty()
                || facts.value != checked_text_input(operand))
            .then_some(facts)
        })
        .collect();
    let inputs = inputs
        .iter()
        .map(|input| input.as_one().map(checked_text_input))
        .collect::<Option<_>>()?;
    // A written position may select a tuple field, so its number stays in the receiver's path.
    let (receiver_index, fields) = match read.place.projection.split_last() {
        Some((PlaceElem::Index(key), fields))
            if read.fact == OwnershipFact::MutBorrow
                && method.mutates_indexed_list()
                && !matches!(key.as_ref(), Operand::Constant(Constant::Int(_))) =>
        {
            (Some(checked_text_input(key)), fields)
        }
        _ => (None, read.place.projection.as_slice()),
    };
    // A local that holds a loan of the collection is read through that loan, as a whole receiver.
    let fields = match fields {
        [PlaceElem::Deref, fields @ ..] if holds_loan(body, &read.place) => fields,
        fields => fields,
    };
    let (fields, receiver_index, receiver_path) = match checked_collection_fields_in(fields) {
        Some(fields) => (fields, receiver_index, None),
        None if matches!(method, CheckedCollectionMethod::List(_))
            || method.reads_indexed_hashed_receiver()
            || method.mutates_indexed_hashed_receiver() =>
        {
            (
                Vec::new(),
                None,
                Some(crate::frame_indexed_fields::checked_indexed_method_receiver(
                    receiver.as_one()?,
                )?),
            )
        }
        None => return None,
    };
    let result = destination.as_ref().and_then(whole_slot);
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::Method(CollectionMethodFacts {
            fields,
            receiver_index,
            receiver_path,
            method,
            inputs,
            projected_inputs,
            result,
        }),
        start: statement.span.start,
        text_literal: None,
    })
}

/// Whether the receiver's local is itself a shared or exclusive loan.
fn holds_loan(body: &Body, place: &incan_semantics_core::body_ir::Place) -> bool {
    place
        .local_id()
        .and_then(|local| body.locals.get(local.index()))
        .is_some_and(|local| {
            matches!(
                local.ty,
                incan_semantics_core::IncanType::Ref(_) | incan_semantics_core::IncanType::RefMut(_)
            )
        })
}

/// Whether checked written values enter the mutated collection's owned element slots.
pub(crate) fn stores_arguments(method: CheckedCollectionMethod) -> bool {
    matches!(
        method,
        CheckedCollectionMethod::List(ListMethodId::Append)
            | CheckedCollectionMethod::Dictionary(DictMethodId::Insert)
            | CheckedCollectionMethod::Set(SetMethodId::Add)
    )
}

/// Vector and lent-vector methods share one typed operation and result. Membership owns its separate predicate.
pub(crate) fn closes_list_method(method: CheckedCollectionMethod) -> bool {
    matches!(method, CheckedCollectionMethod::List(method) if method != ListMethodId::Contains)
}

/// A local or directly projected vector receiver uses the ordinary positioned membership recipe.
pub(crate) fn local_list_membership(call: &CollectionMethodFacts) -> bool {
    call.method == CheckedCollectionMethod::List(ListMethodId::Contains)
        && call.receiver_index.is_none()
        && call.receiver_path.is_none()
}

/// Close the local hashed operation when no indexed receiver needs its own observation or mutation plan.
pub(crate) fn local_hash_action(
    call: &CollectionMethodFacts,
) -> Option<incan_mir_plan_native::operation_recipe::HashAction> {
    use incan_mir_plan_native::operation_recipe::HashAction;
    if call.receiver_index.is_some() || call.receiver_path.is_some() {
        return None;
    }
    match (call.method, call.inputs.len()) {
        (
            CheckedCollectionMethod::Set(SetMethodId::Clear) | CheckedCollectionMethod::Dictionary(DictMethodId::Clear),
            0,
        ) => Some(HashAction::Clear),
        (
            CheckedCollectionMethod::Set(SetMethodId::Add) | CheckedCollectionMethod::Dictionary(DictMethodId::Insert),
            _,
        ) => Some(HashAction::Insert),
        (CheckedCollectionMethod::Dictionary(DictMethodId::Get), 1) => Some(HashAction::Optional),
        (CheckedCollectionMethod::Set(_) | CheckedCollectionMethod::Dictionary(_), _) => Some(HashAction::Read),
        _ => None,
    }
}

/// Declare the selected method and the conversions its checked input carriers perform.
pub(crate) fn declare_collection_method(
    frame: &FrameSelection<'_>,
    slot: usize,
    call: &CollectionMethodFacts,
    intrinsics: &[EnumDeclaration],
    (owner, span): (&str, &SourceSpan),
    (externals, effects): (&mut Vec<ExternalFunction>, &mut Vec<NativeCallee>),
    callable_helpers: (&mut StoredItemUses, &mut Vec<LiftedDeclaration>),
) -> Result<Option<(PlanType, usize, Option<usize>)>, String> {
    let mut receiver_externals = Vec::new();
    let mut receiver_effects = Vec::new();
    let Some((storage, indexed_container)) = method_receiver(
        frame,
        slot,
        call,
        intrinsics,
        span,
        (&mut receiver_externals, &mut receiver_effects),
    )?
    else {
        return Ok(None);
    };
    let (declaration, lent_receiver, membership_view) = match call.method {
        CheckedCollectionMethod::List(ListMethodId::Contains) => {
            let Some(selected) = crate::frame_membership::declare(&storage, false, span, &mut receiver_externals)?
            else {
                return Ok(None);
            };
            let view = selected.view.map(|view| {
                let position = receiver_externals.len();
                receiver_externals.push(view);
                position
            });
            (Some(selected.contains), true, view)
        }
        CheckedCollectionMethod::List(method) => {
            let count = call.inputs.len() + 1;
            if let Some(element) = crate::slice_inputs::slice_element(&storage) {
                (
                    crate::slice_inputs::declare_slice_method(method, count, &element, span)?,
                    true,
                    None,
                )
            } else {
                let Some((leaf, depth)) = list_shape(&storage) else {
                    return Ok(None);
                };
                (
                    Some(crate::list_methods::declare_list_method(
                        method, &leaf, depth, count, span,
                    )?),
                    false,
                    None,
                )
            }
        }
        CheckedCollectionMethod::Set(_) | CheckedCollectionMethod::Dictionary(_) => (
            declare_hashed_method(frame, &storage, call, intrinsics, span)?,
            false,
            None,
        ),
    };
    if let Some(declaration) = declaration {
        // Capacity is read as a checked int before execution casts it for the Vec ABI.
        let parameters = match call.method {
            CheckedCollectionMethod::List(ListMethodId::Reserve | ListMethodId::ReserveExact) => &[PlanType::Int],
            _ => &declaration.parameters[1..],
        };
        declare_method_inputs(
            frame,
            call,
            parameters,
            lent_receiver,
            intrinsics,
            (owner, span),
            (externals, effects),
            callable_helpers,
        )?;
        if let Some((container, key)) = indexed_container {
            crate::frame_projected_aliases::declare_exclusive_index(
                frame, &container, key, intrinsics, span, externals,
            )?;
        }
        let view = membership_view.map(|position| externals.len() + position);
        externals.extend(receiver_externals);
        effects.extend(receiver_effects);
        let position = externals.len();
        externals.push(declaration);
        return Ok(Some((storage, position, view)));
    }
    Ok(None)
}

/// Select the concrete receiver and remember any exclusive projection needed after its inputs are prepared.
fn method_receiver(
    frame: &FrameSelection<'_>,
    slot: usize,
    call: &CollectionMethodFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    (receiver_externals, receiver_effects): (&mut Vec<ExternalFunction>, &mut Vec<NativeCallee>),
) -> Result<Option<(PlanType, Option<(PlanType, CheckedTextInput)>)>, String> {
    let mut indexed_container = None;
    let storage = match (&call.receiver_path, call.receiver_index) {
        (Some(path), _)
            if call.method.reads_indexed_hashed_receiver()
                || call.method == CheckedCollectionMethod::List(ListMethodId::Contains) =>
        {
            let Some(storage) = crate::frame_indexed_fields::declare_indexed_shared_collection_receiver(
                frame,
                slot,
                path,
                intrinsics,
                span,
                receiver_externals,
                receiver_effects,
            )?
            else {
                return Ok(None);
            };
            storage
        }
        (Some(path), _) => {
            let Some(storage) = crate::frame_indexed_fields::declare_indexed_list_input(
                frame,
                slot,
                path,
                call.method.mutates_indexed_list() || call.method.mutates_indexed_hashed_receiver(),
                intrinsics,
                span,
                receiver_externals,
                receiver_effects,
            )?
            else {
                return Ok(None);
            };
            storage
        }
        (None, Some(key)) => {
            let container = selected_field_type(frame, slot, &call.fields, intrinsics)?;
            let value = if let Some((leaf, depth)) = list_shape(&container) {
                crate::lists::list_element(&leaf, depth)
            } else {
                let Ok([_, value]) = <[PlanType; 2]>::try_from(collection_arguments(&container)) else {
                    return Ok(None);
                };
                value
            };
            indexed_container = Some((container, key));
            value
        }
        (None, None) => selected_field_type(frame, slot, &call.fields, intrinsics)?,
    };
    Ok(Some((storage, indexed_container)))
}

/// Prepare the checked method's arguments in their written evaluation order before lending its receiver.
#[allow(clippy::too_many_arguments)] // The selected method ABI supplies an exact carrier for each input.
fn declare_method_inputs(
    frame: &FrameSelection<'_>,
    call: &CollectionMethodFacts,
    parameters: &[PlanType],
    lent_receiver: bool,
    intrinsics: &[EnumDeclaration],
    (owner, span): (&str, &SourceSpan),
    (externals, effects): (&mut Vec<ExternalFunction>, &mut Vec<NativeCallee>),
    (stored_items, helpers): (&mut StoredItemUses, &mut Vec<LiftedDeclaration>),
) -> Result<(), String> {
    let mut projected = call.projected_inputs.iter().peekable();
    for (slot, (&input, expected)) in call.inputs.iter().zip(parameters).enumerate() {
        if projected.peek().is_some_and(|input| input.parameter == slot) {
            if let Some(input) = projected.next() {
                if stores_arguments(call.method) {
                    stored_items.retain(input, expected, span);
                    crate::frame_native_operands::declare_pointer_operand(
                        frame,
                        input,
                        expected,
                        intrinsics,
                        (owner, &HelperSite::mutation(span, slot).suffix(), span),
                        (stored_items, helpers),
                    )?;
                }
                if call.method == CheckedCollectionMethod::List(ListMethodId::Extend)
                    && matches!(expected, PlanType::ListRef(..))
                    && matches!(
                        input.access,
                        CheckedOperandAccess::Index { .. } | CheckedOperandAccess::IndexedField { .. }
                    )
                {
                    declare_vector_argument(frame, input, expected, intrinsics, span, externals, effects)?;
                } else {
                    crate::frame_native_operands::declare_retained_operand(
                        frame, input, expected, intrinsics, span, externals, effects,
                    )?;
                }
            }
        } else if matches!(expected, PlanType::Model(..) | PlanType::Enum(..))
            && matches!(input, CheckedTextInput::Local { .. })
        {
            let operand = NativeOperandFacts {
                parameter: slot,
                value: input,
                fields: Vec::new(),
                access: CheckedOperandAccess::Direct,
                indexed_field: Vec::new(),
                payload_steps: Vec::new(),
            };
            crate::frame_native_operands::declare_retained_operand(
                frame, &operand, expected, intrinsics, span, externals, effects,
            )?;
        } else if lent_receiver && *expected == PlanType::StringRef {
            if matches!(input, CheckedTextInput::Literal | CheckedTextInput::Frozen) {
                externals.push(crate::frame_runtime::FrameRuntimeCall::CloneTextSlice.declare(span));
            }
        } else {
            externals.extend(declare_text_input(frame, input, expected, intrinsics, span)?);
            if let CheckedTextInput::Local { slot, clone } = input
                && (crate::call_arguments::owned_collection(expected) || matches!(expected, PlanType::ListRef(..)))
            {
                let source = selected_field_type(frame, slot, &[], intrinsics)?;
                if (crate::call_arguments::owned_collection(expected) && (clone || source != *expected))
                    || crate::slice_inputs::slice_element(&source).is_some()
                {
                    externals.extend(declare_collection_copy(&source, span)?);
                }
            }
        }
    }
    Ok(())
}

/// A borrowed vector argument materializes the checked indexed owner before lending its vector reference.
#[allow(clippy::too_many_arguments)] // The selected vector type closes the retained place.
fn declare_vector_argument(
    frame: &FrameSelection<'_>,
    input: &NativeOperandFacts,
    expected: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let CheckedTextInput::Local { slot, .. } = input.value else {
        return Ok(());
    };
    if let CheckedOperandAccess::Index { key, .. } = input.access {
        crate::frame_argument_reads::declare_argument_read(
            frame,
            slot,
            input,
            CheckedOperandAccess::Index { key, borrowed: false },
            expected,
            intrinsics,
            span,
            externals,
            effects,
        )?;
    } else {
        crate::frame_indexed_fields::declare_indexed_list_input(
            frame, slot, input, false, intrinsics, span, externals, effects,
        )?;
    }
    Ok(())
}

/// Select the checked hash access, using the result slot for an optional dictionary lookup.
fn declare_hashed_method(
    frame: &FrameSelection<'_>,
    storage: &PlanType,
    call: &CollectionMethodFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let elements = collection_arguments(storage);
    let Some(key) = elements.first() else {
        return Ok(None);
    };
    let signature = |operation: &str, mutable, arguments, result| {
        let parameters = std::iter::once(collection_reference(storage, mutable))
            .chain(arguments)
            .collect();
        collection_declaration(storage, operation, parameters, result, span)
    };
    match (call.method, call.inputs.len()) {
        (
            CheckedCollectionMethod::Set(SetMethodId::Contains)
            | CheckedCollectionMethod::Dictionary(DictMethodId::ContainsKey),
            1,
        ) => signature("contains", false, vec![key.clone()], PlanType::Bool).map(Some),
        (
            CheckedCollectionMethod::Set(SetMethodId::Clear) | CheckedCollectionMethod::Dictionary(DictMethodId::Clear),
            0,
        ) => signature(
            incan_lang::lang::surface::methods::CLEAR,
            true,
            Vec::new(),
            PlanType::Unit,
        )
        .map(Some),
        (
            CheckedCollectionMethod::Set(SetMethodId::Add) | CheckedCollectionMethod::Dictionary(DictMethodId::Insert),
            arity,
        ) if arity == elements.len() => collection_insert_declaration(storage, span).map(Some),
        (CheckedCollectionMethod::Dictionary(DictMethodId::Get), 1) => {
            let Some(result) = call.result else {
                return Ok(None);
            };
            let result = selected_field_type(frame, result, &[], intrinsics)?;
            let (_, option) = crate::options::retained_carrier_layout(frame.program.enums.len(), intrinsics, &result)
                .filter(|(_, declaration)| declaration.carrier == incan_mir_plan_native::Carrier::Option)
                .ok_or("unsupported Body IR optional dictionary get carrier")?;
            if option
                .variants
                .get(1)
                .is_none_or(|variant| variant.fields.as_slice() != &elements[1..])
            {
                return Err("unsupported Body IR optional dictionary get carrier".into());
            }
            signature("optional", false, vec![key.clone()], result).map(Some)
        }
        (
            CheckedCollectionMethod::Dictionary(
                method @ (DictMethodId::Get | DictMethodId::Keys | DictMethodId::Values),
            ),
            arity,
        ) => {
            let (operation, inputs, result) = dictionary_method_signature(storage, method, plan_index(arity + 1))?;
            signature(&operation, false, inputs, result).map(Some)
        }
        _ => Ok(None),
    }
}
