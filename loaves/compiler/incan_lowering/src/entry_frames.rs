//! Native program and test entry wrappers declared independently of their checked evaluator bodies.

use incan_mir_plan_native::{
    Callee, CalleeKind, Function, Local, PlanType, SourceSpan, TerminatorKind, Unwind, block, place,
};

/// A checked integer evaluator's process entry wrapper. Its result is program metadata, so the wrapper returns unit.
#[derive(serde::Serialize)]
pub(crate) struct IntegerEntry {
    name: String,
    evaluator: String,
    span: SourceSpan,
}

impl IntegerEntry {
    /// Reserve the process entry symbol and its evaluator under the checked source location.
    pub(crate) fn new(name: String, evaluator: String, span: SourceSpan) -> Self {
        Self { name, evaluator, span }
    }

    /// Lend the wrapper ABI before either the wrapper or its evaluator is asked for.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &[],
            yield_parameter: None,
            return_type: &PlanType::Unit,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            generator_spawn: None,
            future_callee: None,
        }
    }

    /// Emit the wrapper from its declaration without opening its checked evaluator.
    pub(crate) fn lower(self) -> Function {
        let Self { name, evaluator, span } = self;
        let call = TerminatorKind::Call(
            Callee {
                kind: CalleeKind::Planned(evaluator),
                span: span.clone(),
            },
            Vec::new(),
            place(1, &span),
            1,
            Unwind::Continue,
        );
        Function::new(
            name,
            Vec::new(),
            PlanType::Unit,
            vec![
                Local {
                    ty: PlanType::Unit,
                    span: span.clone(),
                },
                Local {
                    ty: PlanType::Int,
                    span: span.clone(),
                },
            ],
            vec![
                block(Vec::new(), call, &span),
                block(Vec::new(), TerminatorKind::Return, &span),
            ],
            span,
        )
    }
}
