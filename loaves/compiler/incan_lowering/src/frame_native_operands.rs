//! Declare operand preparation from a retained Rust call's exact signature and checked source storage.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, Constant, Operand, OwnershipFact, PlaceElem,
};
use incan_semantics_core::{IncanInputAccess, IncanPrimitiveType, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind, NativeOperandFacts, OwnedCloneKind,
};

use crate::call_arguments::owned_collection;
use crate::callable_item_declarations::StoredItemUses;
use crate::closure_evaluator::{LiftedDeclaration, PointerCallableFrame};
use crate::frame_argument_reads::{ArgumentRead, declare_argument_read};
use crate::frame_boundary_payloads::{boundary_payload_type, declared_union};
use crate::frame_collection_uses::{
    checked_collection_fields_in, checked_text_input, declare_collection_copy, declare_text_input, selected_field_type,
};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::lists::list_shape;
use crate::operand_borrows::list_slice_declaration;

/// Retain the checked source storage before the owning module's Rust catalog is merged.
pub(crate) fn checked_native_operands(
    body: &Body,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
) -> Vec<NativeOperandFacts> {
    collect_native_operands(body, binding, arguments, false, |_| true)
}

/// Keep every written argument position for a fixed native call, including an operand with no separate work.
pub(crate) fn checked_positional_native_operands(
    body: &Body,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
) -> Vec<NativeOperandFacts> {
    collect_native_operands(body, binding, arguments, true, |_| true)
}

/// Keep all source binding slots and preserve the existing omission of unevaluated literal facts.
pub(crate) fn checked_positional_source_operands(
    body: &Body,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
    keep_literal: bool,
) -> Vec<NativeOperandFacts> {
    collect_native_operands(body, binding, arguments, true, |input| {
        keep_literal || source_operand_needs_facts(input)
    })
}

/// An already evaluated source literal has no independent text fact to declare.
pub(crate) fn source_operand_needs_facts(input: &NativeOperandFacts) -> bool {
    matches!(input.value, CheckedTextInput::Local { .. } | CheckedTextInput::Static)
        || matches!(input.access, CheckedOperandAccess::BytesLiteral { .. })
}

/// Identify a call argument that lowering copies out of static storage into an owned temporary of the frame. A scalar
/// is copied straight into its slot and needs no preparation.
fn static_argument(parameter: usize, argument: &Operand) -> Option<NativeOperandFacts> {
    let Operand::Place(read) = argument else { return None };
    let storage = read.place.global()?;
    let copied = matches!(
        read.fact,
        OwnershipFact::Borrow | OwnershipFact::Clone | OwnershipFact::Move
    );
    (copied && storage.identity.kind == SemanticSourceTargetKind::Static).then(|| NativeOperandFacts {
        parameter,
        value: CheckedTextInput::Static,
        fields: Vec::new(),
        access: CheckedOperandAccess::Direct,
        indexed_field: Vec::new(),
        payload_steps: Vec::new(),
    })
}

/// Project the checked operand facts and, when needed, the binding of an input that has no separate boundary work.
fn collect_native_operands(
    body: &Body,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
    retain_inert: bool,
    keep: impl Fn(&NativeOperandFacts) -> bool,
) -> Vec<NativeOperandFacts> {
    let bindings = binding.slot_arguments();
    arguments
        .iter()
        .enumerate()
        .filter_map(|(index, argument)| {
            let parameter = match bindings {
                Some(slots) => slots.get(index)?.slot,
                None => index,
            };
            let argument = argument.as_one()?;
            checked_body_operand(body, parameter, argument)
                .or_else(|| static_argument(parameter, argument))
                .filter(&keep)
                .or_else(|| {
                    retain_inert.then(|| NativeOperandFacts {
                        parameter,
                        value: CheckedTextInput::Other,
                        fields: Vec::new(),
                        access: CheckedOperandAccess::Direct,
                        indexed_field: Vec::new(),
                        payload_steps: Vec::new(),
                    })
                })
        })
        .collect()
}

/// Preserve a typed frozen operand whose Copy read can materialize owned string or byte storage.
pub(crate) fn checked_body_operand(body: &Body, parameter: usize, input: &Operand) -> Option<NativeOperandFacts> {
    if let Operand::Place(read) = input
        && read.fact == OwnershipFact::Copy
        && let Some(slot) = crate::nominal_frames::whole_slot(&read.place)
        && matches!(
            body.locals.get(slot)?.ty,
            IncanType::Primitive(IncanPrimitiveType::FrozenBytes | IncanPrimitiveType::FrozenStr)
        )
    {
        return Some(copied_local(parameter, slot));
    }
    checked_callable_operand(body, parameter, input)
}

/// Keep a copied callable when its selected field can require an owning view.
pub(crate) fn checked_callable_operand(body: &Body, parameter: usize, input: &Operand) -> Option<NativeOperandFacts> {
    if matches!(input, Operand::Place(read) if read.fact == OwnershipFact::Copy)
        && let Some(facts) = checked_whole_callable_operand(body, parameter, input)
    {
        return Some(facts);
    }
    checked_operand(parameter, input)
}

/// Retain a whole callable source when owned storage can require an adapter for its checked carrier.
pub(crate) fn checked_whole_callable_operand(
    body: &Body,
    parameter: usize,
    input: &Operand,
) -> Option<NativeOperandFacts> {
    if let Operand::Place(read) = input
        && let Some(slot) = crate::nominal_frames::whole_slot(&read.place)
        && let Some(local) = body.locals.get(slot)
        && (matches!(local.ty.callable_view_signature(), IncanType::Function { .. })
            || crate::nominal_frames::closure_frames::contains_callable_carrier(&local.ty))
    {
        return if read.fact == OwnershipFact::Copy {
            Some(copied_local(parameter, slot))
        } else {
            checked_operand(parameter, input)
        };
    }
    None
}

/// Name one whole local whose native boundary cannot be inferred from its Copy fact.
fn copied_local(parameter: usize, slot: usize) -> NativeOperandFacts {
    NativeOperandFacts {
        parameter,
        value: CheckedTextInput::Local { slot, clone: false },
        fields: Vec::new(),
        access: CheckedOperandAccess::Direct,
        indexed_field: Vec::new(),
        payload_steps: Vec::new(),
    }
}

/// Close the retained direct source only when its typed boundary can own a pointer environment.
pub(crate) fn declare_pointer_operand(
    frame: &FrameSelection<'_>,
    input: &NativeOperandFacts,
    expected: &PlanType,
    intrinsics: &[EnumDeclaration],
    (owner, site, span): (&str, &str, &SourceSpan),
    (stored_items, helpers): (&mut StoredItemUses, &mut Vec<LiftedDeclaration>),
) -> Result<(), String> {
    if input.access == CheckedOperandAccess::Direct
        && let CheckedTextInput::Local { slot, .. } = input.value
        && (matches!(expected, PlanType::Closure(_) | PlanType::ExclusiveClosure(_))
            || crate::options::retained_carrier_layout(frame.program.enums.len(), intrinsics, expected).is_some())
    {
        let source = selected_field_type(frame, slot, &input.fields, intrinsics)?;
        let owned = PointerCallableFrame::owned_conversion(&source, expected).or_else(|| {
            crate::callable_calls::carrier_callable_signature(&source, expected, intrinsics)
                .map(|signature| (signature, false))
        });
        if input.fields.is_empty()
            && let Some(view) = owned
        {
            stored_items.retain_pointer_use(slot, site, view, span);
        } else {
            stored_items.declare_pointer_conversions((owner, site, span), &source, expected, intrinsics, helpers)?;
        }
    }
    Ok(())
}

/// Close the retained replacement against the already selected storage or element ABI.
pub(crate) fn declare_stored_pointer(
    frame: &FrameSelection<'_>,
    call: &CollectionCallFacts,
    output: &PlanType,
    intrinsics: &[EnumDeclaration],
    (owner, span): (&str, &SourceSpan),
    (stored_items, helpers): (&mut StoredItemUses, &mut Vec<LiftedDeclaration>),
) -> Result<(), String> {
    let (input, expected, site) = match &call.kind {
        CollectionCallKind::StoreField {
            fields,
            operand: Some(input),
            ..
        } => {
            let site = if fields.is_empty() {
                HelperSite::Store(call.local)
            } else {
                HelperSite::mutation(span, 0)
            };
            (input, std::borrow::Cow::Borrowed(output), site)
        }
        CollectionCallKind::WriteIndex { fields, operands, .. } => {
            let Some(input) = operands.first().filter(|input| input.parameter == 0) else {
                return Ok(());
            };
            let element = crate::lists::list_shape(output)
                .map(|(leaf, depth)| crate::lists::list_element(&leaf, depth))
                .or_else(|| crate::collections::collection_arguments(output).pop());
            let Some(element) = element else { return Ok(()) };
            let site = if fields.is_empty() {
                HelperSite::CollectionWrite(call.local)
            } else {
                HelperSite::mutation(span, 0)
            };
            (input, std::borrow::Cow::Owned(element), site)
        }
        _ => return Ok(()),
    };
    stored_items.retain(input, &expected, span);
    declare_pointer_operand(
        frame,
        input,
        &expected,
        intrinsics,
        (owner, &site.suffix(), span),
        (stored_items, helpers),
    )
}

/// Lend a literal or canonical storage path and its checked copy authority to one typed boundary.
pub(crate) fn checked_operand(parameter: usize, argument: &Operand) -> Option<NativeOperandFacts> {
    let (value, fields, access) = match argument {
        Operand::Place(read) => {
            if read.fact == OwnershipFact::Unknown {
                return None;
            }
            let slot = read.place.local_id()?.index();
            let clone = matches!(read.fact, OwnershipFact::Clone | OwnershipFact::Borrow);
            if let Some(payload) =
                crate::frame_payload_reads::checked_payload_operand(parameter, &read.place, read.fact)
            {
                return Some(payload);
            }
            if read.fact != OwnershipFact::MutBorrow
                && let Some(indexed_field) = crate::frame_indexed_fields::checked_indexed_field(argument)
            {
                return Some(NativeOperandFacts {
                    parameter,
                    value: CheckedTextInput::Local { slot, clone },
                    fields: Vec::new(),
                    access: CheckedOperandAccess::IndexedField {
                        borrowed: read.fact == OwnershipFact::Borrow,
                    },
                    indexed_field,
                    payload_steps: Vec::new(),
                });
            }
            let (prefix, access) = match read.place.projection.split_last() {
                Some((PlaceElem::Index(_), [])) if read.fact == OwnershipFact::Move && read.last_use => {
                    // A final taking cursor must settle whether this slot still owns its vector.
                    return None;
                }
                Some((PlaceElem::Index(key), prefix)) if read.fact != OwnershipFact::MutBorrow => (
                    prefix,
                    CheckedOperandAccess::Index {
                        key: checked_text_input(key),
                        borrowed: read.fact == OwnershipFact::Borrow,
                    },
                ),
                Some((PlaceElem::Slice { .. }, prefix)) if read.fact != OwnershipFact::MutBorrow => {
                    (prefix, CheckedOperandAccess::Slice)
                }
                // A by-value boundary materializes the referent of a checked loan through its retained reference.
                Some((PlaceElem::Deref, [])) if clone || read.fact == OwnershipFact::Move => {
                    (&[][..], CheckedOperandAccess::Direct)
                }
                _ if read.fact == OwnershipFact::Copy => return None,
                _ => (read.place.projection.as_slice(), CheckedOperandAccess::Direct),
            };
            (
                CheckedTextInput::Local { slot, clone },
                checked_collection_fields_in(prefix)?,
                access,
            )
        }
        Operand::Constant(Constant::Bytes(bytes)) => (
            CheckedTextInput::Other,
            Vec::new(),
            CheckedOperandAccess::BytesLiteral {
                nonempty: !bytes.is_empty(),
            },
        ),
        _ => (checked_text_input(argument), Vec::new(), CheckedOperandAccess::Direct),
    };
    (value != CheckedTextInput::Other || access != CheckedOperandAccess::Direct).then_some(NativeOperandFacts {
        parameter,
        value,
        fields,
        access,
        indexed_field: Vec::new(),
        payload_steps: Vec::new(),
    })
}

/// Declare the effects of each written operand before publishing the call's linkage signature.
pub(crate) fn declare_native_operands(
    frame: &FrameSelection<'_>,
    inputs: &[NativeOperandFacts],
    parameters: &[PlanType],
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    for input in inputs {
        let expected = parameters
            .get(input.parameter)
            .ok_or("checked native operand lost its declared parameter slot")?;
        declare_retained_operand(frame, input, expected, intrinsics, span, externals, effects)?;
    }
    Ok(())
}

/// A checked inferred loan can materialize a new carrier before lending it to the callee.
#[allow(clippy::too_many_arguments)] // The selected parameter and its ordered preparation share both inventories.
pub(crate) fn declare_parameter_operand(
    frame: &FrameSelection<'_>,
    input: &NativeOperandFacts,
    (expected, access): (&PlanType, IncanInputAccess),
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    if access == IncanInputAccess::InferredShared
        && matches!(expected, PlanType::EnumRef(..))
        && input.access == CheckedOperandAccess::Direct
        && let CheckedTextInput::Local { slot, clone } = input.value
    {
        let source = selected_field_type(frame, slot, &input.fields, intrinsics)?;
        let (referent, _) = crate::explicit_arguments::reference_contract(expected)?;
        if boundary_payload_type(&source, &referent, intrinsics).is_some()
            || crate::carrier_operands::carrier_conversion_layouts(&source, &referent, intrinsics).is_some()
        {
            // The inferred loan uses an owned temporary when its enum carrier must be constructed or converted.
            return declare_direct_operand(
                frame, source, clone, input, &referent, intrinsics, span, externals, effects,
            );
        }
    }
    declare_retained_operand(frame, input, expected, intrinsics, span, externals, effects)
}

/// Publish preparation for an operand once its exact ABI is available, before the owning call.
pub(crate) fn declare_retained_operand(
    frame: &FrameSelection<'_>,
    input: &NativeOperandFacts,
    expected: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    if let CheckedOperandAccess::BytesLiteral { nonempty } = input.access {
        let vector = crate::bytes_plan::empty_bytes_declaration(span);
        let source = vector.return_type.clone();
        externals.push(vector);
        if nonempty {
            externals.push(crate::bytes_plan::append_byte_declaration(span));
        }
        let payload = boundary_payload_type(&source, expected, intrinsics);
        return declare_stored_operand(false, &source, payload.as_ref().unwrap_or(expected), span, externals);
    }
    match input.value {
        CheckedTextInput::Other => Ok(()),
        CheckedTextInput::Static => declare_static_loan(expected, span, externals),
        CheckedTextInput::Literal | CheckedTextInput::Frozen => {
            declare_literal_operand(frame, input.value, expected, intrinsics, span, externals)
        }
        CheckedTextInput::Local { slot, clone } => {
            if input.access == CheckedOperandAccess::Payload {
                let source = crate::frame_payload_reads::selected_payload_type(frame, slot, input, intrinsics)?;
                return declare_direct_operand(
                    frame, source, clone, input, expected, intrinsics, span, externals, effects,
                );
            }
            if let CheckedOperandAccess::IndexedField { borrowed } = input.access {
                let Some(source) = crate::frame_indexed_fields::declare_indexed_field(
                    frame, slot, input, expected, borrowed, intrinsics, span, externals, effects,
                )?
                else {
                    return Ok(());
                };
                let payload = boundary_payload_type(&source, expected, intrinsics);
                return declare_stored_operand(false, &source, payload.as_ref().unwrap_or(expected), span, externals);
            }
            if input.access != CheckedOperandAccess::Direct {
                let read = declare_argument_read(
                    frame,
                    slot,
                    input,
                    input.access,
                    expected,
                    intrinsics,
                    span,
                    externals,
                    effects,
                )?;
                return match read {
                    ArgumentRead::Owned(source) | ArgumentRead::Shared(source) => {
                        let payload = boundary_payload_type(&source, expected, intrinsics);
                        declare_stored_operand(false, &source, payload.as_ref().unwrap_or(expected), span, externals)
                    }
                    ArgumentRead::Unselected => Ok(()),
                };
            }
            if !owned_collection(expected)
                && declared_union(expected, intrinsics).is_none()
                && !matches!(
                    expected,
                    PlanType::String
                        | PlanType::StrRef
                        | PlanType::SliceRef(_)
                        | PlanType::SliceMutRef(_)
                        | PlanType::ListRef(..)
                        | PlanType::Tuple(_)
                        | PlanType::Model(..)
                        | PlanType::Enum(..)
                        | PlanType::Closure(..)
                        | PlanType::ExclusiveClosure(..)
                )
            {
                return Ok(());
            }
            let source = selected_field_type(frame, slot, &input.fields, intrinsics)?;
            declare_direct_operand(
                frame, source, clone, input, expected, intrinsics, span, externals, effects,
            )
        }
    }
}

/// Prepare a closed place at its exact checked ownership and passing boundary.
fn declare_direct_operand(
    frame: &FrameSelection<'_>,
    source: PlanType,
    clone: bool,
    input: &NativeOperandFacts,
    expected: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    if *expected == PlanType::String
        && matches!(
            source,
            PlanType::Model(..) | PlanType::ModelRef(..) | PlanType::Enum(..) | PlanType::EnumRef(..)
        )
    {
        if let Some(kind) = crate::frame_format_uses::declare_format_carrier(
            frame,
            source,
            !input.fields.is_empty(),
            incan_semantics_core::body_ir::FormatStyle::Display,
            intrinsics,
            span,
            externals,
        )? {
            effects.push(Callee {
                kind,
                span: span.clone(),
            });
        }
        return Ok(());
    }
    let payload = boundary_payload_type(&source, expected, intrinsics);
    let expected = payload.as_ref().unwrap_or(expected);
    if let PlanType::Model(owner, _) = &source
        && let PlanType::Closure(signature) | PlanType::ExclusiveClosure(signature) = expected
    {
        crate::callable_methods::retain_boxed_adopter(frame.program, *owner, signature)?;
        externals.push(crate::model_construction::box_value_declaration(source, span));
        return Ok(());
    }
    if source == PlanType::FrozenStr && *expected == PlanType::StrRef && input.access == CheckedOperandAccess::Direct {
        externals.push(crate::operand_borrows::frozen_string_slice_declaration(span));
        return Ok(());
    }
    if matches!(expected, PlanType::Tuple(_)) {
        let copied = match &source {
            PlanType::Tuple(_) if clone => Some(source.clone()),
            PlanType::TupleRef(fields) | PlanType::TupleMutRef(fields) => Some(PlanType::Tuple(fields.clone())),
            _ => None,
        };
        if let Some(copied) = copied {
            crate::frame_carrier_methods::declare_payload_copy(&copied, span, externals)?;
            return Ok(());
        }
    }
    if let Some(layouts) = crate::carrier_operands::carrier_conversion_layouts(&source, expected, intrinsics) {
        return declare_carrier_conversion(
            frame,
            clone.then_some(source),
            layouts,
            intrinsics,
            span,
            externals,
            effects,
        );
    }
    if matches!(expected, PlanType::Model(..) | PlanType::Enum(..))
        && ((clone && source == *expected)
            || crate::explicit_arguments::reference_contract(&source).is_ok_and(|(referent, _)| &referent == expected))
    {
        declare_owned_boundary_copy(frame, source, span, externals, effects);
        return Ok(());
    }
    declare_stored_operand(clone, &source, expected, span, externals)
}

/// Walk the same retained variant payloads that native carrier conversion moves into new storage.
#[allow(clippy::too_many_arguments)] // The selected carrier and its ordered preparation share both inventories.
fn declare_carrier_conversion(
    frame: &FrameSelection<'_>,
    copied_source: Option<PlanType>,
    [source, target]: [&EnumDeclaration; 2],
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    if let Some(source) = copied_source {
        declare_owned_boundary_copy(frame, source, span, externals, effects);
    }
    if source.variants.len() != target.variants.len() {
        return Err("unsupported Body IR carrier conversion variant layout".into());
    }
    for (before, after) in source.variants.iter().zip(&target.variants) {
        if before.fields.len() != after.fields.len() {
            return Err("unsupported Body IR carrier conversion variant layout".into());
        }
        for (source, target) in before.fields.iter().zip(&after.fields) {
            let payload = boundary_payload_type(source, target, intrinsics);
            let target = payload.as_ref().unwrap_or(target);
            if let Some(layouts) = crate::carrier_operands::carrier_conversion_layouts(source, target, intrinsics) {
                declare_carrier_conversion(frame, None, layouts, intrinsics, span, externals, effects)?;
            } else if matches!(
                (source, target),
                (PlanType::ModelRef(source, _), PlanType::Model(target, _))
                    | (PlanType::EnumRef(source, _), PlanType::Enum(target, _)) if source == target
            ) {
                declare_owned_boundary_copy(frame, source.clone(), span, externals, effects);
            } else {
                declare_stored_operand(false, source, target, span, externals)?;
            }
        }
    }
    Ok(())
}

/// Retain the native ownership transfer selected for an independently owned destination.
fn declare_owned_boundary_copy(
    frame: &FrameSelection<'_>,
    storage: PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) {
    if let Some(kind) =
        crate::frame_clone_uses::declare_copy_carrier(frame, storage, OwnedCloneKind::Value, span, externals)
    {
        effects.push(Callee {
            kind,
            span: span.clone(),
        });
    }
}

/// Select the allocation or loan that the checked literal's exact parameter boundary performs.
fn declare_literal_operand(
    frame: &FrameSelection<'_>,
    input: CheckedTextInput,
    expected: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let source = if input == CheckedTextInput::Frozen {
        PlanType::FrozenStr
    } else {
        PlanType::String
    };
    let payload = boundary_payload_type(&source, expected, intrinsics);
    let expected = payload.as_ref().unwrap_or(expected);
    match expected {
        PlanType::String => externals.extend(declare_text_input(frame, input, expected, intrinsics, span)?),
        PlanType::StringRef => externals.push(FrameRuntimeCall::CloneTextSlice.declare(span)),
        PlanType::StrRef if input == CheckedTextInput::Frozen => {
            externals.push(FrameRuntimeCall::CloneTextSlice.declare(span));
            externals.push(crate::operand_borrows::string_slice_declaration(span));
        }
        _ => {}
    }
    Ok(())
}

/// Declare the view a boundary takes of the owned copy read out of static storage. Checking proved that the static
/// has the slot's own carrier, so the slot names the copy's type, and an owned slot takes the copy as it is.
fn declare_static_loan(
    expected: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let source = match expected {
        PlanType::SliceRef(elements) => match elements.as_slice() {
            [element] => crate::lists::list_type_for_element(element)?,
            _ => return Ok(()),
        },
        PlanType::StrRef => PlanType::String,
        _ => return Ok(()),
    };
    declare_stored_operand(false, &source, expected, span, externals)
}

/// Decide by both storage carriers whether the argument borrows storage or passes an owned copy.
fn declare_stored_operand(
    clone: bool,
    source: &PlanType,
    expected: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    if *source == PlanType::FrozenBytes {
        use incan_mir_plan_native::ListLeaf;
        let byte_storage = match expected {
            PlanType::List(ListLeaf::U8, 1) | PlanType::ListRef(ListLeaf::U8, 1) => true,
            PlanType::SliceRef(elements) => elements.as_slice() == [PlanType::U8],
            _ => false,
        };
        if byte_storage {
            externals.push(crate::frame_text_reads::copy_frozen_bytes_declaration(span));
            if let PlanType::SliceRef(elements) = expected {
                externals.push(list_slice_declaration(
                    PlanType::ListRef(ListLeaf::U8, 1),
                    elements,
                    false,
                    span,
                )?);
            }
            return Ok(());
        }
    }
    if owned_collection(expected) && (clone || source != expected) {
        externals.extend(declare_collection_copy(source, span)?);
    } else if let PlanType::ListRef(leaf, depth) = expected
        && let Some(element) = crate::slice_inputs::slice_element(source)
        && element == crate::lists::list_element(leaf, *depth)
    {
        externals.push(crate::slice_inputs::slice_copy_declaration(&element, span)?);
    } else if let PlanType::SliceRef(elements) | PlanType::SliceMutRef(elements) = expected {
        let mutable = matches!(expected, PlanType::SliceMutRef(_));
        match source {
            PlanType::NativeArray(items, count) | PlanType::NativeArrayMutRef(items, count) if items == elements => {
                externals.push(crate::array_views::array_slice_declaration(
                    items, *count, mutable, span,
                ));
            }
            PlanType::NativeArrayRef(items, count) if !mutable && items == elements => {
                externals.push(crate::array_views::array_slice_declaration(items, *count, false, span));
            }
            _ => {
                if let Some((leaf, depth)) = list_shape(source) {
                    let reference = if mutable {
                        PlanType::ListMutRef(leaf, depth)
                    } else {
                        PlanType::ListRef(leaf, depth)
                    };
                    externals.push(list_slice_declaration(reference, elements, mutable, span)?);
                }
            }
        }
    } else if *expected == PlanType::StrRef && matches!(source, PlanType::String | PlanType::StringRef) {
        externals.push(crate::operand_borrows::string_slice_declaration(span));
    } else if *expected == PlanType::String {
        if *source == PlanType::StringRef || (*source == PlanType::String && clone) {
            externals.push(FrameRuntimeCall::CloneText.declare(span));
        } else if let Some(formatter) = crate::frame_runtime::ScalarFormatter::for_type(source) {
            externals.push(formatter.declare(span));
        }
    }
    Ok(())
}
