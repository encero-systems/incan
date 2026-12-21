//! Emit one native call from its declaration, so the frame's roster entry and the emitted call are one value.

use incan_mir_plan_native::{ExternalFunction, SourceSpan};

/// A native call lowering selected. The caller supplies only its operands and destination: the target and its ABI come
/// from the declaration, which enters the frame's roster when the call is emitted.
pub(crate) struct ClaimedCall {
    declaration: ExternalFunction,
}

impl ClaimedCall {
    /// Call `declaration` from an owner whose body has no frame builder and whose header already holds it.
    pub(crate) fn of(declaration: &ExternalFunction) -> Self {
        Self {
            declaration: declaration.clone(),
        }
    }

    /// The declared parameters, for a caller that prepares each operand in its declared carrier.
    pub(crate) fn parameters(&self) -> &[incan_mir_plan_native::PlanType] {
        &self.declaration.parameters
    }

    /// The native result this call returns, for a caller that prepares its destination first.
    pub(crate) fn result(&self) -> &incan_mir_plan_native::PlanType {
        &self.declaration.return_type
    }

    /// Terminate the block with this call into a fresh `destination` and record returned text in the drop ledger.
    pub(crate) fn emit(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &SourceSpan,
    ) -> Result<(), String> {
        let owned = self.declaration.return_type == incan_mir_plan_native::PlanType::String;
        let local = destination.local;
        self.terminate(builder, arguments, destination, span)?;
        if owned {
            builder.owned.push(local);
        }
        Ok(())
    }

    /// Terminate the block with this call into a fresh `destination` and record any returned owner (a model, enum,
    /// text, owned collection or tuple holding one) in the drop ledger until the caller consumes it.
    pub(crate) fn emit_owning(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &SourceSpan,
    ) -> Result<(), String> {
        use incan_mir_plan_native::PlanType;
        let result = &self.declaration.return_type;
        let owned = matches!(result, PlanType::Model(..) | PlanType::Enum(..) | PlanType::String)
            || crate::collections::is_owned_collection(result)
            || crate::tuples::tuple_has_owners(result);
        let local = destination.local;
        self.terminate(builder, arguments, destination, span)?;
        if owned {
            builder.owned.push(local);
        }
        Ok(())
    }

    /// Terminate the block with this call into `destination` without a drop ledger entry: the caller, or the cursor
    /// the result feeds, owns what it returns.
    pub(crate) fn emit_unowned(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &SourceSpan,
    ) -> Result<(), String> {
        self.terminate(builder, arguments, destination, span)
    }

    /// Retain this call's declaration in the frame's roster and lend its callee to a body the caller assembles
    /// itself: a synthesized helper or a raw block whose terminator the caller builds.
    pub(crate) fn callee(self, builder: &mut crate::frame::Builder) -> incan_mir_plan_native::CalleeKind {
        let callee = crate::frame::declared_callee(&self.declaration);
        builder.externals.push(self.declaration);
        callee
    }

    /// Deliver this call's result into `destination` as a checked call result: an owned result is materialized in its
    /// declared carrier, converted at the value boundary and replaces the destination's previous owner.
    pub(crate) fn emit_result(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &SourceSpan,
    ) -> Result<(), String> {
        let result = self.declaration.return_type.clone();
        crate::callable_calls::deliver_callable_result(builder, destination, result, span, |builder, place| {
            self.terminate(builder, arguments, place, span)
        })
    }

    /// The call terminator for a synthetic owner whose body is assembled block by block, without a frame builder.
    /// The owner's header already holds the declaration, so only the terminator is returned.
    pub(crate) fn terminator(
        self,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        target: i64,
        unwind: incan_mir_plan_native::Unwind,
        span: &SourceSpan,
    ) -> Result<incan_mir_plan_native::TerminatorKind, String> {
        self.admit(&arguments)?;
        let callee = incan_mir_plan_native::Callee {
            kind: crate::frame::declared_callee(&self.declaration),
            span: span.clone(),
        };
        Ok(incan_mir_plan_native::TerminatorKind::Call(
            callee,
            arguments,
            destination,
            target,
            unwind,
        ))
    }

    /// Terminate the block with this call and retain its declaration in the frame's roster: the one place lowering
    /// emits a native call.
    fn terminate(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &SourceSpan,
    ) -> Result<(), String> {
        self.admit(&arguments)?;
        let callee = crate::frame::declared_callee(&self.declaration);
        builder.externals.push(self.declaration);
        crate::frame::terminate_call(builder, callee, arguments, destination, span);
        Ok(())
    }

    /// The operand count must match the declared parameters.
    fn admit(&self, arguments: &[incan_mir_plan_native::Operand]) -> Result<(), String> {
        if arguments.len() != self.declaration.parameters.len() {
            return Err(format!(
                "native call `{}` declares {} operands but was given {}",
                self.declaration.path,
                self.declaration.parameters.len(),
                arguments.len()
            ));
        }
        Ok(())
    }
}

impl crate::frame::Builder {
    /// Take the native call this lowering selected, attributed to the operation at `span`.
    pub(crate) fn claim_declared(
        &self,
        declaration: ExternalFunction,
        span: &SourceSpan,
    ) -> Result<ClaimedCall, String> {
        Ok(ClaimedCall {
            declaration: ExternalFunction {
                span: span.clone(),
                ..declaration
            },
        })
    }
}
