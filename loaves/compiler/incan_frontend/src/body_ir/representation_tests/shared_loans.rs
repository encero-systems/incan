use super::{TypeCheckInfo, bir, checked_seed};

/// A caller rebuilt against an admitted namespace uses its published ABI, even if running the optimizer
/// a second time on the provider body would infer a different access after its reads were rewritten.
#[test]
fn restored_namespace_access_guides_fresh_calls() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::IncanInputAccess::{Inferred, InferredShared};
    let (_, _, seed) = checked_seed(
        "model Request:\n    value: int\ndef inspect(request: Request) -> int:\n    return request.value\ndef caller(request: Request) -> int:\n    return inspect(request)\n",
    )?;
    for access in [Inferred, InferredShared] {
        let mut provider = seed.clone();
        provider.bodies.retain(|body| body.name == "inspect");
        let body = provider.bodies.first_mut().ok_or("missing provider body")?;
        body.params[0].input_access = access;
        let mut caller = seed.clone();
        caller.bodies.retain(|body| body.name == "caller");
        let mut modules = [provider.clone(), caller];
        crate::body_ir::settle_shared_reads_with_namespaces(
            &mut modules,
            &[],
            &std::collections::HashSet::new(),
            &[true, false],
            &[],
        )?;
        assert_eq!(modules[0].bodies, provider.bodies);
        let caller = modules[1].bodies.first().ok_or("missing fresh caller")?;
        let operand = caller
            .block
            .stmts
            .iter()
            .find_map(|statement| match &statement.kind {
                bir::StatementKind::Call { args, .. } => match args.first()? {
                    bir::ArgumentElement::One(bir::Operand::Place(read)) => Some(read),
                    _ => None,
                },
                _ => None,
            })
            .ok_or("missing caller operand")?;
        assert_eq!(operand.fact == bir::OwnershipFact::Borrow, access == InferredShared);
    }
    Ok(())
}

/// Each module of a settlement has one restored-namespace flag; another count is refused before anything settles.
#[test]
fn a_settlement_with_another_count_of_restored_flags_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let (_, _, module) = checked_seed("def caller() -> int:\n    return 1\n")?;
    let mut modules = [module.clone()];
    let refused = crate::body_ir::settle_shared_reads_with_namespaces(
        &mut modules,
        &[],
        &std::collections::HashSet::new(),
        &[false, true],
        &[],
    );
    assert_eq!(
        refused,
        Err(crate::body_ir::RestoredFlagsMismatch { modules: 1, flags: 2 })
    );
    assert_eq!(modules[0].bodies, module.bodies);
    Ok(())
}

/// The ownership frontier reads the actual selected callees. Changes stop at callers whose own
/// exported input access stays equal, even when their outgoing reads changed.
#[test]
fn only_direct_readers_see_a_changed_settled_input() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::IncanInputAccess::{Inferred, InferredShared};
    let (_, _, mut module) = checked_seed(
        "model Request:\n    value: int\ndef leaf(request: Request) -> int:\n    return request.value\ndef invoke(value: int) -> int:\n    return leaf(Request(value=value))\ndef main() -> None:\n    println(invoke(4))\n",
    )?;
    let leaf = module
        .bodies
        .iter_mut()
        .find(|b| b.name == "leaf")
        .ok_or("missing leaf")?;
    leaf.params[0].input_access = InferredShared;
    let first = crate::body_ir::SettledCallInputs::from_modules(std::slice::from_ref(&module))?;
    let prior = first.reads(&mut module);
    assert_eq!(prior.len(), 2);
    assert!(prior.iter().all(|r| first.matches(r)));
    module
        .bodies
        .iter_mut()
        .find(|b| b.name == "leaf")
        .ok_or("missing leaf")?
        .params[0]
        .input_access = Inferred;
    let changed = crate::body_ir::SettledCallInputs::from_modules(std::slice::from_ref(&module))?;
    let stale = prior.iter().filter(|r| !changed.matches(r)).collect::<Vec<_>>();
    assert_eq!(stale.len(), 1);
    let invoke = module
        .bodies
        .iter()
        .find(|b| b.name == "invoke")
        .ok_or("missing invoke")?;
    assert_eq!(stale[0].reader, invoke.direct_call_id.path());
    Ok(())
}

/// An edit inside an observing callee keeps the caller's access witness valid. Changing the same callee to
/// retain the owner invalidates the caller's witness without changing either source signature.
#[test]
fn owner_consumption_changes_the_callers_passing_mode_witness() -> Result<(), Box<dyn std::error::Error>> {
    let source = "
model Item:
    value: int

model Holder:
    item: Item
    revision: int

pub def inspect(item: Item, owner: Holder) -> None:
    println(item.value)
    {implementation}

def caller(owner: Holder) -> None:
    inspect(owner.item, owner)
";
    let settled = |implementation| {
        let (_, facts, mut module) = checked_seed(&source.replace("{implementation}", implementation))?;
        crate::body_ir::settle_shared_reads_with_namespaces(
            std::slice::from_mut(&mut module),
            &[],
            &std::collections::HashSet::new(),
            &[false],
            &[&facts],
        )?;
        Ok::<_, Box<dyn std::error::Error>>(module)
    };
    let mut origin = settled("println(owner.revision)")?;
    let equal = settled("println(owner.revision + 1)")?;
    let changed = settled("retained = Some(owner)\n    println(retained.is_some())")?;
    let prior = crate::body_ir::SettledCallInputs::from_modules(std::slice::from_ref(&origin))?.reads(&mut origin);
    let caller = origin
        .bodies
        .iter()
        .find(|body| body.name == "caller")
        .ok_or("missing caller")?;
    let witness = prior
        .iter()
        .find(|read| read.reader == caller.direct_call_id.path())
        .ok_or("missing call witness")?;
    assert!(crate::body_ir::SettledCallInputs::from_modules(&[equal])?.matches(witness));
    assert!(!crate::body_ir::SettledCallInputs::from_modules(&[changed])?.matches(witness));
    Ok(())
}

/// Prove immutable parameter sharing across forwarding, recursion and a function-item adapter while explicit source
/// contracts keep their established ownership and escaping operations retain their checked transfer facts.
pub(super) fn assert_shared_loans() -> Result<(), Box<dyn std::error::Error>> {
    let source = "model Native:\n    value: int\nmodel Wrapper:\n    item: Native\nclass Reader:\n    pub def read(self, items: Native) -> int:\n        return items.value\ntrait Fetcher:\n    def fetch(self, scope: Native, request: Native) -> int: ...\nclass Fetch with Fetcher:\n    def fetch(self, scope: Native, request: Native) -> int:\n        return scope.value + request.value\ndef leaf(items: Native) -> int:\n    return items.value\ndef explicit(items: Borrowed[Native]) -> int:\n    return items.value\ndef forward(items: Native) -> int:\n    return leaf(items)\ndef explicit_forward(items: Native) -> int:\n    return explicit(items)\ndef explicit_projected(wrapper: Borrowed[Wrapper]) -> int:\n    return explicit(wrapper.item)\ndef method_forward(reader: Reader, items: Native) -> int:\n    return reader.read(items)\ndef trait_forward[F with Fetcher](source: F, scope: Native, request: Native) -> int:\n    return source.fetch(scope, request)\ndef left(items: Native, remaining: int) -> int:\n    if remaining == 0:\n        return items.value\n    return right(items, remaining - 1)\ndef right(items: Native, remaining: int) -> int:\n    if remaining == 0:\n        return items.value\n    return left(items, remaining - 1)\ndef escaped(items: Native) -> int:\n    return items.value\ndef take(items: Native) -> Native:\n    return items\ndef use() -> int:\n    callback = escaped\n    return callback(Native(value=1))\n";
    let (program, facts, mut candidate) = checked_seed(source)?;
    assert_selected_profile_is_retained(&program, &facts, &mut candidate)?;
    assert_explicit_access_is_kept(&candidate)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut candidate),
        crate::body_ir::ContextModules::default(),
    );
    assert_forwarded_inputs_are_shared(&candidate)?;
    assert_escaping_inputs_stay_owned(&candidate)?;
    assert_function_item_adapter_lends(&candidate)
}

/// Give the leaf a checked input profile and retain only it: the selected body survives both the representation and
/// the shared-read passes unchanged. The profile stays on `candidate` for the whole-module assertions.
fn assert_selected_profile_is_retained(
    program: &crate::ast::Program,
    facts: &TypeCheckInfo,
    candidate: &mut bir::BodyIrModule,
) -> Result<(), Box<dyn std::error::Error>> {
    let leaf = candidate
        .bodies
        .iter_mut()
        .find(|body| body.name == "leaf")
        .ok_or("missing profiled loan body")?;
    leaf.checked_input_profile = Some(bir::CheckedInputProfile {
        result_requirements: Vec::new(),
        version: 1,
        owner: leaf.canonical.clone().ok_or("missing profiled loan identity")?,
        parameters: leaf
            .params
            .iter()
            .enumerate()
            .map(|(slot, parameter)| bir::CheckedInputParameter {
                slot,
                access: parameter.input_access,
            })
            .collect(),
        owned_initializers: Vec::new(),
    });
    let selected_leaf = leaf.clone();
    let selected_identity = selected_leaf
        .canonical
        .clone()
        .ok_or("missing selected loan identity")?;
    let mut partially_selected = candidate.clone();
    let selected = std::collections::HashSet::from([selected_identity]);
    super::retain_module_representations(
        &mut partially_selected,
        program,
        facts,
        crate::body_ir::ContextModules::default(),
        &selected,
    );
    super::shared_reads::retain_modules_with_selected(
        std::slice::from_mut(&mut partially_selected),
        crate::body_ir::ContextModules::default(),
        &selected,
    );
    let retained_selected_leaf = partially_selected
        .bodies
        .iter()
        .find(|body| body.name == "leaf")
        .ok_or("missing selected loan body")?;
    assert_eq!(retained_selected_leaf, &selected_leaf);
    Ok(())
}

/// An explicit shared, exclusive or owned source access is kept with its written type when shared reads are retained.
fn assert_explicit_access_is_kept(candidate: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    for access in [
        incan_semantics_core::IncanInputAccess::Shared,
        incan_semantics_core::IncanInputAccess::Exclusive,
        incan_semantics_core::IncanInputAccess::Owned,
    ] {
        let mut explicit = candidate.clone();
        let parameter = explicit
            .bodies
            .iter_mut()
            .find(|body| body.name == "leaf")
            .ok_or("missing explicit loan control")?;
        parameter.params[0].input_access = access;
        let original_type = parameter.params[0].ty.clone();
        super::shared_reads::retain_modules(
            std::slice::from_mut(&mut explicit),
            crate::body_ir::ContextModules::default(),
        );
        let parameter = explicit
            .bodies
            .iter()
            .find(|body| body.name == "leaf")
            .ok_or("missing retained explicit loan control")?;
        assert_eq!(parameter.params[0].input_access, access);
        assert_eq!(parameter.params[0].ty, original_type);
        assert_eq!(parameter.locals[parameter.params[0].local.index()].ty, original_type);
    }
    Ok(())
}

/// Forwarded, recursive, method and explicitly declared inputs that are only read become inferred shared, and each
/// explicit forwarding call lends its argument.
fn assert_forwarded_inputs_are_shared(candidate: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    for name in ["leaf", "forward", "explicit_forward", "left", "right", "escaped"] {
        let body = candidate
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing loan body")?;
        assert_eq!(
            body.params[0].input_access,
            incan_semantics_core::IncanInputAccess::InferredShared,
            "{name}: {body:#?}"
        );
        if name == "leaf" {
            let retained = body
                .checked_input_profile
                .as_ref()
                .and_then(|profile| profile.parameters.first())
                .ok_or("missing retained loan profile")?;
            assert_eq!(retained.access, body.params[0].input_access);
        }
        assert!(matches!(body.params[0].ty, super::IncanType::Named(_)));
    }
    let method = candidate
        .bodies
        .iter()
        .find(|body| body.name == "read")
        .ok_or("missing loan method")?;
    assert_eq!(
        method.params[1].input_access,
        incan_semantics_core::IncanInputAccess::InferredShared
    );
    let method_forward = candidate
        .bodies
        .iter()
        .find(|body| body.name == "method_forward")
        .ok_or("missing loan method caller")?;
    assert_eq!(
        method_forward.params[1].input_access,
        incan_semantics_core::IncanInputAccess::InferredShared
    );
    for name in ["explicit_forward", "explicit_projected"] {
        let body = candidate
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing explicit forwarding body")?;
        assert!(body.block.stmts.iter().any(|statement| {
            let bir::StatementKind::Call { args, .. } = &statement.kind else {
                return false;
            };
            args.iter().any(|argument| {
                matches!(
                    argument,
                    bir::ArgumentElement::One(bir::Operand::Place(read))
                        if read.fact == bir::OwnershipFact::Borrow && !read.last_use
                )
            })
        }));
    }
    Ok(())
}

/// Trait-dispatched inputs and an input the body returns keep their by-value inferred access.
fn assert_escaping_inputs_stay_owned(candidate: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    let trait_forward = candidate
        .bodies
        .iter()
        .find(|body| body.name == "trait_forward")
        .ok_or("missing loan trait caller")?;
    assert_eq!(
        trait_forward.params[1].input_access,
        incan_semantics_core::IncanInputAccess::Inferred,
        "{trait_forward:#?}"
    );
    assert_eq!(
        trait_forward.params[2].input_access,
        incan_semantics_core::IncanInputAccess::Inferred,
        "{trait_forward:#?}"
    );
    let implementation = candidate
        .bodies
        .iter()
        .find(|body| body.name == "fetch")
        .ok_or("missing retained trait implementation")?;
    assert!(
        implementation.params[1..]
            .iter()
            .all(|parameter| parameter.input_access == incan_semantics_core::IncanInputAccess::Inferred)
    );
    let take = candidate
        .bodies
        .iter()
        .find(|body| body.name == "take")
        .ok_or("missing owned result body")?;
    assert_eq!(
        take.params[0].input_access,
        incan_semantics_core::IncanInputAccess::Inferred
    );
    Ok(())
}

/// A function item stored as a callback is adapted by a closure that keeps a by-value input and lends it to the
/// forwarding call.
fn assert_function_item_adapter_lends(candidate: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    let use_body = candidate
        .bodies
        .iter()
        .find(|body| body.name == "use")
        .ok_or("missing function item body")?;
    let adapter = use_body.block.stmts.iter().find_map(|statement| {
        let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Closure { params, body, .. },
            ..
        } = &statement.kind
        else {
            return None;
        };
        matches!(
            body.stmts.as_slice(),
            [bir::Statement {
                kind: bir::StatementKind::Call {
                    callee: bir::Callee::Function(bir::CallableTarget::Named(_)),
                    ..
                },
                ..
            }]
        )
        .then_some((params, body))
    });
    let (parameters, body) = adapter.ok_or("missing function item adapter")?;
    assert!(!body.function_item);
    assert_eq!(
        parameters[0].input_access,
        incan_semantics_core::IncanInputAccess::Inferred
    );
    let Some(bir::Statement {
        kind: bir::StatementKind::Call { args, .. },
        ..
    }) = body.stmts.first()
    else {
        return Err("function item adapter has no forwarding call".into());
    };
    assert!(matches!(
        args.first(),
        Some(bir::ArgumentElement::One(bir::Operand::Place(read)))
            if read.fact == bir::OwnershipFact::Borrow && !read.last_use
    ));
    Ok(())
}

/// Prove an exact checked field projection is lent to a read-only callee, while a callee that consumes its input keeps
/// it by value and a projected clone into it leaves the containing parameter shared.
pub(super) fn assert_projected_shared_loans() -> Result<(), Box<dyn std::error::Error>> {
    let source = "model Native:\n    value: int\nmodel Wrapper:\n    item: Native\ndef observe(item: Native) -> int:\n    return item.value\ndef projected(wrapper: Wrapper) -> int:\n    return observe(wrapper.item)\ndef take(item: Native) -> Native:\n    return item\ndef projected_take(wrapper: Wrapper) -> Native:\n    return take(wrapper.item)\n";
    let (_, _, mut module) = checked_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );

    for name in ["observe", "projected"] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing projected shared body")?;
        assert_eq!(
            body.params[0].input_access,
            incan_semantics_core::IncanInputAccess::InferredShared,
            "{name}: {body:#?}"
        );
    }
    let projected = module
        .bodies
        .iter()
        .find(|body| body.name == "projected")
        .ok_or("missing projected caller")?;
    assert!(projected.block.stmts.iter().any(|statement| {
        matches!(
            &statement.kind,
            bir::StatementKind::Call { args, .. }
                if matches!(args.first(), Some(bir::ArgumentElement::One(bir::Operand::Place(read)))
                    if !read.place.projection.is_empty()
                        && read.fact == bir::OwnershipFact::Borrow
                        && !read.last_use)
        )
    }));
    for (name, access) in [
        ("take", incan_semantics_core::IncanInputAccess::Inferred),
        ("projected_take", incan_semantics_core::IncanInputAccess::InferredShared),
    ] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing projected transfer body")?;
        assert_eq!(body.params[0].input_access, access, "{name}: {body:#?}");
    }
    let conversion_source =
        "def count(values: list[int]) -> int:\n    return 42\ndef ranged() -> int:\n    return count(range(1, 3))\n";
    let (_, _, mut conversions) = checked_seed(conversion_source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut conversions),
        crate::body_ir::ContextModules::default(),
    );
    let ranged = conversions
        .bodies
        .iter()
        .find(|body| body.name == "ranged")
        .ok_or("missing range conversion caller")?;
    assert!(ranged.block.stmts.iter().any(|statement| {
        matches!(
            &statement.kind,
            bir::StatementKind::Call { args, .. }
                if matches!(args.first(), Some(bir::ArgumentElement::One(bir::Operand::Place(read)))
                    if read.fact == bir::OwnershipFact::Move || read.last_use)
        )
    }));
    Ok(())
}

/// Prove every immutable parameter with a shared executable form borrows at entry unless its body consumes it on any
/// path, as a store, a return or the capture of a closure that leaves the body does. Unrelated aggregates, results,
/// closures and matches do not weaken the ABI. A result and an optional union input have a shared executable form too:
/// a match that only observes the result and a read of the narrowed option borrow it. Returning a concrete non-Copy
/// payload takes that input so the payload moves out of its owning frame.
pub(super) fn assert_complete_shared_read_shapes() -> Result<(), Box<dyn std::error::Error>> {
    let source = "model Native:\n    value: int\ndef narrowed(value: str | None) -> str:\n    if value is not None:\n        return value.upper()\n    return \"missing\"\ndef discarded(item: Native) -> int:\n    _ = item\n    return 1\ndef formatted(item: Native) -> str:\n    return f\"{item:?}\"\ndef stored(item: Native) -> list[Native]:\n    return [item]\ndef compared(value: str) -> bool:\n    return value == \"chosen\"\ndef returned(value: str) -> str:\n    return value\ndef matched(item: Result[Native, str]) -> int:\n    match item:\n        Ok(_) => return 1\n        Err(_) => return 0\ndef match_take(item: Result[Native, str]) -> Native:\n    match item:\n        Ok(value) => return value\n        Err(_) => return Native(value=0)\ndef indexed(items: list[Native]) -> int:\n    return items[0].value\ndef index_take(items: list[Native]) -> Native:\n    return items[0]\ndef iterated(items: list[Native]) -> int:\n    mut total = 0\n    for item in items:\n        total += item.value\n    return total\ndef loop_take(items: list[Native]) -> Native:\n    for item in items:\n        return item\n    return Native(value=0)\ndef unrelated(item: Native) -> int:\n    values = [1, 2]\n    callback: Callable[(int) -> int] = (value) => value + 1\n    result: Result[int, str] = Ok(callback(values[0]))\n    match result:\n        Ok(_) => pass\n        Err(_) => pass\n    return item.value\ndef captured(item: Native) -> int:\n    callback: Callable[() -> int] = () => item.value\n    return callback()\n";
    let (_, _, mut module) = super::seed::checked_callable_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );

    for (name, access) in [
        ("formatted", incan_semantics_core::IncanInputAccess::InferredShared),
        ("compared", incan_semantics_core::IncanInputAccess::InferredShared),
        ("indexed", incan_semantics_core::IncanInputAccess::InferredShared),
        ("iterated", incan_semantics_core::IncanInputAccess::InferredShared),
        ("unrelated", incan_semantics_core::IncanInputAccess::InferredShared),
        ("stored", incan_semantics_core::IncanInputAccess::Inferred),
        ("returned", incan_semantics_core::IncanInputAccess::Inferred),
        ("index_take", incan_semantics_core::IncanInputAccess::InferredShared),
        ("discarded", incan_semantics_core::IncanInputAccess::InferredShared),
        ("loop_take", incan_semantics_core::IncanInputAccess::InferredShared),
        ("captured", incan_semantics_core::IncanInputAccess::InferredShared),
        ("matched", incan_semantics_core::IncanInputAccess::InferredShared),
        ("match_take", incan_semantics_core::IncanInputAccess::Inferred),
        ("narrowed", incan_semantics_core::IncanInputAccess::InferredShared),
    ] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing immutable parameter shape")?;
        assert_eq!(body.params[0].input_access, access, "{name}: {body:#?}");
    }
    Ok(())
}

/// Read-only string callees, their ordinary callers, and the mutable, partial-target and consumed controls.
const READ_ONLY_STRING_SOURCE: &str = r#"
model Holder:
    text: str

model Greeter:
    name: str

    def greet(self, greeting: str) -> str:
        return f"{greeting} {self.name}"

    hello = partial greet(greeting="hello")

model Registration:
    kind: str

model RegistrationIndex:
    entries: dict[str, Registration]

    def shape(self, kind: str) -> int:
        if kind not in self.entries:
            return 0
        return len(self.entries[kind].kind)

    def registration(self, kind: str) -> int:
        self.shape(kind)
        return charge_registration(self.entries[kind])

const PREFIX: str = "pre"
static GREETING: str = "hello"

def ignored(text: str) -> int:
    return 1
def length(text: str) -> int:
    return len(text)
def sliced(text: str) -> int:
    return len(text[0:1])
def compared(text: str) -> bool:
    return text == "!"

def local() -> int:
    text = "payload"
    return ignored(text) + length(text) + sliced(text)
def forwarded(text: str) -> int:
    return ignored(text) + length(text) + sliced(text)
def field(holder: Holder) -> int:
    return ignored(holder.text) + length(holder.text) + sliced(holder.text)
def indexed(values: list[str]) -> int:
    return length(values[0])
def set_contains(values: set[str], text: str) -> bool:
    return text in values
def keyed_pair(key: str, value: int) -> int:
    return length(key) + value
def keyed_call(key: str, values: dict[str, int]) -> int:
    return keyed_pair(key, values[key])
def dictionary_key(values: dict[str, int], key: str) -> int:
    return values[key]
def optional_dictionary_key(values: dict[str, Option[bool | int]], key: str) -> str:
    match values[key]:
        int(number) => return f"int {number}"
        bool(truth) => return f"bool {truth}"
        None => return "absent"
def charge_registration(registration: Registration) -> int:
    return len(registration.kind)
def registration_lookup(entries: dict[str, Registration], kind: str) -> int:
    if kind not in entries:
        return 0
    return charge_registration(entries[kind])
def declaration_strings() -> int:
    return ignored(PREFIX) + ignored(GREETING)

enum Policy(str):
    Kept = "kept"

def policy(name: str) -> Option[Policy]:
    return Policy.from_value(name)

def moved(text: str) -> str:
    return text
def stored(text: str) -> list[str]:
    return [text]
def mutated(mut text: str) -> int:
    return len(text)
"#;

/// Read-only string callees and every ordinary caller storage shape retain a loan, while mutable, partial-target and
/// consumed parameters keep their by-value access.
#[test]
fn read_only_string_calls_borrow_the_callers_storage() -> Result<(), Box<dyn std::error::Error>> {
    let (_, _, mut module) = checked_seed(READ_ONLY_STRING_SOURCE)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );

    assert_parameter_access(
        &module,
        &["ignored", "length", "sliced", "compared"],
        0,
        incan_semantics_core::IncanInputAccess::InferredShared,
        "missing read-only string callee",
    )?;
    let sliced = named_body(&module, "sliced", "missing sliced string callee")?;
    assert!(
        !sliced.locals.iter().any(|local| {
            matches!(local.origin, bir::LocalOrigin::Temporary)
                && local.ty == super::IncanType::Primitive(super::IncanPrimitiveType::Str)
        }),
        "{sliced:#?}"
    );
    assert!(
        sliced.block.stmts.iter().any(|statement| {
            matches!(&statement.kind, bir::StatementKind::Call { args, .. }
            if matches!(args.first(), Some(bir::ArgumentElement::One(bir::Operand::Place(read)))
                if read.fact == bir::OwnershipFact::Borrow
                    && read.place.local_id() == Some(sliced.params[0].local)
                    && matches!(read.place.projection.as_slice(), [bir::PlaceElem::Slice { .. }])))
        }),
        "a sliced string must reach its observer as the caller's borrowed projection: {sliced:#?}"
    );
    assert_string_callers_lend(&module)?;
    assert_parameter_access(
        &module,
        &["moved", "stored"],
        0,
        incan_semantics_core::IncanInputAccess::Inferred,
        "missing ownership-changing string control",
    )?;
    let mutated = named_body(&module, "mutated", "missing mutable string control")?;
    assert_eq!(
        mutated.params[0].input_access,
        incan_semantics_core::IncanInputAccess::Inferred,
        "{mutated:#?}"
    );
    let indexed = named_body(&module, "indexed", "missing indexed string control")?;
    let Some(bir::ArgumentElement::One(bir::Operand::Place(read))) = first_argument_to(indexed, "length") else {
        return Err("missing indexed string call argument".into());
    };
    assert_eq!(
        indexed.locals[read.place.local_id().ok_or("missing indexed argument local")?.index()].ty,
        super::IncanType::Ref(Box::new(super::IncanType::Primitive(super::IncanPrimitiveType::Str))),
        "{indexed:#?}"
    );
    assert_parameter_access(
        &module,
        &[
            "set_contains",
            "dictionary_key",
            "optional_dictionary_key",
            "registration_lookup",
            "registration",
        ],
        1,
        incan_semantics_core::IncanInputAccess::InferredShared,
        "missing retained owned-string boundary",
    )?;
    let greet = named_body(&module, "greet", "missing partial-target boundary")?;
    assert_eq!(
        greet.params[1].input_access,
        incan_semantics_core::IncanInputAccess::Inferred,
        "{greet:#?}"
    );
    assert_string_key_temporaries(&module)?;
    let keyed_call = named_body(&module, "keyed_call", "missing keyed call control")?;
    let Some(bir::ArgumentElement::One(bir::Operand::Place(read))) = first_argument_to(keyed_call, "keyed_pair") else {
        return Err("missing keyed call argument".into());
    };
    assert_eq!(
        keyed_call.locals[read.place.local_id().ok_or("missing keyed argument local")?.index()].ty,
        super::IncanType::Ref(Box::new(super::IncanType::Primitive(super::IncanPrimitiveType::Str))),
        "{keyed_call:#?}"
    );
    Ok(())
}

/// A stored element is selected where its argument is written, ahead of every later argument, so an index out of range
/// fails before any of them runs. The element is lent unless a later argument changes its list, which gets a copy taken
/// at the same moment.
#[test]
fn an_indexed_argument_is_selected_before_the_later_arguments() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def both(name: str, count: int) -> int:
    return len(name) + count
def counted(values: list[str]) -> int:
    return len(values)
def grown(mut values: list[str]) -> int:
    values.append("c")
    return len(values)
def lent(values: list[str]) -> int:
    return both(values[5], counted(values))
def copied(mut values: list[str]) -> int:
    return both(values[5], grown(values))
"#;
    let (_, _, mut module) = checked_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let text = super::IncanType::Primitive(super::IncanPrimitiveType::Str);
    for (name, expected) in [
        ("lent", super::IncanType::Ref(Box::new(text.clone()))),
        ("copied", text),
    ] {
        let body = named_body(&module, name, "missing indexed argument")?;
        let Some(bir::ArgumentElement::One(bir::Operand::Place(read))) = first_argument_to(body, "both") else {
            return Err("missing indexed text argument".into());
        };
        let argument = read.place.local_id().ok_or("missing indexed argument local")?;
        assert_eq!(body.locals[argument.index()].ty, expected, "{body:#?}");
        let selected = body.block.stmts.iter().position(|statement| {
            matches!(&statement.kind, bir::StatementKind::Assign { place, .. } if place.local_id() == Some(argument))
        });
        let later = body
            .block
            .stmts
            .iter()
            .position(|statement| matches!(statement.kind, bir::StatementKind::Call { .. }));
        assert!(selected.is_some() && selected < later, "{body:#?}");
    }
    Ok(())
}

/// Every ordinary caller storage shape, a local, a forwarded parameter and a field, lends its text to each of the
/// three read-only string callees.
fn assert_string_callers_lend(module: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    for name in ["local", "forwarded", "field"] {
        let body = named_body(module, name, "missing string caller")?;
        let calls = body
            .block
            .stmts
            .iter()
            .filter_map(|statement| match &statement.kind {
                bir::StatementKind::Call {
                    callee: bir::Callee::Function(bir::CallableTarget::Named(target)),
                    args,
                    ..
                } if matches!(target.name.as_str(), "ignored" | "length" | "sliced") => args.first(),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 3, "{name}: {body:#?}");
        assert!(
            calls.iter().all(|argument| matches!(
                argument,
                bir::ArgumentElement::One(bir::Operand::Place(read))
                    if read.fact == bir::OwnershipFact::Borrow && !read.last_use
            )),
            "{name}: {body:#?}"
        );
    }
    Ok(())
}

/// A dictionary key read borrows its text through a reference temporary, while a temporary that hands the input to an
/// owned use, here `from_value`'s owned text, keeps its owned value.
fn assert_string_key_temporaries(module: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    let str_ref = super::IncanType::Ref(Box::new(super::IncanType::Primitive(super::IncanPrimitiveType::Str)));
    for name in ["dictionary_key", "optional_dictionary_key"] {
        let body = named_body(module, name, "missing dictionary-key boundary")?;
        assert!(
            body.locals
                .iter()
                .any(|local| { matches!(local.origin, bir::LocalOrigin::Temporary) && local.ty == str_ref }),
            "{name}: {body:#?}"
        );
    }
    for name in ["declaration_strings", "policy"] {
        let body = named_body(module, name, "missing owned-temporary control")?;
        assert!(
            body.locals
                .iter()
                .all(|local| { !matches!(local.origin, bir::LocalOrigin::Temporary) || local.ty != str_ref }),
            "{name}: {body:#?}"
        );
    }
    Ok(())
}

/// The first argument of the first named call to `target` in `body`.
fn first_argument_to<'body>(body: &'body bir::Body, target: &str) -> Option<&'body bir::ArgumentElement> {
    body.block.stmts.iter().find_map(|statement| match &statement.kind {
        bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Named(named)),
            args,
            ..
        } if named.name == target => args.first(),
        _ => None,
    })
}

/// A shared string input can lend the field on its own, but a later payload transfer needs the original snapshot.
#[test]
fn field_argument_only_lends_when_its_owner_stays_available() -> Result<(), Box<dyn std::error::Error>> {
    let (_, _, mut module) = checked_seed(
        "model Toolchain:\n    driver: str\ndef invoke(driver: str, toolchain: Option[Toolchain]) -> None:\n    pass\ndef lends() -> None:\n    toolchain = Toolchain(driver=\"rustc\")\n    invoke(toolchain.driver, None)\ndef transfers() -> None:\n    toolchain = Toolchain(driver=\"rustc\")\n    invoke(toolchain.driver, Some(toolchain))\n",
    )?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let text = super::IncanType::Primitive(super::IncanPrimitiveType::Str);
    for (name, expected) in [
        ("lends", super::IncanType::Ref(Box::new(text.clone()))),
        ("transfers", text),
    ] {
        let body = named_body(&module, name, "missing field argument caller")?;
        let argument = first_argument_to(body, "invoke").ok_or("missing field argument")?;
        let bir::ArgumentElement::One(bir::Operand::Place(read)) = argument else {
            return Err("field argument has no storage".into());
        };
        let local = read.place.local_id().ok_or("field argument has no frame local")?;
        assert_eq!(body.locals[local.index()].ty, expected);
    }
    Ok(())
}

/// The body named `name` in `module`; `missing` describes the absence.
fn named_body<'module>(
    module: &'module bir::BodyIrModule,
    name: &str,
    missing: &'static str,
) -> Result<&'module bir::Body, Box<dyn std::error::Error>> {
    Ok(module.bodies.iter().find(|body| body.name == name).ok_or(missing)?)
}

/// Assert that parameter `slot` of each named body has `access`.
fn assert_parameter_access(
    module: &bir::BodyIrModule,
    names: &[&str],
    slot: usize,
    access: incan_semantics_core::IncanInputAccess,
    missing: &'static str,
) -> Result<(), Box<dyn std::error::Error>> {
    for name in names {
        let body = named_body(module, name, missing)?;
        assert_eq!(body.params[slot].input_access, access, "{name}: {body:#?}");
    }
    Ok(())
}

/// Prove a read lent to one input and moved to another of the same call clones for the move, so the callee's loan
/// never reads moved storage. The input the callee returns is consumed and keeps its by-value access.
pub(super) fn assert_lent_and_moved_read() -> Result<(), Box<dyn std::error::Error>> {
    let source = "model Item:\n    count: int\ndef both(kept: Item, taken: Item) -> Item:\n    total = kept.count\n    return taken\ndef caller(item: Item) -> Item:\n    return both(item, item)\n";
    let (_, _, mut module) = checked_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let both = module
        .bodies
        .iter()
        .find(|body| body.name == "both")
        .ok_or("missing lending callee")?;
    assert_eq!(
        both.params[0].input_access,
        incan_semantics_core::IncanInputAccess::InferredShared,
        "{both:#?}"
    );
    assert_eq!(
        both.params[1].input_access,
        incan_semantics_core::IncanInputAccess::Inferred,
        "{both:#?}"
    );
    let returned = both.block.stmts.iter().find_map(|statement| match &statement.kind {
        bir::StatementKind::Return {
            value: Some(bir::Operand::Place(read)),
        } => Some(read.fact),
        _ => None,
    });
    assert_eq!(returned, Some(bir::OwnershipFact::Move), "{both:#?}");
    let caller = module
        .bodies
        .iter()
        .find(|body| body.name == "caller")
        .ok_or("missing lending caller")?;
    let facts = caller.block.stmts.iter().find_map(|statement| match &statement.kind {
        bir::StatementKind::Call { args, .. } => Some(
            args.iter()
                .filter_map(|argument| match argument {
                    bir::ArgumentElement::One(bir::Operand::Place(read)) => Some(read.fact),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        ),
        _ => None,
    });
    assert_eq!(
        facts,
        Some(vec![bir::OwnershipFact::Borrow, bir::OwnershipFact::Clone]),
        "{caller:#?}"
    );
    Ok(())
}

const GENERIC_READS_SOURCE: &str = r#"
model Held:
    label: str

model Shelf[T with (Clone, Ord)]:
    items: list[T]
    slots: list[Option[T]]

    def count_below(self, target: T) -> int:
        mut count = 0
        for item in self.items:
            if item < target:
                count += 1
        return count

    def count_equal(self, target: T) -> int:
        mut count = 0
        for found in self.items:
            if found == target:
                count += 1
        for index in range(len(self.slots)):
            match self.slots[index]:
                Some(slot) =>
                    if slot == target:
                        count += 1
                None => pass
        return count

    def keep(mut self, item: T) -> None:
        self.items.append(item)

def index_less[T with (Clone, Ord)](values: list[T], index: int, target: T) -> bool:
    return values[index] < target

def same[T with Eq](left: T, right: T) -> bool:
    return left == right

def forwarded[T with Eq](left: T, right: T) -> bool:
    return same(left, right)

def kept[T with Clone](value: T) -> list[T]:
    return [value]

def labeled[T with Eq](value: T, name: str, held: Held) -> int:
    if value == value:
        return len(name) + len(held.label)
    return 0

def forward[F with Callable[(int) -> int]](run: F) -> int:
    return run(2)

def stored_below[T with (Clone, Ord)](slots: list[Option[T]], target: T) -> int:
    mut count = 0
    for index in range(len(slots)):
        match slots[index]:
            Some(stored) =>
                if stored < target:
                    count += 1
            None => pass
    return count

def copied[T with Clone](values: list[T]) -> list[T]:
    mut copies: list[T] = []
    for value in values:
        copies.append(value)
    return copies

def read[K](value: K) -> int:
    return 1

def viewed[K](value: Borrowed[K]) -> int:
    return 1

def paired[K](left: K, right: K) -> int:
    return 1

def handed[T](values: list[T], slot: Option[T]) -> int:
    mut count = 0
    for given in values:
        count += read(given) + viewed(given)
    match slot:
        Some(stored) => count += read(stored)
        None => pass
    return count

def passed[U with (Clone, Ord)](shelf: Shelf[U], values: list[U]) -> int:
    mut count = 0
    for given in values:
        count += shelf.count_below(given)
    return count

def widened[T](values: list[T], slot: Option[T]) -> int:
    mut count = 0
    for given in values:
        count += paired(slot, given)
    return count

def handed_over[T](value: T) -> int:
    return read(value)

def named(name: str, count: int) -> int:
    return read(name) + read(count)

model Pair[T]:
    left: T
    rank: int

def rows[T](table: list[list[T]], pairs: list[Pair[T]], view: Borrowed[list[T]]) -> int:
    mut count = 0
    for row in table:
        for cell in row:
            count += read(cell)
    for pair in pairs:
        count += pair.rank
    for seen in view:
        count += read(seen)
    return count

def closed_rows(table: list[list[int]], entries: list[dict[str, int]], pairs: list[tuple[int, str]]) -> int:
    mut count = 0
    for row in table:
        count += len(row)
    for entry in entries:
        count += entry["a"]
    for pair in pairs:
        count += pair.0
    return count

def closed_payload(slot: Option[dict[str, int]]) -> int:
    match slot:
        Some(stored) => return len(stored)
        None => return 0
"#;

/// A plain input of a generic function or a generic model's method is lent when its body only reads it: compared,
/// tested for equality, or handed on to another such input. An input the body stores, and a type parameter it calls as
/// a Callable, keep their by-value passing. A loop item or a match payload of a plain type parameter that the body only
/// reads, ordering or equality through its bound included, is an inferred loan that keeps its type for each instance to
/// settle, and one it stores is not. A call into another generic callable, or into a method of another instance, is
/// compared at the call's type arguments, so a parameter's name decides nothing, and a value the call converts is not
/// lent.
#[test]
fn a_generic_frame_lends_the_plain_inputs_it_only_reads() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::IncanInputAccess;
    let (_, _, mut module) = super::seed::checked_callable_seed(GENERIC_READS_SOURCE)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let access = |name: &str| -> Result<Vec<IncanInputAccess>, String> {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or_else(|| format!("missing body {name}"))?;
        Ok(body.params.iter().map(|parameter| parameter.input_access).collect())
    };
    let (shared, inferred) = (IncanInputAccess::InferredShared, IncanInputAccess::Inferred);
    assert_eq!(access("index_less")?.last(), Some(&shared));
    assert_eq!(access("same")?, vec![shared, shared]);
    assert_eq!(access("forwarded")?, vec![shared, shared]);
    assert_eq!(access("kept")?, vec![inferred]);
    assert_eq!(access("labeled")?, vec![shared, shared, shared]);
    assert_eq!(access("count_below")?.last(), Some(&shared));
    assert_eq!(access("keep")?.last(), Some(&inferred));
    assert_eq!(access("forward")?, vec![inferred]);
    let binding = |body: &str, name: &str| -> Result<(super::IncanType, bool), Box<dyn std::error::Error>> {
        let local = named_body(&module, body, "missing generic reader")?
            .locals
            .iter()
            .find(|local| local.name.as_deref() == Some(name))
            .ok_or("missing generic binding")?;
        Ok((local.ty.clone(), local.inferred_loan))
    };
    let parameter = super::IncanType::TypeVar("T".into());
    let lent = (parameter.clone(), true);
    assert_eq!(binding("count_below", "item")?, lent);
    assert_eq!(binding("stored_below", "stored")?, lent);
    assert_eq!(binding("count_equal", "found")?, lent);
    assert_eq!(binding("count_equal", "slot")?, lent);
    assert_eq!(binding("copied", "value")?, (parameter.clone(), false));
    assert_eq!(binding("handed", "given")?, lent);
    assert_eq!(binding("handed", "stored")?, lent);
    let argument = super::IncanType::TypeVar("U".into());
    assert_eq!(binding("passed", "given")?, (argument, true));
    assert_eq!(binding("widened", "given")?, (parameter, false));
    assert_eq!(access("handed_over")?, vec![shared]);
    assert_eq!(access("named")?, vec![shared, inferred]);
    Ok(())
}

/// A loop item or a match payload that is a collection, a tuple or an instantiated generic model is lent where the body
/// only reads it, in a generic frame and a closed one, and so is an item of a list reached through a written loan.
#[test]
fn a_frame_lends_the_compound_items_it_only_reads() -> Result<(), Box<dyn std::error::Error>> {
    let (_, _, mut module) = super::seed::checked_callable_seed(GENERIC_READS_SOURCE)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    for (body, name) in [
        ("rows", "row"),
        ("rows", "pair"),
        ("closed_rows", "row"),
        ("closed_rows", "entry"),
        ("closed_rows", "pair"),
        ("closed_payload", "stored"),
    ] {
        let local = named_body(&module, body, "missing compound reader")?
            .locals
            .iter()
            .find(|local| local.name.as_deref() == Some(name))
            .ok_or("missing compound binding")?;
        assert!(
            local.inferred_loan && matches!(local.ty, super::IncanType::Ref(_)),
            "{body}.{name}: {}",
            local.ty
        );
    }
    for name in ["cell", "seen"] {
        let local = named_body(&module, "rows", "missing generic rows")?
            .locals
            .iter()
            .find(|local| local.name.as_deref() == Some(name))
            .ok_or("missing generic cell")?;
        assert!(
            local.inferred_loan && matches!(local.ty, super::IncanType::TypeVar(_)),
            "{name}"
        );
    }
    Ok(())
}
