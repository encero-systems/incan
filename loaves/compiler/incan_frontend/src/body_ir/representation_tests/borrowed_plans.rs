//! RFC 164: what a borrow does lowers to a native plan. A borrowed scalar is read through its reference by an
//! operator, a condition or an owned use; a value assigned to an exclusive borrow replaces what it borrows; an owned
//! `mut` local is lent to an exclusive parameter; a local borrow takes a reference to its value. Plans are proven in
//! the Incan spelling: the Rust spelling is refused before lowering.

use super::{AbiV0RuntimeRequirement, BodyIrContext, IncanType, ProviderOperationCatalog, TypeChecker, bir};
use std::collections::BTreeMap;

/// The native spellings of a shared and an exclusive borrow, padded to the width of the explicit ones.
const NATIVE: (&str, &str) = ("&         {}", "&mut         {}");
/// The explicit spellings of a shared and an exclusive borrow.
const EXPLICIT: (&str, &str) = ("Borrowed[{}]", "BorrowedMut[{}]");

/// Expand `{borrow:T}` and `{borrow_mut:T}` markers with one pair of spellings.
fn spelled(template: &str, (shared, exclusive): (&str, &str)) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let marker = &rest[start + 1..start + end];
        match marker.split_once(':') {
            Some(("borrow", name)) => out.push_str(&shared.replace("{}", name)),
            Some(("borrow_mut", name)) => out.push_str(&exclusive.replace("{}", name)),
            _ => out.push_str(&rest[start..=start + end]),
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

/// Check and build one library module's Body IR. A refused Rust reference spelling is set aside, so the plans of both
/// spellings can be compared.
pub(super) fn body_ir_module(source: &str) -> Result<bir::BodyIrModule, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    let directory = tempfile::tempdir()?;
    checker.set_loaves(crate::typechecker::diagnostic_test_support::callable_prelude(
        directory.path(),
    )?);
    if let Err(errors) = checker.check_test_program(&program) {
        let errors: Vec<_> = errors
            .iter()
            .filter(|error| !error.message.contains("in Incan, not `&"))
            .collect();
        if !errors.is_empty() {
            return Err(format!("{errors:?}").into());
        }
    }
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    Ok(crate::body_ir::build_body_ir_module(&program, &[], &facts, &context))
}

/// Check, build and lower one library module, returning each named function's rendered locals and plan.
fn planned(source: &str) -> Result<BTreeMap<String, String>, Box<dyn std::error::Error>> {
    Ok(rendered(&lowered(source)?))
}

/// Check, build and lower one library module into its unit plan.
pub(super) fn lowered(source: &str) -> Result<incan_lowering::Plan, Box<dyn std::error::Error>> {
    let module = body_ir_module(source)?;
    lower_modules(source, std::slice::from_ref(&module))
}

/// Lower already checked modules, including linked-storage fixtures, through the ordinary unit planner.
pub(super) fn lower_modules(
    source: &str,
    modules: &[bir::BodyIrModule],
) -> Result<incan_lowering::Plan, Box<dyn std::error::Error>> {
    lower_recorded_modules(source, modules, std::sync::Arc::default())
}

/// Exercise the native entry's detached executable custody instead of keeping statements in declaration headers.
pub(super) fn lowered_retained(source: &str) -> Result<incan_lowering::Plan, Box<dyn std::error::Error>> {
    let mut module = body_ir_module(source)?;
    let mut recorded = incan_lowering::RecordedLayouts::default();
    let _resident = recorded.admit_authored_modules(
        [incan_lowering::AuthoredModule {
            module: &mut module,
            source,
            keep_resident: false,
            retained_meanings: None,
            native_meanings: None,
        }],
        incan_lowering::BodyCustody::Lowering,
    )?;
    assert!(module.bodies.iter().all(|body| body.block.stmts.is_empty()));
    lower_recorded_modules(source, &[module], std::sync::Arc::new(recorded))
}

/// Both source fixtures and native-custody fixtures use the same unit planner with their checked body authority.
fn lower_recorded_modules(
    source: &str,
    modules: &[bir::BodyIrModule],
    recorded_layouts: std::sync::Arc<incan_lowering::RecordedLayouts>,
) -> Result<incan_lowering::Plan, Box<dyn std::error::Error>> {
    let inputs = incan_lowering::SourceInputs {
        sources: modules.iter().map(|_| source.to_owned()).collect(),
        files: (0..modules.len())
            .map(|index| {
                if index == 0 {
                    "app.incn".into()
                } else {
                    format!("producer{index}.incn")
                }
            })
            .collect(),
        recorded_layouts,
        ..Default::default()
    };
    let mut published = Vec::new();
    let plan = match incan_lowering::unit_plan(
        modules,
        &inputs,
        0,
        "library",
        &mut published,
        &mut incan_lowering::PlanAdmissions::default(),
    )? {
        incan_lowering::UnitPlanning::Complete(Some(plan)) => plan,
        incan_lowering::UnitPlanning::Complete(None) => return Err("no plan".into()),
        incan_lowering::UnitPlanning::NeedsRuntime(_, requirements) => {
            return Err(format!("needs runtime {requirements:?}").into());
        }
    };
    Ok(plan)
}

/// Each function's rendered locals and plan, by name.
fn rendered(plan: &incan_lowering::Plan) -> BTreeMap<String, String> {
    plan.functions
        .iter()
        .map(|function| {
            (
                function.name.clone(),
                format!("{:?} {:?}", function.locals, function.blocks),
            )
        })
        .collect()
}

/// The rendered plan of the function named `name`.
fn function<'a>(plans: &'a BTreeMap<String, String>, name: &str) -> Result<&'a String, String> {
    plans
        .get(name)
        .ok_or_else(|| format!("missing planned function {name}"))
}

/// Operators, a condition and an owned use read a borrowed scalar through its reference.
#[test]
fn borrowed_scalars_are_read_through_their_reference() -> Result<(), Box<dyn std::error::Error>> {
    let template = "def add(x: {borrow:int}) -> int:\n    return x + 1\n\ndef negate(x: {borrow:int}) -> int:\n    return -x\n\ndef less(a: {borrow:int}, b: int) -> bool:\n    return a < b\n\ndef check(flag: {borrow:bool}) -> int:\n    if flag:\n        return 1\n    return 0\n\ndef peek(x: {borrow:int}) -> int:\n    return x\n\ndef copy_out(flag: {borrow_mut:bool}) -> bool:\n    return flag\n";
    for spelling in [EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        for name in ["add", "negate", "less", "peek"] {
            assert!(
                function(&plans, name)?.contains("projection=Deref(Int)"),
                "{name}: {}",
                function(&plans, name)?
            );
        }
        for name in ["check", "copy_out"] {
            assert!(
                function(&plans, name)?.contains("projection=Deref(Bool)"),
                "{name}: {}",
                function(&plans, name)?
            );
        }
    }
    Ok(())
}

/// A value assigned to an exclusive borrow, or combined into it, replaces what the borrow names: a scalar, text and
/// a list.
#[test]
fn writes_through_an_exclusive_borrow_replace_its_referent() -> Result<(), Box<dyn std::error::Error>> {
    let template = "def set(mut x: {borrow_mut:int}) -> None:\n    x = 3\n\ndef bump(mut x: {borrow_mut:int}, step: {borrow:int}) -> None:\n    x += step\n\ndef rename(mut text: {borrow_mut:str}) -> None:\n    text = \"changed\"\n\ndef reset(mut items: {borrow_mut:list[int]}) -> None:\n    items = [1]\n";
    for spelling in [EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        for (name, referent) in [
            ("set", "Deref(Int)"),
            ("bump", "Deref(Int)"),
            ("rename", "Deref(String)"),
            ("reset", "Deref(List(Int, 1))"),
        ] {
            let plan = function(&plans, name)?;
            assert!(
                plan.contains(&format!("Assign(Place(local=1, projection={referent}")),
                "{name}: {plan}"
            );
        }
    }
    // The ownership check tells the author to clone a writable alias before changing it; the clone owns a copy.
    let aliases = planned(
        "def grow(mut counts: dict[str, int], mut seen: set[int]) -> int:\n    counts_copy = counts.clone()\n    seen_copy = seen.clone()\n    counts[\"b\"] = 2\n    seen.add(2)\n    return len(counts_copy) + len(seen_copy)\n",
    )?;
    let grow = function(&aliases, "grow")?;
    for referent in ["Deref(Dict(Str, Int))", "Deref(Set(Int))"] {
        assert!(grow.contains(referent), "{referent}: {grow}");
    }
    let source = r#"
class Cart:
    pub items: list[str]

async def pause() -> None:
    pass

async def tally(mut cart: Cart) -> int:
    mut items = cart.items
    items.append("plum")
    await pause()
    items.append("fig")
    return len(cart.items)

async def observe(mut cart: Cart) -> int:
    if true:
        await pause()
    return await tally(cart)
"#;
    let plans = planned(source)?;
    let tally = function(&plans, "__incan_async_body_tally")?;
    assert!(tally.contains("ModelMutRef(") && tally.contains("Await("), "{tally}");
    let constructors: Vec<_> = plans
        .iter()
        .filter(|(name, _)| name.starts_with("__incan_future_ctor_") && name.contains("observe"))
        .collect();
    assert_eq!(constructors.len(), 2);
    let (name, future) = constructors
        .into_iter()
        .find(|(_, plan)| plan.contains("ModelMutRef("))
        .ok_or("missing ordinary caller's tally future constructor")?;
    let edited = planned(&source.replace("if true:", "if false:"))?;
    assert_eq!(
        edited
            .iter()
            .filter(|(name, _)| name.starts_with("__incan_future_ctor_") && name.contains("observe"))
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        [name],
        "folding away an earlier request changed the later checked helper identity"
    );
    assert_eq!(function(&edited, name)?, future);
    // The async runtime requirement is read off the bodies that need it: every async body records it, and an ordinary
    // function records none.
    let module = body_ir_module(&format!(
        "{source}\ndef count(cart: Cart) -> int:\n    return len(cart.items)\n"
    ))?;
    let records_async = |body: &bir::Body| {
        body.runtime_requirements
            .contains(&AbiV0RuntimeRequirement::AsyncRuntime)
    };
    let async_bodies: Vec<&bir::Body> = module
        .bodies
        .iter()
        .filter(|body| body.name.contains("tally"))
        .collect();
    assert!(
        !async_bodies.is_empty() && async_bodies.iter().all(|body| records_async(body)),
        "{async_bodies:?}"
    );
    let count = module
        .bodies
        .iter()
        .find(|body| body.name == "count")
        .ok_or("missing ordinary body")?;
    assert!(!records_async(count), "{:?}", count.runtime_requirements);
    Ok(())
}

/// A chained assignment writes through the checked field projection for all writable local alias spellings.
#[test]
fn chained_assignment_uses_the_alias_field_place() -> Result<(), Box<dyn std::error::Error>> {
    for annotation in ["", ": list[str]", ": BorrowedMut[list[str]]"] {
        assert_chain_writes_alias_field(annotation)?;
    }
    Ok(())
}

/// Check the writable alias against the parameter's exact projected field in Body IR.
fn assert_chain_writes_alias_field(annotation: &str) -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
class Cart:
    pub items: list[str]

def fresh() -> list[str]:
    return ["pear"]

def replace(mut cart: Cart) -> None:
    mut items@annotation@ = cart.items
    mut saved: Option[list[str]] = None
    items = saved = fresh()
"#;
    let module = body_ir_module(&source.replace("@annotation@", annotation))?;
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "replace")
        .ok_or("missing replacement body")?;
    let root = body.params.first().ok_or("missing cart parameter")?.local;
    let is_items = |place: &bir::Place| {
        place.local_id() == Some(root)
            && matches!(place.projection.as_slice(),
                [bir::PlaceElem::Field { name, canonical: Some(_), .. }] if name == "items")
    };
    let borrowed_slot = body.block.stmts.iter().find_map(|statement| match &statement.kind {
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } if read.fact == bir::OwnershipFact::MutBorrow && is_items(&read.place) => place.local_id(),
        _ => None,
    });
    assert!(
        body.block.stmts.iter().any(|statement| {
            let bir::StatementKind::Assign { place, .. } = &statement.kind else {
                return false;
            };
            is_items(place)
                || (borrowed_slot.is_some()
                    && place.local_id() == borrowed_slot
                    && matches!(place.projection.as_slice(), [bir::PlaceElem::Deref]))
        }),
        "chain did not write the checked cart.items place: {:?}",
        body.block
    );
    Ok(())
}

/// A borrowed result must declare its source. Its native callee returns a reference that its caller reads through.
#[test]
fn borrowed_results_reached_from_their_source_plan_as_native_results() -> Result<(), Box<dyn std::error::Error>> {
    let template = "def first(values: {borrow:list[int]}, position: int) -> {borrow:int}{source}:\n    item: {borrow:int} = values[position]\n    return item\n\ndef total(values: list[int]) -> int:\n    chosen = first(values, 0)\n    return chosen + 1\n";
    let written = spelled(template, EXPLICIT);
    let Err(refusal) = body_ir_module(&written.replace("{source}", "")) else {
        return Err("a borrowed return without a source was accepted".into());
    };
    assert!(refusal.to_string().contains("INCAN-T0124"), "{refusal}");
    let plan = lowered(&written.replace("{source}", " from values"))?;
    let first = plan
        .functions
        .iter()
        .find(|frame| frame.name == "first")
        .ok_or("missing view function")?;
    use incan_lowering::PlanType;
    assert_eq!(first.return_type, PlanType::ScalarRef(vec![PlanType::Int]));
    let plans = rendered(&plan);
    let caller = function(&plans, "total")?;
    assert!(caller.contains("projection=Deref(Int)"), "{caller}");
    Ok(())
}

/// An owned `mut` local is lent to an exclusive parameter, and a local borrow takes a reference to its value. A local
/// borrow of an element of a read-only list parameter is the reference the slice's element accessor returns.
#[test]
fn owned_values_are_lent_to_borrows() -> Result<(), Box<dyn std::error::Error>> {
    let template = "model Counter:\n    value: int\n\ndef bump(mut c: {borrow_mut:Counter}) -> None:\n    c.value = c.value + 1\n\ndef lend() -> int:\n    mut c = Counter(value=1)\n    bump(c)\n    return c.value\n\ndef first(items: list[int]) -> int:\n    head: {borrow:int} = items[0]\n    return head + 1\n\ndef alias(mut value: int) -> int:\n    mut view: {borrow_mut:int} = value\n    view = 7\n    return value\n";
    for spelling in [EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        assert!(
            function(&plans, "lend")?.contains("MutBorrow("),
            "{}",
            function(&plans, "lend")?
        );
        assert!(
            function(&plans, "first")?.contains("collections::list_get"),
            "{}",
            function(&plans, "first")?
        );
        assert!(
            function(&plans, "first")?.contains("projection=Deref(Int)"),
            "{}",
            function(&plans, "first")?
        );
        let alias = function(&plans, "alias")?;
        assert!(alias.contains("MutBorrow("), "{alias}");
        assert!(alias.contains("projection=Deref(Int)"), "{alias}");
    }
    Ok(())
}

/// Builtin collection, text, and bytes operations plan through the checked reference in either borrow spelling.
#[test]
fn builtin_methods_through_borrows_plan_on_their_referent() -> Result<(), Box<dyn std::error::Error>> {
    let template = r#"def grow(mut items: {borrow_mut:list[int]}) -> None:
    items.append(1)

def size(items: {borrow:list[int]}) -> int:
    return items.count(1) + len(items)

def names(table: {borrow:dict[str, int]}) -> int:
    return len(table.keys())

def text(word: {borrow:str}) -> str:
    return word.upper()

def text_length(word: {borrow:str}) -> int:
    return len(word)
"#;
    for spelling in [NATIVE, EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        for name in ["grow", "size", "names", "text"] {
            let plan = function(&plans, name)?;
            assert!(!plan.contains("nsupported"), "{name}: {plan}");
        }
        let length = function(&plans, "text_length")?;
        assert!(length.contains("length_text"), "{length}");
    }
    let bytes = planned(
        r#"def byte_width(data: Borrowed[bytes]) -> int:
    alias: Borrowed[bytes] = data
    return len(alias.as_slice()) + len((alias.as_slice())) + len(alias[:2])
"#,
    )?;
    let plan = function(&bytes, "byte_width")?;
    assert!(!plan.contains("nsupported"), "{plan}");
    Ok(())
}

/// `len()` of a borrowed model measures the model it borrows through that model's length hook, as calling the hook
/// does, for a shared and an exclusive borrow.
#[test]
fn length_of_a_borrowed_model_calls_its_length_hook() -> Result<(), Box<dyn std::error::Error>> {
    let template = r#"model Bag:
    pub items: list[int]

    def __len__(self) -> int:
        return len(self.items)

def measured(bag: {borrow:Bag}) -> int:
    return len(bag)

def measured_mut(mut bag: {borrow_mut:Bag}) -> int:
    return len(bag)
"#;
    let plans = planned(&spelled(template, EXPLICIT))?;
    let hook = "__len__";
    let encoded = format!(
        "_method_{}_{}_",
        hook.len(),
        hook.bytes().map(|byte| byte.to_string()).collect::<Vec<_>>().join("_")
    );
    let hook = plans
        .keys()
        .find(|name| name.contains(&encoded))
        .ok_or("missing planned length hook")?;
    for name in ["measured", "measured_mut"] {
        let plan = function(&plans, name)?;
        assert!(plan.contains(hook.as_str()), "{name}: {plan}");
    }
    Ok(())
}

/// An unannotated local bound to a borrowed collection or byte input names that input's reference, so it plans like
/// the input itself instead of taking a reference to the reference.
#[test]
fn a_local_bound_to_a_borrowed_input_names_its_reference() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def size(values: Borrowed[list[int]]) -> int:\n    alias = values\n    again = alias\n    return len(again) + len(alias)\n\ndef keys(table: Borrowed[dict[str, int]]) -> int:\n    alias = table\n    return len(alias)\n\ndef has(seen: Borrowed[set[int]]) -> bool:\n    alias = seen\n    return 1 in alias\n\ndef width(data: Borrowed[bytes]) -> int:\n    alias = data\n    return len(alias)\n";
    let plans = planned(source)?;
    for name in ["size", "keys", "has", "width"] {
        let plan = function(&plans, name)?;
        assert!(!plan.contains("nsupported"), "{name}: {plan}");
    }
    Ok(())
}

/// Explicit-route shapes that a borrow parameter now reaches on the native route (release C11a's contracts), in both
/// spellings, plan without an unsupported operation: a carried view taken through an exclusive borrow's receiver, a
/// field view of a shared borrow passed on, a closure reading an exclusive borrow, a match on a borrowed scalar, and
/// a local exclusive reborrow written through.
#[test]
fn explicit_route_shapes_plan_through_borrow_parameters() -> Result<(), Box<dyn std::error::Error>> {
    let template = "class Counter:\n    pub value: int\n    pub open: bool\n\n    pub def bump(mut self) -> Result[Reference[Self], str] from self:\n        if not self.open:\n            return Err(\"closed\")\n        self.value += 1\n        return Ok(self)\n\nclass Entry:\n    pub key: str\n    pub size: int\n\ndef bump_twice(mut counter: {borrow_mut:Counter}) -> Result[int, str]:\n    mut view = counter.bump()?\n    view.value += 1\n    return Ok(view.value)\n\ndef key_of(entry: Borrowed[Entry]) -> Borrowed[str] from entry.key:\n    return entry.key\n\ndef measured(key: {borrow:str}) -> int:\n    return len(key)\n\ndef describe(entry: {borrow:Entry}) -> int:\n    return measured(key_of(entry)) + entry.size\n\ndef exclusive_capture(mut counter: {borrow_mut:Counter}) -> int:\n    read: Callable[() -> int] = () => counter.value\n    seen = read()\n    counter.value += 2\n    return seen + counter.value\n\ndef stored(value: {borrow:int}) -> int:\n    match value:\n        1 => return 10\n        _ => return 20\n\ndef update(mut value: {borrow_mut:str}) -> int:\n    mut view: {borrow_mut:str} = value\n    length = len(view)\n    view = f\"{view}!\"\n    return length\n";
    for spelling in [EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        for name in ["bump_twice", "describe", "exclusive_capture", "stored", "update"] {
            let plan = function(&plans, name)?;
            assert!(!plan.contains("nsupported"), "{name}: {plan}");
        }
    }

    let source = r#"
class Cart:
    pub items: list[str]

def add_twice(mut cart: Cart) -> None:
    mut items = cart.items
    add: Callable[(str) -> None] = (item) => items.append(item)
    add("plum")
    add("fig")
    println(cart.items)

def call_twice(callback: Callable[(str) -> None]) -> None:
    callback("plum")
    callback("fig")

def forward_twice(mut cart: Cart) -> None:
    mut items = cart.items
    add: Callable[(str) -> None] = (item) => items.append(item)
    call_twice(add)
    println(cart.items)

def show_twice(cart: Cart) -> None:
    items = cart.items
    show: Callable[(str) -> None] = (item) => println(f"{item}: {len(items)}")
    call_twice(show)

def count_items(mut cart: Cart) -> int:
    items = cart.items
    count: Callable[() -> int] = () => len(items)
    return count()
"#;
    let (_, _, module) = super::seed::checked_callable_seed(source)?;
    for (name, expected) in [
        ("count_items", bir::OwnershipFact::Borrow),
        ("add_twice", bir::OwnershipFact::MutBorrow),
    ] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing body")?;
        let (capture, local) = body
            .block
            .stmts
            .iter()
            .find_map(|statement| match &statement.kind {
                bir::StatementKind::Assign {
                    rvalue:
                        bir::Rvalue::Closure {
                            captured_operands,
                            body,
                            ..
                        },
                    ..
                } => match (captured_operands.as_slice(), body.capture_locals.as_slice()) {
                    ([bir::Operand::Place(capture)], [local]) => Some((capture, local)),
                    _ => None,
                },
                _ => None,
            })
            .ok_or("missing checked field capture")?;
        assert_eq!(capture.fact, expected, "{name}");
        assert!(!capture.last_use, "{name}");
        assert_eq!(capture.place.local_id(), Some(body.params[0].local), "{name}");
        assert!(matches!(
            capture.place.projection.last(),
            Some(bir::PlaceElem::Field { name, canonical: Some(_), .. }) if name == "items"
        ));
        assert_eq!(
            matches!(body.locals[local.index()].ty, IncanType::RefMut(_)),
            expected == bir::OwnershipFact::MutBorrow,
            "{name}"
        );
    }
    let plans = planned(source)?;
    let writable = function(&plans, "add_twice")?;
    assert!(!writable.contains("nsupported"), "{writable}");
    assert_eq!(writable.matches("CallExclusiveClosure").count(), 2, "{writable}");
    let forwarded = function(&plans, "forward_twice")?;
    assert!(!forwarded.contains("nsupported"), "{forwarded}");
    let helper = function(&plans, "call_twice")?;
    assert!(!helper.contains("nsupported"), "{helper}");
    assert_eq!(helper.matches("CallLendingClosure").count(), 2, "{helper}");
    let forwarded_shared = function(&plans, "show_twice")?;
    assert!(!forwarded_shared.contains("nsupported"), "{forwarded_shared}");
    let shared = function(&plans, "count_items")?;
    assert!(!shared.contains("nsupported"), "{shared}");
    assert_eq!(shared.matches("CallBorrowingClosure").count(), 1, "{shared}");
    Ok(())
}

/// A list of shared borrows is probed with the shared borrow itself, in both spellings, and plans without an
/// unsupported operation.
#[test]
fn membership_probes_a_list_of_borrows_with_the_borrow() -> Result<(), Box<dyn std::error::Error>> {
    let template = "def has_reference(value: {borrow:int}) -> bool:\n    values: list[{borrow:int}] = [value]\n    return value in values\n";
    for spelling in [NATIVE, EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        let plan = function(&plans, "has_reference")?;
        assert!(!plan.contains("nsupported"), "{plan}");
    }
    Ok(())
}

/// A view method called through an exclusive borrow names the borrowed value as `Self`, so its carried result holds
/// a borrow of that value, never a borrow of the borrow, in both spellings.
#[test]
fn views_through_a_borrow_take_the_borrowed_value_as_self() -> Result<(), Box<dyn std::error::Error>> {
    let template = "class Counter:\n    pub value: int\n    pub open: bool\n\n    pub def bump(mut self) -> Result[Reference[Self], str] from self:\n        if not self.open:\n            return Err(\"closed\")\n        self.value += 1\n        return Ok(self)\n\ndef bump_twice(mut counter: {borrow_mut:Counter}) -> Result[int, str]:\n    mut view = counter.bump()?\n    view.value += 1\n    return Ok(view.value)\n";
    for spelling in [EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        let plan = function(&plans, "bump_twice")?;
        assert!(!plan.contains("Ref([Model"), "{plan}");
    }
    Ok(())
}

/// An exclusive view stored in a list is reborrowed when a local exclusive borrow binds the element, and written
/// through, in both spellings.
#[test]
fn stored_exclusive_views_are_reborrowed_by_a_local_borrow() -> Result<(), Box<dyn std::error::Error>> {
    let template = "class Entry:\n    pub key: str\n    pub size: int\n\ndef edit_key(mut entry: {borrow_mut:Entry}) -> Reference[str] from entry.key:\n    return entry.key\n\ndef edit_stored_view(mut entry: {borrow_mut:Entry}) -> None:\n    mut keys = [edit_key(entry)]\n    mut key: {borrow_mut:str} = keys[0]\n    key = \"Leiden\"\n";
    for spelling in [EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        let plan = function(&plans, "edit_stored_view")?;
        assert!(!plan.contains("nsupported"), "{plan}");
    }
    Ok(())
}

/// `+` joins a literal and borrowed text into owned text, in both spellings, and plans without an unsupported
/// operation.
#[test]
fn borrowed_text_concatenates_into_owned_text() -> Result<(), Box<dyn std::error::Error>> {
    let template = "def prefixed(value: {borrow:str}) -> str:\n    return \"prefix:\" + value\n";
    for spelling in [NATIVE, EXPLICIT] {
        let plans = planned(&spelled(template, spelling))?;
        let plan = function(&plans, "prefixed")?;
        assert!(!plan.contains("nsupported"), "{plan}");
    }
    Ok(())
}

/// A read-only list parameter, inferred or `Borrowed`, is lent as a slice of its caller's list. Length, indexing, a
/// field of an element, iteration and comprehension, membership, `count` and `index`, equality, `join`, and lending the
/// slice on to another slice input read it in place; cloning it copies its elements. A list the body returns or stores
/// is taken owned instead (`stored_collection_inputs`). A caller lends an owned list, a list field and a stored list
/// element through their slice views. A `mut` list and a byte string keep their vector reference.
#[test]
fn read_only_list_inputs_lend_slices() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Point:
    x: int

model Bag:
    items: list[int]

def size(values: list[int]) -> int:
    return len(values)

def at(values: list[int], index: int) -> int:
    return values[index]

def first_x(points: list[Point]) -> int:
    return points[0].x

def total(values: list[int]) -> int:
    mut sum = 0
    for value in values:
        sum += value
    return sum

def doubled(values: list[int]) -> list[int]:
    return [value * 2 for value in values]

def has(values: list[int]) -> bool:
    return 3 in values

def counted(values: list[int]) -> int:
    return values.count(3) + values.index(3)

def same(values: list[int], others: list[int]) -> bool:
    return values == others

def joined(names: list[str]) -> str:
    return ", ".join(names)

def peek(values: Borrowed[list[int]]) -> int:
    return len(values)

def forward(values: list[int]) -> int:
    return size(values) + peek(values)

def keep(values: list[int]) -> list[int]:
    return values

def copied(values: list[int]) -> list[int]:
    return values.clone()

def packed(values: list[int]) -> Bag:
    return Bag(items=values)

def lend(bag: Bag, rows: list[list[int]]) -> int:
    items = [1, 2, 3]
    return size(items) + size(bag.items) + size(rows[0])

def grow(mut values: list[int]) -> None:
    values.append(1)

def measure(data: bytes) -> int:
    return len(data)
"#;
    let plans = planned(source)?;
    let in_place = [
        "size", "at", "first_x", "total", "doubled", "has", "counted", "same", "joined", "peek", "forward",
    ];
    for name in in_place {
        let plan = function(&plans, name)?;
        assert!(plan.contains("Local(ty=SliceRef(["), "{name}: {plan}");
        assert!(
            !plan.contains("[]::to_vec") && !plan.contains("nsupported"),
            "{name}: {plan}"
        );
    }
    assert!(!function(&plans, "forward")?.contains("AsRef"));
    let copied = function(&plans, "copied")?;
    assert!(
        copied.contains("Local(ty=SliceRef([Int])") && copied.contains("[]::to_vec"),
        "{copied}"
    );
    for name in ["keep", "packed"] {
        let plan = function(&plans, name)?;
        assert!(
            !plan.contains("SliceRef") && !plan.contains("[]::to_vec") && !plan.contains("clone_list"),
            "{name}: {plan}"
        );
    }
    let lend = function(&plans, "lend")?;
    assert_eq!(lend.matches("core::convert::AsRef::as_ref").count(), 3, "{lend}");
    assert!(!lend.contains("[]::to_vec") && !lend.contains("clone_list"), "{lend}");
    let grow = function(&plans, "grow")?;
    assert!(
        grow.contains("ListMutRef(Int, 1)") && !grow.contains("SliceRef"),
        "{grow}"
    );
    let measure = function(&plans, "measure")?;
    assert!(
        measure.contains("ListRef(U8, 1)") && !measure.contains("SliceRef"),
        "{measure}"
    );
    Ok(())
}

/// A callable value keeps its vector inputs: a decorator receives a function whose frame lends a slice through a
/// forwarder that lends each vector's slice view, and the decorated frame itself still lends a slice.
#[test]
fn slice_lending_items_reach_vector_pointers_through_forwarders() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def logged(f: Callable[(list[int]) -> int]) -> Callable[(list[int]) -> int]:\n    return f\n\n@logged\ndef size(values: list[int]) -> int:\n    return len(values)\n";
    let plans = planned(source)?;
    let (_, forwarder) = plans
        .iter()
        .find(|(name, _)| name.starts_with("__incan_vector_inputs_"))
        .ok_or("missing vector-input forwarder")?;
    assert!(forwarder.contains("Local(ty=ListRef(Int, 1)"), "{forwarder}");
    assert!(forwarder.contains("core::convert::AsRef::as_ref"), "{forwarder}");
    assert!(forwarder.contains("Planned(\"size__incan_original\")"), "{forwarder}");
    let original = function(&plans, "size__incan_original")?;
    assert!(original.contains("Local(ty=SliceRef([Int])"), "{original}");
    Ok(())
}

/// A function read as a value inside a loop registers its name behind its unit's registration cell, so only the first
/// read pays for the owned strings and the name table; every later read costs the cell's lookup.
#[test]
fn a_function_read_as_a_value_registers_its_name_once() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def describe(text: str) -> str:\n    return text\n\ndef described(texts: list[str]) -> int:\n    mut total = 0\n    for text in texts:\n        show = describe\n        total += len(show(text))\n    return total\n";
    let plans = planned(source)?;
    let plan = function(&plans, "described")?;
    assert_eq!(plan.matches("register_callable_name").count(), 1, "{plan}");
    assert_eq!(plan.matches("read_static_bool_in_unit").count(), 1, "{plan}");
    assert_eq!(plan.matches("write_static_bool_in_unit").count(), 1, "{plan}");
    assert!(plan.contains("SwitchBool") && plan.contains("Int(-"), "{plan}");
    Ok(())
}

/// A list construct without a slice route reads a lent slice through a copy taken at that construct: concatenation,
/// `min` and `max`, `zip`, `sum` and `sorted`. `enumerate` and `bool` read the slice in place, and a closure captures
/// the slice it reads.
#[test]
fn slice_inputs_reach_list_constructs_without_a_slice_route() -> Result<(), Box<dyn std::error::Error>> {
    super::enumeration_plans::verify_sources()?;
    let source = r#"
def concat(values: list[int], others: list[int]) -> list[int]:
    return values + others

def prefixed(values: list[int]) -> list[int]:
    return [1] + values

def nested(rows: list[list[int]], values: list[int]) -> list[int]:
    return rows[0] + values

def largest(values: list[int]) -> int:
    return max(values)

def smallest(values: list[int]) -> int:
    return min(values)

def pairs(values: list[int]) -> int:
    return len(enumerate(values))

def zipped(values: list[int], others: list[int]) -> int:
    mut total = 0
    for pair in zip(values, others):
        total += pair[0]
    return total

def ordered(values: list[int]) -> list[int]:
    return sorted(values)

def total(values: list[int]) -> int:
    return sum(values)

def truth(values: list[int]) -> bool:
    return bool(values)

model Shape:
    identity: bytes

model Field:
    shape: Shape

def marked(error: int, member: bytes) -> int:
    return error + len(member)

def described(fields: list[Field], code: int) -> Result[int, int]:
    mut total = 0
    for at in range(len(fields)):
        failed: Result[int, int] = Err(code)
        total += failed.map_err((error) => marked(error, fields[at].shape.identity))?
    return Ok(total)
"#;
    let unit = lowered(source)?;
    let plans = rendered(&unit);
    let copied = [
        "concat", "prefixed", "nested", "largest", "smallest", "zipped", "ordered", "total",
    ];
    for name in copied {
        let plan = function(&plans, name)?;
        assert!(
            plan.contains("Local(ty=SliceRef([") && plan.contains("[]::to_vec"),
            "{name}: {plan}"
        );
    }
    let pairs = function(&plans, "pairs")?;
    assert!(
        pairs.contains("enumerate_slice") && !pairs.contains("[]::to_vec"),
        "{pairs}"
    );
    let truth = function(&plans, "truth")?;
    assert!(truth.contains("[]::len") && !truth.contains("[]::to_vec"), "{truth}");
    // A closure in a loop borrows a field of the slice's element, as a capture of a lent vector did.
    plans
        .iter()
        .find(|(name, _)| name.starts_with("__incan_closure_described"))
        .ok_or("missing the closure that captures the slice")?;
    // Every frame keeps its plan product, so an edit elsewhere restores it instead of lowering it again; the slice
    // routes' `[]::len` and `[]::to_vec` are recorded under Rust's own identity.
    for function in &unit.functions {
        incan_mir_plan_native::product_nominals(function, &[], &[])
            .map_err(|error| format!("{}: {error}", function.name))?;
    }
    Ok(())
}

/// A lent optional or result input lowers as a reference to its carrier. Once a `None` check narrows it, its payload
/// is read through that reference, whether a call reads the narrowed value, a field of it, or an element of the list
/// it holds. The program is the `dev7_nested_carrier_ownership` library case.
#[test]
fn narrowed_lent_carrier_inputs_read_their_payload_through_the_reference() -> Result<(), Box<dyn std::error::Error>> {
    lowered(
        r#"
@derive(Clone)
type Kind = newtype str
type Choice = Kind | str

model Holder:
    value: Option[Choice]

model Envelope:
    holder: Holder

def count(values: Option[List[str]]) -> int:
    if values is not None:
        return len(values)
    return 0

def describe(value: Option[Choice]) -> str:
    if value is not None:
        if isinstance(value, str):
            return value.upper()
        if isinstance(value, Kind):
            return f"kind {value.0}"
    return "missing"

def nested(value: Option[Result[Option[str], str]]) -> str:
    if value is not None:
        match value:
            Ok(inner) =>
                if inner is not None:
                    return inner
                return "none"
            Err(error) => return error
    return "absent"

def reversed(value: Option[Kind] | str) -> str:
    if isinstance(value, str):
        return value
    return "optional"

def first(values: Option[List[Result[Choice, str]]]) -> str:
    if values is not None:
        if len(values) != 1:
            return "bad length"
        match values[0]:
            Ok(inner) => return describe(Some(inner))
            Err(error) => return error
    return "empty"

def take(value: Option[Choice]) -> Option[Choice]:
    return value

def payload(value: Option[Choice]) -> Choice:
    if value is not None:
        return value
    return "missing"

def run() -> None:
    mut values: List[Option[Choice]] = [Some(Kind("first")), Some("second"), None]
    println(describe(values[0]))
    println(describe(values.pop()))
    values.append(Some("replaced"))
    values[1] = Some("replaced")
    mut holder = Holder(value=Some("field"))
    println(describe(holder.value))
    holder.value = None
    println(nested(Some(Ok(Some("deep")))))
    println(reversed("reverse"))
    println(first(Some([Ok(Kind("listed"))])))
    retained = take(holder.value)
    println(describe(retained))
    mut envelope = Envelope(holder=Holder(value=Some("nested")))
    println(describe(envelope.holder.value))
    envelope.holder.value = Some("replacement")
    println(describe(Some(payload(Some(Kind("deep"))))))
"#,
    )?;
    Ok(())
}

/// Ordinary coroutine constructors retain all borrowed models and an evaluator's mutable owned string.
#[test]
fn ordinary_async_captures_keep_their_declared_storage() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Value:
    count: int

async def total(a: Borrowed[Value], b: Borrowed[Value]) -> int:
    return a.count + b.count

async def grow(mut value: str) -> int:
    value += "x"
    return len(value)

async def observe(a: Borrowed[Value], b: Borrowed[Value]) -> int:
    mut text = "a"
    return await total(a, b) + await grow(text)
"#;
    let plans = planned(source)?;
    let total = function(&plans, "__incan_async_body_total")?;
    assert!(total.contains("ModelRef("), "{total}");
    let grow = function(&plans, "__incan_async_body_grow")?;
    assert!(grow.contains("String"), "{grow}");
    Ok(())
}

/// Frozen emptiness reads each immutable receiver through the same length contract as len.
#[test]
fn frozen_empty_queries_have_native_plans() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def raw(value: FrozenBytes) -> bool:
    return value.is_empty()

def sequence(value: FrozenList[int]) -> bool:
    return value.is_empty()

def mapping(value: FrozenDict[str, int]) -> bool:
    return value.is_empty()

def unique(value: FrozenSet[int]) -> bool:
    return value.is_empty()
"#;
    let plans = planned(source)?;
    for name in ["raw", "sequence", "mapping", "unique"] {
        assert!(function(&plans, name)?.contains("Equal"), "{}", function(&plans, name)?);
    }
    Ok(())
}

/// Overflow policies retain the selected native integer width for every registry-admitted helper.
#[test]
fn integer_helper_widths_have_native_plans() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lang::lang::types::numerics::{self, IntegerHelperFamily, IntegerHelperOperation};
    let mut source = String::new();
    let mut count = 0;
    for number in numerics::NUMERIC_TYPES {
        for helper in numerics::INTEGER_HELPERS {
            if !numerics::supports_integer_helper(number.id, *helper) {
                continue;
            }
            let name = number.canonical;
            let result = if helper.family == IntegerHelperFamily::Checked {
                format!("Option[{name}]")
            } else {
                name.into()
            };
            let argument = if helper.operation == IntegerHelperOperation::Pow {
                "2u32"
            } else {
                "value"
            };
            source.push_str(&format!(
                "def test_{name}_{}(value: {name}) -> {result}:\n    return value.{}({argument})\n\n",
                helper.canonical, helper.canonical
            ));
            count += 1;
        }
    }
    let plans = planned(&source)?;
    assert!(plans.len() >= count);
    Ok(())
}

/// Empty observed values have no inhabitant in their unconstrained slots; later writes still determine a binding.
#[test]
fn observed_empty_literals_have_exact_layouts() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        r#"def observe() -> None:
    assert len([*[]]) == 0 and len([*[*[]]]) == 0
    assert str({**{}}) == "{}" and str({**{**{}}}) == "{}"
"#,
        "def observe() -> int:\n    return len([]) + len({}) + len(list()) + len(dict()) + len(set())\n",
        "def observe() -> str:\n    return str([[]]) + str([None]) + str({\"x\": []}) + f\"{[]}\"\n",
        "def observe() -> None:\n    mut values = []\n    println(values)\n    values.append(2)\n",
        "def observe() -> bool:\n    mut values = []\n    values.append(2)\n    return values == [2] and [2] == values\n",
    ] {
        lowered(source)?;
    }
    Ok(())
}

/// Every newly admitted union payload has a complete native owner and a closed callable boundary.
#[test]
fn union_payloads_have_closed_layouts() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        r#"def keep(value: decimal[5, 2] | str) -> decimal[5, 2] | str:
    return value

def total() -> None:
    value: decimal[5, 2] = 1.25d
    keep(value)
"#,
        r#"def keep(value: Generator[int] | int) -> Generator[int] | int:
    return value

def total() -> None:
    keep((value for value in [1, 2]))
"#,
        r#"def keep(value: i16 | str) -> i16 | str:
    return value

def total() -> None:
    keep(2)
"#,
        r#"def keep(value: tuple[int, str] | str) -> tuple[int, str] | str:
    return value

def total() -> None:
    keep((2, "x"))
"#,
        r#"def measure(value: tuple[int, str] | str) -> int:
    if isinstance(value, str):
        return len(value)
    else:
        return len(value)

def total() -> int:
    pair = (2, "x")
    return measure((2, "x")) + len(pair)
"#,
        r#"def keep(value: dict[str, int] | set[int]) -> dict[str, int] | set[int]:
    return value

def total() -> None:
    keep({"x": 2})
    keep({2})
"#,
    ] {
        lowered(source)?;
    }
    Ok(())
}

/// Direct cursors remain lazy, while every list observation consumes one materialized range, not a cursor alias.
#[test]
fn range_observations_have_one_materialization() -> Result<(), Box<dyn std::error::Error>> {
    let plans = planned(
        r#"
def lists() -> None:
    assert len(range(3)) == 3
    assert range(3)[1] == 1
    assert str(range(3)) == "[0, 1, 2]"
    values = range(3)
    assert len(values) == 3 and values[1] == 1 and sum(values) == 3

def cursors() -> None:
    for value in range(3):
        assert value >= 0
    values = (value for value in range(3))
    values.collect()

def defaults(values: list[int] = range(3)) -> int:
    return len(values)

def deferred() -> int:
    read = () => len(range(3))
    return read() + defaults()
"#,
    )?;
    assert_eq!(function(&plans, "lists")?.matches("CollectGenerator(").count(), 4);
    assert_eq!(function(&plans, "cursors")?.matches("CollectGenerator(").count(), 1);
    Ok(())
}

/// Owned nominal, collection and tuple captures use the same snapshot policy as a reusable closure environment.
#[test]
fn generator_captures_keep_owned_snapshots() -> Result<(), Box<dyn std::error::Error>> {
    lowered(
        r#"
model Counter:
    value: int

def observe() -> None:
    counter = Counter(value=3)
    words = ("a", [2])
    members = {1, 2}
    lookup = {"a": 4}
    values = (counter.value + len(words.0) + len(words.1) + len(members) + lookup["a"] for value in [0, 1])
    assert values.collect() == [11, 11]
"#,
    )?;
    // A collected generator of owned callables holds what its iterable holds, beside a live local borrow.
    lowered(
        r#"
def observe() -> None:
    value = 2
    shared: Borrowed[int] = value
    step: Callable[(int) -> int] = (item) => item + 1
    callables = [step]
    results = (item for item in callables).collect()
    assert results[0](int(shared)) == 3
"#,
    )?;
    Ok(())
}

/// A mutable rest pack is owned by the callee; changes to it do not change the spread source collections.
#[test]
fn mutable_rest_packs_have_owned_layouts() -> Result<(), Box<dyn std::error::Error>> {
    lowered(
        r#"
def positional(mut *values: int) -> int:
    values.append(3)
    return len(values)

def keywords(mut **values: int) -> int:
    values["new"] = 3
    return len(values)

def observe() -> None:
    values = [1, 2]
    labels = {"a": 1}
    assert positional(*values) == 3
    assert keywords(**labels) == 2
    assert values == [1, 2] and labels == {"a": 1}
"#,
    )?;
    Ok(())
}

/// Iterator callbacks use each owned item layout, rather than a scalar-family guess or an allocated step cursor.
#[test]
fn generic_iterator_callbacks_have_closed_layouts() -> Result<(), Box<dyn std::error::Error>> {
    lowered(
        r#"
model Entry:
    value: int

def entry_value(value: Entry) -> int:
    return value.value

def keep_entry(value: Entry) -> bool:
    return value.value > 0

def narrow(value: i16) -> f32:
    return 2.0f32

def positive(value: float) -> bool:
    return value > 0.0

def first(value: tuple[int, int]) -> int:
    return value.0

def present(value: str) -> bool:
    return len(value) > 0

def expand(value: str) -> set[str]:
    return {value}


def true_value(value: bool) -> bool:
    return value

def append_text(acc: str, item: str) -> str:
    return acc + item


const NAMES: FrozenList[str] = ["a", "b"]
const POINTS: FrozenSet[tuple[str, int]] = {("a", 1)}

def names(value: int) -> FrozenList[str]:
    return NAMES

def points(value: int) -> FrozenSet[tuple[str, int]]:
    return POINTS

def twice_wide(value: int) -> int:
    return value * 2

def twice_narrow(value: i16) -> int:
    return twice_wide(int(value))


model Seed:
    value: int

    def clone(self) -> Self:
        return Seed(value=self.value + 10)

def add_seed(acc: Seed, item: int) -> Seed:
    return Seed(value=acc.value + item)

def fold_owned[U](values: Generator[int], initial: U, combine: Callable[(U, int) -> U]) -> U:
    return values.fold(initial, combine)


def held_map(transform: Callable[(int) -> int]) -> list[int]:
    return (value for value in [1, 2]).map(transform).collect()

def observe() -> None:
    assert (value for value in [1]).iter().collect() == [1]
    assert (value for value in [(1, 2)]).iter().collect() == [(1, 2)]
    assert zip([1], [2]).iter().collect() == [(1, 2)]
    assert zip([1], [2]).map(first).collect() == [1]
    assert zip([1], [2]).collect() == [(1, 2)]
    assert zip([1], [2]).count() == 1
    callback = twice_wide
    assert (value for value in [1i16]).map(callback).collect() == [2]
    assert held_map(twice_wide) == [2, 4]
    assert (value for value in [1] if false).fold(Seed(value=2), add_seed).value == 12
    assert fold_owned((value for value in [1]), Seed(value=2), add_seed).value == 13
    assert (value for value in [1]).flat_map(names).take(1).collect() == ["a"]
    assert (value for value in [1]).flat_map(points).collect() == [("a", 1)]
    assert (value for value in [1i16]).map(twice_narrow).collect() == [2]
    assert (value for value in [1i16]).map(twice_wide).collect() == [2]
    assert (value for value in [true, true]).all(true_value)
    assert (value for value in [1.0, 2.0]).any(positive)
    assert (value for value in ["a", "b"]).fold("x", append_text) == "xab"
    assert (value for value in ["a", "b"]).reduce("x", append_text) == "xab"
    assert (value for value in ["", "a"]).find(present) == Some("a")
    (value for value in ["a"]).fold("", append_text)
    (value for value in ["a"]).find(present)
    assert (value for value in [Entry(value=2)]).map(entry_value).collect() == [2]
    assert len((value for value in [Entry(value=2)]).filter(keep_entry).collect()) == 1
    assert (value for value in [1i16]).map(narrow).collect() == [2.0f32]
    assert (value for value in [1.0, 2.0]).take_while(positive).collect() == [1.0, 2.0]
    assert (value for value in [(1, 2)]).map(first).collect() == [1]
    assert (value for value in ["a", ""]).filter(present).collect() == ["a"]
    assert (value for value in ["a"]).flat_map(expand).collect() == ["a"]
    assert (value for value in [(1, 2)]).enumerate().collect() == [(0, (1, 2))]
    assert (value for value in [(1, 2)]).zip((value for value in ["a"])).collect() == [((1, 2), "a")]
"#,
    )?;
    Ok(())
}
