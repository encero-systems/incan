//! A decorator naming a function is applied by calling that function, not through a callable value of its own.

use super::bir;

const SOURCE: &str = r#"
def keep[F](func: F) -> F:
    return func


@keep
def first(value: int) -> int:
    return value


@keep
def second(value: int) -> int:
    return value + 1


def main() -> None:
    println(first(1) + second(2))
"#;

/// Each binding's initializer holds the original callable value, one direct call of `keep` and its result.
#[test]
fn a_named_decorator_is_called_directly() -> Result<(), Box<dyn std::error::Error>> {
    let module = super::borrowed_plans::body_ir_module(SOURCE)?;
    let initializers: Vec<_> = module
        .static_declarations
        .iter()
        .filter_map(|declaration| match &declaration.initial {
            bir::StaticInitializer::Computed(body) => Some(body.as_ref()),
            _ => None,
        })
        .collect();
    assert_eq!(initializers.len(), 2);
    for initializer in initializers {
        let calls: Vec<_> = initializer
            .block
            .stmts
            .iter()
            .filter_map(|statement| match &statement.kind {
                bir::StatementKind::Call { callee, .. } => Some(callee),
                _ => None,
            })
            .collect();
        assert!(
            matches!(
                calls.as_slice(),
                [bir::Callee::Function(bir::CallableTarget::Named(target))] if target.name == "keep"
            ),
            "{calls:?}"
        );
        assert_eq!(initializer.locals.len(), 3, "{:?}", initializer.locals);
        assert_eq!(initializer.scopes.len(), 1);
    }
    Ok(())
}
