//! Exhaustive adapters for declared native calls facts; no serialized value crosses this boundary.

use crate::body::{BasicBlock, Callee, CalleeKind, ForeignFunction, Terminator, TerminatorKind, Unwind};

use super::{
    capture_native_binary_op, capture_native_operand, capture_native_place, capture_native_source_span,
    capture_native_stored_shape, restore_native_binary_op, restore_native_operand, restore_native_place,
    restore_native_source_span, restore_native_stored_shape,
};

/// Borrow each BasicBlock fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_basic_block(value: &BasicBlock) -> Result<internal_models::NativeBasicBlock, String> {
    capture_native_basic_block_with_callees(value, &mut capture_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn capture_native_basic_block_with_callees(
    value: &BasicBlock,
    callees: &mut impl FnMut(&crate::body::Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeBasicBlock, String> {
    let BasicBlock {
        statements,
        terminator,
        cleanup,
        span,
    } = value;
    Ok(internal_models::NativeBasicBlock {
        statements: statements
            .iter()
            .map(|value| super::values::capture_native_statement_with_callees(value, callees))
            .collect::<Result<_, String>>()?,
        terminator: capture_native_terminator_with_callees(terminator, callees)?,
        cleanup: *cleanup,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted BasicBlock facts into the native owner without parsing or retaining a second document.
pub fn restore_native_basic_block(value: internal_models::NativeBasicBlock) -> Result<BasicBlock, String> {
    restore_native_basic_block_with_callees(value, &mut restore_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn restore_native_basic_block_with_callees(
    value: internal_models::NativeBasicBlock,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<crate::body::Callee, String>,
) -> Result<BasicBlock, String> {
    Ok(BasicBlock {
        statements: value
            .statements
            .into_iter()
            .map(|value| super::values::restore_native_statement_with_callees(value, callees))
            .collect::<Result<_, String>>()?,
        terminator: restore_native_terminator_with_callees(value.terminator, callees)?,
        cleanup: value.cleanup,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each Callee fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_callee(value: &Callee) -> Result<internal_models::NativeCallee, String> {
    let Callee { kind, span } = value;
    Ok(internal_models::NativeCallee {
        kind: capture_native_callee_kind(kind)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted Callee facts into the native owner without parsing or retaining a second document.
pub fn restore_native_callee(value: internal_models::NativeCallee) -> Result<Callee, String> {
    Ok(Callee {
        kind: restore_native_callee_kind(value.kind)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each CalleeKind fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_callee_kind(value: &CalleeKind) -> Result<internal_models::NativeCalleeKind, String> {
    Ok(match value {
        CalleeKind::Planned(field0) => internal_models::NativeCalleeKind::Planned(field0.clone()),
        CalleeKind::External(field0) => internal_models::NativeCalleeKind::External(field0.clone()),
        CalleeKind::CloneEnum(field0, field1) => internal_models::NativeCalleeKind::CloneEnum(*field0, field1.clone()),
        CalleeKind::CloneModel(field0, field1) => {
            internal_models::NativeCalleeKind::CloneModel(*field0, field1.clone())
        }
        CalleeKind::Instantiated(field0, field1) => internal_models::NativeCalleeKind::Instantiated(
            field0.clone(),
            field1
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::FutureMethod(field0, field1) => internal_models::NativeCalleeKind::FutureMethod(
            field0.clone(),
            field1
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::SpawnGenerator(field0, field1, field2) => internal_models::NativeCalleeKind::SpawnGenerator(
            field0.clone(),
            crate::capture_native_list_leaf(field1)?,
            *field2,
        ),
        CalleeKind::YieldGenerator(field0, field1) => {
            internal_models::NativeCalleeKind::YieldGenerator(crate::capture_native_list_leaf(field0)?, *field1)
        }
        CalleeKind::CollectGenerator(field0, field1) => {
            internal_models::NativeCalleeKind::CollectGenerator(crate::capture_native_list_leaf(field0)?, *field1)
        }
        CalleeKind::Value(field0) => internal_models::NativeCalleeKind::Value(capture_native_operand(field0)?),
        CalleeKind::ClosureBody(field0, field1) => {
            internal_models::NativeCalleeKind::ClosureBody(field0.clone(), *field1)
        }
        CalleeKind::SharedCallableBody(field0) => internal_models::NativeCalleeKind::SharedCallableBody(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::FieldMetadata(field0, field1) => internal_models::NativeCalleeKind::FieldMetadata(*field0, *field1),
        CalleeKind::ClosureBodyOnce(field0, field1) => {
            internal_models::NativeCalleeKind::ClosureBodyOnce(field0.clone(), *field1)
        }
        CalleeKind::CallClosure(field0) => internal_models::NativeCalleeKind::CallClosure(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::CallClosureOnce(field0) => internal_models::NativeCalleeKind::CallClosureOnce(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::CallBorrowingClosure(field0) => internal_models::NativeCalleeKind::CallBorrowingClosure(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::CallExclusiveClosure(field0) => internal_models::NativeCalleeKind::CallExclusiveClosure(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::StaticLoad(field0) => internal_models::NativeCalleeKind::StaticLoad(*field0),
        CalleeKind::StaticStore(field0) => internal_models::NativeCalleeKind::StaticStore(*field0),
        CalleeKind::StaticForce(field0) => internal_models::NativeCalleeKind::StaticForce(*field0),
        CalleeKind::ModuleInitialized(field0) => internal_models::NativeCalleeKind::ModuleInitialized(*field0),
        CalleeKind::ModuleComplete(field0) => internal_models::NativeCalleeKind::ModuleComplete(*field0),
        CalleeKind::StaticMethod(field0, field1) => {
            internal_models::NativeCalleeKind::StaticMethod(*field0, field1.clone())
        }
        CalleeKind::CloneClosure(field0) => internal_models::NativeCalleeKind::CloneClosure(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::FormatValue(field0, field1) => {
            internal_models::NativeCalleeKind::FormatValue(crate::capture_native_type(field0)?, *field1)
        }
        CalleeKind::InstallPanicHook(field0) => internal_models::NativeCalleeKind::InstallPanicHook(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::Foreign(field0) => {
            internal_models::NativeCalleeKind::Foreign(capture_native_foreign_function(field0)?)
        }
        CalleeKind::LinkedStaticMethod(field0, field1) => {
            internal_models::NativeCalleeKind::LinkedStaticMethod(field0.clone(), field1.clone())
        }
        CalleeKind::ShapeMetadata(field0, field1, field2) => internal_models::NativeCalleeKind::ShapeMetadata(
            field0.clone(),
            *field1,
            capture_native_stored_shape(field2)?,
        ),
        CalleeKind::CallLendingClosure(field0) => internal_models::NativeCalleeKind::CallLendingClosure(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::CallBorrowingClosureOnce(field0) => internal_models::NativeCalleeKind::CallBorrowingClosureOnce(
            field0
                .iter()
                .map(crate::capture_native_type)
                .collect::<Result<_, String>>()?,
        ),
        CalleeKind::CallNativeClosureOnce(field0, field1, field2) => {
            internal_models::NativeCalleeKind::CallNativeClosureOnce(
                field0
                    .iter()
                    .map(crate::capture_native_type)
                    .collect::<Result<_, String>>()?,
                *field1,
                *field2,
            )
        }
    })
}

/// Move admitted CalleeKind facts into the native owner without parsing or retaining a second document.
pub fn restore_native_callee_kind(value: internal_models::NativeCalleeKind) -> Result<CalleeKind, String> {
    Ok(match value {
        internal_models::NativeCalleeKind::ShapeReference(..) => {
            return Err("INCAN-NATIVE-SHAPE-AUTHORITY: native shape reference has no file authority; rebuild the native request".into());
        }
        internal_models::NativeCalleeKind::Planned(field0) => CalleeKind::Planned(field0),
        internal_models::NativeCalleeKind::External(field0) => CalleeKind::External(field0),
        internal_models::NativeCalleeKind::CloneEnum(field0, field1) => CalleeKind::CloneEnum(field0, field1),
        internal_models::NativeCalleeKind::CloneModel(field0, field1) => CalleeKind::CloneModel(field0, field1),
        internal_models::NativeCalleeKind::Instantiated(field0, field1) => CalleeKind::Instantiated(
            field0,
            field1
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::FutureMethod(field0, field1) => CalleeKind::FutureMethod(
            field0,
            field1
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::SpawnGenerator(field0, field1, field2) => {
            CalleeKind::SpawnGenerator(field0, crate::restore_native_list_leaf(field1)?, field2)
        }
        internal_models::NativeCalleeKind::YieldGenerator(field0, field1) => {
            CalleeKind::YieldGenerator(crate::restore_native_list_leaf(field0)?, field1)
        }
        internal_models::NativeCalleeKind::CollectGenerator(field0, field1) => {
            CalleeKind::CollectGenerator(crate::restore_native_list_leaf(field0)?, field1)
        }
        internal_models::NativeCalleeKind::Value(field0) => CalleeKind::Value(restore_native_operand(field0)?),
        internal_models::NativeCalleeKind::ClosureBody(field0, field1) => CalleeKind::ClosureBody(field0, field1),
        internal_models::NativeCalleeKind::SharedCallableBody(field0) => CalleeKind::SharedCallableBody(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::FieldMetadata(field0, field1) => CalleeKind::FieldMetadata(field0, field1),
        internal_models::NativeCalleeKind::ClosureBodyOnce(field0, field1) => {
            CalleeKind::ClosureBodyOnce(field0, field1)
        }
        internal_models::NativeCalleeKind::CallClosure(field0) => CalleeKind::CallClosure(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::CallClosureOnce(field0) => CalleeKind::CallClosureOnce(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::CallBorrowingClosure(field0) => CalleeKind::CallBorrowingClosure(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::CallExclusiveClosure(field0) => CalleeKind::CallExclusiveClosure(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::StaticLoad(field0) => CalleeKind::StaticLoad(field0),
        internal_models::NativeCalleeKind::StaticStore(field0) => CalleeKind::StaticStore(field0),
        internal_models::NativeCalleeKind::StaticForce(field0) => CalleeKind::StaticForce(field0),
        internal_models::NativeCalleeKind::ModuleInitialized(field0) => CalleeKind::ModuleInitialized(field0),
        internal_models::NativeCalleeKind::ModuleComplete(field0) => CalleeKind::ModuleComplete(field0),
        internal_models::NativeCalleeKind::StaticMethod(field0, field1) => CalleeKind::StaticMethod(field0, field1),
        internal_models::NativeCalleeKind::CloneClosure(field0) => CalleeKind::CloneClosure(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::FormatValue(field0, field1) => {
            CalleeKind::FormatValue(crate::restore_native_type(field0)?, field1)
        }
        internal_models::NativeCalleeKind::InstallPanicHook(field0) => CalleeKind::InstallPanicHook(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::Foreign(field0) => {
            CalleeKind::Foreign(restore_native_foreign_function(field0)?)
        }
        internal_models::NativeCalleeKind::LinkedStaticMethod(field0, field1) => {
            CalleeKind::LinkedStaticMethod(field0, field1)
        }
        internal_models::NativeCalleeKind::ShapeMetadata(field0, field1, field2) => {
            CalleeKind::ShapeMetadata(field0, field1, restore_native_stored_shape(field2)?.into())
        }
        internal_models::NativeCalleeKind::CallLendingClosure(field0) => CalleeKind::CallLendingClosure(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::CallBorrowingClosureOnce(field0) => CalleeKind::CallBorrowingClosureOnce(
            field0
                .into_iter()
                .map(crate::restore_native_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCalleeKind::CallNativeClosureOnce(field0, field1, field2) => {
            CalleeKind::CallNativeClosureOnce(
                field0
                    .into_iter()
                    .map(crate::restore_native_type)
                    .collect::<Result<_, String>>()?,
                field1,
                field2,
            )
        }
    })
}

/// Borrow each ForeignFunction fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_foreign_function(
    value: &ForeignFunction,
) -> Result<internal_models::NativeForeignFunction, String> {
    let ForeignFunction {
        name,
        symbol,
        library,
        parameters,
        return_type,
        clove,
        configuration,
        framework,
    } = value;
    Ok(internal_models::NativeForeignFunction {
        name: name.clone(),
        symbol: symbol.clone(),
        library: library.clone(),
        parameters: parameters
            .iter()
            .map(crate::capture_native_type)
            .collect::<Result<_, String>>()?,
        return_type: crate::capture_native_type(return_type)?,
        clove: clove.clone(),
        configuration: configuration.clone(),
        framework: *framework,
    })
}

/// Move admitted ForeignFunction facts into the native owner without parsing or retaining a second document.
pub fn restore_native_foreign_function(
    value: internal_models::NativeForeignFunction,
) -> Result<ForeignFunction, String> {
    Ok(ForeignFunction {
        name: value.name,
        symbol: value.symbol,
        library: value.library,
        parameters: value
            .parameters
            .into_iter()
            .map(crate::restore_native_type)
            .collect::<Result<_, String>>()?,
        return_type: crate::restore_native_type(value.return_type)?,
        clove: value.clove,
        configuration: value.configuration,
        framework: value.framework,
    })
}

/// Borrow each Terminator fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_terminator(value: &Terminator) -> Result<internal_models::NativeTerminator, String> {
    capture_native_terminator_with_callees(value, &mut capture_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn capture_native_terminator_with_callees(
    value: &Terminator,
    callees: &mut impl FnMut(&crate::body::Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeTerminator, String> {
    let Terminator { kind, span } = value;
    Ok(internal_models::NativeTerminator {
        kind: capture_native_terminator_kind_with_callees(kind, callees)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted Terminator facts into the native owner without parsing or retaining a second document.
pub fn restore_native_terminator(value: internal_models::NativeTerminator) -> Result<Terminator, String> {
    restore_native_terminator_with_callees(value, &mut restore_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn restore_native_terminator_with_callees(
    value: internal_models::NativeTerminator,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<crate::body::Callee, String>,
) -> Result<Terminator, String> {
    Ok(Terminator {
        kind: restore_native_terminator_kind_with_callees(value.kind, callees)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each TerminatorKind fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_terminator_kind(value: &TerminatorKind) -> Result<internal_models::NativeTerminatorKind, String> {
    capture_native_terminator_kind_with_callees(value, &mut capture_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn capture_native_terminator_kind_with_callees(
    value: &TerminatorKind,
    callees: &mut impl FnMut(&crate::body::Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeTerminatorKind, String> {
    Ok(match value {
        TerminatorKind::Goto(field0) => internal_models::NativeTerminatorKind::Goto(*field0),
        TerminatorKind::SwitchBool(field0, field1, field2) => {
            internal_models::NativeTerminatorKind::SwitchBool(capture_native_operand(field0)?, *field1, *field2)
        }
        TerminatorKind::Call(field0, field1, field2, field3, field4) => internal_models::NativeTerminatorKind::Call(
            callees(field0)?,
            field1
                .iter()
                .map(capture_native_operand)
                .collect::<Result<_, String>>()?,
            capture_native_place(field2)?,
            *field3,
            capture_native_unwind(field4)?,
        ),
        TerminatorKind::Drop(field0, field1, field2) => internal_models::NativeTerminatorKind::Drop(
            capture_native_place(field0)?,
            *field1,
            capture_native_unwind(field2)?,
        ),
        TerminatorKind::AssertOverflow(field0, field1, field2, field3, field4, field5) => {
            internal_models::NativeTerminatorKind::AssertOverflow(
                capture_native_operand(field0)?,
                capture_native_binary_op(field1)?,
                capture_native_operand(field2)?,
                capture_native_operand(field3)?,
                *field4,
                capture_native_unwind(field5)?,
            )
        }
        TerminatorKind::Await(field0, field1, field2, field3, field4, field5) => {
            internal_models::NativeTerminatorKind::Await(
                capture_native_place(field0)?,
                capture_native_place(field1)?,
                *field2,
                *field3,
                capture_native_unwind(field4)?,
                capture_native_unwind(field5)?,
            )
        }
        TerminatorKind::CoroutineDrop => internal_models::NativeTerminatorKind::CoroutineDrop,
        TerminatorKind::Return => internal_models::NativeTerminatorKind::Return,
        TerminatorKind::Unreachable => internal_models::NativeTerminatorKind::Unreachable,
        TerminatorKind::UnwindResume => internal_models::NativeTerminatorKind::UnwindResume,
    })
}

/// Move admitted TerminatorKind facts into the native owner without parsing or retaining a second document.
pub fn restore_native_terminator_kind(value: internal_models::NativeTerminatorKind) -> Result<TerminatorKind, String> {
    restore_native_terminator_kind_with_callees(value, &mut restore_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub(crate) fn restore_native_terminator_kind_with_callees(
    value: internal_models::NativeTerminatorKind,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<crate::body::Callee, String>,
) -> Result<TerminatorKind, String> {
    Ok(match value {
        internal_models::NativeTerminatorKind::Goto(field0) => TerminatorKind::Goto(field0),
        internal_models::NativeTerminatorKind::SwitchBool(field0, field1, field2) => {
            TerminatorKind::SwitchBool(restore_native_operand(field0)?, field1, field2)
        }
        internal_models::NativeTerminatorKind::Call(field0, field1, field2, field3, field4) => TerminatorKind::Call(
            callees(field0)?,
            field1
                .into_iter()
                .map(restore_native_operand)
                .collect::<Result<_, String>>()?,
            restore_native_place(field2)?,
            field3,
            restore_native_unwind(field4)?,
        ),
        internal_models::NativeTerminatorKind::Drop(field0, field1, field2) => {
            TerminatorKind::Drop(restore_native_place(field0)?, field1, restore_native_unwind(field2)?)
        }
        internal_models::NativeTerminatorKind::AssertOverflow(field0, field1, field2, field3, field4, field5) => {
            TerminatorKind::AssertOverflow(
                restore_native_operand(field0)?,
                restore_native_binary_op(field1)?,
                restore_native_operand(field2)?,
                restore_native_operand(field3)?,
                field4,
                restore_native_unwind(field5)?,
            )
        }
        internal_models::NativeTerminatorKind::Await(field0, field1, field2, field3, field4, field5) => {
            TerminatorKind::Await(
                restore_native_place(field0)?,
                restore_native_place(field1)?,
                field2,
                field3,
                restore_native_unwind(field4)?,
                restore_native_unwind(field5)?,
            )
        }
        internal_models::NativeTerminatorKind::CoroutineDrop => TerminatorKind::CoroutineDrop,
        internal_models::NativeTerminatorKind::Return => TerminatorKind::Return,
        internal_models::NativeTerminatorKind::Unreachable => TerminatorKind::Unreachable,
        internal_models::NativeTerminatorKind::UnwindResume => TerminatorKind::UnwindResume,
    })
}

/// Borrow each Unwind fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_unwind(value: &Unwind) -> Result<internal_models::NativeUnwind, String> {
    Ok(match value {
        Unwind::Continue => internal_models::NativeUnwind::Continue,
        Unwind::Cleanup(field0) => internal_models::NativeUnwind::Cleanup(*field0),
        Unwind::Terminate => internal_models::NativeUnwind::Terminate,
    })
}

/// Move admitted Unwind facts into the native owner without parsing or retaining a second document.
pub fn restore_native_unwind(value: internal_models::NativeUnwind) -> Result<Unwind, String> {
    Ok(match value {
        internal_models::NativeUnwind::Continue => Unwind::Continue,
        internal_models::NativeUnwind::Cleanup(field0) => Unwind::Cleanup(field0),
        internal_models::NativeUnwind::Terminate => Unwind::Terminate,
    })
}
