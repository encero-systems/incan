//! Retained call targets for checked function values.

/// The same checked target kind invokes a local, a module static, a closure, an alias, and an indexed function value.
#[test]
fn function_values_select_an_indirect_call_target() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def three() -> int:
    return 3

static MAKE: Callable[() -> int] = three
static HOLD: Callable[(int) -> int] = (value) => value

model Callback:
    call: Callable[(int) -> int]

def stored_local() -> int:
    f = three
    return (f)()

def stored_static() -> int:
    return MAKE()

def stored_closure() -> int:
    return HOLD(3)

def direct_closure() -> int:
    return (() => 3)()

def borrowed_callable(callback: Callback) -> int:
    transform = three
    let transform = callback.call
    return (transform)(3)

def indexed_value(slot: int) -> int:
    fs: list[Callable[() -> int]] = [three]
    return (fs[slot])()
"#;
    let (_, _, module) = super::checked_seed(source)?;
    let storage = module
        .static_declarations
        .iter()
        .find(|storage| storage.canonical.declaration_name == "HOLD")
        .ok_or("missing closure static declaration")?;
    assert!(matches!(&storage.ty, super::IncanType::Function { params, .. }
        if matches!(params.as_slice(), [parameter] if parameter.name.is_none())));
    for name in [
        "stored_local",
        "stored_static",
        "stored_closure",
        "direct_closure",
        "borrowed_callable",
        "indexed_value",
    ] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing test body")?;
        assert!(
            body.block.stmts.iter().any(|statement| matches!(
                &statement.kind,
                super::bir::StatementKind::Call {
                    callee: super::bir::Callee::Function(super::bir::CallableTarget::Local(_)),
                    ..
                }
            )),
            "expected an indirect call in {name}: {body:?}"
        );
    }
    Ok(())
}
