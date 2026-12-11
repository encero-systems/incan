//! The native declaration of a lifted checked closure evaluator.

use incan_mir_plan_native::{BasicBlock, Callee, Function, Local, Parameter, PlanType, SourceSpan};
use incan_semantics_core::HirSourceSpan;
use internal_models_native::namespace_nominal_records::ClosureFrameFacts;

use crate::OrdinaryFrameSignature;
use crate::checked_values::indexed_location;
use crate::closure_constructor::ClosureConstructor;
use crate::closure_lifting::lifted_closure_name;
use crate::closures::{BorrowedCallableForwarder, callable_signature, closure_arguments};
use crate::helper_sites::HelperSite;
use crate::layout_types::shared_receiver_type;
use crate::partial_callables::with_supplied_flags;
use crate::shared_callables::scalar_capture;
use crate::statements::is_owned_callable;

/// A checked helper header whose executable is produced with its enclosing frame.
pub(crate) enum LiftedDeclaration {
    Evaluator(ClosureEvaluator),
    Constructor(ClosureConstructor),
    BorrowedArgument(BorrowedCallableForwarder),
}

impl LiftedDeclaration {
    /// Declare the evaluator and any boxed constructor in emission order, together with the binding's final carrier.
    pub(crate) fn for_site(
        owner: &str,
        locals: &[PlanType],
        site: &ClosureFrameFacts,
        pointer_storage: bool,
        file: &str,
        line_starts: &[i64],
        native_effects: Vec<Callee>,
    ) -> Result<(Vec<Self>, PlanType), String> {
        let carrier = |position: usize| {
            locals
                .get(position + 1)
                .ok_or("checked closure site has no local carrier")
        };
        let target = carrier(site.destination)?;
        let captures = site
            .captures
            .iter()
            .enumerate()
            .map(|(ordinal, &position)| {
                let storage = carrier(position)?;
                if site.shared_text.binary_search(&ordinal).is_ok() {
                    if *storage != PlanType::String || site.requires_owned_environment() {
                        return Err("checked closure site has an unresolved shared text carrier".into());
                    }
                    shared_receiver_type(storage.clone())
                } else if scalar_capture(storage) {
                    Ok(storage.clone())
                } else {
                    Err("checked closure site has an unresolved capture carrier".into())
                }
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut signature = callable_signature(target)?;
        if site.defaults.contains(&true) {
            if captures.is_empty() {
                return Err("unsupported Body IR partial without presets".into());
            }
            signature = with_supplied_flags(&signature, &site.defaults)?;
        }
        let name = lifted_closure_name(owner, &HelperSite::closure_suffix(&site.branches, site.statement));
        let span = indexed_location(line_starts, &HirSourceSpan::new(site.start, site.start), file);
        let mut evaluator = ClosureEvaluator::checked(&name, &captures, &signature, &site.defaults, &span)?;
        evaluator.native_effects = native_effects;
        let mut declarations = vec![Self::Evaluator(evaluator)];
        let carrier = if !captures.is_empty() || is_owned_callable(target) {
            closure_arguments(&signature)?;
            let constructor = ClosureConstructor::new(
                &format!("{name}_new"),
                &name,
                &captures,
                &signature,
                site.consumes,
                &span,
                site.send,
                site.sync,
                false,
            );
            let carrier = constructor.signature().return_type.clone();
            declarations.push(Self::Constructor(constructor));
            carrier
        } else if pointer_storage {
            PlanType::FunctionPointer(signature)
        } else {
            PlanType::FunctionItem(name, signature)
        };
        Ok((declarations, carrier))
    }

    /// Lend the helper's declaration even if its owner has not granted executable access.
    pub(crate) fn signature(&self) -> OrdinaryFrameSignature<'_> {
        match self {
            Self::Evaluator(value) => value.signature(),
            Self::Constructor(value) => value.signature(),
            Self::BorrowedArgument(value) => value.signature(),
        }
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
    ) -> Result<Self, String> {
        let name = format!("__incan_borrowed_callable_{owner}{site}");
        Ok(Self {
            evaluator: BorrowedCallableForwarder::declare(&name, signature, capture.clone(), span)?,
            constructor: ClosureConstructor::new(
                &format!("{name}_new"),
                &name,
                &[capture],
                signature,
                false,
                span,
                false,
                false,
                true,
            ),
        })
    }
}

/// Captures followed by the checked explicit inputs, before the evaluator opens its executable.
pub(crate) struct ClosureEvaluator {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    span: SourceSpan,
    native_effects: Vec<Callee>,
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
            native_effects: Vec::new(),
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
            native_effects: &self.native_effects,
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Publish the selected and lowered evaluator as one native product.
    pub(crate) fn finish(self, locals: Vec<Local>, blocks: Vec<BasicBlock>) -> Function {
        Function::new(self.name, self.parameters, self.result, locals, blocks, self.span)
    }
}
