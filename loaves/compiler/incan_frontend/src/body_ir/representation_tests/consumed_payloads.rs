//! A frame that takes a Result or an Option apart for good. The payload that a generic frame hands to a keeper moves
//! out of an input the frame takes by value, and so does what a Result method hands on, so neither the frame nor a
//! caller at its own last read copies anything (RFC 164).

use super::lent_reads::{body, copies, settled};
use super::{IncanType, bir, shared_reads};
use crate::body_ir::match_::visit_pattern_bindings;
use incan_semantics_core::IncanInputAccess;

/// The facts of the payloads that a body's patterns, and those of its closures, bind and that Copy storage does not
/// hold.
fn payloads(body: &bir::Body) -> Vec<(bir::OwnershipFact, bool)> {
    let mut statements = body.block.stmts.to_vec();
    let mut facts = Vec::new();
    shared_reads::walk_calls_mut(&mut statements, &mut |statement| {
        let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { arms, .. },
            ..
        } = &statement.kind
        else {
            return;
        };
        for arm in arms {
            visit_pattern_bindings(&arm.pattern, &mut |binding| {
                let Some(local) = body.locals.get(binding.local.index()) else {
                    return;
                };
                if !local.ty.abi_v0_facts().ownership.is_trivially_copy() {
                    let lent = local.inferred_loan || matches!(local.ty, IncanType::Ref(_));
                    facts.push((binding.fact, lent));
                }
            });
        }
    });
    facts
}

/// Assert that each named body takes its first input by value, moves every payload it binds and copies nothing.
fn assert_consumes(source: &str, names: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(source)?;
    for name in names {
        let body = body(&module, name)?;
        let shown = body.render_snapshot();
        assert_eq!(
            body.params[0].input_access,
            IncanInputAccess::Inferred,
            "{name}: {shown}"
        );
        for payload in payloads(body) {
            assert_eq!(payload, (bir::OwnershipFact::Move, false), "{name}: {shown}");
        }
        assert_eq!(copies(body), 0, "{name}: {shown}");
    }
    Ok(())
}

/// In a generic frame, a payload handed to a callback for the last time moves out of its carrier: a value of the type
/// parameter itself, which may be a Rust value without a clone, or one that holds it. A list stays in a carrier that
/// the caller lends, because a callback only takes a reference to it.
#[test]
fn a_payload_handed_to_a_callback_moves_out_of_its_input() -> Result<(), Box<dyn std::error::Error>> {
    let mut source = String::from("model Held[T]:\n    pub value: T\n");
    let mut names = Vec::new();
    let mut lent = Vec::new();
    for (index, ty) in ["E", "list[E]", "Held[E]"].into_iter().enumerate() {
        source.push_str(&format!(
            r#"
def mapped_{index}[E](result: Result[{ty}, int], f: Callable[({ty}) -> int]) -> Result[int, int]:
    match result:
        Ok(value) => return Ok(f(value))
        Err(error) => return Err(error)

def mapped_error_{index}[E](result: Result[int, {ty}], f: Callable[({ty}) -> int]) -> Result[int, int]:
    match result:
        Ok(value) => return Ok(value)
        Err(error) => return Err(f(error))

def chained_{index}[E](result: Result[{ty}, int], f: Callable[({ty}) -> Result[int, int]]) -> Result[int, int]:
    if let Ok(value) = result:
        return f(value)
    return Err(0)

def recovered_{index}[E](result: Result[int, {ty}], f: Callable[({ty}) -> int]) -> int:
    match result:
        Ok(value) => return value
        Err(error) => return f(error)

def option_{index}[E](slot: Option[{ty}], f: Callable[({ty}) -> int]) -> Option[int]:
    match slot:
        Some(value) => return Some(f(value))
        None => return None

def handed_on_{index}[E](result: Result[int, {ty}]) -> Result[str, {ty}]:
    match result:
        Ok(_) => return Ok("fine")
        Err(error) => return Err(error)
"#
        ));
        for name in ["mapped", "mapped_error", "chained", "recovered", "option"] {
            if ty == "list[E]" {
                lent.push(format!("{name}_{index}"));
            } else {
                names.push(format!("{name}_{index}"));
            }
        }
        names.push(format!("handed_on_{index}"));
    }
    assert_consumes(&source, &names.iter().map(String::as_str).collect::<Vec<_>>())?;
    // A callback takes a reference to a list, so the caller can keep the Result or Option that holds it.
    let module = settled(&source)?;
    for name in lent {
        let body = body(&module, &name)?;
        let shown = body.render_snapshot();
        assert_eq!(
            body.params[0].input_access,
            IncanInputAccess::InferredShared,
            "{name}: {shown}"
        );
        for payload in payloads(body) {
            assert_eq!(payload, (bir::OwnershipFact::Borrow, true), "{name}: {shown}");
        }
        assert_eq!(copies(body), 0, "{name}: {shown}");
    }
    assert_concrete_payload_transfers()?;
    Ok(())
}

/// A callback that observes the payload before the arm hands it on borrows it, so the payload still moves.
#[test]
fn an_observed_payload_still_moves_out_of_its_input() -> Result<(), Box<dyn std::error::Error>> {
    assert_consumes(
        r#"
def inspected[T, E](result: Result[T, E], f: Callable[(E) -> None]) -> Result[T, E]:
    match result:
        Ok(value) => return Ok(value)
        Err(error) =>
            f(error)
            return Err(error)
"#,
        &["inspected"],
    )
}

/// An arm that only reads its payload leaves it in an input the caller lends, in a generic frame too. An arm whose
/// carrier is read again copies the payload it keeps. An input that the frame takes by value for another reason gives a
/// payload of any type up.
#[test]
fn a_payload_that_nothing_takes_stays_in_its_lent_input() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(
        r#"
def length(result: Result[int, str]) -> int:
    match result:
        Ok(value) => return value
        Err(error) => return len(error)

def measured[E](result: Result[int, list[E]]) -> int:
    match result:
        Ok(value) => return value
        Err(errors) => return len(errors)

def stored(slot: Option[str], late: bool, mut slots: list[Option[str]]) -> str:
    if late:
        slots.append(slot)
        return "later"
    match slot:
        Some(value) => return value
        None => return ""

def again(slot: Option[str], kept: list[str]) -> int:
    mut found = kept.clone()
    match slot:
        Some(value) => found.append(value)
        None => found.append("none")
    match slot:
        Some(value) => return len(found) + len(value)
        None => return len(found)
"#,
    )?;
    for name in ["length", "measured"] {
        let reader = body(&module, name)?;
        assert_eq!(
            reader.params[0].input_access,
            IncanInputAccess::InferredShared,
            "{name}"
        );
        assert_eq!(payloads(reader), [(bir::OwnershipFact::Borrow, true)], "{name}");
    }
    let stored = body(&module, "stored")?;
    assert_eq!(stored.params[0].input_access, IncanInputAccess::Inferred);
    assert_eq!(payloads(stored), [(bir::OwnershipFact::Move, false)]);
    let again = body(&module, "again")?;
    let shown = again.render_snapshot();
    assert_eq!(
        again.params[0].input_access,
        IncanInputAccess::InferredShared,
        "{shown}"
    );
    assert_eq!(
        payloads(again),
        [(bir::OwnershipFact::Borrow, false), (bir::OwnershipFact::Borrow, true)],
        "{shown}"
    );
    Ok(())
}

/// `map`, `map_err`, `and_then`, `or_else`, `inspect` and `inspect_err` hand a value of their receiver on, so an input
/// they read last is taken by value, published or not. A call whose callback only reads the payload and that hands on
/// nothing but Copy values leaves the input with its caller.
#[test]
fn a_result_method_that_hands_a_payload_on_takes_its_input() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Held:
    pub name: str

def kept(name: str) -> list[str]:
    return [name]

pub def mapped(result: Result[int, str]) -> Result[int, list[str]]:
    return result.map_err((error) => kept(error))

def named(result: Result[str, int]) -> Result[list[str], int]:
    return result.map(kept)

def handed[E](result: Result[int, E], f: Callable[(E) -> str]) -> Result[int, str]:
    return result.map_err(f)

def passed(result: Result[int, Held]) -> Result[str, Held]:
    return result.map((value) => "fine")

def chained(result: Result[Held, str]) -> Result[int, str]:
    return result.and_then((held) => Ok(len(held.name)))

def recovered(result: Result[str, Held]) -> Result[str, int]:
    return result.or_else((held) => Err(len(held.name)))

def inspected(result: Result[int, str]) -> Result[int, str]:
    return result.inspect_err((error) => println(error))

def nested(result: Result[Result[int, str], int]) -> Result[Result[int, list[str]], int]:
    return result.map((inner) => inner.map_err((error) => kept(error)))

def measured(result: Result[str, int]) -> Result[int, int]:
    return result.map((name) => len(name))
"#;
    assert_consumes(
        source,
        &[
            "mapped",
            "named",
            "handed",
            "passed",
            "chained",
            "recovered",
            "inspected",
            "nested",
        ],
    )?;
    let module = settled(source)?;
    let measured = body(&module, "measured")?;
    assert_eq!(measured.params[0].input_access, IncanInputAccess::InferredShared);
    assert_eq!(copies(measured), 0);
    let mut inner = Vec::new();
    shared_reads::walk(&body(&module, "nested")?.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Closure { params, .. },
            ..
        } = &statement.kind
        {
            inner.extend(params.iter().map(|input| input.input_access));
        }
    });
    assert_eq!(
        inner,
        [IncanInputAccess::Inferred],
        "the inner Result is taken by value"
    );
    Ok(())
}

/// A concrete non-Copy payload follows the same fixed owning frame as an open type; retaining callers copy at entry.
fn assert_concrete_payload_transfers() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"model Held:
    pub name: str

@derive(Copy)
model Small:
    pub count: int

def copied(item: Result[Small, str]) -> Small:
    match item:
        Ok(value) => return value
        Err(_) => return Small(count=0)

def take(item: Result[Held, str]) -> Held:
    match item:
        Ok(value) => return value
        Err(_) => return Held(name="missing")

def take_option(item: Option[Held]) -> Held:
    match item:
        Some(value) => return value
        None => return Held(name="missing")

def borrowed(item: Borrowed[Result[Held, str]]) -> Held:
    match item:
        Ok(value) => return value
        Err(_) => return Held(name="missing")

def fresh() -> Held:
    return take(Ok(Held(name="a")))

def retained(item: Result[Held, str]) -> int:
    value = take(item)
    if item.is_err():
        return 0
    return len(value.name)
"#;
    let module = settled(source)?;
    for name in ["take", "take_option"] {
        let value = body(&module, name)?;
        assert_eq!(
            value.params[0].input_access,
            IncanInputAccess::Inferred,
            "{}",
            value.render_snapshot()
        );
        assert!(
            payloads(value)
                .iter()
                .all(|fact| *fact == (bir::OwnershipFact::Move, false))
        );
        assert_eq!(copies(value), 0);
    }
    assert_eq!(
        crate::typechecker::settled_call_access(body(&module, "borrowed")?, 0).ok_or("missing borrowed slot")?,
        IncanInputAccess::Shared
    );
    assert_eq!(
        body(&module, "copied")?.params[0].input_access,
        IncanInputAccess::InferredShared
    );
    assert_eq!(copies(body(&module, "fresh")?), 0);
    assert_eq!(copies(body(&module, "retained")?), 1);
    let plan = super::borrowed_plans::lowered(source)?;
    for (name, expected) in [
        ("take", 0),
        ("take_option", 0),
        ("fresh", 0),
        ("retained", 1),
        ("borrowed", 1),
    ] {
        assert_eq!(native_clone_calls(&plan, name)?, expected, "{name}");
    }
    Ok(())
}

/// Count native source copies, including those hidden by carrier lowering. Constructing owned text from a literal
/// creates a new value and is excluded from copies of existing storage.
pub(super) fn native_clone_calls(plan: &incan_lowering::Plan, name: &str) -> Result<usize, String> {
    use incan_mir_plan_native::{CalleeKind, TerminatorKind};
    let function = plan
        .functions
        .iter()
        .find(|function| function.name == name)
        .ok_or_else(|| format!("missing native frame {name}"))?;
    Ok(function
        .blocks
        .iter()
        .filter(|block| {
            let TerminatorKind::Call(callee, arguments, ..) = &block.terminator.kind else {
                return false;
            };
            match &callee.kind {
                CalleeKind::CloneEnum(..) | CalleeKind::CloneModel(..) => true,
                CalleeKind::External(path) => {
                    path.starts_with("incan_native_runtime::clone_")
                        && arguments
                            .iter()
                            .any(|argument| !matches!(argument.kind, incan_mir_plan_native::OperandKind::Literal(_)))
                }
                CalleeKind::Instantiated(path, _) => path == "core::clone::Clone::clone",
                _ => false,
            }
        })
        .count())
}
