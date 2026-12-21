//! Native program and test entry wrappers declared independently of their checked evaluator bodies.

use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, Function, Local, PlanType, SourceSpan, TerminatorKind, Unwind, block, place,
};

use crate::frame::read_place;

/// A checked integer evaluator's process entry wrapper. Its result is program metadata, so the wrapper returns unit.
#[derive(serde::Serialize, serde::Deserialize)]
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
            injected_call: None,
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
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

/// Run a declared coroutine constructor using the executor ABI selected by its checked output.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct AsyncRunner {
    name: String,
    constructor: String,
    external: ExternalFunction,
}

impl AsyncRunner {
    /// Pair an entry owner with its independent future constructor and checked executor declaration.
    pub(crate) fn new(name: String, constructor: String, external: ExternalFunction) -> Self {
        Self {
            name,
            constructor,
            external,
        }
    }

    /// Lend the executor declaration before either the runner or the checked evaluator opens.
    pub(crate) fn external(&self) -> &ExternalFunction {
        &self.external
    }

    /// Lend the runner's ordinary result ABI and its checked declaration location.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &[],
            yield_parameter: None,
            return_type: &self.external.return_type,
            span: &self.external.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Emit the two calls under the retained executor ABI without reading the coroutine body.
    pub(crate) fn lower(self) -> Result<Function, String> {
        let Self {
            name,
            constructor,
            external,
        } = self;
        let issued = crate::operation_cursor::OperationCursor::from_header(std::slice::from_ref(&external))?;
        let run = issued.claim_header(&external, &external.span)?.terminator(
            vec![read_place(place(1, &external.span), true, &external.span)],
            place(0, &external.span),
            2,
            Unwind::Continue,
            &external.span,
        )?;
        let ExternalFunction {
            parameters,
            return_type,
            span,
            ..
        } = external;
        let call = |kind, operands, destination, target| {
            TerminatorKind::Call(
                Callee {
                    kind,
                    span: span.clone(),
                },
                operands,
                place(destination, &span),
                target,
                Unwind::Continue,
            )
        };
        let blocks = vec![
            block(
                Vec::new(),
                call(CalleeKind::Planned(constructor), Vec::new(), 1, 1),
                &span,
            ),
            block(Vec::new(), run, &span),
            block(Vec::new(), TerminatorKind::Return, &span),
        ];
        let locals = std::iter::once(return_type.clone())
            .chain(parameters)
            .map(|ty| Local { ty, span: span.clone() })
            .collect();
        Ok(Function::new(name, Vec::new(), return_type, locals, blocks, span))
    }
}
