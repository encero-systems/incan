//! A checked constructor declaration for one lifted closure environment.

use incan_mir_plan_native::{
    Callee, CalleeKind, Function, Local, Operand, OperandKind, Parameter, PlanType, SourceSpan, TerminatorKind, Unwind,
    block as plan_block, place as plan_place,
};

use crate::closures::{borrowed_capture, exclusive_capture, owned_capture};
use crate::plan_indices::plan_index;

/// Exact parameters and native callback of a boxed closure, with no executable blocks or captured operands.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct ClosureConstructor {
    name: String,
    parameters: Vec<Parameter>,
    object_type: PlanType,
    callback: Callee,
}

impl ClosureConstructor {
    /// Declare the zero-capture environment for a statically selected item at an owning value boundary.
    pub(crate) fn for_named_item(
        owner: &str,
        item: &str,
        signature: &[PlanType],
        exclusive: bool,
        span: &SourceSpan,
    ) -> Self {
        let name = named_item_constructor_name(owner, item, exclusive);
        Self::new(&name, item, &[], signature, false, span, false, false, exclusive)
    }

    /// Check the exact zero-capture adapter owned by a lifted evaluator before forwarding its product.
    pub(crate) fn is_named_item(owner: &str, function: &Function) -> bool {
        let [first, _] = function.blocks.as_slice() else {
            return false;
        };
        let TerminatorKind::Call(callback, arguments, ..) = &first.terminator.kind else {
            return false;
        };
        let CalleeKind::ClosureBody(item, 0) = &callback.kind else {
            return false;
        };
        let exclusive = matches!(function.return_type, PlanType::ExclusiveClosure(_));
        function.parameters.is_empty()
            && arguments.is_empty()
            && function.name == named_item_constructor_name(owner, item, exclusive)
    }

    /// Select the call-only lending object before the constructor's native declaration is issued.
    pub(crate) fn retain_lending_result(&mut self, signature: &[PlanType]) {
        self.object_type = PlanType::LendingClosure(signature.to_vec());
    }

    /// Hold the environment without the auto traits a stored view requires, because a captured value has none. A
    /// consumed environment promises none to begin with.
    pub(crate) fn keep_in_thread(&mut self) {
        self.object_type = match &self.object_type {
            PlanType::Closure(signature) => PlanType::BorrowingClosure(signature.clone()),
            PlanType::ExclusiveClosure(signature) => PlanType::LendingClosure(signature.clone()),
            held => held.clone(),
        };
    }

    /// Declare the native object and the lifted evaluator selected by the checked environment.
    #[allow(clippy::too_many_arguments)] // The constructor uses its declared shape and the exact environment role.
    pub fn new(
        name: &str,
        lifted: &str,
        captures: &[PlanType],
        signature: &[PlanType],
        consumes_environment: bool,
        span: &SourceSpan,
        native_send: bool,
        native_sync: bool,
        lending: bool,
    ) -> Self {
        let signature = signature.to_vec();
        let count = plan_index(captures.len());
        let mut object_type = PlanType::Closure(signature.clone());
        let mut kind = CalleeKind::ClosureBody(lifted.to_owned(), count);
        if native_send || native_sync {
            object_type = PlanType::NativeClosure(signature.clone(), native_send, native_sync);
        }
        if lending || captures.iter().any(exclusive_capture) {
            object_type = PlanType::ExclusiveClosure(signature.clone());
        } else if captures.iter().any(borrowed_capture) {
            object_type = PlanType::BorrowingClosure(signature.clone());
        }
        if consumes_environment {
            object_type = PlanType::ClosureOnce(signature);
            kind = CalleeKind::ClosureBodyOnce(lifted.to_owned(), count);
        }
        let parameters = captures
            .iter()
            .enumerate()
            .map(|(index, capture)| Parameter {
                name: format!("__incan_capture_{index}"),
                ty: capture.clone(),
                span: span.clone(),
            })
            .collect();
        Self {
            name: name.into(),
            parameters,
            object_type,
            callback: Callee {
                kind,
                span: span.clone(),
            },
        }
    }

    /// Lend the exact callback effect with its native constructor before lowering the lifted body.
    pub fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.object_type,
            span: &self.callback.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: Some(&self.callback),
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Materialize the environment from its already declared callback and captures.
    pub(crate) fn lower_borrowed(&self) -> Function {
        Self {
            name: self.name.clone(),
            parameters: self.parameters.clone(),
            object_type: self.object_type.clone(),
            callback: self.callback.clone(),
        }
        .lower()
    }

    /// Produce the canonical Plan record for the generated closure constructor.
    pub fn lower(self) -> Function {
        let Self {
            name,
            parameters,
            object_type,
            callback,
        } = self;
        let consumes = matches!(callback.kind, CalleeKind::ClosureBodyOnce(..));
        let span = &callback.span;
        let mut locals = Vec::with_capacity(parameters.len() + 1);
        locals.push(Local {
            ty: object_type.clone(),
            span: span.clone(),
        });
        let mut operands = Vec::with_capacity(parameters.len());
        for (index, parameter) in parameters.iter().enumerate() {
            let capture = &parameter.ty;
            locals.push(Local {
                ty: capture.clone(),
                span: span.clone(),
            });
            let place = plan_place(plan_index(index) + 1, span);
            let kind = if consumes || owned_capture(capture) || exclusive_capture(capture) {
                OperandKind::Move(place)
            } else {
                OperandKind::Copy(place)
            };
            operands.push(Operand {
                kind,
                span: span.clone(),
            });
        }
        let span = span.clone();
        let call = TerminatorKind::Call(callback, operands, plan_place(0, &span), 1, Unwind::Continue);
        let blocks = vec![
            plan_block(Vec::new(), call, &span),
            plan_block(Vec::new(), TerminatorKind::Return, &span),
        ];
        Function::new(name, parameters, object_type, locals, blocks, span)
    }
}

/// Name the constructor from the evaluator, the declared item, and the callable's access.
fn named_item_constructor_name(owner: &str, item: &str, exclusive: bool) -> String {
    let access = if exclusive { "exclusive" } else { "shared" };
    format!("__incan_item_closure_{}_{owner}_{item}_{access}", owner.len())
}
