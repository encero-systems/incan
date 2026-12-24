//! `list.append` keeps the value it is given, as an `Owned[T]` input does: a binding the body gives up moves into the
//! list, and any other value whose type cannot be copied is refused (#1821, #3894).

use super::TypeChecker;
use crate::ast::Program;
use crate::diagnostics::CompileError;

/// A trait whose items come from its own declared `__next__`, so their type is the trait's parameter, which no
/// declaration lets the body copy.
const SOURCE: &str =
    "model Slot[T]:\n    value: Option[T]\n\n\ntrait Source[T]:\n    def __next__(mut self) -> Option[T]: ...\n\n";

/// Parse a program without depending on a published standard library.
fn program(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?)
}

/// Check the trait `Source` with `defaults` as its default methods and return the append refusals.
fn append_refusals(defaults: &str) -> Result<Vec<CompileError>, Box<dyn std::error::Error>> {
    let source = format!("{SOURCE}{defaults}");
    let parsed = program(&source)?;
    let mut checker = TypeChecker::new();
    let errors = checker.check_test_program(&parsed).err().unwrap_or_default();
    let (appends, others): (Vec<_>, Vec<_>) = errors
        .into_iter()
        .partition(|error| error.message.starts_with("List.append requires element type"));
    assert!(others.is_empty(), "unrelated diagnostics: {others:?}");
    Ok(appends)
}

/// The source text a diagnostic's related span covers, with its label.
fn related(defaults: &str, error: &CompileError) -> Vec<(String, String)> {
    let source = format!("{SOURCE}{defaults}");
    error
        .related_spans()
        .iter()
        .map(|related| {
            (
                source[related.span.start..related.span.end].to_string(),
                related.label.clone(),
            )
        })
        .collect()
}

/// A match payload or a local initialized from an owned result moves into the list when nothing uses it afterwards.
/// Standard iterator defaults follow this pattern, including a fallible poll's separately propagated success.
#[test]
fn an_append_moves_a_binding_the_body_gives_up() -> Result<(), Box<dyn std::error::Error>> {
    let defaults = "    def drain(mut self) -> list[T]:\n        mut items: list[T] = []\n        while true:\n            match self.__next__():\n                Some(item) => items.append(item)\n                None => return items\n\n    def first(mut self) -> list[Option[T]]:\n        mut polls: list[Option[T]] = []\n        polled = self.__next__()\n        polls.append(polled)\n        return polls\n";
    let fallible = "\ntrait FallibleSource[T, E]:\n    def __next__(mut self) -> Result[Option[T], E]: ...\n\n    def drain(mut self) -> Result[list[T], E]:\n        mut items: list[T] = []\n        while true:\n            polled = self.__next__()\n            match polled?:\n                Some(item) => items.append(item)\n                None => return Ok(items)\n";
    let parameters = "\ndef collect_one[T](value: T) -> list[T]:\n    mut items: list[T] = []\n    items.append(value)\n    return items\n";
    let refusals = append_refusals(&format!("{defaults}{fallible}{parameters}"))?;
    assert!(refusals.is_empty(), "moved bindings refused: {refusals:?}");
    Ok(())
}

/// A binding used after the append is refused, and the refusal names the later use.
#[test]
fn an_append_refuses_a_binding_used_afterwards() -> Result<(), Box<dyn std::error::Error>> {
    let defaults = "    def twice(mut self) -> list[Option[T]]:\n        mut polls: list[Option[T]] = []\n        polled = self.__next__()\n        polls.append(polled)\n        polls.append(polled)\n        return polls\n";
    let refusals = append_refusals(defaults)?;
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(
        related(defaults, &refusals[0]),
        [("polled".to_string(), "'polled' is used again here".to_string())]
    );
    Ok(())
}

/// A binding declared outside a loop and appended inside it is refused: the loop's next pass appends it again.
#[test]
fn an_append_refuses_a_binding_from_outside_its_loop() -> Result<(), Box<dyn std::error::Error>> {
    let defaults = "    def repeated(mut self) -> list[Option[T]]:\n        mut polls: list[Option[T]] = []\n        polled = self.__next__()\n        for _ in range(2):\n            polls.append(polled)\n        return polls\n";
    let refusals = append_refusals(defaults)?;
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    let related = related(defaults, &refusals[0]);
    assert_eq!(related.len(), 1, "{related:?}");
    assert!(related[0].0.starts_with("for _ in range(2):"), "{related:?}");
    assert_eq!(
        related[0].1,
        "this loop appends 'polled' again on its next pass, but 'polled' is declared outside it"
    );
    Ok(())
}

/// A field, an element, a field alias, a payload bound from a field, and a borrowed parameter read places the
/// body cannot give up, so each append is refused.
#[test]
fn an_append_refuses_a_value_read_from_a_place() -> Result<(), Box<dyn std::error::Error>> {
    let defaults = "    def places(mut self) -> list[Option[T]]:\n        mut polls: list[Option[T]] = []\n        slot = Slot(value=self.__next__())\n        polls.append(slot.value)\n        listed = [self.__next__()]\n        polls.append(listed[0])\n        held = slot.value\n        polls.append(held)\n        return polls\n\n    def payload(mut self) -> list[T]:\n        mut items: list[T] = []\n        slot = Slot(value=self.__next__())\n        match slot.value:\n            Some(item) => items.append(item)\n            None => pass\n        return items\n";
    let parameter = "\ndef borrowed_one[T](value: Borrowed[T]) -> list[T]:\n    mut items: list[T] = []\n    items.append(value)\n    return items\n";
    let refusals = append_refusals(&format!("{defaults}{parameter}"))?;
    assert_eq!(refusals.len(), 5, "{refusals:?}");
    assert!(refusals.iter().all(|refusal| refusal.related_spans().is_empty()));
    Ok(())
}

/// A binding a closure captures is refused wherever the closure is written: a closure written before the append may
/// run after it, so the append cannot give the binding up.
#[test]
fn an_append_refuses_a_binding_a_closure_captures() -> Result<(), Box<dyn std::error::Error>> {
    let defaults = "    def captured(mut self) -> list[Option[T]]:\n        mut polls: list[Option[T]] = []\n        polled = self.__next__()\n        check = () => polled.is_some()\n        polls.append(polled)\n        println(check())\n        return polls\n";
    let refusals = append_refusals(defaults)?;
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(
        related(defaults, &refusals[0]),
        [(
            "() => polled.is_some()".to_string(),
            "this closure captures 'polled' and may still run after the append".to_string()
        )]
    );
    Ok(())
}

/// A binding the body keeps a view of, through a local declared with an explicit borrow, is refused, and the refusal
/// names the view.
#[test]
fn an_append_refuses_a_binding_a_view_holds() -> Result<(), Box<dyn std::error::Error>> {
    let defaults = "    def viewed(mut self) -> list[Option[T]]:\n        mut polls: list[Option[T]] = []\n        polled = self.__next__()\n        view: Borrowed[Option[T]] = polled\n        polls.append(polled)\n        match view:\n            Some(_) => pass\n            None => pass\n        return polls\n";
    let refusals = append_refusals(defaults)?;
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    let related = related(defaults, &refusals[0]);
    assert_eq!(related.len(), 1, "{related:?}");
    assert_eq!(
        related[0].1,
        "this keeps a view of 'polled' that may outlive the append"
    );
    Ok(())
}

/// A checked builtin store moves a clonable owner whose last direct use is the append. A later view use causes a
/// conflict, and a later direct owner use can still request independent storage.
#[test]
fn a_cloneable_append_checks_the_views_of_the_owner_it_would_move() -> Result<(), Box<dyn std::error::Error>> {
    let prefix = "model Item:\n    name: str\n\ndef peek(v: Item) -> int:\n    return 1\n\ndef main() -> None:\n    mut items: list[Item] = []\n    x = Item(name=\"c\")\n    v: Borrowed[Item] = x\n";
    let blocked = format!("{prefix}    items.append(x)\n    println(peek(v))\n    println(len(items))\n");
    let mut checker = TypeChecker::new();
    let errors = checker
        .check_test_program(&program(&blocked)?)
        .err()
        .unwrap_or_default();
    assert!(
        errors.iter().any(|error| {
            error.stable_code() == Some("INCAN-T0126") && error.message.contains("Moving this value conflicts")
        }),
        "{errors:?}"
    );
    for suffix in [
        "    println(peek(v))\n    items.append(x)\n    println(len(items))\n",
        "    items.append(x)\n    println(peek(v))\n    println(peek(x))\n",
    ] {
        let source = format!("{prefix}{suffix}");
        let mut checker = TypeChecker::new();
        let errors = checker.check_test_program(&program(&source)?).err().unwrap_or_default();
        assert!(errors.is_empty(), "{errors:?}");
    }
    Ok(())
}
