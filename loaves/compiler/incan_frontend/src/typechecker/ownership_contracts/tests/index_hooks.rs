//! Authored operators use their selected callable's receiver and argument access, like named method calls.

use super::{InputFlow, checked};

/// Authored binary and index operators preserve unrelated loans, borrow fresh results, and refuse conflicting inputs.
#[test]
fn a_local_bound_from_an_authored_index_operator_can_be_borrowed() -> Result<(), Box<dyn std::error::Error>> {
    let source = "class Shelf:\n    pub values: list[int]\n\n    def __getitem__(self, index: int) -> list[int]:\n        return [self.values[index]]\n\ndef spare(shelf: Shelf, index: int) -> int:\n    value = shelf[index]\n    view: Borrowed[list[int]] = value\n    return len(view) + len(value)\n";
    let checker = checked(source)?;
    assert!(checker.errors.is_empty(), "{source}\n{:?}", checker.errors);
    let flow = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "spare")
        .map(|(_, flow)| flow)
        .ok_or("missing index operator source flow")?;
    assert!(matches!(flow, InputFlow::Checked { .. }), "{flow:?}");

    let mut failures = Vec::new();
    for (hook, expression, result) in [
        ("__div__", "shelf / 1", "int"),
        ("__add__", "shelf + 1", "int"),
        ("__eq__", "shelf == 1", "bool"),
        ("__lt__", "shelf < 1", "bool"),
        ("__getitem__", "shelf[1]", "int"),
    ] {
        let literal = if result == "bool" { "true" } else { "1" };
        let source = format!(
            "class Shelf:\n    pub values: list[int]\n    def {hook}(self, index: int) -> {result}:\n        return {literal}\ndef spare(shelf: Shelf) -> int:\n    names = [\"a\", \"b\"]\n    first = names[0]\n    child = {expression}\n    println(first)\n    return 0\n"
        );
        let checker = checked(&source)?;
        if !checker.errors.is_empty() {
            failures.push(format!("{hook}: {:?}", checker.errors));
        }
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let function = program
            .declarations
            .iter()
            .find_map(|declaration| match &declaration.node {
                crate::ast::Declaration::Function(function) if function.name == "spare" => Some(function),
                _ => None,
            })
            .ok_or("missing spare function")?;
        let (owner, _) = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "spare")
            .ok_or("missing operator flow")?;
        if let Err(reason) = checker.type_info.direct_input_admission(owner, function) {
            failures.push(format!("{hook} executable admission: {reason:?}"));
        }
        for access in ["Owned[list[str]]", "Borrowed[list[str]]", "BorrowedMut[list[str]]"] {
            let expression = expression.replace('1', "names");
            let mutable = if access.starts_with("BorrowedMut") { "mut " } else { "" };
            let source = format!(
                "class Shelf:\n    pub values: list[int]\n    def {hook}(self, {mutable}index: {access}) -> Owned[{result}]:\n        return {literal}\ndef spare(mut shelf: Shelf) -> int:\n    mut names: Owned[list[str]] = [\"a\"]\n    first: Borrowed[str] = names[0]\n    child = {expression}\n    println(first)\n    return 0\n"
            );
            // Consuming an operand with a live reader conflicts; an unrelated shared argument is permitted.
            let checker = checked(&source)?;
            if access != "Borrowed[list[str]]" {
                if !checker
                    .errors
                    .iter()
                    .any(|error| error.stable_code() == Some("INCAN-T0126"))
                {
                    failures.push(format!("{hook} consumed live source: {:?}", checker.errors));
                }
                let conflict = checker
                    .type_info
                    .protocols
                    .explicit_input_flow
                    .iter()
                    .any(|(owner, flow)| {
                        owner.declaration_name == "spare"
                            && matches!(flow, InputFlow::Checked { analysis, .. } if !analysis.conflicts.is_empty())
                    });
                if !conflict {
                    failures.push(format!(
                        "{hook} {access} lacks a proved conflict: {:?}",
                        super::flow_summary(&checker)
                    ));
                }
            } else if !checker.errors.is_empty() {
                failures.push(format!("{hook} shared operand: {:?}", checker.errors));
            }
        }
        // Comparison receivers are shared by the operator signature contract; other hooks may request exclusivity.
        if result == "bool" {
            continue;
        }
        let source = format!(
            "class Shelf:\n    pub values: list[int]\n    def {hook}(mut self, index: int) -> {result}:\n        return {literal}\ndef spare(mut shelf: Shelf) -> int:\n    reader: Borrowed[Shelf] = shelf\n    child = {expression}\n    return len(reader.values)\n"
        );
        let checker = checked(&source)?;
        if !checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0126"))
        {
            failures.push(format!("{hook} exclusive receiver: {:?}", checker.errors));
        }
    }
    for (result, returned) in [("Borrowed[str]", "value"), ("Owned[str]", "value.clone()")] {
        let source = format!(
            "class Shelf:\n    pub value: str\n    def __add__(self, index: int) -> {result} from self.value:\n        return self.{returned}\ndef spare(mut shelf: Shelf, proof: Owned[int] = 0) -> None:\n    view = shelf + 0\n    shelf.value = \"changed\"\n    println(view)\n"
        );
        let checker = checked(&source)?;
        if !checker.errors.iter().any(|error| {
            error
                .notes()
                .iter()
                .any(|note| note.contains("operator result needs retained dependency facts"))
        }) {
            failures.push(format!(
                "{result} source was not preserved or refused: {:?}",
                checker.errors
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
