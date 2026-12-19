//! Publish whole checked cell reads before their executable opens.

use incan_mir_plan_native::{
    Callee as NativeCallee, CalleeKind, EnumDeclaration, ExternalFunction, PlanType, SourceSpan,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, CallableTarget, Callee, FormatPart, GlobalPlace, Operand, OwnershipFact, Place, Rvalue, Statement,
    StatementKind, StaticDeclaration,
};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{
    ClosureBranch, StaticAccessFacts, StaticCollectionOperation, StaticCollectionReadFacts, StaticReceiverProjection,
};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::computed_statics::{declared_static_guard, has_native_static_cell, linked_static, linked_static_item};
use crate::decls::{ScalarCellOperation, static_slot_for};
use crate::function_frames::FrameSelection;
use crate::static_guards::GuardedReadSignature;
use crate::static_storage::{linked_snapshot_declaration, linked_store_declaration, local_cell_snapshot};

/// Retain scalar reads and writes by cell identity so a consumer binds them in the declaring unit.
pub(crate) fn visit_scalar_accesses(
    statement: &Statement,
    statics: &[StaticDeclaration],
    position: usize,
    branches: &[ClosureBranch],
    mut retain: impl FnMut(StaticCollectionReadFacts, Option<OperationInput>),
) {
    let written = |index| Some(OperationInput::WrittenArgument(index));
    let mut read = |operand: &Operand, input: Option<OperationInput>, include_guarded| {
        let input = input.filter(|_| checked_scalar_read(operand).is_some());
        if let Operand::Place(operand) = operand
            && let Some(storage) = checked_scalar_cell(
                &operand.place,
                statics,
                false,
                include_guarded && input.is_some(),
                statement.span.start,
            )
        {
            retain(
                scalar_access(storage, StaticCollectionOperation::ScalarRead, position, branches),
                input,
            );
        }
    };
    match &statement.kind {
        StatementKind::Assign { place, rvalue } => {
            match rvalue {
                Rvalue::Use(input) => read(input, written(0), false),
                Rvalue::UnaryOp(_, input) => read(input, written(0), true),
                Rvalue::BinaryOp(_, left, right) => {
                    read(left, written(0), true);
                    read(right, written(1), true);
                }
                Rvalue::Format(parts) => {
                    for part in parts {
                        if let FormatPart::Expr { operand, .. } = part {
                            read(operand, None, false);
                        }
                    }
                }
                _ => {}
            }
            let input = checked_scalar_store(place).map(|_| OperationInput::Result);
            if let Some(storage) = checked_scalar_cell(place, statics, true, input.is_some(), statement.span.start) {
                retain(
                    scalar_access(storage, StaticCollectionOperation::ScalarWrite, position, branches),
                    input,
                );
            }
        }
        StatementKind::Call { callee, args, .. } => {
            let binding = source_call_binding(callee, args);
            for (written, argument) in args.iter().enumerate() {
                if let Some(operand) = argument.as_one() {
                    read(operand, call_operand_address(binding, written), false);
                }
            }
        }
        StatementKind::Return { value: Some(value) } => read(value, Some(OperationInput::Result), false),
        StatementKind::If { cond, .. }
        | StatementKind::Assert {
            kind: incan_semantics_core::body_ir::AssertionKind::Condition { cond },
            ..
        } => read(cond, written(0), true),
        _ => {}
    }
}

/// Retain a whole-cell intent for a supported checked carrier. The reader's own module may
/// lack the producer declaration, so the joined native roster chooses runtime or guarded storage.
fn checked_scalar_cell(
    place: &Place,
    statics: &[StaticDeclaration],
    store: bool,
    include_guarded: bool,
    start: usize,
) -> Option<StaticAccessFacts> {
    if !place.projection.is_empty() {
        return None;
    }
    let storage = place.global()?;
    scalar_cell_intent(storage, store)?;
    match crate::decls::static_slot(statics, storage) {
        Ok(slot) if has_native_static_cell(&statics[slot]) && !include_guarded => {
            return None;
        }
        Err(_) if !matches!(storage.identity.origin, SymbolOrigin::Module(_)) => return None,
        _ => {}
    }
    Some(StaticAccessFacts {
        storage: storage.identity.clone(),
        storage_type: storage.ty.clone(),
        start,
    })
}

/// Check the source carrier without assuming that any particular producer is a literal static.
fn scalar_cell_intent(storage: &GlobalPlace, store: bool) -> Option<()> {
    if storage.identity.kind != SemanticSourceTargetKind::Static {
        return None;
    }
    let incan_semantics_core::IncanType::Primitive(carrier) = &storage.ty else {
        return None;
    };
    let carrier = crate::types::primitive_type(carrier).ok()?;
    ScalarCellOperation::select(&carrier, store).ok()?;
    Some(())
}

/// Identify a copied input whose module-local or sibling scalar declaration must supply its storage.
pub(crate) fn checked_scalar_read(operand: &Operand) -> Option<&GlobalPlace> {
    let Operand::Place(read) = operand else { return None };
    if read.fact != OwnershipFact::Copy {
        return None;
    }
    copied_scalar_cell(&read.place)
}

/// Identify a whole scalar destination whose checked write policy permits rebinding.
pub(crate) fn checked_scalar_store(place: &Place) -> Option<&GlobalPlace> {
    let cell = copied_scalar_cell(place)?;
    (cell.write_policy == incan_semantics_core::body_ir::GlobalWritePolicy::Rebindable).then_some(cell)
}

/// Resolve the checked operand kind without using this module's incomplete cell declaration roster.
fn copied_scalar_cell(place: &Place) -> Option<&GlobalPlace> {
    use incan_semantics_core::IncanPrimitiveType::{Bool, Float, Int};

    if !place.projection.is_empty() {
        return None;
    }
    let cell = place.global()?;
    if !matches!(cell.identity.origin, SymbolOrigin::Module(_))
        || !matches!(cell.ty, incan_semantics_core::IncanType::Primitive(Bool | Float | Int))
    {
        return None;
    }
    scalar_cell_intent(cell, false)?;
    Some(cell)
}

/// Record a whole-cell scalar operation without a field, ordinary operand, or synthetic helper.
fn scalar_access(
    storage: StaticAccessFacts,
    operation: StaticCollectionOperation,
    statement: usize,
    branches: &[ClosureBranch],
) -> StaticCollectionReadFacts {
    StaticCollectionReadFacts {
        reversed: false,
        storage,
        receiver: StaticReceiverProjection {
            fields: Vec::new(),
            statement,
            branches: branches.to_vec(),
        },
        operation,
        arity: 0,
        result: None,
        operands: Vec::new(),
        match_bindings: Vec::new(),
    }
}

/// Declare the same scalar operation the body emits against local or linked cell storage.
pub(crate) fn declare_scalar_access(
    storage: &StaticDeclaration,
    ty: &PlanType,
    store: bool,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let linked = if store {
        linked_store_declaration(storage, ty, span)?
    } else {
        linked_load_declaration(storage, ty, span)?
    };
    match linked {
        Some(declaration) => Ok(declaration),
        None => Ok(ScalarCellOperation::select(ty, store)?.declare(span)),
    }
}

/// Resolve the exact producer getter shared by scalar and decorated-callable reads.
pub(crate) fn linked_load_declaration(
    storage: &StaticDeclaration,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let Some(accessors) = linked_static(storage) else {
        return Ok(None);
    };
    let path = linked_static_item(storage, &accessors.load).ok_or("linked static has no declaring Loaf")?;
    Ok(Some(ExternalFunction {
        path,
        type_arguments: Vec::new(),
        parameters: Vec::new(),
        return_type: ty.clone(),
        span: span.clone(),
    }))
}

/// Retain direct snapshots selected by an assignment, result, or explicitly written source call operand.
pub(crate) fn visit_checked_accesses(
    statement: &Statement,
    statics: &[StaticDeclaration],
    mut retain: impl FnMut(StaticAccessFacts, Option<OperationInput>),
) {
    let start = statement.span.start;
    let mut read = |operand: &Operand, input: Option<OperationInput>| {
        if let Operand::Place(read) = operand
            && read.place.projection.is_empty()
            && !matches!(read.fact, OwnershipFact::Unknown | OwnershipFact::MutBorrow)
            && let Some(storage) = read.place.global()
            && let Some(access) = checked_access(storage, statics, start)
        {
            retain(access, input.filter(|_| checked_scalar_read(operand).is_some()));
        }
    };
    match &statement.kind {
        StatementKind::Assign {
            rvalue: Rvalue::Use(input),
            ..
        } => read(input, Some(OperationInput::WrittenArgument(0))),
        StatementKind::Return { value: Some(input) } => read(input, Some(OperationInput::Result)),
        StatementKind::Call { callee, args, .. } => {
            let inputs = match callee {
                Callee::Helper(incan_semantics_core::body_ir::HelperOp::StrJoin) => args.as_slice(),
                Callee::Method(target) if target.canonical.is_some() && target.operation.is_none() => {
                    args.get(1..).unwrap_or_default()
                }
                Callee::Function(CallableTarget::Named(target))
                    if target.builtin == Some(incan_lang::lang::builtins::BuiltinFnId::Len) =>
                {
                    args.as_slice()
                }
                Callee::Function(CallableTarget::Named(target))
                    if target.builtin.is_none()
                        && target.canonical.as_ref().is_some_and(|identity| {
                            matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
                        }) =>
                {
                    args.as_slice()
                }
                _ => &[],
            };
            let binding = source_call_binding(callee, args);
            for (written, argument) in inputs.iter().enumerate() {
                if let Some(input) = argument.as_one() {
                    read(input, call_operand_address(binding, written));
                }
            }
        }
        _ => {}
    }
}

/// Lend the exact parameter binding used to close an ordinary named source invocation.
fn source_call_binding<'a>(
    callee: &'a Callee,
    args: &[ArgumentElement],
) -> Option<&'a [incan_semantics_core::body_ir::BoundArgument]> {
    let Callee::Function(CallableTarget::Named(target)) = callee else {
        return None;
    };
    if !crate::nominal_frames::positioned_source_arguments(target, args)
        && !crate::nominal_frames::positioned_generic_arguments(target, args)
    {
        return None;
    }
    target.binding.slot_arguments()
}

/// Read a source operand's checked parameter position without assuming declaration evaluation order.
fn call_operand_address(
    binding: Option<&[incan_semantics_core::body_ir::BoundArgument]>,
    written: usize,
) -> Option<OperationInput> {
    Some(OperationInput::BoundParameter(binding?.get(written)?.slot))
}

/// Keep only actual checked storage, independent of symbol aliases and module initialization.
fn checked_access(storage: &GlobalPlace, statics: &[StaticDeclaration], start: usize) -> Option<StaticAccessFacts> {
    let identity = &storage.identity;
    if !matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }) {
        return None;
    }
    let cell = crate::decls::static_slot(statics, storage)
        .ok()
        .map(|slot| &statics[slot]);
    // A module publishes its readers before the joined unit places its sibling modules' cells.
    let authored_cell = matches!(
        identity.kind,
        SemanticSourceTargetKind::Static | SemanticSourceTargetKind::Const
    );
    if let Some(declaration) = cell {
        if !has_native_static_cell(declaration) {
            return None;
        }
    } else if !authored_cell
        || !matches!(identity.origin, SymbolOrigin::Module(_))
        || scalar_cell_intent(storage, false).is_some()
    {
        // The positioned whole-cell intent supplies this read after the producer is joined.
        return None;
    }
    let access = StaticAccessFacts {
        storage: identity.clone(),
        storage_type: storage.ty.clone(),
        start,
    };
    (authored_cell || access.is_callable_cell()).then_some(access)
}

/// Resolve the selected cell and declare its local snapshot or linked producer guard.
pub(crate) fn declare_access(
    frame: &FrameSelection<'_>,
    access: &StaticAccessFacts,
    native_owner: &str,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<(GuardedReadSignature, CalleeKind)>, String> {
    let slot = static_slot_for(&frame.program.statics, &access.storage, &access.storage_type)?;
    let declaration = &frame.program.statics[slot];
    if !has_native_static_cell(declaration) {
        return Ok(None);
    }
    declare_native_cell_access(
        frame,
        slot,
        access,
        None,
        native_owner,
        intrinsics,
        span,
        externals,
        effects,
    )
}

/// Declare a snapshot for a cell already admitted as native guarded storage.
pub(crate) fn declare_native_cell_access(
    frame: &FrameSelection<'_>,
    slot: usize,
    access: &StaticAccessFacts,
    closed_carrier: Option<&PlanType>,
    native_owner: &str,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<Option<(GuardedReadSignature, CalleeKind)>, String> {
    let declaration = &frame.program.statics[slot];
    if linked_static(declaration).is_none() {
        let kind = local_cell_snapshot(declaration, slot).ok_or("checked snapshot lost its local storage")?;
        effects.push(NativeCallee {
            kind,
            span: span.clone(),
        });
        return Ok(None);
    }
    let restored;
    let storage = if let Some(carrier) = closed_carrier {
        carrier
    } else {
        restored = crate::layout_types::native_source_type(
            &frame.program.constructors,
            &frame.program.nominals,
            &frame.program.enums,
            frame.unions,
            &access.storage_type,
            intrinsics,
            frame.file,
        )?;
        &restored
    };
    if access.is_callable_cell() {
        externals.push(
            linked_load_declaration(declaration, storage, span)?
                .ok_or("linked callable cell has no producer getter")?,
        );
        return Ok(None);
    }
    declare_linked_snapshot(frame, slot, native_owner, storage, span, externals).map(Some)
}

/// Declare the selected whole linked binding once its checked storage type is known.
fn declare_linked_snapshot(
    frame: &FrameSelection<'_>,
    slot: usize,
    native_owner: &str,
    storage: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(GuardedReadSignature, CalleeKind), String> {
    let declaration = &frame.program.statics[slot];
    let (header, _) = linked_snapshot_declaration(
        declaration,
        &frame.program.decorated_bindings,
        native_owner,
        storage,
        span,
        externals,
    )?;
    let guard = declared_static_guard(declaration, slot, header.name.clone(), false)?;
    Ok((header, guard))
}
