//! The native declaration of a lifted checked closure evaluator.

use incan_mir_plan_native::{BasicBlock, Function, Local, Parameter, PlanType, SourceSpan};

use crate::OrdinaryFrameSignature;

/// Captures followed by the checked explicit inputs, before the evaluator opens its executable.
pub(crate) struct ClosureEvaluator {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    span: SourceSpan,
}

impl ClosureEvaluator {
    /// Select the evaluator's ABI from the exact capture carriers and the checked supplied-flag layout.
    pub(crate) fn checked(
        name: &str,
        captures: &[PlanType],
        signature: &[PlanType],
        flags: &[bool],
        span: &SourceSpan,
    ) -> Result<Self, String> {
        let supplied = flags.iter().filter(|flag| **flag).count();
        let Some((result, inputs)) = signature.split_last() else {
            return Err("invalid Body IR closure parameter count".into());
        };
        if flags.len() + supplied != inputs.len() {
            return Err("invalid Body IR closure parameter count".into());
        }
        let parameters = captures
            .iter()
            .chain(inputs)
            .enumerate()
            .map(|(index, ty)| Parameter {
                name: format!("__incan_argument_{index}"),
                ty: ty.clone(),
                span: span.clone(),
            })
            .collect();
        Ok(Self {
            name: name.into(),
            parameters,
            result: result.clone(),
            span: span.clone(),
        })
    }

    /// Lend the evaluator's native declaration independently of its checked executable.
    pub(crate) fn signature(&self) -> OrdinaryFrameSignature<'_> {
        OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: &[],
            future_callee: None,
        }
    }

    /// Publish the selected and lowered evaluator as one native product.
    pub(crate) fn finish(self, locals: Vec<Local>, blocks: Vec<BasicBlock>) -> Function {
        Function::new(self.name, self.parameters, self.result, locals, blocks, self.span)
    }
}
