//! Prepare borrowed dictionary and set reads on computed static storage.

use incan_lang::lang::surface::{dict_methods::DictMethodId, set_methods::SetMethodId};
use incan_mir_plan_native::{
    Callee as NativeCallee, CalleeKind, Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, Body, Callee, FormatStyle, HelperOp, Operand, OwnershipFact, Place, PlaceElem,
    Rvalue, Statement, StatementKind, StaticDeclaration,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::{
    CheckedComparison, ClosureBranch, StaticAccessFacts, StaticCollectionOperation, StaticCollectionReadFacts,
    StaticReceiverProjection,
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
use crate::static_guards::{GuardedReadSignature, guarded_collection_declaration};

/// Keep the same static operand and lexical site as the guarded comparison emitter.
pub(crate) fn checked_text_comparison(
    source: &Statement,
    statics: &[StaticDeclaration],
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<StaticCollectionReadFacts> {
    let (comparison, left, right) = match &source.kind {
        StatementKind::Assign {
            rvalue: Rvalue::BinaryOp(operator, left, right),
            ..
        } => (CheckedComparison::from_operator(*operator)?, left, right),
        StatementKind::Call {
            callee: Callee::Helper(helper),
            args,
            ..
        } => {
            let [left, right] = args.as_slice() else { return None };
            (
                CheckedComparison::from_text_helper(*helper)?,
                left.as_one()?,
                right.as_one()?,
            )
        }
        _ => return None,
    };
    for (selected, other) in [(left, right), (right, left)] {
        let Operand::Place(read) = selected else { continue };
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
            operation: StaticCollectionOperation::TextComparison(comparison),
            arity: 1,
            result: None,
            operands: checked_operand(0, other).into_iter().collect(),
        });
    }
    None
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
    let mut observe = |operand: &Operand, operation: Option<StaticCollectionOperation>| {
        let Operand::Place(read) = operand else { return };
        let Some(global) = read.place.global() else { return };
        if global.identity.kind != SemanticSourceTargetKind::Static {
            return;
        }
        let Ok(slot) = crate::decls::static_slot(statics, global) else {
            return;
        };
        if !has_native_static_cell(&statics[slot]) {
            return;
        }
        let (operation, fields, arity, operands) = if let Some(PlaceElem::Index(key)) = read.place.projection.first() {
            let Some(key) = checked_operand(0, key) else { return };
            (StaticCollectionOperation::DictionaryEntry, Vec::new(), 1, vec![key])
        } else {
            let Some(operation) = operation else { return };
            let Some(fields) = checked_collection_fields(&read.place) else {
                return;
            };
            if fields.is_empty() && operation == StaticCollectionOperation::FieldCopy {
                return;
            }
            (operation, fields, 0, Vec::new())
        };
        retain(StaticCollectionReadFacts {
            storage: StaticAccessFacts {
                storage: global.identity.clone(),
                storage_type: global.ty.clone(),
                start: source.span.start,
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
        });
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
            rvalue: Rvalue::UnaryOp(_, input),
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

/// Retain the checked dictionary's direct indexed store or exclusive mutation.
pub(crate) fn checked_dictionary_write(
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
            (place, DictMethodId::Insert, [Some(key.as_ref()), Some(value)])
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
            let (operation, inputs) = match (target.builtin_dict()?, args.as_slice()) {
                (DictMethodId::Insert, [_, key, value]) => {
                    (DictMethodId::Insert, [Some(key.as_one()?), Some(value.as_one()?)])
                }
                (DictMethodId::Clear, [_]) => (DictMethodId::Clear, [None, None]),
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
        operation: StaticCollectionOperation::DictionaryWrite(operation),
        arity: inputs.iter().flatten().count(),
        result: None,
        operands: inputs
            .into_iter()
            .enumerate()
            .filter_map(|(slot, input)| checked_operand(slot, input?))
            .collect(),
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
    let binding = static_binding_suffix(storage, &frame.program.decorated_bindings);
    let lexical = HelperSite::closure_suffix(&read.receiver.branches, read.receiver.statement);
    let suffix = format!("{binding}{lexical}");
    if read.operation == StaticCollectionOperation::DictionaryEntry {
        let Some(declaration) = crate::static_storage::guarded_entry_declaration(&root, span)? else {
            if let Some(kind) = crate::frame_static_access::declare_access(frame, &read.storage)? {
                effects.push(NativeCallee {
                    kind,
                    span: span.clone(),
                });
            }
            return Ok(None);
        };
        let [reference, key] = declaration.parameters.as_slice() else {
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
            &suffix,
            reference,
            key,
            declaration.return_type.clone(),
            span,
        );
        externals.push(declaration);
        let guard = declared_static_guard(storage, slot, signature.name.clone(), false)?;
        return Ok(Some((signature, guard)));
    }
    if let StaticCollectionOperation::DictionaryWrite(operation) = read.operation {
        if !matches!(root, PlanType::Dict(..)) || !fields.is_empty() {
            return Ok(None);
        }
        let parameters = match operation {
            DictMethodId::Insert => collection_arguments(&root),
            DictMethodId::Clear => Vec::new(),
            _ => return Err("unsupported checked guarded dictionary mutation".into()),
        };
        declare_native_operands(frame, &read.operands, &parameters, intrinsics, span, externals, effects)?;
        let operation = incan_lang::lang::surface::dict_methods::as_str(operation);
        let reference = collection_reference(&root, true);
        let abi = std::iter::once(reference.clone())
            .chain(parameters.iter().cloned())
            .collect();
        externals.push(crate::collections::collection_declaration(
            &root,
            operation,
            abi,
            PlanType::Unit,
            span,
        )?);
        let name = crate::static_guards::dictionary_write_name(native_owner, &suffix, operation);
        let guard = declared_static_guard(storage, slot, name.clone(), true)?;
        return Ok(Some((
            GuardedReadSignature::new(name, reference, &parameters, PlanType::Unit, span),
            guard,
        )));
    }
    if let StaticCollectionOperation::TextComparison(comparison) = read.operation {
        if close_field_path(frame, root.clone(), fields, intrinsics)? != PlanType::String {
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
            &suffix,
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
            &suffix,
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
    let name = GuardedReadSignature::name(native_owner, &suffix);
    let guard = declared_static_guard(storage, slot, name.clone(), false)?;
    Ok(Some((
        GuardedReadSignature::new(name, root_reference, &parameters, result, span),
        guard,
    )))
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
        | StaticCollectionOperation::DictionaryEntry
        | StaticCollectionOperation::FieldCopy
        | StaticCollectionOperation::Format(_)
        | StaticCollectionOperation::DictionaryWrite(_) => Err("expected a guarded collection operation".into()),
    }
}
