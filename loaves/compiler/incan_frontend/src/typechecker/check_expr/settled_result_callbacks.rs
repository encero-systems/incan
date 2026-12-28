//! Carry a settled Result channel into the source callback that builds it.

use super::TypeChecker;
use crate::ast::{CallArg, Expr, Spanned};
use crate::symbols::ResolvedType;
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::result_methods::ResultMethodId;

impl TypeChecker {
    /// Fill only open storage parts of an already selected intrinsic Result callback. A peer match arm can settle
    /// the call after its closure has checked; the call, closure signature and literal body must retain that same
    /// channel. Named callables and user-defined methods retain their independently checked signatures.
    pub(in crate::typechecker::check_expr) fn retain_settled_result_callback(
        &mut self,
        value: &Spanned<Expr>,
        settled: &ResolvedType,
    ) {
        let Expr::MethodCall(receiver, _, _, arguments) = &value.node else {
            return;
        };
        let Some(BuiltinMethodId::Result(method)) = self.type_info.resolved_builtin_method_call(value.span) else {
            return;
        };
        let output = match method {
            ResultMethodId::Map => settled.result_ok_type(),
            ResultMethodId::MapErr => settled.result_err_type(),
            ResultMethodId::AndThen | ResultMethodId::OrElse => Some(settled),
            _ => return,
        };
        let (Some(output), [CallArg::Positional(callback)]) = (output, arguments.as_slice()) else {
            return;
        };

        // ---- Result: retain the channel already determined by the enclosing body ----
        let Some(mut checked) = self.body_ir_checked_value_type(value.span).cloned() else {
            return;
        };
        super::fill_open_result_parts(&mut checked, settled, false);
        if !self.types_compatible(&checked, settled) {
            return;
        }
        self.retain_body_ir_value_type(value.span, checked.clone());
        self.record_expr_type(value.span, checked);

        // ---- Descendants: the unchanged receiver channel and transformed callback ----
        // The unchanged receiver channel still belongs to the receiver, including an earlier intrinsic in a chain.
        let receiver_destination = match method {
            ResultMethodId::Map | ResultMethodId::AndThen => settled
                .result_err_type()
                .map(|error| crate::typechecker::helpers::result_ty(ResolvedType::Unknown, error.clone())),
            ResultMethodId::MapErr | ResultMethodId::OrElse => settled
                .result_ok_type()
                .map(|ok| crate::typechecker::helpers::result_ty(ok.clone(), ResolvedType::Unknown)),
            _ => None,
        };
        if let Some(destination) = receiver_destination {
            self.record_settled_branch_values(receiver, &destination);
        }
        self.retain_settled_callback_body(callback, output);
    }

    /// Retain the checked callback's parameters and concrete result leaves while forwarding missing payloads into
    /// its literal body. Transparent parentheses share the callback's settled signature.
    fn retain_settled_callback_body(&mut self, callback: &Spanned<Expr>, output: &ResolvedType) {
        // ---- Context: preserve the callback's checked parameters ----
        if !matches!(callback.node, Expr::Closure(..) | Expr::Paren(_)) {
            return;
        }
        let Some(ResolvedType::Function(parameters, mut returned)) =
            self.body_ir_checked_value_type(callback.span).cloned()
        else {
            return;
        };
        // This output is a Result channel, so an absent value can also be the declared unit channel.
        super::fill_open_result_parts(&mut returned, output, true);
        if !self.types_compatible(&returned, output) {
            return;
        }

        // ---- Publication: the body and signature share the settled output ----
        match &callback.node {
            Expr::Closure(_, body) => self.record_settled_branch_values(body, &returned),
            Expr::Paren(inner) => self.retain_settled_callback_body(inner, output),
            _ => {}
        }
        // Both existing fact maps own their small type metadata; no source or runtime payload is copied.
        let signature = ResolvedType::Function(parameters, returned);
        self.retain_body_ir_value_type(callback.span, signature.clone());
        self.record_expr_type(callback.span, signature);
    }
}
