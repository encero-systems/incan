//! A loop over a dict or set refuses a body that adds to, removes from or replaces the collection it visits, and one
//! that changes the visited value while it reaches the dict another way; the nearest form that keeps to the rule is
//! accepted.

use crate::diagnostics::CompileError;
use crate::typechecker::TypeChecker;

/// The declarations each case's function can use.
const PRELUDE: &str = "model Box:\n    pub n: int\n\nmodel Holder:\n    pub table: dict[str, int]\n    pub base: int\n\n    def reset(mut self) -> None:\n        self.base = 0\n\n";

/// Check one module and return its errors.
fn errors(source: &str) -> Result<Vec<CompileError>, Box<dyn std::error::Error>> {
    let source = format!("{PRELUDE}{source}");
    let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    Ok(checker.check_test_program(&program).err().unwrap_or_default())
}

/// A function over `table`, `names`, `boxes` and `seen` whose loop body is `body`.
fn function(head: &str, body: &str) -> String {
    format!(
        "def run(mut table: dict[str, int], mut names: set[str], mut boxes: dict[str, Box], mut seen: set[str]) -> int:\n    mut total = 0\n    {head}\n        {body}\n    return total\n"
    )
}

/// A method of `Holder` whose loop over `self.table` runs `body`.
fn method(body: &str) -> String {
    format!(
        "model Owner:\n    pub held: Holder\n\n    def run(mut self) -> int:\n        for key in self.held.table:\n            {body}\n        return 0\n"
    )
}

#[test]
fn a_loop_cannot_change_the_entries_it_visits() -> Result<(), Box<dyn std::error::Error>> {
    for (source, message) in [
        (
            function("for key in table:", "table[\"new\"] = 1"),
            "Cannot add to or remove from 'table' while iterating 'table'",
        ),
        (
            function("for key in table:", "table.clear()"),
            "Cannot add to or remove from 'table' while iterating 'table'",
        ),
        (
            function("for name in names:", "names.add(name + \"!\")"),
            "Cannot add to or remove from 'names' while iterating 'names'",
        ),
        (
            function("for value in boxes.values():", "boxes[\"new\"] = Box(n=1)"),
            "Cannot add to or remove from 'boxes' while iterating 'boxes'",
        ),
        (
            function("for key in table:", "table = {}"),
            "Cannot replace 'table' or its parent while iterating 'table'",
        ),
        (
            method("self.held.table = {}"),
            "Cannot replace 'self.held.table' or its parent while iterating 'self.held.table'",
        ),
        (
            method("self.held = Holder(table={}, base=0)"),
            "Cannot replace 'self.held.table' or its parent while iterating 'self.held.table'",
        ),
        (
            function("for key in table:", "table[key] = len(table)"),
            "Cannot use 'table' here while the loop changes the value of the entry it visits",
        ),
        (
            method("self.held.reset()"),
            "Cannot add to or remove from 'self.held.table' while iterating 'self.held.table'",
        ),
        (
            "def run(mut candidates: dict[str, set[str]]) -> None:\n    for module in candidates:\n        for slot in candidates[module]:\n            candidates[\"extra\"] = {slot}\n".into(),
            "Cannot add to or remove from 'candidates' while iterating 'candidates'",
        ),
        (
            "def run(mut candidates: BorrowedMut[dict[str, set[str]]]) -> None:\n    for module in candidates:\n        candidates.clear()\n".into(),
            "Cannot add to or remove from 'candidates' while iterating 'candidates'",
        ),
    ] {
        let errors = errors(&source)?;
        assert_eq!(errors.len(), 1, "one diagnostic per structural change: {source}\n{errors:?}");
        let refusals: Vec<_> = errors
            .iter()
            .filter(|error| error.stable_code() == Some("INCAN-T0121"))
            .collect();
        assert_eq!(refusals.len(), 1, "{source}\n{errors:?}");
        assert_eq!(refusals[0].message, message, "{source}");
    }
    Ok(())
}

#[test]
fn a_loop_can_change_the_value_it_visits_and_another_collection() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        function("for key in table:", "table[key] = table[key] + 1"),
        function("for key in table.keys():", "table[key + \"!\"] = 1"),
        function("for key in table:", "total += table[key] + len(table)"),
        function("for value in boxes.values():", "value.n += 1"),
        function("for key in boxes:", "boxes[key].n = boxes[key].n + total"),
        function("for name in names:", "seen.add(name)"),
        method("self.held.table[key] = self.held.base"),
    ] {
        let errors = errors(&source)?;
        assert!(errors.is_empty(), "{source}\n{errors:?}");
    }
    Ok(())
}
