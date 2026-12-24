//! Source rest packs own their collected values; named parameters carry explicit input ownership contracts.

use super::{ResolvedType, Span, TypeChecker};

impl TypeChecker {
    /// Reject a rest element that describes an input loan/mode rather than a value to collect. Source declarations
    /// and imported/held call signatures share this admission rule, including calls that supply an empty pack.
    pub(in crate::typechecker) fn refuse_rest_input_ownership(&mut self, ty: &ResolvedType, span: Span) {
        if matches!(ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_))
            || self.explicit_ownership_value_type_ref(ty).is_some()
        {
            self.errors.push(crate::diagnostics::CompileError::type_error(
                format!("A rest parameter collects values, not the input ownership mode '{}'", self.diagnostic_type(ty)),
                span,
            ).with_hint("Write *values: T or **values: T for a fresh owned pack; use a named Borrowed[list[T]] or Borrowed[dict[str, T]] parameter to lend an existing collection."));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ResolvedType, TypeChecker};
    use crate::symbols::CallableParam;

    /// The same rule refuses source declarations and an already-published callable signature with no arguments.
    #[test]
    fn rest_packs_require_value_elements() -> Result<(), Box<dyn std::error::Error>> {
        for kind in ["*", "**"] {
            for mode in ["Borrowed", "BorrowedMut", "Owned"] {
                let source = format!("def observe({kind}values: {mode}[int]) -> None:\n    pass\n");
                let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
                let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
                let errors = TypeChecker::new()
                    .check_test_program(&program)
                    .err()
                    .ok_or("ownership rest accepted")?;
                assert!(
                    errors
                        .iter()
                        .any(|error| error.message.contains("rest parameter collects values")
                            && !error.hints().is_empty()),
                    "{kind} {mode}: {errors:?}"
                );
            }
        }
        let mut parameter = CallableParam::positional(ResolvedType::Ref(Box::new(ResolvedType::Int)));
        parameter.kind = crate::ast::ParamKind::RestPositional;
        let mut checker = TypeChecker::new();
        checker.validate_callable_arg_bindings(
            "imported",
            &[parameter],
            &[],
            &[],
            &mut Default::default(),
            Default::default(),
        );
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.message.contains("rest parameter collects values"))
        );
        Ok(())
    }
}
