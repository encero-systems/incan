//! Checked reflection consumes declaration identities and parameter presentation without changing semantic types.

use super::{ReflectedDocumentation, TypeChecker};
use crate::ast::{Expr, Span, Spanned};
use crate::symbols::ResolvedType;
use crate::typechecker::signature_reflection::ReflectedType;

/// Canonical callable aliases share their declaration and docs while parameter types retain authored aliases.
#[test]
fn reflected_aliases_keep_checked_parameter_names() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
type Count = int

type Positive = int[gt=0]

def counted(value: Count, target: Type[Count], constrained: Positive) -> int:
    """Return the authored count."""
    return value

renamed = alias counted
"#;
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let mut signatures = Vec::new();
    for (offset, name) in ["counted", "renamed"].into_iter().enumerate() {
        let expression = Spanned::new(
            Expr::Ident(name.into()),
            Span::new(source.len() + offset, source.len() + offset + 1),
        );
        let receiver = checker.check_expr(&expression);
        let ResolvedType::Function(parameters, _) = &receiver else {
            return Err("missing checked callable".into());
        };
        assert_eq!(parameters.len(), 3);
        assert_eq!(parameters[0].ty, ResolvedType::Int);
        let signature = checker
            .reflected_signature(&expression, &receiver)
            .ok_or("missing reflection")?;
        assert_eq!(signature.name.as_deref(), Some("counted"));
        assert!(signature.identity.is_some());
        assert!(matches!(signature.doc, ReflectedDocumentation::Source(_)));
        assert_eq!(signature.parameters.len(), 3);
        for (parameter, expected) in signature.parameters.iter().zip(["Count", "Type[Count]", "Positive"]) {
            assert_eq!(parameter.ty, ReflectedType::Display(expected.into()));
        }
        signatures.push(signature);
    }
    assert_eq!(signatures[0], signatures[1]);
    Ok(())
}
