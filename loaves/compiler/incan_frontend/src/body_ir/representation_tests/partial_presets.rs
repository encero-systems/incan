//! RFC 154's preset slice: a local partial holds what `f(v)` at its call would use, and copies nothing the developer
//! did not write. A place preset of a parameter the target borrows is borrowed through the partial's last call, as a
//! closure capture is; a `BorrowedMut[T]` preset and a `mut self` receiver are exclusive loans; a preset the target
//! keeps (`Owned[T]`) makes the partial callable once. Each row has an accepted program and a refused one.

use super::borrowed_plans::lowered;

/// The checker's refusal of `source`, as text, or an error when the program is admitted.
fn refusal(source: &str) -> Result<String, Box<dyn std::error::Error>> {
    match lowered(source) {
        Ok(_) => Err("the program was admitted".into()),
        Err(error) => Ok(format!("{error:?}")),
    }
}

/// The rendered callee of a whole-list copy.
const LIST_COPY: &str = "\"incan_native_runtime::clone_list\"";
/// The rendered callee of a text copy; a literal's own text (`clone_text_slice`) is not a copy of a value.
const TEXT_COPY: &str = "\"incan_native_runtime::clone_text\"";

/// The number of whole-list and text copies in each planned function whose name starts with `prefix`.
fn copies(plan: &incan_lowering::Plan, prefix: &str) -> usize {
    plan.functions
        .iter()
        .filter(|function| function.name.starts_with(prefix))
        .map(|function| {
            let rendered = format!("{:?}", function.blocks);
            rendered.matches(LIST_COPY).count() + rendered.matches(TEXT_COPY).count()
        })
        .sum()
}

/// A text preset for a `Borrowed[str]` parameter is borrowed: the partial is called twice and the text is never
/// copied.
#[test]
fn a_borrowed_text_preset_is_lent_to_each_call() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(
        "def label(name: Borrowed[str], width: int) -> int:\n    return len(name) + width\n\ndef make() -> str:\n    return \"ada\"\n\ndef twice() -> int:\n    name = make()\n    call = partial label(name=name)\n    return call(width=1) + call(width=2)\n",
    )?;
    assert_eq!(copies(&plan, "__incan_closure"), 0, "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "twice"), 0);
    Ok(())
}

/// A partial that borrows a `Borrowed[str]` preset cannot be returned past the place it borrows.
#[test]
fn a_returned_partial_cannot_outlive_its_borrowed_preset() -> Result<(), Box<dyn std::error::Error>> {
    let message = refusal(
        "def label(name: Borrowed[str], width: int) -> int:\n    return len(name) + width\n\ndef held(name: Borrowed[str]) -> Callable[(int) -> int]:\n    return partial label(name=name)\n",
    )?;
    assert!(message.contains("borrows `name` and outlives it"), "{message}");
    assert!(
        message.contains("INCAN-T0123") && message.contains("name=name.clone()"),
        "{message}"
    );
    Ok(())
}

/// A Copy preset of a borrowed parameter is copied when the partial is built, so a later change of its place is
/// allowed and does not reach the partial.
#[test]
fn a_copy_preset_of_a_borrowed_parameter_is_copied() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(
        "def read(value: Borrowed[int]) -> int:\n    return int(value)\n\ndef changed() -> int:\n    mut value = 2\n    call = partial read(value=value)\n    value = 3\n    return call() + value\n",
    )?;
    // The partial owns its copy, and an omitted call lends that copy to the borrowing parameter: the presence carrier
    // holds a loan of the preset, not the preset's value where the parameter's loan belongs.
    let evaluator = plan
        .functions
        .iter()
        .find(|function| function.name.starts_with("__incan_closure") && !function.name.ends_with("_new"))
        .ok_or("missing the partial's evaluator")?;
    assert_eq!(format!("{:?}", evaluator.parameters[0].ty), "Int", "{evaluator:#?}");
    let rendered = format!("{:?}", evaluator.blocks);
    assert!(rendered.contains("Borrow("), "{rendered}");
    Ok(())
}

/// A plain list preset of a target that only reads it is lent to each call: neither the partial nor its calls copy.
#[test]
fn a_plain_place_preset_is_lent_without_a_copy() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(
        "def count(items: list[str], extra: int) -> int:\n    return len(items) + extra\n\ndef twice() -> int:\n    items = [\"a\", \"b\"]\n    call = partial count(items=items)\n    return call(extra=1) + call(extra=2) + len(items)\n",
    )?;
    assert_eq!(copies(&plan, "__incan_closure"), 0, "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "twice"), 0, "{:#?}", plan.functions);
    Ok(())
}

/// A place a partial borrows cannot be changed while the partial may still be called.
#[test]
fn a_borrowed_preset_place_cannot_change_while_the_partial_is_used() -> Result<(), Box<dyn std::error::Error>> {
    let message = refusal(
        "def count(items: list[str], extra: int) -> int:\n    return len(items) + extra\n\ndef changed() -> int:\n    mut items = [\"a\"]\n    call = partial count(items=items)\n    items.append(\"b\")\n    return call(extra=1)\n",
    )?;
    assert!(message.contains("INCAN-T0126"), "{message}");
    Ok(())
}

/// A plain list preset that the target keeps is copied once at each call, as two direct calls copy it, and never
/// when the partial is built.
#[test]
fn a_kept_plain_preset_is_copied_once_per_call() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(
        "def keep(items: list[str], extra: int) -> list[str]:\n    return items\n\ndef twice() -> int:\n    items = [\"a\", \"b\"]\n    call = partial keep(items=items)\n    return len(call(extra=1)) + len(call(extra=2))\n",
    )?;
    let constructors = plan
        .functions
        .iter()
        .filter(|function| function.name.starts_with("__incan_closure") && function.name.ends_with("_new"))
        .map(|function| format!("{:?}", function.blocks).matches(LIST_COPY).count())
        .sum::<usize>();
    assert_eq!(constructors, 0, "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "twice"), 0, "{:#?}", plan.functions);
    let evaluators = plan
        .functions
        .iter()
        .filter(|function| function.name.starts_with("__incan_closure") && !function.name.ends_with("_new"))
        .map(|function| format!("{:?}", function.blocks).matches(LIST_COPY).count())
        .collect::<Vec<_>>();
    assert_eq!(evaluators, vec![1], "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "keep"), 0, "{:#?}", plan.functions);
    Ok(())
}

/// How each partial evaluator of a plan holds its first capture, the preset: `true` when the environment lends it to
/// the call, `false` when each call of the reusable environment receives its own copy of it. A lent list is received
/// as the list's own shared reference, the type a parameter that borrows it has; a reference to the carrier, which no
/// source signature admits, is refused here.
fn lent_presets(plan: &incan_lowering::Plan) -> Vec<bool> {
    plan.functions
        .iter()
        .filter(|function| function.name.starts_with("__incan_closure") && !function.name.ends_with("_new"))
        .map(|function| {
            let preset = function
                .parameters
                .first()
                .map(|parameter| format!("{:?}", parameter.ty))
                .unwrap_or_default();
            assert!(
                !preset.starts_with("ScalarRef([List"),
                "a list preset is lent as a reference to its carrier: {preset}"
            );
            preset.starts_with("ListRef")
        })
        .collect()
}

/// A fresh value the partial owns is lent to each call of a target that only reads it, as the target's own caller
/// lends it: neither an omitted nor a supplied argument copies it.
#[test]
fn an_owned_fresh_preset_is_lent_to_a_reading_target() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(
        "def total(items: list[str] = []) -> int:\n    return len(items)\n\ndef make() -> list[str]:\n    return [\"a\", \"b\"]\n\ndef twice() -> int:\n    reading = partial total(items=make())\n    first = reading()\n    second = reading()\n    return first + second + reading(items=make())\n",
    )?;
    assert_eq!(lent_presets(&plan), vec![true], "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "__incan_closure"), 0, "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "twice"), 0, "{:#?}", plan.functions);
    Ok(())
}

/// A fresh value the partial owns is lent to each call of a target that keeps it, and the target copies it once,
/// as it copies the argument of each direct call: the environment adds no copy of its own.
#[test]
fn an_owned_fresh_preset_is_copied_once_per_call_to_a_keeping_target() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(
        "def hold(items: list[str] = []) -> list[str]:\n    return items\n\ndef make() -> list[str]:\n    return [\"a\", \"b\"]\n\ndef twice() -> int:\n    keeping = partial hold(items=make())\n    first = keeping()\n    return len(first) + len(keeping())\n",
    )?;
    assert_eq!(lent_presets(&plan), vec![true], "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "__incan_closure"), 0, "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "hold"), 1, "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "twice"), 0, "{:#?}", plan.functions);
    Ok(())
}

/// A partial whose `Owned[T]` preset the target keeps is called once, and the preset is given to that call.
#[test]
fn an_owned_preset_partial_is_called_once() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(
        "def keep(items: Owned[list[str]], extra: int) -> list[str]:\n    return items\n\ndef once() -> int:\n    items = [\"a\", \"b\"]\n    call = partial keep(items=items)\n    return len(call(extra=1))\n",
    )?;
    assert_eq!(copies(&plan, "__incan_closure"), 0, "{:#?}", plan.functions);
    assert_eq!(copies(&plan, "once"), 0, "{:#?}", plan.functions);
    Ok(())
}

/// The stored form and call of the callable bound in the planned function `name`: its local's callable kind (the
/// variant name of its type) and whether its call takes the callable once.
fn stored_callable(plan: &incan_lowering::Plan, name: &str) -> Result<(Vec<String>, bool), Box<dyn std::error::Error>> {
    let function = plan
        .functions
        .iter()
        .find(|function| function.name == name)
        .ok_or("the planned function is missing")?;
    let kinds = function
        .locals
        .iter()
        .map(|local| format!("{:?}", local.ty))
        .filter(|ty| ty.contains("Closure"))
        .map(|ty| ty.split('(').next().unwrap_or_default().to_owned())
        .collect();
    Ok((kinds, format!("{:?}", function.blocks).contains("CallClosureOnce")))
}

/// A partial with an `Owned[T]` preset is stored and called as the authored closure that gives its capture away is:
/// a callable taken by its one call. The two cannot drift apart.
#[test]
fn an_owned_preset_partial_is_stored_as_the_closure_that_gives_its_capture_away()
-> Result<(), Box<dyn std::error::Error>> {
    let target = "def keep(items: Owned[list[str]]) -> list[str]:\n    return items\n\n";
    let partial = lowered(&format!(
        "{target}def once() -> int:\n    items = [\"a\"]\n    call = partial keep(items=items)\n    return len(call())\n"
    ))?;
    let closure = lowered(&format!(
        "{target}def once() -> int:\n    items = [\"a\"]\n    call = () => keep(items)\n    return len(call())\n"
    ))?;
    let (partial_kinds, partial_once) = stored_callable(&partial, "once")?;
    let (closure_kinds, closure_once) = stored_callable(&closure, "once")?;
    assert!(
        closure_kinds.iter().any(|kind| kind == "ClosureOnce"),
        "{closure_kinds:?}"
    );
    assert_eq!(partial_kinds, closure_kinds, "{:#?}", partial.functions);
    assert!(partial_once && closure_once, "{:#?}", partial.functions);
    Ok(())
}

/// A second call of a partial whose `Owned[T]` preset the target keeps is refused, naming the preset and giving the
/// closure that copies at each call; so are a call a loop repeats and a slot that may call it again.
#[test]
fn an_owned_preset_partial_refuses_a_second_call() -> Result<(), Box<dyn std::error::Error>> {
    let target = "def keep(items: Owned[list[str]], extra: int) -> list[str]:\n    return items\n\n";
    let message = refusal(&format!(
        "{target}def twice() -> int:\n    items = [\"a\"]\n    call = partial keep(items=items)\n    return len(call(extra=1)) + len(call(extra=2))\n"
    ))?;
    assert!(
        message.contains("`call` can be called once: `keep` keeps its preset `items`"),
        "{message}"
    );
    assert!(message.contains("() => keep(items=items.clone())"), "{message}");
    let looped = refusal(&format!(
        "{target}def looped() -> int:\n    items = [\"a\"]\n    call = partial keep(items=items)\n    mut total = 0\n    for step in range(2):\n        total += len(call(extra=step))\n    return total\n"
    ))?;
    assert!(looped.contains("runs again on each pass of its loop"), "{looped}");
    let passed = refusal(&format!(
        "{target}def apply(callback: Callable[(int) -> list[str]]) -> int:\n    return len(callback(1))\n\ndef passed() -> int:\n    items = [\"a\"]\n    call = partial keep(items=items)\n    return apply(call)\n"
    ))?;
    assert!(passed.contains("can be called once"), "{passed}");
    Ok(())
}

/// A place given to a partial whose target keeps it cannot be used afterwards.
#[test]
fn a_kept_preset_place_is_moved_into_the_partial() -> Result<(), Box<dyn std::error::Error>> {
    let message = refusal(
        "def keep(items: Owned[list[str]], extra: int) -> list[str]:\n    return items\n\ndef later() -> int:\n    items = [\"a\"]\n    call = partial keep(items=items)\n    return len(call(extra=1)) + len(items)\n",
    )?;
    assert!(
        message.contains("a partial whose target keeps this value takes it here"),
        "{message}"
    );
    Ok(())
}

/// A `BorrowedMut[T]` preset is an exclusive loan through the partial's last call: each call changes the place.
#[test]
fn an_exclusive_preset_is_lent_to_each_call() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(
        "def push(mut items: BorrowedMut[list[int]], value: int) -> None:\n    items.append(value)\n\ndef twice() -> int:\n    mut items = [1]\n    mut call = partial push(items=items)\n    call(value=2)\n    call(value=3)\n    return len(items)\n",
    )?;
    assert_eq!(copies(&plan, "__incan_closure"), 0, "{:#?}", plan.functions);
    Ok(())
}

/// A place lent exclusively to a partial cannot be read while the partial may still be called.
#[test]
fn an_exclusive_preset_place_is_held_by_the_partial() -> Result<(), Box<dyn std::error::Error>> {
    let message = refusal(
        "def push(mut items: BorrowedMut[list[int]], value: int) -> None:\n    items.append(value)\n\ndef interleaved() -> int:\n    mut items = [1]\n    mut call = partial push(items=items)\n    call(value=2)\n    size = len(items)\n    call(value=3)\n    return size\n",
    )?;
    assert!(message.contains("INCAN-T0126"), "{message}");
    Ok(())
}

/// A partial of a `mut self` method borrows its receiver exclusively, so its changes reach the receiver.
#[test]
fn a_mut_self_method_partial_changes_its_receiver() -> Result<(), Box<dyn std::error::Error>> {
    lowered(
        "model Counter:\n    value: int\n\n    def bump(mut self, step: int) -> None:\n        self.value += step\n\ndef twice() -> int:\n    mut counter = Counter(value=0)\n    mut call = partial counter.bump(step=1)\n    call()\n    call(step=2)\n    return counter.value\n",
    )?;
    Ok(())
}

/// A partial of a `mut self` method needs a receiver the program may change.
#[test]
fn a_mut_self_method_partial_needs_a_changeable_receiver() -> Result<(), Box<dyn std::error::Error>> {
    let message = refusal(
        "model Counter:\n    value: int\n\n    def bump(mut self, step: int) -> None:\n        self.value += step\n\ndef fixed() -> None:\n    counter = Counter(value=0)\n    mut call = partial counter.bump(step=1)\n    call()\n",
    )?;
    assert!(!message.contains("holds its own copy of the receiver"), "{message}");
    assert!(message.contains("counter"), "{message}");
    Ok(())
}

/// The receiver of a `self` method partial is borrowed: a change of it while the partial may be called is refused.
#[test]
fn a_method_partial_borrows_its_receiver() -> Result<(), Box<dyn std::error::Error>> {
    let target = "model User:\n    name: str\n\n    def label(self, width: int, pad: int) -> int:\n        return len(self.name) + width + pad\n\n";
    lowered(&format!(
        "{target}def twice() -> int:\n    user = User(name=\"ada\")\n    call = partial user.label(width=1)\n    return call(pad=1) + call(pad=2)\n"
    ))?;
    let message = refusal(&format!(
        "{target}def changed() -> int:\n    mut user = User(name=\"ada\")\n    call = partial user.label(width=1)\n    user = User(name=\"bo\")\n    return call(pad=1)\n"
    ))?;
    assert!(message.contains("INCAN-T0126"), "{message}");
    // The refusal names the partial, the place and the change, and both ways out in the program's own words.
    for expected in [
        "`user` changes here while the partial `call` borrows it",
        "`call` borrows `user` here; `user.clone()` here keeps a copy of the old value instead",
        "`call` is called again here",
        "Write `user.clone()` in the partial to keep the old value, or change `user` after the last call of `call`",
    ] {
        assert!(message.contains(expected), "{expected}: {message}");
    }
    Ok(())
}
