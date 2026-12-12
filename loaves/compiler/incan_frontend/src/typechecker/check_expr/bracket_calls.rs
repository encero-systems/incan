//! Bind an authored bracket call before interpreting its bracket operands.

use super::calls::ResolvedCallSite;
use super::{
    CallArg, CompileError, Expr, MutArgumentCallee, ResolvedType, Span, Spanned, SymbolKind, Type, TypeChecker,
    TypeInfo, errors,
};

impl TypeChecker {
    /// Select the call by the declaration or value bound to the written head. An indexed call enters the same
    /// checker as a parenthesized index call and records the subscript's ordinary expression type.
    pub(super) fn check_bracketed_call(
        &mut self,
        callee: &Spanned<Expr>,
        types: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
        expected: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        let (subscript, head) = callee.bracket_callee()?;
        let call = ResolvedCallSite {
            callee_span: Some(head.span),
            type_args: types,
            args,
            span,
            expected_return_ty: expected,
        };
        let ty = match &head.node {
            Expr::Ident(name) => self.check_bracket_name(name, head, subscript, call),
            Expr::Field(receiver, member) => {
                let ty = self.check_bracket_member_call(receiver, member, subscript, call);
                if self.type_info.expr_type(subscript.span).is_none() {
                    self.record_mut_arguments(
                        MutArgumentCallee::Method {
                            receiver,
                            method: member,
                        },
                        span,
                        args,
                    );
                }
                ty
            }
            _ => self.check_indexed_call(subscript, call),
        };
        Some(ty)
    }

    /// Use the lexical binding before considering the bracket syntax. In particular a local value can shadow a
    /// generic declaration, and a missing name retains the ordinary lookup diagnostic.
    fn check_bracket_name(
        &mut self,
        name: &str,
        head: &Spanned<Expr>,
        subscript: &Spanned<Expr>,
        call: ResolvedCallSite<'_>,
    ) -> ResolvedType {
        let binding = self.lookup_symbol(name);
        let decorated = binding.and_then(|symbol| {
            self.type_info
                .declarations
                .decorated_function_bindings_by_span
                .get(&symbol.span)
        });
        if let Some(declaration) = decorated {
            let nongeneric = declaration.type_params.is_empty();
            if nongeneric || call.type_args.is_empty() {
                return self.refuse_expression_as_type_argument(name, nongeneric, subscript.span, call);
            }
        } else {
            match binding.map(|symbol| &symbol.kind) {
                Some(
                    SymbolKind::Variable(_) | SymbolKind::Static(_) | SymbolKind::Field(_) | SymbolKind::Property(_),
                ) => {
                    return self.check_indexed_call(subscript, call);
                }
                Some(kind) if call.type_args.is_empty() => {
                    let nongeneric = Self::bracket_target_is_nongeneric(kind);
                    return self.refuse_expression_as_type_argument(name, nongeneric, subscript.span, call);
                }
                None if incan_lang::lang::builtins::from_str(name).is_none()
                    && incan_lang::lang::surface::constructors::from_str(name).is_none() =>
                {
                    return self.check_indexed_call(subscript, call);
                }
                _ => {}
            }
        }
        if call.type_args.is_empty() {
            self.errors
                .push(errors::explicit_call_site_type_args_not_supported(subscript.span));
            self.check_call_args(call.args);
            return ResolvedType::Unknown;
        }
        let ty = self.check_call_with_expected(head, call.type_args, call.args, call.span, call.expected_return_ty);
        self.record_mut_arguments(MutArgumentCallee::Function(head), call.span, call.args);
        ty
    }

    /// Check the ordinary call of a subscripted value. The index is checked as an operand before the value arguments.
    pub(super) fn check_indexed_call(&mut self, subscript: &Spanned<Expr>, call: ResolvedCallSite<'_>) -> ResolvedType {
        let ty = self.check_call_with_expected(subscript, &[], call.args, call.span, call.expected_return_ty);
        self.record_mut_arguments(MutArgumentCallee::Function(subscript), call.span, call.args);
        ty
    }

    /// Whether the selected declaration owns a fixed nongeneric call surface.
    pub(super) fn bracket_target_is_nongeneric(kind: &SymbolKind) -> bool {
        match kind {
            SymbolKind::Function(info) => info.type_params.is_empty(),
            SymbolKind::FunctionOverloads(overloads) => {
                overloads.iter().all(|overload| overload.info.type_params.is_empty())
            }
            SymbolKind::Type(TypeInfo::Class(info)) => info.type_params.is_empty(),
            SymbolKind::Type(TypeInfo::Model(info)) => info.type_params.is_empty(),
            SymbolKind::Type(TypeInfo::Newtype(info)) => info.type_params.is_empty(),
            SymbolKind::Type(TypeInfo::Enum(info)) => info.type_params.is_empty(),
            SymbolKind::Type(_) => true,
            _ => false,
        }
    }

    /// A declaration takes types in its brackets. For a declaration without type parameters, retain the established
    /// explicit argument diagnostic even if the authored operand was exclusively a value expression.
    pub(super) fn refuse_expression_as_type_argument(
        &mut self,
        name: &str,
        nongeneric: bool,
        subscript_span: Span,
        call: ResolvedCallSite<'_>,
    ) -> ResolvedType {
        let error = if nongeneric {
            errors::explicit_type_arg_arity(name, &[], &[], subscript_span)
        } else {
            CompileError::type_error(
                format!("Expected type arguments in brackets on '{name}'"),
                subscript_span,
            )
        };
        self.errors.push(error);
        self.check_call_args(call.args);
        ResolvedType::Unknown
    }
}

#[cfg(test)]
mod tests {
    use crate::{ast::Program, typechecker::TypeChecker};

    /// Keep diagnostic assertions on the same parsed source and checked facts as normal input.
    fn parse(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
    }

    /// The lexical binding selects the reading, and a type alias remains valid as an explicit type.
    #[test]
    fn lexical_binding_selects_the_brackets() -> Result<(), Box<dyn std::error::Error>> {
        let source = r#"
type slot = int

def select[T](value: T) -> T:
    return value

def three() -> int:
    return 3

def run() -> int:
    explicit = select[slot](3)
    let select: list[Callable[() -> int]] = [three]
    slot = 0
    return explicit + select[slot]()
"#;
        let directory = tempfile::tempdir()?;
        let mut checker = TypeChecker::new();
        checker.set_loaves(crate::typechecker::diagnostic_test_support::callable_prelude(
            directory.path(),
        )?);
        checker
            .check_test_program(&parse(source)?)
            .map_err(|errors| format!("{errors:?}"))?;
        Ok(())
    }

    /// A declaration, a nonindexable value, and an unknown name retain their own refusals.
    #[test]
    fn the_selected_reading_owns_the_diagnostic() -> Result<(), Box<dyn std::error::Error>> {
        for (call, expected) in [
            ("plain[int]()", "'plain' takes no type arguments"),
            ("plain[1 + 1]()", "'plain' takes no type arguments"),
            ("value[0]()", "Type 'int' is not indexable"),
            ("missing[0]()", "missing"),
        ] {
            let source =
                format!("def plain() -> int:\n    return 3\n\ndef run(value: int) -> int:\n    return {call}\n");
            let errors = TypeChecker::new()
                .check_test_program(&parse(&source)?)
                .err()
                .ok_or_else(|| format!("{call} passed checking"))?;
            assert_eq!(errors.len(), 1, "{call}: {errors:?}");
            let diagnostic = errors.first().ok_or("missing diagnostic")?;
            assert!(diagnostic.message.contains(expected), "{call}: {diagnostic:?}");
        }
        Ok(())
    }
}
