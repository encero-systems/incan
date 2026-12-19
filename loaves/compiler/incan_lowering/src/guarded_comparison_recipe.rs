//! Close a checked comparison's storage guard and operand loan against the joined native declaration.

use incan_mir_plan_native::operation_recipe::{GuardedArgument, GuardedComparisonBody};
use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, ExternalFunction, PlanType, Projection, SourceSpan};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedTextInput, FrameFieldRead, StaticCollectionOperation, StaticCollectionReadFacts,
};

use crate::computed_statics::{declared_static_guard, has_native_static_cell, static_binding_suffix};
use crate::frame_collection_uses::selected_field_type;
use crate::frame_native_operands::declare_native_operands;
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::layout_types::{native_source_type, shared_receiver_type};
use crate::models::PlaceTables;
use crate::static_guards::GuardedReadSignature;
use incan_semantics_core::body_ir::{BinOp, PlaceElem};

/// A guard, helper ABI and receiver projection closed together at their single checked source address.
pub(super) struct GuardedSelection {
    pub(super) signature: GuardedReadSignature,
    pub(super) kind: CalleeKind,
    pub(super) projection: Projection,
    pub(super) slot: usize,
    pub(super) argument: GuardedArgument,
    pub(super) body: GuardedComparisonBody<Callee>,
}

/// Classify the selected producer cell before declaring the guard or forwarding the other operand.
pub(super) fn close(
    frame: &FrameSelection<'_>,
    read: &StaticCollectionReadFacts,
    native_owner: &str,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<GuardedSelection>, String> {
    let (StaticCollectionOperation::TextComparison(comparison)
    | StaticCollectionOperation::StructuralComparison(comparison)) = read.operation
    else {
        return Err("invalid static comparison fact".into());
    };
    let access = &read.storage;
    let slot = crate::decls::static_slot_for(&frame.program.statics, &access.storage, &access.storage_type)?;
    let storage = &frame.program.statics[slot];
    if !has_native_static_cell(storage) {
        return Ok(None);
    }
    let root = native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        &access.storage_type,
        intrinsics,
        frame.file,
    )?;
    let fields = checked_field_steps(frame, &root, &read.receiver.fields, intrinsics)?;
    let selected = fields.last().map_or_else(|| root.clone(), |field| field.ty.clone());
    let (parameter, argument, body) = if read.arity == 0 {
        let option = crate::options::retained_carrier_layout(frame.program.enums.len(), intrinsics, &selected)
            .is_some_and(|(_, declaration)| declaration.carrier == incan_mir_plan_native::Carrier::Option);
        if !option {
            return Ok(None);
        }
        (None, GuardedArgument::Omitted, GuardedComparisonBody::NoneTag)
    } else if selected == PlanType::String {
        if read.operation == StaticCollectionOperation::StructuralComparison(comparison) && read.operands.is_empty() {
            return Ok(None);
        }
        let parameter = PlanType::StringRef;
        declare_native_operands(
            frame,
            &read.operands,
            std::slice::from_ref(&parameter),
            intrinsics,
            span,
            externals,
            effects,
        )?;
        let native = crate::strings::CheckedTextHelper::for_operation(comparison.text_helper())
            .ok_or("checked static text comparison has no runtime operation")?
            .declare(span);
        let target = retain_external(native, externals);
        (
            Some(parameter.clone()),
            GuardedArgument::Text,
            GuardedComparisonBody::Borrowed {
                target,
                reference: parameter,
                negate: false,
            },
        )
    } else {
        let Some(other) = close_other(frame, read, intrinsics, span, externals, effects)? else {
            return Ok(None);
        };
        let Some((parameter, argument)) = crate::operators::structural_observation_parameter(&selected, &other)? else {
            return Ok(None);
        };
        let (referent, _) = crate::explicit_arguments::reference_contract(&parameter)?;
        let other_is_slice = matches!(referent, PlanType::NativeSlice(_));
        let body = close_comparison_body(
            frame,
            selected,
            comparison.operator(),
            read.reversed,
            other_is_slice,
            intrinsics,
            span,
            externals,
        )?;
        (Some(parameter), argument, body)
    };
    let receiver = shared_receiver_type(root.clone())?;
    let projection = if fields.is_empty() {
        Projection::Deref(root)
    } else {
        Projection::DerefFields(fields)
    };
    let binding = static_binding_suffix(storage, &frame.program.decorated_bindings);
    let lexical = HelperSite::closure_suffix(&read.receiver.branches, read.receiver.statement);
    let signature = GuardedReadSignature::observation(
        native_owner,
        &format!("{binding}{lexical}"),
        receiver,
        parameter,
        PlanType::Bool,
        span,
    );
    let kind = declared_static_guard(storage, slot, signature.name.clone(), false)?;
    Ok(Some(GuardedSelection {
        signature,
        kind,
        projection,
        slot,
        argument,
        body,
    }))
}

/// Close the operation under the guard from its settled carrier and prior loan choice.
fn close_comparison_body(
    frame: &FrameSelection<'_>,
    selected: PlanType,
    operator: BinOp,
    reversed: bool,
    other_is_slice: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<GuardedComparisonBody<Callee>, String> {
    let (external, reference, negate) = if matches!(selected, PlanType::Enum(..)) {
        let Some((external, negate)) =
            crate::operators::enum_comparison_declaration(frame.program, intrinsics, &selected, operator, span)?
        else {
            return Ok(GuardedComparisonBody::Tags);
        };
        let reference = external
            .parameters
            .first()
            .ok_or("guarded enum comparison has no shared view")?
            .clone();
        (external, reference, negate)
    } else if let Some((owned, reference)) = crate::operators::tuple_comparison_layout(&selected) {
        let external = crate::operators::tuple_comparison_declaration(owned, reference.clone(), operator, span);
        (external, reference, operator == BinOp::Ne)
    } else if !matches!(operator, BinOp::Eq | BinOp::Ne) || other_is_slice {
        let (leaf, depth) = crate::lists::require_list_shape(&selected, "guarded order needs a sequence carrier")?;
        let element = crate::lists::list_element(&leaf, depth);
        let reference = PlanType::ListRef(leaf, depth);
        let native = crate::slice_inputs::slice_comparison_declaration(operator, element.clone(), span);
        externals.push(crate::operand_borrows::list_slice_declaration(
            reference.clone(),
            std::slice::from_ref(&element),
            false,
            span,
        )?);
        let mut vectors = [Some(reference.clone()), (!other_is_slice).then_some(reference)];
        if reversed {
            vectors.swap(0, 1);
        }
        let target = retain_external(native, externals);
        return Ok(GuardedComparisonBody::Sliced {
            target,
            element,
            vectors,
        });
    } else {
        let external = crate::equality::collection_equality_declaration(&selected, operator == BinOp::Ne, span)?;
        let reference = external
            .parameters
            .first()
            .ok_or("guarded collection comparison has no shared view")?
            .clone();
        (external, reference, false)
    };
    let target = retain_external(external, externals);
    Ok(GuardedComparisonBody::Borrowed {
        target,
        reference,
        negate,
    })
}

/// An observer's declared external is owned by the unit roster. Store its exact target and source attribution.
fn retain_external(external: ExternalFunction, externals: &mut Vec<ExternalFunction>) -> Callee {
    let kind = if external.type_arguments.is_empty() {
        CalleeKind::External(external.path.clone())
    } else {
        CalleeKind::Instantiated(external.path.clone(), external.type_arguments.clone())
    };
    let callee = Callee {
        kind,
        span: external.span.clone(),
    };
    externals.push(external);
    callee
}

/// Resolve the checked counterpart and declare any indexed read that acquires it before guard entry.
fn close_other(
    frame: &FrameSelection<'_>,
    read: &StaticCollectionReadFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<PlanType>, String> {
    let [input] = read.operands.as_slice() else {
        return Ok(None);
    };
    let CheckedTextInput::Local { slot, .. } = input.value else {
        return Ok(None);
    };
    match input.access {
        CheckedOperandAccess::Direct => selected_field_type(frame, slot, &input.fields, intrinsics).map(Some),
        CheckedOperandAccess::IndexedField { .. } => {
            crate::frame_indexed_fields::declare_indexed_shared_collection_receiver(
                frame, slot, input, intrinsics, span, externals, effects,
            )
        }
        _ => Ok(None),
    }
}

/// Project checked static receiver fields through the same declared layout as executable places.
fn checked_field_steps(
    frame: &FrameSelection<'_>,
    root: &PlanType,
    fields: &[FrameFieldRead],
    intrinsics: &[EnumDeclaration],
) -> Result<Vec<incan_mir_plan_native::FieldProjection>, String> {
    let tables = PlaceTables {
        constructors: &frame.program.constructors,
        declarations: &frame.module.nominal_declarations,
        enums: &frame.module.enum_declarations,
        unions: frame.unions,
        intrinsics,
    };
    let mut steps = Vec::<incan_mir_plan_native::FieldProjection>::new();
    for field in fields {
        let owner = steps.last().map_or(root, |step| &step.ty);
        let source = PlaceElem::field(field.name.clone(), Some(field.identity.clone()));
        steps.extend(crate::models::field_steps(tables, owner, &source)?);
    }
    Ok(steps)
}
