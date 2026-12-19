//! Prepare borrowed dictionary and set reads on computed static storage.

use incan_lang::lang::surface::{dict_methods::DictMethodId, list_methods, set_methods::SetMethodId};
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{
    Callee as NativeCallee, CalleeKind, Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, Body, Callee, FormatStyle, HelperOp, Operand, OwnershipFact, Place, PlaceElem,
    Rvalue, Statement, StatementKind, StaticDeclaration,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{
    CheckedComparison, CheckedOperandAccess, CheckedTextInput, ClosureBranch, NativeOperandFacts, OwnedCloneKind,
    StaticAccessFacts, StaticCollectionOperation, StaticCollectionReadFacts, StaticReceiverProjection,
};

use crate::collections::{collection_arguments, collection_reference, dictionary_method_signature};
use crate::computed_statics::{declared_static_guard, has_native_static_cell, static_binding_suffix};
use crate::frame_collection_uses::{checked_collection_fields, close_field_path, selected_field_type};
use crate::frame_native_operands::{checked_operand, declare_native_operands};
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::layout_types::{native_source_type, shared_receiver_type};
use crate::nominal_frames::whole_slot;
use crate::options::retained_carrier_layout;
use crate::static_guards::{
    GuardedHashMutation, GuardedReadSignature, guarded_collection_declaration, has_guarded_hash_storage,
};

/// Keep the same static operand and lexical site as the guarded comparison emitter.
pub(crate) fn checked_static_comparison(
    source: &Statement,
    statics: &[StaticDeclaration],
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<StaticCollectionReadFacts> {
    let (operation, left, right) = match &source.kind {
        StatementKind::Assign {
            rvalue: Rvalue::BinaryOp(operator, left, right),
            ..
        } => (
            StaticCollectionOperation::StructuralComparison(CheckedComparison::from_operator(*operator)?),
            left,
            right,
        ),
        StatementKind::Call {
            callee: Callee::Helper(helper),
            args,
            ..
        } => {
            let [left, right] = args.as_slice() else { return None };
            (
                StaticCollectionOperation::TextComparison(CheckedComparison::from_text_helper(*helper)?),
                left.as_one()?,
                right.as_one()?,
            )
        }
        _ => return None,
    };
    for (selected, other) in [(left, right), (right, left)] {
        let Operand::Place(read) = selected else { continue };
        if !crate::static_observations::StaticObservation::selects_place(&read.place) {
            continue;
        }
        let Some(global) = read.place.global() else { continue };
        if global.identity.kind != SemanticSourceTargetKind::Static
            || matches!(other, Operand::Place(read) if read.place.global().is_some())
        {
            continue;
        }
        let slot = crate::decls::static_slot(statics, global).ok()?;
        if !has_native_static_cell(&statics[slot]) {
            continue;
        }
        return Some(StaticCollectionReadFacts {
            storage: StaticAccessFacts {
                storage: global.identity.clone(),
                storage_type: global.ty.clone(),
                start: source.span.start,
            },
            receiver: StaticReceiverProjection {
                fields: checked_collection_fields(&read.place)?,
                statement,
                branches: branches.to_vec(),
            },
            operation,
            arity: 1,
            result: None,
            operands: checked_comparison_input(other).into_iter().collect(),
            match_bindings: Vec::new(),
        });
    }
    None
}

/// Retain the checked comparison place even when a Copy read needs no ordinary operand preparation.
fn checked_comparison_input(other: &Operand) -> Option<NativeOperandFacts> {
    checked_operand(0, other).or_else(|| {
        let Operand::Place(read) = other else { return None };
        if read.fact != OwnershipFact::Copy {
            return None;
        }
        let slot = read.place.local_id()?.index();
        Some(NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot, clone: false },
            fields: checked_collection_fields(&read.place)?,
            access: CheckedOperandAccess::Direct,
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
        })
    })
}

/// Retain a selected static value when the native boundary observes or copies it under a guard.
pub(crate) fn visit_value_reads(
    body: &Body,
    source: &Statement,
    statics: &[StaticDeclaration],
    statement: usize,
    branches: &[ClosureBranch],
    mut retain: impl FnMut(StaticCollectionReadFacts),
) {
    let mut observe = |operand: &Operand, operation| {
        if let Some(read) = selected_value_read(operand, operation, statics, (source.span.start, statement, branches)) {
            retain(read);
        }
    };
    crate::frame_format_uses::visit_format_operands(body, source, |operand, style| {
        observe(operand, Some(StaticCollectionOperation::Format(style)));
    });
    let field_copy = Some(StaticCollectionOperation::FieldCopy);
    match &source.kind {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(input),
        } => {
            let operation = if whole_slot(place)
                .and_then(|slot| body.locals.get(slot))
                .is_some_and(|local| local.ty == IncanType::Primitive(IncanPrimitiveType::Str))
            {
                Some(StaticCollectionOperation::Format(FormatStyle::Display))
            } else {
                field_copy
            };
            observe(input, operation);
        }
        StatementKind::Assign {
            rvalue: Rvalue::UnaryOp(_, input) | Rvalue::Match { scrutinee: input, .. },
            ..
        } => observe(input, field_copy),
        StatementKind::Assign {
            rvalue: Rvalue::ResultVariant(variant),
            ..
        } if body.returned_view.is_none() => {
            observe(&variant.payload, field_copy);
        }
        StatementKind::Assign {
            rvalue: Rvalue::Aggregate(AggregateKind::OptionSome, inputs),
            ..
        } if body.returned_view.is_none() => {
            for input in inputs.iter().filter_map(ArgumentElement::as_one) {
                observe(input, field_copy);
            }
        }
        StatementKind::Assign {
            rvalue: Rvalue::Aggregate(_, inputs),
            ..
        }
        | StatementKind::Call { args: inputs, .. } => {
            for input in inputs.iter().filter_map(ArgumentElement::as_one) {
                observe(input, None);
            }
        }
        StatementKind::If { cond, .. }
        | StatementKind::Assert {
            kind: incan_semantics_core::body_ir::AssertionKind::Condition { cond },
            ..
        } => observe(cond, field_copy),
        StatementKind::Return { value: Some(value) } if body.returned_view.is_none() => {
            let operation = (body.return_type != IncanType::Primitive(IncanPrimitiveType::Str))
                .then_some(StaticCollectionOperation::FieldCopy);
            observe(value, operation);
        }
        _ => {}
    }
}

/// Select the guarded source and projected read from one reached operand.
fn selected_value_read(
    operand: &Operand,
    operation: Option<StaticCollectionOperation>,
    statics: &[StaticDeclaration],
    (start, statement, branches): (usize, usize, &[ClosureBranch]),
) -> Option<StaticCollectionReadFacts> {
    let Operand::Place(read) = operand else { return None };
    let Some(global) = read.place.global() else { return None };
    if global.identity.kind != SemanticSourceTargetKind::Static {
        return None;
    }
    let is_list = global.ty.collection_arguments(CollectionTypeId::List).is_some();
    let is_snapshot_projection = is_list
        && matches!(
            read.place.projection.as_slice(),
            [PlaceElem::Index(_) | PlaceElem::Slice { .. }]
        );
    match crate::decls::static_slot(statics, global) {
        Ok(slot) if has_native_static_cell(&statics[slot]) => {}
        Err(_) if is_snapshot_projection && matches!(global.identity.origin, SymbolOrigin::Module(_)) => {}
        _ => return None,
    }
    let (operation, fields, arity, operands) = match read.place.projection.as_slice() {
        [PlaceElem::Index(key)] if is_list => (
            StaticCollectionOperation::ListSnapshotIndex,
            Vec::new(),
            1,
            checked_operand(0, key).into_iter().collect(),
        ),
        [PlaceElem::Index(key), ..] => (
            StaticCollectionOperation::DictionaryEntry,
            Vec::new(),
            1,
            checked_operand(0, key).into_iter().collect(),
        ),
        [PlaceElem::Slice { .. }] if is_list => {
            (StaticCollectionOperation::ListSnapshotSlice, Vec::new(), 0, Vec::new())
        }
        _ => {
            let Some(operation) = operation else { return None };
            let Some(fields) = checked_collection_fields(&read.place) else {
                return None;
            };
            if fields.is_empty() && operation == StaticCollectionOperation::FieldCopy {
                return None;
            }
            (operation, fields, 0, Vec::new())
        }
    };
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
        result: None,
        operands,
        match_bindings: Vec::new(),
    })
}

/// Retain the selected cell and result bindings of a match performed entirely under a shared guard.
pub(crate) fn checked_match(
    source: &Statement,
    statics: &[StaticDeclaration],
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<StaticCollectionReadFacts> {
    let StatementKind::Assign {
        rvalue: Rvalue::Match { scrutinee, arms },
        ..
    } = &source.kind
    else {
        return None;
    };
    let place = crate::static_matches::guarded_scrutinee(scrutinee, arms)?;
    let global = place.global()?;
    let slot = crate::decls::static_slot(statics, global).ok()?;
    if !has_native_static_cell(&statics[slot]) {
        return None;
    }
    Some(StaticCollectionReadFacts {
        storage: StaticAccessFacts {
            storage: global.identity.clone(),
            storage_type: global.ty.clone(),
            start: source.span.start,
        },
        // The helper lends the whole cell. Its checked executable owns the scrutinee projection.
        receiver: StaticReceiverProjection {
            fields: Vec::new(),
            statement,
            branches: branches.to_vec(),
        },
        operation: StaticCollectionOperation::PatternMatch,
        arity: 0,
        result: None,
        operands: Vec::new(),
        match_bindings: crate::static_matches::match_bindings(arms),
    })
}

/// Retain a guarded hash collection's exact mutation and checked operands.
pub(crate) fn checked_hashed_write(
    source: &Statement,
    statics: &[StaticDeclaration],
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<StaticCollectionReadFacts> {
    let (receiver, operation, inputs) = match &source.kind {
        StatementKind::Assign {
            place,
            rvalue: Rvalue::Use(value),
        } => {
            let [PlaceElem::Index(key)] = place.projection.as_slice() else {
                return None;
            };
            (
                place,
                StaticCollectionOperation::DictionaryWrite(DictMethodId::Insert),
                [Some(key.as_ref()), Some(value)],
            )
        }
        StatementKind::Call {
            callee: Callee::Method(target),
            args,
            ..
        } if target.has_valid_builtin_selection() => {
            let Operand::Place(read) = args.first()?.as_one()? else {
                return None;
            };
            if !read.place.projection.is_empty() || read.fact != OwnershipFact::MutBorrow {
                return None;
            }
            let (operation, inputs) = match (target.builtin_dict(), target.builtin_set(), args.as_slice()) {
                (Some(DictMethodId::Insert), _, [_, key, value]) => (
                    StaticCollectionOperation::DictionaryWrite(DictMethodId::Insert),
                    [Some(key.as_one()?), Some(value.as_one()?)],
                ),
                (Some(DictMethodId::Clear), _, [_]) => (
                    StaticCollectionOperation::DictionaryWrite(DictMethodId::Clear),
                    [None, None],
                ),
                (_, Some(SetMethodId::Add), [_, value]) => (
                    StaticCollectionOperation::SetWrite(SetMethodId::Add),
                    [Some(value.as_one()?), None],
                ),
                (_, Some(SetMethodId::Clear), [_]) => {
                    (StaticCollectionOperation::SetWrite(SetMethodId::Clear), [None, None])
                }
                _ => return None,
            };
            (&read.place, operation, inputs)
        }
        _ => return None,
    };
    let global = receiver.global()?;
    if global.identity.kind != SemanticSourceTargetKind::Static {
        return None;
    }
    let slot = crate::decls::static_slot(statics, global).ok()?;
    if !has_native_static_cell(&statics[slot]) {
        return None;
    }
    Some(StaticCollectionReadFacts {
        storage: StaticAccessFacts {
            storage: global.identity.clone(),
            storage_type: global.ty.clone(),
            start: source.span.start,
        },
        receiver: StaticReceiverProjection {
            fields: Vec::new(),
            statement,
            branches: branches.to_vec(),
        },
        operation,
        arity: inputs.iter().flatten().count(),
        result: None,
        operands: inputs
            .into_iter()
            .enumerate()
            .filter_map(|(slot, input)| checked_operand(slot, input?))
            .collect(),
        match_bindings: Vec::new(),
    })
}

/// Retain a whole static vector's checked mutation and the arguments evaluated before its snapshot.
pub(crate) fn checked_list_write(
    source: &Statement,
    statics: &[StaticDeclaration],
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<StaticCollectionReadFacts> {
    let StatementKind::Call {
        callee: Callee::Method(target),
        args,
        ..
    } = &source.kind
    else {
        return None;
    };
    let method = target.builtin_list()?;
    if !list_methods::changes_receiver(method) {
        return None;
    }
    let (receiver, inputs) = args.split_first()?;
    let Operand::Place(read) = receiver.as_one()? else {
        return None;
    };
    if read.fact != OwnershipFact::MutBorrow || !read.place.projection.is_empty() {
        return None;
    }
    let global = read.place.global()?;
    let slot = crate::decls::static_slot(statics, global).ok()?;
    if global.identity.kind != SemanticSourceTargetKind::Static || !has_native_static_cell(&statics[slot]) {
        return None;
    }
    let operation = StaticCollectionOperation::ListSnapshotWrite(method);
    if !operation.accepts_arity(inputs.len()) || inputs.iter().any(|input| input.as_one().is_none()) {
        return None;
    }
    Some(StaticCollectionReadFacts {
        storage: StaticAccessFacts {
            storage: global.identity.clone(),
            storage_type: global.ty.clone(),
            start: source.span.start,
        },
        receiver: StaticReceiverProjection {
            fields: Vec::new(),
            statement,
            branches: branches.to_vec(),
        },
        operation,
        arity: inputs.len(),
        result: None,
        operands: inputs
            .iter()
            .enumerate()
            .filter_map(|(slot, input)| checked_operand(slot, input.as_one()?))
            .collect(),
        match_bindings: Vec::new(),
    })
}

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
        match_bindings: Vec::new(),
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
) -> Result<Option<(GuardedReadSignature, CalleeKind)>, String> {
    let access = &read.storage;
    let slot = crate::decls::static_slot_for(&frame.program.statics, &access.storage, &access.storage_type)?;
    let storage = &frame.program.statics[slot];
    let scalar_store = read.operation.scalar_store();
    if scalar_store.is_none() && !has_native_static_cell(storage) {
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
    if let Some(store) = scalar_store {
        externals.push(crate::frame_static_access::declare_scalar_access(
            storage, &root, store, span,
        )?);
        return Ok(None);
    }
    if matches!(
        read.operation,
        StaticCollectionOperation::ListSnapshotSlice | StaticCollectionOperation::ListSnapshotIndex
    ) {
        match read.operation {
            StaticCollectionOperation::ListSnapshotSlice => {
                crate::frame_sequence_reads::declare_list_range(&root, span, externals)?;
            }
            _ => {
                let (leaf, depth) = crate::lists::require_list_shape(&root, "checked static index lost its vector")?;
                let item = crate::lists::list_element(&leaf, depth);
                externals.push(crate::hashed_collections::CollectionPoll::Item(item).declare(&root, span)?);
                declare_native_operands(
                    frame,
                    &read.operands,
                    &[PlanType::Int],
                    intrinsics,
                    span,
                    externals,
                    effects,
                )?;
            }
        }
        return crate::frame_static_access::declare_access(
            frame,
            access,
            native_owner,
            intrinsics,
            span,
            externals,
            effects,
        );
    }
    if let StaticCollectionOperation::ListSnapshotWrite(method) = read.operation {
        let (leaf, depth) = crate::lists::require_list_shape(&root, "checked static vector lost its storage")?;
        let declaration = crate::list_methods::declare_list_method(method, &leaf, depth, read.arity + 1, span)?;
        let parameters = match method {
            list_methods::ListMethodId::Reserve | list_methods::ListMethodId::ReserveExact => &[PlanType::Int],
            _ => &declaration.parameters[1..],
        };
        declare_native_operands(frame, &read.operands, parameters, intrinsics, span, externals, effects)?;
        externals.push(declaration);
        let reader = crate::frame_static_access::declare_access(
            frame,
            access,
            native_owner,
            intrinsics,
            span,
            externals,
            effects,
        )?;
        if let Some(setter) = crate::static_storage::linked_store_declaration(storage, &root, span)? {
            externals.push(setter);
        } else {
            effects.push(NativeCallee {
                kind: CalleeKind::StaticStore(crate::plan_indices::plan_index(slot)),
                span: span.clone(),
            });
        }
        return Ok(reader);
    }
    declare_guarded_receiver(
        frame,
        read,
        (storage, slot, root),
        native_owner,
        intrinsics,
        span,
        externals,
        effects,
    )
}

/// Select guard callbacks for matches and dictionary changes before ordinary observations.
fn declare_guarded_receiver(
    frame: &FrameSelection<'_>,
    read: &StaticCollectionReadFacts,
    (storage, slot, root): (&StaticDeclaration, usize, PlanType),
    native_owner: &str,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<(GuardedReadSignature, CalleeKind)>, String> {
    let access = &read.storage;
    let fields = &read.receiver.fields;
    let binding = static_binding_suffix(storage, &frame.program.decorated_bindings);
    let lexical = HelperSite::closure_suffix(&read.receiver.branches, read.receiver.statement);
    let suffix = format!("{binding}{lexical}");
    if read.operation == StaticCollectionOperation::PatternMatch {
        let signature = match_signature(frame, read, native_owner, &suffix, root, intrinsics, span, externals)?;
        let guard = declared_static_guard(storage, slot, signature.name.clone(), false)?;
        return Ok(Some((signature, guard)));
    }
    if read.operation == StaticCollectionOperation::DictionaryEntry {
        let Some(declaration) = crate::static_storage::guarded_entry_declaration(&root, span)? else {
            return crate::frame_static_access::declare_access(
                frame,
                access,
                native_owner,
                intrinsics,
                span,
                externals,
                effects,
            );
        };
        let [reference, key, formatter] = declaration.parameters.as_slice() else {
            return Err("guarded dictionary entry has no key ABI".into());
        };
        declare_native_operands(
            frame,
            &read.operands,
            std::slice::from_ref(key),
            intrinsics,
            span,
            externals,
            effects,
        )?;
        let signature = GuardedReadSignature::dictionary_entry(
            native_owner,
            &binding,
            reference,
            key,
            formatter,
            declaration.return_type.clone(),
            span,
        );
        externals.push(declaration);
        let guard = declared_static_guard(storage, slot, signature.name.clone(), false)?;
        return Ok(Some((signature, guard)));
    }
    if let Some(mutation) = GuardedHashMutation::for_operation(read.operation, &root) {
        if !fields.is_empty() {
            return Ok(None);
        }
        let declaration = mutation.declare(&root, span)?;
        let (reference, parameters) = declaration
            .parameters
            .split_first()
            .ok_or("checked guarded mutation has no receiver")?;
        declare_native_operands(frame, &read.operands, parameters, intrinsics, span, externals, effects)?;
        let name = mutation.name(native_owner, &suffix);
        let guard = declared_static_guard(storage, slot, name.clone(), true)?;
        let signature = GuardedReadSignature::new(name, reference.clone(), parameters, PlanType::Unit, span);
        externals.push(declaration);
        return Ok(Some((signature, guard)));
    }
    declare_guarded_observation(
        frame,
        read,
        (storage, slot, root),
        native_owner,
        &suffix,
        intrinsics,
        span,
        externals,
        effects,
    )
}

/// Close and retain the guarded ABI for a checked collection or projected field observation.
fn declare_guarded_observation(
    frame: &FrameSelection<'_>,
    read: &StaticCollectionReadFacts,
    (storage, slot, root): (&StaticDeclaration, usize, PlanType),
    native_owner: &str,
    suffix: &str,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<(GuardedReadSignature, CalleeKind)>, String> {
    let fields = &read.receiver.fields;
    if let StaticCollectionOperation::TextComparison(comparison)
    | StaticCollectionOperation::StructuralComparison(comparison) = read.operation
    {
        let selected = close_field_path(frame, root.clone(), fields, intrinsics)?;
        if selected != PlanType::String {
            return declare_structural_observation(
                frame,
                read,
                selected,
                (storage, slot, root),
                (native_owner, suffix),
                comparison,
                intrinsics,
                span,
                externals,
                effects,
            );
        }
        if read.operation == StaticCollectionOperation::StructuralComparison(comparison) && read.operands.is_empty() {
            // An untyped scalar literal cannot supply the shared text argument.
            // Text helper rows select their own ABI even when the argument is a literal.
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
        let helper = crate::strings::CheckedTextHelper::for_operation(comparison.text_helper())
            .ok_or("checked static text comparison has no runtime operation")?;
        externals.push(helper.declare(span));
        let signature = GuardedReadSignature::observation(
            native_owner,
            suffix,
            shared_receiver_type(root)?,
            [parameter],
            PlanType::Bool,
            span,
        );
        let guard = declared_static_guard(storage, slot, signature.name.clone(), false)?;
        return Ok(Some((signature, guard)));
    }
    if matches!(
        read.operation,
        StaticCollectionOperation::FieldCopy | StaticCollectionOperation::Format(_)
    ) {
        let selected = close_field_path(frame, root.clone(), fields, intrinsics)?;
        let signature = value_read_signature(
            frame,
            read.operation,
            native_owner,
            suffix,
            root,
            selected,
            fields,
            intrinsics,
            span,
            externals,
        )?;
        return signature
            .map(|signature| {
                let guard = declared_static_guard(storage, slot, signature.name.clone(), false)?;
                Ok((signature, guard))
            })
            .transpose();
    }
    let (root_reference, collection) = if fields.is_empty() && has_guarded_hash_storage(&root) {
        (collection_reference(&root, false), root)
    } else if let PlanType::Model(index, ref label) = root
        && !fields.is_empty()
    {
        let collection = close_field_path(frame, root.clone(), fields, intrinsics)?;
        (PlanType::ModelRef(index, label.clone()), collection)
    } else {
        return Ok(None);
    };
    if !has_guarded_hash_storage(&collection) {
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
    let declaration = guarded_collection_declaration(&collection, &operation, &parameters, &result, span)?;
    let signature = GuardedReadSignature::new(
        GuardedReadSignature::name(native_owner, suffix),
        root_reference,
        &declaration.parameters[1..],
        result,
        span,
    );
    externals.push(declaration);
    let guard = declared_static_guard(storage, slot, signature.name.clone(), false)?;
    Ok(Some((signature, guard)))
}

/// Close the non-text operand and declare the exact comparison the guarded helper calls.
fn declare_structural_observation(
    frame: &FrameSelection<'_>,
    read: &StaticCollectionReadFacts,
    selected: PlanType,
    (storage, slot, root): (&StaticDeclaration, usize, PlanType),
    (native_owner, suffix): (&str, &str),
    comparison: CheckedComparison,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<(GuardedReadSignature, CalleeKind)>, String> {
    let [input] = read.operands.as_slice() else {
        return Ok(None);
    };
    let CheckedTextInput::Local { slot: other_slot, .. } = input.value else {
        return Ok(None);
    };
    let other = match input.access {
        CheckedOperandAccess::Direct => selected_field_type(frame, other_slot, &input.fields, intrinsics)?,
        CheckedOperandAccess::IndexedField { .. } => {
            let Some(other) = crate::frame_indexed_fields::declare_indexed_shared_collection_receiver(
                frame, other_slot, input, intrinsics, span, externals, effects,
            )?
            else {
                return Ok(None);
            };
            other
        }
        _ => return Ok(None),
    };
    let Some(parameter) = crate::operators::structural_observation_parameter(&selected, &other)? else {
        return Ok(None);
    };
    let (referent, _) = crate::explicit_arguments::reference_contract(&parameter)?;
    let other = if matches!(referent, PlanType::NativeSlice(_)) {
        parameter.clone()
    } else {
        referent
    };
    crate::frame_comparisons::declare_closed_comparison(
        frame,
        [selected, other],
        comparison.operator(),
        intrinsics,
        span,
        externals,
    )?;
    let signature = GuardedReadSignature::observation(
        native_owner,
        suffix,
        shared_receiver_type(root)?,
        [parameter],
        PlanType::Bool,
        span,
    );
    let guard = declared_static_guard(storage, slot, signature.name.clone(), false)?;
    Ok(Some((signature, guard)))
}

/// Declare the selected match's guard callback and the payload copies owned by that callback.
fn match_signature(
    frame: &FrameSelection<'_>,
    read: &StaticCollectionReadFacts,
    owner: &str,
    suffix: &str,
    root: PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<GuardedReadSignature, String> {
    let mut carriers = Vec::with_capacity(read.match_bindings.len());
    let mut effects = Vec::new();
    for binding in &read.match_bindings {
        let ty = selected_field_type(frame, binding.local, &[], intrinsics)?;
        carriers.push(crate::static_matches::binding_layout(&ty, intrinsics)?);
        if binding.copy_payload
            && !crate::frame_clone_uses::declare_pattern_copy(&ty, span, externals)?
            && let Some(kind) =
                crate::frame_clone_uses::declare_copy_carrier(frame, ty, OwnedCloneKind::Pattern, span, externals)
        {
            effects.push(NativeCallee {
                kind,
                span: span.clone(),
            });
        }
    }
    let result = crate::static_matches::selection_layout(carriers.iter())?;
    let mut signature = GuardedReadSignature::observation(owner, suffix, shared_receiver_type(root)?, [], result, span);
    signature.native_effects = effects;
    Ok(signature)
}

/// Declare the copier or formatter from the same closed field, root loan, and native operation as emission.
fn value_read_signature(
    frame: &FrameSelection<'_>,
    operation: StaticCollectionOperation,
    owner: &str,
    suffix: &str,
    root: PlanType,
    selected: PlanType,
    fields: &[internal_models_native::namespace_nominal_records::FrameFieldRead],
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<Option<GuardedReadSignature>, String> {
    if let StaticCollectionOperation::Format(style) = operation {
        let mut signature =
            GuardedReadSignature::observation(owner, suffix, shared_receiver_type(root)?, [], PlanType::String, span);
        let effect = match style {
            FormatStyle::Debug => Some(CalleeKind::FormatValue(shared_receiver_type(selected)?, true)),
            _ if selected == PlanType::String => {
                externals.push(crate::frame_runtime::FrameRuntimeCall::CloneText.declare(span));
                None
            }
            _ if style != FormatStyle::TypeParameterDisplay
                || selected != PlanType::Float && !crate::numerics::has_sized_numeric(&selected) =>
            {
                if let Some(formatter) = crate::frame_runtime::ScalarFormatter::for_type(&selected) {
                    externals.push(formatter.declare(span));
                    None
                } else {
                    crate::frame_format_uses::declare_format_carrier(
                        frame, selected, true, style, intrinsics, span, externals,
                    )?
                }
            }
            _ => crate::frame_format_uses::declare_format_carrier(
                frame, selected, true, style, intrinsics, span, externals,
            )?,
        };
        if let Some(kind) = effect {
            signature.native_effects.push(NativeCallee {
                kind,
                span: span.clone(),
            });
        }
        return Ok(Some(signature));
    }
    if !matches!(root, PlanType::Model(..)) || fields.is_empty() {
        return Ok(None);
    }
    let allowed = crate::static_guards::enum_field_clone_supported(&frame.module.enum_declarations, &selected);
    let Some(copy) = crate::static_guards::field_copy_declaration(&selected, allowed, span, externals)? else {
        return Err(format!("invalid checked static field copy for {selected:?}"));
    };
    let name = crate::static_guards::field_copy_name(owner, suffix, fields.iter().map(|field| field.name.as_str()));
    let mut signature = GuardedReadSignature::new(name, shared_receiver_type(root)?, &[], selected, span);
    if let crate::static_guards::FieldCopy::Clone {
        callee: kind @ CalleeKind::CloneModel(..),
        ..
    } = copy
    {
        signature.native_effects.push(NativeCallee {
            kind,
            span: span.clone(),
        });
    }
    Ok(Some(signature))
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
        StaticCollectionOperation::TextComparison(_)
        | StaticCollectionOperation::StructuralComparison(_)
        | StaticCollectionOperation::DictionaryEntry
        | StaticCollectionOperation::FieldCopy
        | StaticCollectionOperation::Format(_)
        | StaticCollectionOperation::DictionaryWrite(_)
        | StaticCollectionOperation::SetWrite(_)
        | StaticCollectionOperation::ListSnapshotWrite(_)
        | StaticCollectionOperation::ListSnapshotSlice
        | StaticCollectionOperation::ListSnapshotIndex
        | StaticCollectionOperation::ScalarRead
        | StaticCollectionOperation::ScalarWrite
        | StaticCollectionOperation::PatternMatch => Err("expected a guarded collection operation".into()),
    }
}
