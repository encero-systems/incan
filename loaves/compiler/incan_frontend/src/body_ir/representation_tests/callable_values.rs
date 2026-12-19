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
    let (_, _, module) = super::seed::checked_callable_seed(source)?;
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

/// Extracting an optional callable preserves the shared input mode of the function value packed into it.
#[test]
fn matched_callable_preserves_the_packed_input_mode() -> Result<(), Box<dyn std::error::Error>> {
    use super::{IncanType, bir};
    use incan_semantics_core::IncanInputAccess;

    let source = r#"
def measure(value: str) -> int:
    return len(value)

def dispatch(value: str) -> int:
    callback: Callable[(str) -> int] = measure
    packed = Some(callback)
    match packed:
        Some(extracted) => return extracted(value)
        None => return 0
"#;
    let (_, _, mut module) = super::seed::checked_callable_seed(source)?;

    // Seed a settled callable value, as when a selected producer has already published its input mode.
    let dispatch = module
        .bodies
        .iter_mut()
        .find(|body| body.name == "dispatch")
        .ok_or("missing dispatch")?;
    let callback = dispatch
        .locals
        .iter_mut()
        .find(|local| local.name.as_deref() == Some("callback"))
        .ok_or("missing callable producer")?;
    let IncanType::Generic { args, .. } = &mut callback.ty else {
        return Err("missing stored callable type".into());
    };
    let [IncanType::Function { params, .. }] = args.as_mut_slice() else {
        return Err("missing stored callable signature".into());
    };
    let [parameter] = params.as_mut_slice() else {
        return Err("missing stored callable input".into());
    };
    parameter.input_access = IncanInputAccess::InferredShared;

    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "dispatch")
        .ok_or("missing dispatch")?;
    let (scrutinee, pattern) = body
        .block
        .stmts
        .iter()
        .find_map(|statement| {
            let bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { scrutinee, arms },
                ..
            } = &statement.kind
            else {
                return None;
            };
            arms.first().map(|arm| (scrutinee, &arm.pattern))
        })
        .ok_or("missing Option match")?;
    let bir::Pattern::Enum { fields, .. } = pattern else {
        return Err("missing Some pattern".into());
    };
    let bir::Operand::Place(carrier) = scrutinee else {
        return Err("missing matched callable storage".into());
    };
    let carrier = carrier.place.local_id().ok_or("missing matched callable local")?;
    let Some([payload]) = body.locals[carrier.index()]
        .ty
        .collection_arguments(incan_lang::lang::types::collections::CollectionTypeId::Option)
    else {
        return Err("missing Option carrier".into());
    };
    let IncanType::Function { params, .. } = payload.callable_view_signature() else {
        return Err("missing packed callable signature".into());
    };
    assert_eq!(
        params[0].input_access,
        IncanInputAccess::InferredShared,
        "packed carrier must keep the producer's input mode"
    );
    let [bir::Pattern::Var(binding)] = fields.as_slice() else {
        return Err("missing extracted callable".into());
    };
    let IncanType::Function { params, .. } = body.locals[binding.local.index()].ty.callable_view_signature() else {
        return Err("missing callable input signature".into());
    };
    assert_eq!(params[0].input_access, IncanInputAccess::InferredShared);
    Ok(())
}

/// A trait default that reads its item after passing it to a callable input lends that input, so a closure argument
/// receives a scalar by reference and reads its own copy, as a named function does.
#[test]
fn closure_arguments_copy_a_lent_scalar_input() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        r#"
trait Stream[T]:
    def __next__(mut self) -> Option[T]: ...

    def find(mut self, f: Callable[(T) -> bool]) -> Option[T]:
        while true:
            match self.__next__():
                Some(item) =>
                    if f(item):
                        return Some(item)
                None => return None

class Countdown with Stream[int]:
    pub n: int

    def __next__(mut self) -> Option[int]:
        if self.n <= 0:
            return None
        self.n -= 1
        return Some(self.n + 1)

def below_three() -> Option[int]:
    return Countdown(n=3).find((value) => value < 3)
"#,
    )?;
    Ok(())
}
