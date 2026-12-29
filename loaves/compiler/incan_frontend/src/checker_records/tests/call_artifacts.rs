//! A body comes back from its published record with the call artifacts it wrote, so an unchanged body is never checked
//! again because its record was refused. The generated codec test requires every field to have a grammar at all.

use super::{CheckedOwnerRecordOutput, TypeChecker, program, selected_graph_record};
use crate::ast::Program;
use crate::checker_records::{CheckedOwnerRecordFields, GraphBodyRecords, checked_graph_record_outputs};

/// The source of a body that writes `field`.
struct Written {
    field: &'static str,
    source: &'static str,
}

const WRITTEN: &[Written] = &[
    Written {
        field: "fixed_unpack_plans",
        source: "def add(left: int, right: int) -> int:\n    return left + right\n\ndef total() -> int:\n    pair = (1, 2)\n    return add(*pair)\n",
    },
    Written {
        field: "isinstance_targets",
        source: "def is_text(value: int | str) -> bool:\n    return isinstance(value, str)\n",
    },
    Written {
        field: "resolved_collection_constructors",
        source: "def letters(text: list[str]) -> int:\n    return len(set(text))\n",
    },
    Written {
        field: "compiler_generated_member_identities",
        source: "model Item:\n    pub value: int\n\ndef count_fields() -> int:\n    return len(Item.__fields__())\n",
    },
    Written {
        field: "body_ir_generic_newtype_constructors",
        source: "type Tagged[T] = newtype T\n\ndef tagged() -> Tagged[int]:\n    return Tagged(3)\n",
    },
    Written {
        field: "resolved_operator_calls",
        source: "class Counter:\n    total: int = 0\n\n    def __call__(mut self, step: int) -> int:\n        self.total += step\n        return self.total\n\ndef count() -> int:\n    mut counter = Counter()\n    return counter(2)\n",
    },
];

/// Check `source` in a module of its own, restoring `records` for the bodies they name.
fn checked(source: &Program, records: GraphBodyRecords) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker.set_graph_body_records(records);
    checker
        .check_test_program(source)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(checker)
}

/// The records of every body `checker` checked or restored, refusing a body that has none.
fn records(source: &Program, checker: &TypeChecker) -> Result<Vec<CheckedOwnerRecordFields>, String> {
    checked_graph_record_outputs(source, checker, &["main".into()])
        .map_err(|error| format!("{error:?}"))?
        .into_iter()
        .map(|output| match output {
            CheckedOwnerRecordOutput::Value(owner) => Ok(owner),
            CheckedOwnerRecordOutput::Fallback(owner) => Err(format!("{} fell back: {}", owner.name, owner.reason)),
        })
        .collect()
}

/// Publish each body, move its module by one line, and restore it.
fn restores(written: &Written) -> Result<(), Box<dyn std::error::Error>> {
    let original = program(written.source)?;
    let first = checked(&original, GraphBodyRecords::default())?;
    let published = records(&original, &first)?;
    let writes = |owner: &CheckedOwnerRecordFields| {
        let mut rows = owner.local.rows.iter().chain(&owner.final_value.rows);
        rows.any(|row| row[0] == "artifact-call" && row[2] == written.field)
    };
    if !published.iter().any(writes) {
        return Err("no body writes this field".into());
    }
    let selected = published
        .into_iter()
        .map(selected_graph_record)
        .collect::<Result<Vec<_>, _>>()?;
    let moved = program(&format!("# Move every body by one line.\n{}", written.source))?;
    let warm = checked(&moved, GraphBodyRecords::new(selected)?)?;
    let work = warm.check_work();
    if (work.function_bodies, work.method_bodies) != (0, 0) {
        return Err(format!("restoring checked bodies again: {work:?}").into());
    }
    let cold = checked(&moved, GraphBodyRecords::default())?;
    let values = |checker: &TypeChecker| -> Result<Vec<_>, Box<dyn std::error::Error>> {
        records(&moved, checker)?
            .into_iter()
            .map(|owner| {
                let settled = selected_graph_record(owner)?;
                Ok((settled.identity, settled.local, settled.final_value))
            })
            .collect()
    };
    if values(&warm)? != values(&cold)? {
        return Err("a restored body's records differ from a fresh check's".into());
    }
    Ok(())
}

/// Published call facts restore without checking statements again, including package-owned derive readers.
#[test]
fn call_artifacts_restore_from_a_published_record() -> Result<(), Box<dyn std::error::Error>> {
    let failures = WRITTEN
        .iter()
        .filter_map(|written| {
            restores(written)
                .err()
                .map(|error| format!("{}: {error}", written.field))
        })
        .collect::<Vec<_>>();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    derived_method_lookup_publishes_its_checked_candidates()?;
    Ok(())
}

/// A manifest-owned caller keeps its checked package identity when it reads a derived default method.
fn derived_method_lookup_publishes_its_checked_candidates() -> Result<(), Box<dyn std::error::Error>> {
    let (loaves, _directory) = super::provider_index(
        "__derives__ = [Encode]\n\npub trait Encode:\n    def to_json(self) -> str:\n        return \"encoded\"\n",
    )?;
    let source = program(concat!(
        "import pub::provider as json\n\n@derive(json)\npub model Item:\n    pub n: int\n\n",
        "def encoded(item: Item) -> str:\n    return item.to_json()\n\n",
        "def main() -> None:\n    println(encoded(Item(n=1)))\n",
    ))?;
    for package in [None, Some("method_consumer")] {
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["main".into()]));
        checker.set_current_package_identity(package.map(str::to_owned));
        checker.set_loaves(std::sync::Arc::clone(&loaves));
        checker
            .check_test_program(&source)
            .map_err(|errors| format!("{errors:?}"))?;
        let published = records(&source, &checker)?;
        let owner = published
            .iter()
            .find(|owner| owner.name == "encoded")
            .ok_or("missing derived caller")?;
        let lookups = owner
            .method_lookups
            .as_ref()
            .ok_or("missing derived method membership")?;
        assert_eq!(lookups.len(), 1);
        let lookup = lookups.first().ok_or("missing derived lookup")?;
        assert_eq!(lookup.module, ["main"]);
        assert_eq!(lookup.receiver, "Item");
        assert_eq!(lookup.method, "to_json");
        assert_eq!(lookup.candidates.len(), 1);
        assert!(lookup.candidates[0].contains("trait:pub::provider::lib::Encode"));
    }
    Ok(())
}
