//! Retained call targets for checked function values.

use incan_lang::interop::{
    RustAssociatedTypeBinding, RustFunctionSig, RustItemKind, RustItemMetadata, RustParam, RustTraitBound,
    RustTypeInfo, RustVisibility,
};
use std::collections::BTreeMap;

/// Selected final callable frames constrain fresh field signatures without changing their checked statements.
#[test]
fn selected_callable_frames_preserve_field_inputs() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Context:
    value: int
model Producer:
    fact: Callable[(Context) -> int]
def classify(context: Context, select: Callable[(Context) -> int]) -> int:
    result = select(context)
    return result + context.value
def prepare(context: Context, producer: Producer) -> int:
    return classify(context, producer.fact)
def measure(context: Context) -> int:
    return context.value
"#;
    let (program, facts, mut fresh) = super::seed::checked_callable_seed(source)?;
    super::retain_module_representations(&mut fresh, &program, &facts, Default::default(), &Default::default());
    super::shared_reads::retain_modules(std::slice::from_mut(&mut fresh), Default::default());
    let (_, _, mut warm) = super::seed::checked_callable_seed(source)?;
    super::retain_module_representations(&mut warm, &program, &facts, Default::default(), &Default::default());
    warm.bodies = fresh.bodies.clone();
    let selected = warm.bodies.iter().filter_map(|body| body.canonical.clone()).collect();
    super::shared_reads::retain_modules_with_selected(std::slice::from_mut(&mut warm), Default::default(), &selected);
    assert_eq!(warm.nominal_declarations, fresh.nominal_declarations);
    assert_eq!(warm.bodies, fresh.bodies);
    for (restored, original) in warm.bodies.iter().zip(&fresh.bodies) {
        assert!(std::sync::Arc::ptr_eq(&restored.block, &original.block));
    }
    let contracts = crate::typechecker::StoredCallableContracts::default();
    let mut previous = crate::body_ir::SettledCallInputs::from_modules(std::slice::from_ref(&warm))?;
    previous.retain_stored_callable_contracts(std::slice::from_ref(&warm), &contracts)?;
    let reads = previous.reads_with_storage(&mut warm, &facts);
    let storage_reads = reads
        .iter()
        .filter(|read| read.target.starts_with("stored-callable:"))
        .collect::<Vec<_>>();
    assert!(
        !storage_reads.is_empty(),
        "the checked field read must witness its callable ABI"
    );
    assert!(storage_reads.iter().all(|read| previous.matches(read)));
    let field = warm
        .nominal_declarations
        .iter_mut()
        .find(|owner| owner.name == "Producer")
        .and_then(|owner| owner.field_types.first_mut())
        .ok_or("missing callable field")?;
    let super::IncanType::Generic { args, .. } = field else {
        return Err("missing callable storage".into());
    };
    let super::IncanType::Function { params, .. } = &mut args[0] else {
        return Err("missing field signature".into());
    };
    params[0].input_access = incan_semantics_core::IncanInputAccess::Inferred;
    let mut changed = crate::body_ir::SettledCallInputs::from_modules(std::slice::from_ref(&warm))?;
    changed.retain_stored_callable_contracts(std::slice::from_ref(&warm), &contracts)?;
    assert!(
        storage_reads.iter().all(|read| !changed.matches(read)),
        "changed callable inputs must reopen their readers"
    );
    Ok(())
}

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

def returned(name: str) -> Callable[(int) -> list[str]]:
    run: Callable[(int) -> list[str]] = (count) => [name.clone() for _ in range(count)]
    return run
"#;
    let (_, _, module) = super::seed::checked_callable_seed(source)?;
    let storage = module
        .static_declarations
        .iter()
        .find(|storage| storage.canonical.declaration_name == "HOLD")
        .ok_or("missing closure static declaration")?;
    assert!(matches!(&storage.ty, super::IncanType::Function { params, .. }
        if matches!(params.as_slice(), [parameter] if parameter.name.is_none())));
    let returned = module
        .bodies
        .iter()
        .find(|body| body.name == "returned")
        .ok_or("missing returned Callable")?;
    let (captures, environment) = returned
        .block
        .stmts
        .iter()
        .find_map(|statement| {
            let super::bir::StatementKind::Assign {
                rvalue:
                    super::bir::Rvalue::Closure {
                        captured_operands,
                        body,
                        ..
                    },
                ..
            } = &statement.kind
            else {
                return None;
            };
            Some((captured_operands, body))
        })
        .ok_or("missing retained Callable environment")?;
    assert!(
        !environment.consumes_environment,
        "owning the capture must preserve repeatable calls"
    );
    assert!(matches!(captures.as_slice(), [super::bir::Operand::Place(capture)]
        if capture.fact == super::bir::OwnershipFact::Move && capture.last_use));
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

/// A closure default lowers in the frame of the call that omits it.
#[test]
fn closure_defaults_lower_at_the_omitting_call() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        "def apply(value: int, step: Callable[(int) -> int] = (item) => item + 1) -> int:\n    return step(value)\n\ndef total() -> int:\n    return apply(2)\n",
    )?;
    Ok(())
}

/// A closure that returns a closure lifts both frames, the inner one capturing the outer one's input.
#[test]
fn nested_closures_lift_both_frames() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        "def total() -> int:\n    outer: Callable[(int) -> Callable[(int) -> int]] = (a) => (b) => a + b\n    return outer(2)(3)\n",
    )?;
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

/// `demo::Shared`, a cloneable handle that rustc's facts keep off other threads.
fn thread_bound_facts() -> BTreeMap<String, RustItemMetadata> {
    let clone = incan_lang::interop::RustImplTemplate {
        definition: None,
        predicate_evidence: None,
        path: "core::clone::Clone".into(),
        mutable_reference: false,
        self_type: "demo::Shared".into(),
        type_params: Vec::new(),
        const_params: Vec::new(),
        type_arguments: Vec::new(),
        bounds: Vec::new(),
        associated_type_bindings: Vec::new(),
    };
    let item = |path: String, kind| RustItemMetadata {
        canonical_path: path,
        definition_path: None,
        visibility: RustVisibility::Public,
        kind,
    };
    let evidence = incan_lang::interop::rust_thread_safety_key("demo::Shared");
    BTreeMap::from([
        (
            "demo::apply".into(),
            item(
                "demo::apply".into(),
                RustItemKind::Function(RustFunctionSig {
                    receiver_contract: None,
                    type_params: vec!["F".into()],
                    bounds: vec![RustTraitBound {
                        self_type: "F".into(),
                        path: "core::ops::Fn".into(),
                        type_arguments: vec!["(i64,)".into()],
                        associated_type_bindings: vec![RustAssociatedTypeBinding {
                            name: "Output".into(),
                            value_path: "i64".into(),
                        }],
                    }],
                    params: vec![RustParam {
                        name: Some("callback".into()),
                        type_display: "F".into(),
                    }],
                    return_type: "i64".into(),
                    is_async: false,
                    is_unsafe: false,
                }),
            ),
        ),
        (
            "demo::Shared".to_owned(),
            item(
                "demo::Shared".into(),
                RustItemKind::Type(RustTypeInfo {
                    implemented_traits: vec![clone.into()],
                    ..RustTypeInfo::default()
                }),
            ),
        ),
        (
            evidence.clone(),
            item(
                evidence,
                RustItemKind::ThreadSafety(incan_lang::interop::RustThreadSafety {
                    type_params: Vec::new(),
                    type_param_defaults: Vec::new(),
                    parts: None,
                    implementations: Vec::new(),
                }),
            ),
        ),
    ])
}

/// A closure that owns a value which cannot cross threads, here because the local changes while the closure is live, is
/// still called where it was built, so its environment promises no auto trait. A capture lent to an immediate callback
/// or to a closure its body only calls needs no such mark, and neither does a closure whose captures can cross threads.
#[test]
fn a_closure_owning_a_thread_bound_value_promises_no_auto_trait() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
from rust::demo import Shared, apply

def read(shared: Shared, offset: int) -> int:
    return offset

def kept(shared: Shared) -> int:
    apply: Callable[(int) -> int] = (offset) => read(shared, offset)
    return apply(1) + apply(2)

def replaced(mut shared: Shared, other: Shared) -> int:
    apply: Callable[(int) -> int] = (offset) => read(shared, offset)
    shared = other
    return apply(1) + read(shared, 2)

async def suspended(shared: Shared) -> int:
    apply: Callable[(int) -> int] = (offset) => read(shared, offset)
    return apply(1)

def lent(shared: Shared, step: Result[int, str]) -> Result[int, str]:
    return step.map((offset) => read(shared, offset))

def plain(base: int) -> int:
    apply: Callable[(int) -> int] = (offset) => base + offset
    return apply(1)

def native(shared: Shared) -> int:
    return apply((offset) => read(shared, offset))

def nested(shared: Shared) -> int:
    return read(shared, apply((offset) => read(shared, offset)))
"#;
    let (_, _, mut module) = super::seed::checked_callable_seed_with_rust(source, thread_bound_facts())?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let promised = Some(incan_semantics_core::body_ir::NativeClosureStorage::default());
    for (name, expected) in [
        ("replaced", promised.clone()),
        ("suspended", promised),
        (
            "native",
            Some(incan_semantics_core::body_ir::NativeClosureStorage {
                move_capture: true,
                ..Default::default()
            }),
        ),
        (
            "nested",
            Some(incan_semantics_core::body_ir::NativeClosureStorage {
                move_capture: true,
                ..Default::default()
            }),
        ),
        ("kept", None),
        ("lent", None),
        ("plain", None),
    ] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or(format!("missing body {name}"))?;
        let storage = body
            .block
            .stmts
            .iter()
            .find_map(|statement| match &statement.kind {
                super::bir::StatementKind::Assign {
                    rvalue: super::bir::Rvalue::Closure { body, .. },
                    ..
                } => Some(&body.native_storage),
                _ => None,
            })
            .ok_or(format!("missing closure in {name}"))?;
        assert_eq!(storage, &expected, "{name}: {}", body.render_snapshot());
    }
    Ok(())
}

/// Local partials keep presets and source defaults across callback, return, capture and collection boundaries.
#[test]
fn local_partial_values_preserve_their_supplier() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def add(value: int, step: int = 1) -> int:
    return value + step

def erased(callback: Callable[() -> int]) -> int:
    return callback()

def bounded[F with Callable[() -> int]](callback: F) -> int:
    return callback()

def direct() -> None:
    call = partial add(value=2)
    erased(call)

def generic() -> None:
    call = partial add(value=2)
    bounded(call)

def returned() -> Callable[() -> int]:
    return partial add(value=2)

def captured() -> None:
    call = partial add(value=2)
    held: Callable[() -> int] = () => call()

def collected() -> None:
    call = partial add(value=2)
    held: list[Callable[() -> int]] = [call]

model Parcel:
    value: int

def inspect(value: Parcel, names: list[str] = ["default"], tags: set[int] = {1}) -> int:
    return value.value + len(names) + len(tags)

def owned_presets() -> int:
    call = partial inspect(value=Parcel(value=2), names=["preset"], tags={2})
    defaults = partial inspect(value=Parcel(value=2))
    return call() + call(names=["override"]) + defaults()

def read_borrowed(value: Borrowed[int]) -> int:
    return int(value)

def loan_closure(value: Borrowed[int]) -> int:
    call = () => read_borrowed(value=value)
    return call()

def label(name: str) -> int:
    return len(name)

def text_preset(name: str) -> int:
    call = partial label(name=name)
    return call()

def with_callback(value: int, step: Callable[(int) -> int] = (item) => item + 1) -> int:
    return step(value)

def callback_default() -> int:
    call = partial with_callback(value=2)
    return call()

def small(value: i16, other: i16 = 1) -> i16:
    return value + other

def narrow_preset() -> i16:
    call = partial small(value=2)
    return call()
"#;
    super::borrowed_plans::lowered(source)?;
    // A Copy preset of a borrowed input is copied when the partial is built, as the direct call reads a copy (RFC 154).
    super::borrowed_plans::lowered(
        "def read_borrowed(value: Borrowed[int]) -> int:\n    return int(value)\n\ndef loan_preset(value: Borrowed[int]) -> int:\n    call = partial read_borrowed(value=value)\n    return call()\n",
    )?;
    Ok(())
}

/// A closure default lent to its call keeps the closure object it lends alive until the call returns.
#[test]
fn a_lent_closure_default_outlives_its_invocation() -> Result<(), Box<dyn std::error::Error>> {
    use incan_mir_plan_native::{CalleeKind, PlanType, TerminatorKind};
    let plan = super::borrowed_plans::lowered(
        "def apply(value: int, step: Callable[(int) -> int] = (item) => item + 1) -> int:\n    return step(value)\n\ndef main() -> None:\n    result = apply(2)\n    println(result)\n",
    )?;
    let main = plan
        .functions
        .iter()
        .find(|frame| frame.name == "main")
        .ok_or("main frame")?;
    let mut called = false;
    for block in main.blocks.iter().filter(|block| !block.cleanup) {
        match &block.terminator.kind {
            TerminatorKind::Call(callee, ..) if matches!(&callee.kind, CalleeKind::Planned(name) if name == "apply") => {
                called = true;
            }
            TerminatorKind::Drop(place, ..) => {
                let ty = &main.locals[usize::try_from(place.local)?].ty;
                assert!(
                    called || !matches!(ty, PlanType::Closure(_)),
                    "the default's closure object is dropped before the call that borrows it"
                );
            }
            _ => {}
        }
    }
    assert!(called, "apply is called");
    Ok(())
}

/// A generic decorator over a generic function keeps the decorated function's instantiated signature: the decorator's
/// own type parameter never reaches the decorated function's frame.
#[test]
fn a_generic_decorator_over_a_generic_function_lowers() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        "static decorations: int = 0\n\ndef counted[F](func: F) -> F:\n    decorations += 1\n    return func\n\n@counted\ndef echo[T](value: T) -> T:\n    return value\n\ndef main() -> None:\n    assert echo[int](7) == 7\n    assert echo[int](8) == 8\n",
    )?;
    Ok(())
}

/// A capturing closure returned through a generic method's type parameter is bound as the closure it is.
#[test]
fn a_capturing_closure_through_a_generic_result_stays_a_closure() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        "model Reader:\n    tag: int\n\n    def keep[Callback](self, callback: Callback) -> Callback:\n        return callback\n\ndef captured(reader: Reader, offset: int) -> int:\n    transform: Callable[(int) -> int] = (value) => value + offset\n    selected = reader.keep(transform)\n    return selected(3)\n\ndef main() -> None:\n    assert captured(Reader(tag=1), 4) == 7\n",
    )?;
    Ok(())
}

/// A function item reaching a callable bound with a keyword default takes a call that supplies that keyword through
/// its own plain input, held by value or through a `mut` parameter.
#[test]
fn a_keyword_default_bound_takes_a_supplied_keyword() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        "def supplied[F with Callable[(text: str, /, *, limit: int = ...) -> str]](mut renderer: F) -> str:\n    return renderer(\"hello\", limit=3)\n\ndef lent[F with Callable[(text: str, /, *, limit: int = ...) -> str]](renderer: F) -> str:\n    return renderer(\"hello\", limit=2)\n\ndef cut(text: str, /, *, limit: int = 4) -> str:\n    return text[:limit]\n\ndef main() -> None:\n    assert supplied(cut) == \"hel\"\n    assert lent(cut) == \"he\"\n",
    )?;
    Ok(())
}

/// A generic body that omits a defaulted argument of its callable runs the omitted default of the item it was given:
/// each named item, given directly or forwarded through another generic, closes its own instance, which calls the item.
#[test]
fn an_omitting_generic_call_takes_the_given_items_default() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(concat!(
        "def first(value: int = 3) -> int:\n    return value\n\n",
        "def second(value: int = 4) -> int:\n    return value\n\n",
        "def omitted[F with Callable[(value: int = ...) -> int]](mut callback: F) -> int:\n    return callback()\n\n",
        "def forwarded[F with Callable[(value: int = ...) -> int]](mut callback: F) -> int:\n",
        "    return omitted(callback)\n\n",
        "def main() -> None:\n    assert omitted(first) == 3\n    assert forwarded(second) == 4\n",
    ))?;
    let instances = plan
        .functions
        .iter()
        .filter(|function| function.name.starts_with("omitted") && function.name.contains("__callable_defaults_"))
        .count();
    assert_eq!(instances, 2, "one specialized instance per given item");
    Ok(())
}

/// RFC 164: a Callable matched out of a borrowed `Option` or held by a `Borrowed[Callable]` parameter is called through
/// the closure or function pointer it lends, and a borrowed `int` indexes a list by the value it lends.
#[test]
fn borrowed_callables_and_indexes_plan_through_their_referent() -> Result<(), Box<dyn std::error::Error>> {
    use incan_mir_plan_native::{
        CalleeKind, Function, OperandKind, PlanType, Projection, RvalueKind, StatementKind, TerminatorKind,
    };
    let source = "def call_slot(slot: Borrowed[Option[Callable[() -> int]]]) -> int:\n    match slot:\n        \
                  Some(factory) => return factory() + 1\n        None => return 0\n\ndef call_lent(make: \
                  Borrowed[Callable[() -> int]]) -> int:\n    return make() + 1\n\ndef pick(items: list[str], at: \
                  Borrowed[int]) -> str:\n    return items[at]\n";
    let plan = super::borrowed_plans::lowered(source)?;
    let function = |name: &str| {
        plan.functions
            .iter()
            .find(|function| function.name == name)
            .ok_or_else(|| format!("missing planned function {name}"))
    };
    let rvalues = |function: &Function| -> Vec<RvalueKind> {
        function
            .blocks
            .iter()
            .flat_map(|block| &block.statements)
            .filter_map(|statement| match &statement.kind {
                StatementKind::Assign(_, rvalue) => Some(rvalue.kind.clone()),
                _ => None,
            })
            .collect()
    };
    let calls_closure = |function: &Function| {
        function.blocks.iter().any(|block| {
            matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
                if callee.kind == CalleeKind::CallClosure(vec![PlanType::Int]))
        })
    };
    let lends_closure = |function: &Function| {
        rvalues(function).iter().any(|rvalue| {
            matches!(rvalue, RvalueKind::ClosureObject(place)
                if place.projection == Projection::Deref(PlanType::Closure(vec![PlanType::Int])))
        })
    };
    let call_slot = function("call_slot")?;
    assert!(
        lends_closure(call_slot) && calls_closure(call_slot),
        "{:?}",
        call_slot.blocks
    );
    // A `Borrowed[Callable[...]]` parameter borrows the Callable it lends and is called through that borrow.
    let call_lent = function("call_lent")?;
    assert!(
        lends_closure(call_lent) && calls_closure(call_lent),
        "{:?}",
        call_lent.blocks
    );
    let pick = function("pick")?;
    let lent_int = |kind: &OperandKind| matches!(kind, OperandKind::Copy(place) if place.projection == Projection::Deref(PlanType::Int));
    let reads_lent_int = rvalues(pick).iter().any(|rvalue| match rvalue {
        RvalueKind::Use(operand) | RvalueKind::NumericCast(operand, ..) => lent_int(&operand.kind),
        RvalueKind::Binary(_, left, right) => lent_int(&left.kind) || lent_int(&right.kind),
        _ => false,
    }) || pick.blocks.iter().any(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(_, args, ..)
            if args.iter().any(|operand| lent_int(&operand.kind)))
    });
    assert!(reads_lent_int, "{:?}", pick.blocks);
    Ok(())
}

/// A `Borrowed[Callable[...]]` parameter lends the Callable itself: a function by name, a function held in a local, a
/// closure, a capturing closure and a held Callable parameter are each lent to it as an owned Callable and called
/// through the borrow. A `mut` Callable parameter is refused by the checker instead (see the args tests).
#[test]
fn every_callable_given_as_a_borrowed_callable_is_lent_itself() -> Result<(), Box<dyn std::error::Error>> {
    use incan_mir_plan_native::{PlanType, Projection, RvalueKind, StatementKind};
    let lent = "def call_lent(make: Borrowed[Callable[() -> int]]) -> int:\n    return make()\n\ndef one() -> int:\n    \
                return 1\n\n";
    for body in [
        "def outer() -> int:\n    return call_lent(one)\n",
        "def outer() -> int:\n    mut make = one\n    return call_lent(make)\n",
        "def outer() -> int:\n    make = () => 1\n    return call_lent(make)\n",
        "def outer() -> int:\n    mut make = () => 1\n    return call_lent(make)\n",
        "def outer() -> int:\n    mut total = 0\n    make = () => total + 1\n    return call_lent(make)\n",
        "def outer(make: Callable[() -> int]) -> int:\n    return call_lent(make)\n",
    ] {
        let plan = super::borrowed_plans::lowered(&format!("{lent}{body}"))?;
        let outer = plan
            .functions
            .iter()
            .find(|function| function.name == "outer")
            .ok_or_else(|| format!("missing planned function outer for {body:?}"))?;
        let callable = PlanType::Closure(vec![PlanType::Int]);
        let lent = |place: &incan_mir_plan_native::Place| match &place.projection {
            Projection::Whole => usize::try_from(place.local)
                .ok()
                .and_then(|local| outer.locals.get(local))
                .is_some_and(|local| local.ty == callable),
            Projection::Deref(referent) => *referent == callable,
            _ => false,
        };
        let lends_callable = outer
            .blocks
            .iter()
            .flat_map(|block| &block.statements)
            .any(|statement| {
                matches!(&statement.kind, StatementKind::Assign(_, rvalue)
                if matches!(&rvalue.kind, RvalueKind::Borrow(place) if lent(place)))
            });
        assert!(lends_callable, "{body:?}: {:?}", outer.blocks);
    }
    Ok(())
}
