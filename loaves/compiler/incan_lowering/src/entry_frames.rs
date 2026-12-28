//! Native program and test entry wrappers declared independently of their checked evaluator bodies.

use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, Function, Local, PlanType, SourceSpan, TerminatorKind, Unwind, block, place,
};

use crate::frame::read_place;
use crate::native_calls::ClaimedCall;

/// A checked integer evaluator's process wrapper, finishing only after its ordinary return cleanup.
pub(crate) struct IntegerEntry {
    name: String,
    evaluator: String,
    external: ExternalFunction,
}

/// Whether a checked output selects an integer process status, directly or through a Result success.
pub(crate) fn integer_output(output: &PlanType, intrinsics: &[incan_mir_plan_native::EnumDeclaration]) -> bool {
    if *output == PlanType::Int {
        return true;
    }
    let PlanType::Enum(owner, _) = output else {
        return false;
    };
    let position = incan_mir_plan_native::carrier_position(*owner);
    usize::try_from(position).ok().and_then(|slot| intrinsics.get(slot)).is_some_and(|declaration| {
        declaration.carrier == incan_mir_plan_native::Carrier::Result
            && matches!(declaration.variants.as_slice(), [success, _] if success.fields.as_slice() == [PlanType::Int])
    })
}

impl IntegerEntry {
    /// Reserve the process symbol and the canonical runtime finisher under the checked result ABI.
    pub(crate) fn new(name: String, evaluator: String, output: PlanType, span: SourceSpan) -> Self {
        Self {
            name,
            evaluator,
            external: ExternalFunction {
                loan_contract: Default::default(),
                path: "incan_native_runtime::finish_integer_entry".into(),
                type_arguments: vec![output.clone()],
                parameters: vec![output],
                return_type: PlanType::Unit,
                span,
            },
        }
    }

    /// Lend the same declaration the wrapper calls so native dependency admission sees its finisher.
    pub(crate) fn external(&self) -> &ExternalFunction {
        &self.external
    }

    /// Evaluate once, then move the returned value into the runtime after the evaluator's owners were released.
    pub(crate) fn lower(self) -> Result<Function, String> {
        let Self {
            name,
            evaluator,
            external,
        } = self;
        let span = external.span.clone();
        let finish = ClaimedCall::of(&external).terminator(
            vec![read_place(place(1, &span), true, &span)],
            place(0, &span),
            2,
            Unwind::Continue,
            &span,
        )?;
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
        Ok(Function::new(
            name,
            Vec::new(),
            PlanType::Unit,
            vec![
                Local {
                    ty: PlanType::Unit,
                    span: span.clone(),
                },
                Local {
                    ty: external.parameters[0].clone(),
                    span: span.clone(),
                },
            ],
            vec![
                block(Vec::new(), call, &span),
                block(Vec::new(), finish, &span),
                block(Vec::new(), TerminatorKind::Return, &span),
            ],
            span,
        ))
    }
}

/// Run a declared coroutine constructor using the executor ABI selected by its checked output.
#[derive(serde::Serialize)]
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
            native_effects: &[],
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
        let run = ClaimedCall::of(&external).terminator(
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
