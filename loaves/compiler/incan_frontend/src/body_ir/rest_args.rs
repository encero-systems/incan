//! Bind every rest call through the checked slot planner, including omitted ordinary defaults.

use super::args::DeclaredSlot;
use super::{BodyBuilder, IncanCallableParamKind, ast, bir};

impl BodyBuilder<'_, '_> {
    /// Freeze written arguments once, then retain defaults and materialize each declared rest collection.
    /// The general binder owns slot selection for every element type and parameter role. In particular, omitted
    /// ordinary slots remain defaulted rather than becoming an incomplete binding on a scalar-only route.
    pub(super) fn bind_rest_args(
        &mut self,
        callee: &str,
        parameters: &[DeclaredSlot],
        arguments: &[ast::CallArg],
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Result<(Vec<bir::ArgumentElement>, bir::ArgumentBinding), String> {
        if parameters
            .iter()
            .filter(|parameter| parameter.kind != IncanCallableParamKind::Normal)
            .any(|parameter| parameter.is_mut || self.leaves_type_open(&parameter.ty))
        {
            return Err(format!("{callee}: rest call with an unretained concrete pack element"));
        }
        self.bind_general_rest_args(callee, parameters, arguments, scope, out)
    }
}
