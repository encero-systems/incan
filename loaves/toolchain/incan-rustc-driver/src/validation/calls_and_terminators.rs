//! Callee signatures, generator and closure calls, and terminator validation.

use super::{
    BinaryOp, Callee, CalleeKind, DeclarationInputs, DeriveId, Function, Leaf, ListLeaf, Operand, OperandKind,
    PlanError, PlanType, Projection, Scalar, TerminatorKind, callable_object_signature, checked_list_leaf_type,
    derives, edge, enum_declaration, identifier, invalid, invalid_declaration, model, operand, place, require, scalar,
    sized_integer, span, unwind, validate_model_type, writable_tuple_place,
};

/// Resolve a function reference against source-named declarations before invoking rustc.
pub(super) fn signature(
    plan: &DeclarationInputs<'_>,
    function: &Function,
    callee: &Callee,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    span(&callee.span)?;
    match &callee.kind {
        CalleeKind::InstallPanicHook(signature) => {
            if signature.len() != 2 || signature.last() != Some(&PlanType::Unit) {
                return Err(invalid(
                    function,
                    "native panic callback requires one input and no result",
                ));
            }
            Ok((
                vec![scalar(&PlanType::FunctionPointer(signature.clone()))],
                Scalar::Unit,
            ))
        }
        CalleeKind::FormatValue(ty, _) => {
            validate_model_type(plan, ty)?;
            Ok((vec![scalar(ty)], Scalar::String))
        }
        CalleeKind::SpawnGenerator(name, leaf, depth) => generator_spawn_signature(plan, name, leaf, *depth),
        CalleeKind::YieldGenerator(leaf, depth) => Ok((
            vec![
                Scalar::GeneratorYieldRef(Leaf::of(leaf), *depth),
                generator_element(leaf, *depth)?,
            ],
            Scalar::Unit,
        )),
        CalleeKind::CollectGenerator(leaf, depth) => Ok((
            vec![Scalar::Generator(Leaf::of(leaf), *depth)],
            Scalar::List(Leaf::of(leaf), depth + 1),
        )),
        CalleeKind::CallClosure(_)
        | CalleeKind::CallClosureOnce(_)
        | CalleeKind::CallNativeClosureOnce(..)
        | CalleeKind::CallBorrowingClosureOnce(_)
        | CalleeKind::CallBorrowingClosure(_)
        | CalleeKind::CallExclusiveClosure(_)
        | CalleeKind::CallLendingClosure(_)
        | CalleeKind::CloneClosure(_)
        | CalleeKind::ClosureBody(..)
        | CalleeKind::ClosureBodyOnce(..)
        | CalleeKind::SharedCallableBody(_) => callable_signature(plan, function, callee),
        CalleeKind::Value(value) => {
            let mut signature = match operand(plan, function, value)? {
                Scalar::FunctionPointer(signature) | Scalar::FunctionItem(_, signature) => signature,
                _ => return Err(invalid(function, "local call requires a callable type")),
            };
            let result = signature
                .pop()
                .ok_or_else(|| invalid(function, "local callable has no result type"))?;
            Ok((signature, result))
        }
        CalleeKind::ShapeMetadata(name, carrier, _) => Ok((
            Vec::new(),
            scalar(&crate::shape_metadata::result(
                (plan.models, plan.enums),
                name,
                *carrier,
            )?),
        )),
        CalleeKind::FieldMetadata(owner, info) => Ok((
            Vec::new(),
            scalar(&crate::field_metadata::result(plan.models, *owner, *info)?),
        )),
        CalleeKind::StaticLoad(_)
        | CalleeKind::StaticStore(_)
        | CalleeKind::StaticForce(_)
        | CalleeKind::ModuleInitialized(_)
        | CalleeKind::ModuleComplete(_)
        | CalleeKind::StaticMethod(..)
        | CalleeKind::LinkedStaticMethod(..) => static_callee_signature(plan, function, callee),
        CalleeKind::Planned(name) => planned_function_signature(plan, name),
        CalleeKind::CloneEnum(index, name) => clone_enum_signature(plan, *index, name),
        CalleeKind::CloneModel(index, name) => {
            let declaration = model(plan, *index).ok_or_else(|| PlanError::UnknownCallee(name.clone()))?;
            if declaration.name != *name {
                return Err(PlanError::UnknownCallee(name.clone()));
            }
            Ok((vec![Scalar::ModelRef(*index)], Scalar::Model(*index)))
        }
        CalleeKind::FutureMethod(..) => Err(invalid(
            function,
            "unsupported SDK method future outside its boxing shim",
        )),
        CalleeKind::Foreign(declaration) => foreign_callee_signature(function, declaration),
        CalleeKind::External(path) | CalleeKind::Instantiated(path, _) => external_callee_signature(plan, callee, path),
    }
}

/// A static cell's load, store or forcing, its module's completion markers, and a computed or linked static's method:
/// each takes the cell's or method's declared types, and a module marker requires the module's first computed cell.
fn static_callee_signature(
    plan: &DeclarationInputs<'_>,
    function: &Function,
    callee: &Callee,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    match &callee.kind {
        CalleeKind::StaticLoad(slot) => Ok((Vec::new(), scalar(&crate::statics::cell(plan.statics, *slot)?.ty))),
        CalleeKind::StaticStore(slot) => Ok((
            vec![scalar(&crate::statics::cell(plan.statics, *slot)?.ty)],
            Scalar::Unit,
        )),
        CalleeKind::StaticForce(slot) => {
            crate::statics::cell(plan.statics, *slot)?;
            Ok((Vec::new(), Scalar::Unit))
        }
        CalleeKind::ModuleInitialized(slot) | CalleeKind::ModuleComplete(slot) => {
            if !crate::statics::cell(plan.statics, *slot)?.module_completion {
                return Err(invalid(function, "module completion requires its first computed cell"));
            }
            let result = if matches!(callee.kind, CalleeKind::ModuleInitialized(_)) {
                Scalar::Bool
            } else {
                Scalar::Unit
            };
            Ok((Vec::new(), result))
        }
        CalleeKind::StaticMethod(slot, name) => {
            let method = crate::statics::method_target(plan, *slot, name)?;
            Ok((
                method
                    .parameters
                    .iter()
                    .skip(1)
                    .map(|parameter| scalar(&parameter.ty))
                    .collect(),
                scalar(method.return_type),
            ))
        }
        CalleeKind::LinkedStaticMethod(path, name) => {
            let method = crate::statics::linked_method_target(plan, path, name)?;
            Ok((
                method
                    .parameters
                    .iter()
                    .skip(1)
                    .map(|parameter| scalar(&parameter.ty))
                    .collect(),
                scalar(method.return_type),
            ))
        }
        _ => Err(invalid(function, "callee is not a static cell operation")),
    }
}

/// Require the exact callable receiver and its packed argument tuple, or the constructor's capture parameters.
fn callable_signature(
    plan: &DeclarationInputs<'_>,
    function: &Function,
    callee: &Callee,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    match &callee.kind {
        CalleeKind::CallClosure(signature) => closure_call_signature(function, signature, false),
        CalleeKind::CallClosureOnce(signature) => closure_call_signature(function, signature, true),
        CalleeKind::CallNativeClosureOnce(signature, send, sync) => {
            let (mut inputs, result) = closure_call_signature(function, signature, true)?;
            inputs[0] = Scalar::NativeClosureOnce(signature.iter().map(scalar).collect(), *send, *sync);
            Ok((inputs, result))
        }
        CalleeKind::CallBorrowingClosureOnce(signature) => {
            let (mut inputs, result) = closure_call_signature(function, signature, true)?;
            inputs[0] = Scalar::BorrowingClosureOnce(signature.iter().map(scalar).collect());
            Ok((inputs, result))
        }
        CalleeKind::CallBorrowingClosure(signature)
        | CalleeKind::CallExclusiveClosure(signature)
        | CalleeKind::CallLendingClosure(signature) => {
            let (mut inputs, result) = closure_call_signature(function, signature, false)?;
            let receiver = signature.iter().map(scalar).collect();
            inputs[0] = match &callee.kind {
                CalleeKind::CallExclusiveClosure(_) => Scalar::ExclusiveClosureRef(receiver),
                CalleeKind::CallLendingClosure(_) => Scalar::LendingClosureRef(receiver),
                _ => Scalar::BorrowingClosureRef(receiver),
            };
            Ok((inputs, result))
        }
        CalleeKind::CloneClosure(signature) => closure_clone_signature(function, signature),
        CalleeKind::ClosureBody(name, count) | CalleeKind::ClosureBodyOnce(name, count) => {
            lifted_closure_signature(plan, function, callee, name, *count)
        }
        CalleeKind::SharedCallableBody(signature) => Ok((
            vec![Scalar::Closure(signature.iter().map(scalar).collect())],
            Scalar::SharedCallable(signature.iter().map(scalar).collect()),
        )),
        _ => Err(invalid(function, "expected a closure callee")),
    }
}

/// A verified foreign declaration names an identifier, a nonempty symbol and library without interior NUL bytes, and
/// takes its declared native types.
fn foreign_callee_signature(
    function: &Function,
    declaration: &crate::plan::ForeignFunction,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    if !identifier(&declaration.name)
        || declaration.symbol.is_empty()
        || declaration.library.is_empty()
        || declaration.symbol.contains('\0')
        || declaration.library.contains('\0')
    {
        return Err(invalid(function, "invalid verified foreign declaration"));
    }
    Ok((
        declaration.parameters.iter().map(scalar).collect(),
        scalar(&declaration.return_type),
    ))
}

/// Require the exact enum declaration and its checked Clone derive before admitting the borrowed clone call.
pub(super) fn clone_enum_signature(
    plan: &DeclarationInputs<'_>,
    index: i64,
    name: &str,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    let declaration = enum_declaration(plan.enums, index).ok_or_else(|| PlanError::UnknownCallee(name.into()))?;
    if declaration.name != name
        || !declaration
            .derives
            .iter()
            .any(|derive| derives::from_str(derive) == Some(DeriveId::Clone))
    {
        return Err(PlanError::UnknownCallee(name.into()));
    }
    Ok((vec![Scalar::EnumRef(index)], Scalar::Enum(index)))
}

/// Select the canonical ABI for this argument tuple. Only independently checked const-result equations with
/// distinct ABIs require source-site disambiguation; synthesized calls may reference a unique generic declaration.
pub(super) fn external_callee_signature(
    plan: &DeclarationInputs<'_>,
    callee: &Callee,
    path: &str,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    let arguments = match &callee.kind {
        CalleeKind::Instantiated(_, types) => types.as_slice(),
        _ => &[],
    };
    let external = plan
        .external_signature(path, arguments, &callee.span)?
        .ok_or_else(|| PlanError::UnknownCallee(path.to_string()))?;
    Ok((
        external.parameters.iter().map(scalar).collect(),
        scalar(&external.return_type),
    ))
}

/// Resolve a generator producer and validate its yield-handle input before projecting the caller's remaining inputs.
pub(super) fn generator_spawn_signature(
    plan: &DeclarationInputs<'_>,
    name: &str,
    leaf: &ListLeaf,
    depth: i64,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    let producer = plan
        .function(name)
        .ok_or_else(|| PlanError::UnknownCallee(name.to_string()))?;
    if producer.parameters.is_empty()
        || scalar(&producer.parameters[0].ty) != Scalar::GeneratorYield(Leaf::of(leaf), depth)
        || scalar(producer.return_type) != Scalar::Unit
    {
        return Err(invalid_declaration(
            producer.name,
            "generator producer signature differs from yield handle contract",
        ));
    }
    Ok((
        producer.parameters[1..]
            .iter()
            .map(|parameter| scalar(&parameter.ty))
            .collect(),
        Scalar::Generator(Leaf::of(leaf), depth),
    ))
}

/// Validate one callable object's signature before exposing its receiver and packed inputs. Consuming and borrowed
/// calls keep their distinct carrier and refusal text while sharing the same admitted-signature rule.
pub(super) fn closure_call_signature(
    function: &Function,
    signature: &[PlanType],
    consuming: bool,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    let signature: Vec<_> = signature.iter().map(scalar).collect();
    if !callable_object_signature(&signature) {
        let reason = if consuming {
            "consuming callable-object signature is unsupported"
        } else {
            "callable-object call requires admitted inputs and a result"
        };
        return Err(invalid(function, reason));
    }
    let (result, inputs) = signature.split_last().ok_or_else(|| {
        invalid(
            function,
            if consuming {
                "consuming callable-object has no result"
            } else {
                "callable-object call has no result type"
            },
        )
    })?;
    let receiver = if consuming {
        Scalar::ClosureOnce(signature.clone())
    } else {
        Scalar::ClosureRef(signature.clone())
    };
    Ok((vec![receiver, Scalar::Tuple(inputs.to_vec())], result.clone()))
}

/// Check a cloneable callable's admitted signature before retaining its borrowed input and owned output carriers.
pub(super) fn closure_clone_signature(
    function: &Function,
    signature: &[PlanType],
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    let signature: Vec<_> = signature.iter().map(scalar).collect();
    if !callable_object_signature(&signature) {
        return Err(invalid(
            function,
            "callable-object clone requires admitted inputs and a result",
        ));
    }
    Ok((vec![Scalar::ClosureRef(signature.clone())], Scalar::Closure(signature)))
}

/// Separate capture inputs from a retained lifted function's callable signature. An exclusive environment accepts
/// the owned receiver at construction and supplies its loan only when invoked.
pub(super) fn lifted_closure_signature(
    plan: &DeclarationInputs<'_>,
    function: &Function,
    callee: &Callee,
    name: &str,
    count: i64,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    let lifted = plan
        .function(name)
        .ok_or_else(|| PlanError::UnknownCallee(name.to_string()))?;
    let count = usize::try_from(count)
        .ok()
        .filter(|count| *count <= lifted.parameters.len())
        .ok_or_else(|| invalid(function, "closure capture count exceeds the lifted parameters"))?;
    let mut object: Vec<_> = lifted.parameters[count..]
        .iter()
        .map(|parameter| scalar(&parameter.ty))
        .collect();
    object.push(scalar(lifted.return_type));
    let result = if matches!(callee.kind, CalleeKind::ClosureBodyOnce(..)) {
        if let PlanType::NativeClosureOnce(_, send, sync) = &function.return_type {
            Scalar::NativeClosureOnce(object, *send, *sync)
        } else if matches!(function.return_type, PlanType::BorrowingClosureOnce(_)) {
            Scalar::BorrowingClosureOnce(object)
        } else {
            Scalar::ClosureOnce(object)
        }
    } else if let PlanType::NativeClosure(_, send, sync) = &function.return_type {
        Scalar::NativeClosure(object, *send, *sync)
    } else if let PlanType::BorrowingClosure(_) = &function.return_type {
        Scalar::BorrowingClosure(object)
    } else if matches!(&function.return_type, PlanType::ExclusiveClosure(_)) {
        Scalar::ExclusiveClosure(object)
    } else if matches!(&function.return_type, PlanType::LendingClosure(_)) {
        Scalar::LendingClosure(object)
    } else {
        Scalar::Closure(object)
    };
    let inputs = lifted.parameters[..count]
        .iter()
        .enumerate()
        .map(|(slot, parameter)| {
            let owned_receiver = function.parameters.get(slot).filter(|capture| {
                matches!(
                    crate::closures::capture_transfer(
                        matches!(
                            function.return_type,
                            PlanType::ClosureOnce(_)
                                | PlanType::NativeClosureOnce(..)
                                | PlanType::BorrowingClosureOnce(_)
                        ),
                        matches!(function.return_type, PlanType::ExclusiveClosure(_)),
                        &capture.ty,
                        Some(&parameter.ty),
                    ),
                    crate::closures::CaptureTransfer::BorrowOwned | crate::closures::CaptureTransfer::BorrowSharedOwner
                )
            });
            scalar(owned_receiver.map_or(&parameter.ty, |capture| &capture.ty))
        })
        .collect();
    Ok((inputs, result))
}

/// Project the exact parameter/result carriers of a retained planned function without copying its declaration.
pub(super) fn planned_function_signature(
    plan: &DeclarationInputs<'_>,
    name: &str,
) -> Result<(Vec<Scalar>, Scalar), PlanError> {
    let function = plan
        .function(name)
        .ok_or_else(|| PlanError::UnknownCallee(name.to_string()))?;
    Ok((
        function
            .parameters
            .iter()
            .map(|parameter| scalar(&parameter.ty))
            .collect(),
        scalar(function.return_type),
    ))
}

/// Compare the yielded element with the same primitive/list vocabulary used for ordinary values.
pub(super) fn generator_element(leaf: &ListLeaf, depth: i64) -> Result<Scalar, PlanError> {
    let element = checked_list_leaf_type(leaf)?;
    if depth != 0 {
        return Ok(Scalar::List(Leaf::of(leaf), depth));
    }
    Ok(scalar(&element))
}

/// Captured spawn is a constructor boundary, not an arbitrary closure operation in an ordinary planned body.
/// Its source-ordered owned parameters supply the entire environment exactly once.
pub(super) fn validate_generator_constructor(function: &Function, arguments: &[Operand]) -> Result<(), PlanError> {
    if function.parameters.len() != arguments.len()
        || function.locals.len() != arguments.len() + 1
        || function.blocks.iter().any(|block| !block.statements.is_empty())
    {
        return Err(invalid(
            function,
            "captured generator spawn requires an exact constructor frame",
        ));
    }
    for (index, argument) in arguments.iter().enumerate() {
        let OperandKind::Move(place) = &argument.kind else {
            return Err(invalid(function, "generator capture must move its owned parameter"));
        };
        if usize::try_from(place.local).map_err(|_| invalid(function, "negative generator capture slot"))? != index + 1
            || !matches!(place.projection, Projection::Whole)
        {
            return Err(invalid(
                function,
                "generator capture order differs from constructor parameters",
            ));
        }
    }
    Ok(())
}

/// Validate terminator values and every normal and unwinding successor.
pub(super) fn terminator(
    plan: &DeclarationInputs<'_>,
    function: &Function,
    value: &TerminatorKind,
    cleanup: bool,
) -> Result<(), PlanError> {
    match value {
        TerminatorKind::Await(future, destination, target, cancelled, action, drop_action) => {
            if !function.is_async || cleanup {
                return Err(invalid(function, "unsupported await outside a coroutine body"));
            }
            let future_type = place(plan, function, future)?;
            match future_type {
                Scalar::Future(outputs) => {
                    let [output] = outputs.as_slice() else {
                        return Err(invalid(function, "unsupported future output arity"));
                    };
                    require(
                        function,
                        place(plan, function, destination)?,
                        output,
                        "await destination",
                    )?;
                }
                Scalar::Model(_) => {
                    // The checked suspension retains the output; coroutine expansion verifies Future::poll against it.
                    place(plan, function, destination)?;
                }
                _ => {
                    return Err(invalid(function, "unsupported await without an SDK future carrier"));
                }
            }
            edge(function, *target, false)?;
            edge(function, *cancelled, false)?;
            unwind(function, action, false)?;
            unwind(function, drop_action, false)
        }
        TerminatorKind::CoroutineDrop if function.is_async && !cleanup => Ok(()),
        TerminatorKind::CoroutineDrop => Err(invalid(function, "unsupported coroutine drop outside a coroutine body")),
        TerminatorKind::Goto(target) => edge(function, *target, cleanup),
        TerminatorKind::SwitchBool(condition, false_target, true_target) => {
            require(
                function,
                operand(plan, function, condition)?,
                &Scalar::Bool,
                "switch condition",
            )?;
            edge(function, *false_target, cleanup)?;
            edge(function, *true_target, cleanup)
        }
        TerminatorKind::Call(callee, arguments, destination, target, action) => {
            writable_tuple_place(function, destination)?;
            if matches!(callee.kind, CalleeKind::SpawnGenerator(..)) && !arguments.is_empty() {
                validate_generator_constructor(function, arguments)?;
            }
            let (parameters, result) = signature(plan, function, callee)?;
            if parameters.len() != arguments.len() {
                return Err(invalid(
                    function,
                    "call argument count differs from the callee signature",
                ));
            }
            for (argument, parameter) in arguments.iter().zip(parameters) {
                let argument = operand(plan, function, argument)?;
                if argument != parameter {
                    let context = format!(
                        "call argument to {:?} at {}:{}:{}",
                        callee.kind, callee.span.file, callee.span.line, callee.span.column
                    );
                    require(function, argument, &parameter, &context)?;
                }
            }
            require(
                function,
                place(plan, function, destination)?,
                &result,
                "call destination",
            )?;
            edge(function, *target, cleanup)?;
            unwind(function, action, cleanup)
        }
        TerminatorKind::Drop(value, target, action) => {
            place(plan, function, value)?;
            edge(function, *target, cleanup)?;
            unwind(function, action, cleanup)
        }
        TerminatorKind::AssertOverflow(condition, op, left, right, target, action) => {
            require(
                function,
                operand(plan, function, condition)?,
                &Scalar::Bool,
                "overflow flag",
            )?;
            let left_type = operand(plan, function, left)?;
            if left_type != Scalar::Int && !sized_integer(&left_type) {
                return Err(invalid(function, "overflow assertion requires an integer carrier"));
            }
            require(
                function,
                operand(plan, function, right)?,
                left_type,
                "overflow right operand",
            )?;
            if !matches!(op, BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply) {
                return Err(invalid(
                    function,
                    "overflow assertion requires add, subtract, or multiply",
                ));
            }
            edge(function, *target, cleanup)?;
            unwind(function, action, cleanup)
        }
        TerminatorKind::Return if cleanup => Err(invalid(function, "cleanup block cannot return normally")),
        TerminatorKind::UnwindResume if !cleanup => Err(invalid(function, "unwind resume requires a cleanup block")),
        TerminatorKind::Return | TerminatorKind::Unreachable | TerminatorKind::UnwindResume => Ok(()),
    }
}
