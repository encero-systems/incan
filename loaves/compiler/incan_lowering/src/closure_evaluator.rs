//! The native declaration of a lifted checked closure evaluator.

use incan_mir_plan_native::{BasicBlock, Function, Local, Parameter, PlanType, SourceSpan};

use crate::OrdinaryFrameSignature;
use crate::callable_values::CallableArgumentMode;
use crate::closure_constructor::ClosureConstructor;
use crate::closures::{BorrowedCallableForwarder, PointerForwarder, closure_arguments};

/// A copied function pointer's exact evaluator and owning constructor.
pub(crate) struct PointerCallableFrame {
    pub(crate) evaluator: PointerForwarder,
    pub(crate) constructor: ClosureConstructor,
}

impl PointerCallableFrame {
    /// Select a forwarding pair only for an exact pointer-to-owned conversion.
    pub(crate) fn owned_conversion<'a>(source: &PlanType, target: &'a PlanType) -> Option<(&'a [PlanType], bool)> {
        let PlanType::FunctionPointer(actual) = source else {
            return None;
        };
        match target {
            PlanType::Closure(signature) if signature == actual => Some((signature, false)),
            PlanType::ExclusiveClosure(signature) if signature == actual => Some((signature, true)),
            _ => None,
        }
    }

    /// Declare the site-bound forwarding pair with the ordinary owned callable ABI.
    pub(crate) fn declare(
        owner: &str,
        site: &str,
        signature: &[PlanType],
        exclusive: bool,
        span: &SourceSpan,
    ) -> Result<Self, String> {
        closure_arguments(signature)?;
        let name = Self::name(owner, site);
        let captures = [PlanType::FunctionPointer(signature.to_vec())];
        let constructor = ClosureConstructor::new(
            &format!("{name}_new"),
            &name,
            &captures,
            signature,
            false,
            span,
            false,
            false,
            exclusive,
        );
        let evaluator = PointerForwarder::declare(name, signature, span)?;
        Ok(Self { evaluator, constructor })
    }

    /// Identify the forwarding pair within the enclosing checked frame.
    fn name(owner: &str, site: &str) -> String {
        format!("__incan_pointer_closure_{owner}{site}")
    }
}

/// A checked argument's forwarding evaluator and call-owned lending envelope.
pub(crate) struct BorrowedArgumentFrame {
    pub(crate) evaluator: BorrowedCallableForwarder,
    pub(crate) constructor: ClosureConstructor,
}

impl BorrowedArgumentFrame {
    /// Bind the forwarding pair to the exact argument site and callable view it lends.
    pub(crate) fn declare(
        owner: &str,
        site: &str,
        capture: PlanType,
        signature: &[PlanType],
        span: &SourceSpan,
        mode: CallableArgumentMode,
    ) -> Result<Self, String> {
        let name = format!("__incan_borrowed_callable_{owner}{site}");
        let evaluator = BorrowedCallableForwarder::declare(&name, signature, capture.clone(), span)?;
        let mut constructor = ClosureConstructor::new(
            &format!("{name}_new"),
            &name,
            &[capture],
            signature,
            false,
            span,
            false,
            false,
            true,
        );
        if mode == CallableArgumentMode::Lending {
            constructor.retain_lending_result(signature);
        }
        Ok(Self { evaluator, constructor })
    }
}

/// Captures followed by the checked explicit inputs, before the evaluator opens its executable.
#[derive(serde::Serialize, serde::Deserialize)]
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
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Publish the selected and lowered evaluator as one native product.
    pub(crate) fn finish(self, locals: Vec<Local>, blocks: Vec<BasicBlock>) -> Function {
        Function::new(self.name, self.parameters, self.result, locals, blocks, self.span)
    }
}
