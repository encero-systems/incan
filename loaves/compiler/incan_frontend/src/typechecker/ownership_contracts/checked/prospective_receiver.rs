//! Checked receiver input evidence for prospective source flow.

use super::super::{InputCall, InputCallKind};
use super::TypeChecker;
use crate::ast::{Receiver, Span};

impl TypeChecker {
    /// Retain a selected generated or builtin zero-argument member's receiver for prospective graph analysis.
    pub(in crate::typechecker) fn record_prospective_receiver_input_call(&mut self, span: Span, access: Receiver) {
        let Some(owner) = self.current_body_identity().cloned() else {
            return;
        };
        let Some(callee) = self.type_info.resolved_identity(span).cloned() else {
            return;
        };
        self.type_info.protocols.explicit_input_calls.insert(
            span,
            InputCall {
                site: span,
                kind: InputCallKind::Ordinary,
                prospective_only: true,
                owner: Some(owner),
                callee,
                parameters: Vec::new(),
                receiver: Some(access),
                generic_result_source: None,
            },
        );
    }
}
