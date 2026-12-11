//! Prepare borrowed dictionary and set reads on computed static storage.

use incan_lang::lang::surface::{dict_methods::DictMethodId, set_methods::SetMethodId};
use incan_mir_plan_native::{
    Callee as NativeCallee, CalleeKind, Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan,
};
use incan_semantics_core::SemanticSourceTargetKind;
use incan_semantics_core::body_ir::{
    ArgumentElement, Callee, HelperOp, Operand, OwnershipFact, Place, StaticDeclaration,
};
use internal_models_native::namespace_nominal_records::{
    ClosureBranch, StaticAccessFacts, StaticCollectionOperation, StaticCollectionReadFacts, StaticReceiverProjection,
};

use crate::collections::{collection_arguments, collection_reference, dictionary_method_signature};
use crate::computed_statics::{declared_static_guard, has_native_static_cell, static_binding_suffix};
use crate::frame_collection_uses::{checked_collection_fields, close_field_path, selected_field_type};
use crate::frame_native_operands::{checked_operand, declare_retained_operand};
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::layout_types::native_source_type;
use crate::nominal_frames::whole_slot;
use crate::options::retained_carrier_layout;
use crate::static_guards::{GuardedCollectionSignature, guarded_collection_declaration};

/// Keep exact checked dictionary and set read operations that enter their native shared guard.
pub(crate) fn checked_read(
    callee: &Callee,
    arguments: &[ArgumentElement],
    destination: Option<&Place>,
    statics: &[StaticDeclaration],
    start: usize,
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<StaticCollectionReadFacts> {
    let operation = match callee {
        Callee::Method(target) if target.has_valid_builtin_selection() => match target.builtin_dict() {
            Some(DictMethodId::ContainsKey) => StaticCollectionOperation::Membership,
            Some(method @ (DictMethodId::Get | DictMethodId::Keys | DictMethodId::Values)) => {
                StaticCollectionOperation::Dictionary(method)
            }
            _ if target.builtin_set() == Some(SetMethodId::Contains) => StaticCollectionOperation::Membership,
            _ => return None,
        },
        Callee::Helper(
            HelperOp::DictContainsKey | HelperOp::DictNotContainsKey | HelperOp::SetContains | HelperOp::SetNotContains,
        ) => StaticCollectionOperation::Membership,
        _ => return None,
    };
    let Operand::Place(read) = arguments.first()?.as_one()? else {
        return None;
    };
    if !matches!(
        read.fact,
        OwnershipFact::Borrow | OwnershipFact::Clone | OwnershipFact::Copy
    ) {
        return None;
    }
    let arity = arguments.len() - 1;
    if !operation.accepts_arity(arity) || arguments[1..].iter().any(|argument| argument.as_one().is_none()) {
        return None;
    }
    let global = read.place.global()?;
    if global.identity.kind != SemanticSourceTargetKind::Static {
        return None;
    }
    let slot = crate::decls::static_slot(statics, global).ok()?;
    if !has_native_static_cell(&statics[slot]) {
        return None;
    }
    let fields = checked_collection_fields(&read.place)?;
    Some(StaticCollectionReadFacts {
        storage: StaticAccessFacts {
            storage: global.identity.clone(),
            storage_type: global.ty.clone(),
            start,
        },
        receiver: StaticReceiverProjection {
            fields,
            statement,
            branches: branches.to_vec(),
        },
        operation,
        arity,
        result: destination.and_then(whole_slot),
        operands: arguments[1..]
            .iter()
            .enumerate()
            .filter_map(|(slot, argument)| checked_operand(slot, argument.as_one()?))
            .collect(),
    })
}

/// Close the guarded receiver and declare the exact external and helper that perform the checked read.
pub(crate) fn declare_read(
    frame: &FrameSelection<'_>,
    read: &StaticCollectionReadFacts,
    native_owner: &str,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<(GuardedCollectionSignature, CalleeKind)>, String> {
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
    let fields = &read.receiver.fields;
    let (root_reference, collection) = if fields.is_empty() && matches!(root, PlanType::Dict(..)) {
        (collection_reference(&root, false), root)
    } else if let PlanType::Model(index, ref label) = root
        && !fields.is_empty()
    {
        let collection = close_field_path(frame, root.clone(), fields, intrinsics)?;
        (PlanType::ModelRef(index, label.clone()), collection)
    } else {
        return Ok(None);
    };
    if !matches!(collection, PlanType::Dict(..) | PlanType::Set(..)) {
        return Ok(None);
    }
    let (operation, parameters, result) = read_signature(frame, read, &collection, intrinsics)?;
    crate::frame_native_operands::declare_native_operands(
        frame,
        &read.operands,
        &parameters,
        intrinsics,
        span,
        externals,
        effects,
    )?;
    externals.push(guarded_collection_declaration(
        &collection,
        &operation,
        &parameters,
        &result,
        span,
    )?);
    let binding = static_binding_suffix(storage, &frame.program.decorated_bindings);
    let lexical = HelperSite::closure_suffix(&read.receiver.branches, read.receiver.statement);
    let name = GuardedCollectionSignature::name(native_owner, &format!("{binding}{lexical}"));
    let guard = declared_static_guard(storage, slot, name.clone(), false)?;
    Ok(Some((
        GuardedCollectionSignature::new(name, root_reference, &parameters, result, span),
        guard,
    )))
}

/// Use the same typed dictionary ABI, including the output's already declared Option payload.
fn read_signature(
    frame: &FrameSelection<'_>,
    read: &StaticCollectionReadFacts,
    collection: &PlanType,
    intrinsics: &[EnumDeclaration],
) -> Result<(String, Vec<PlanType>, PlanType), String> {
    match read.operation {
        StaticCollectionOperation::Membership => {
            let item = collection_arguments(collection)
                .into_iter()
                .next()
                .ok_or("checked collection membership lost its element")?;
            Ok(("contains".into(), vec![item], PlanType::Bool))
        }
        StaticCollectionOperation::Dictionary(DictMethodId::Get) if read.arity == 1 => {
            let [key, value] = <[PlanType; 2]>::try_from(collection_arguments(collection))
                .map_err(|_| "checked guarded dictionary get lost its key or value")?;
            let result = selected_field_type(
                frame,
                read.result.ok_or("checked dictionary get lost its result")?,
                &[],
                intrinsics,
            )?;
            let (_, option) = retained_carrier_layout(frame.program.enums.len(), intrinsics, &result)
                .filter(|(_, declaration)| declaration.carrier == Carrier::Option)
                .ok_or("checked guarded dictionary get needs an Option result")?;
            if option
                .variants
                .get(1)
                .is_none_or(|variant| variant.fields.as_slice() != [value])
            {
                return Err("checked guarded dictionary get has a different result payload".into());
            }
            Ok(("optional".into(), vec![key], result))
        }
        StaticCollectionOperation::Dictionary(method) => {
            dictionary_method_signature(collection, method, crate::plan_indices::plan_index(read.arity + 1))
        }
    }
}
