//! Declare a unit's entries, an async main and the selected tests, from their checked signatures.

use super::{NativeBodySource, eager_fixture_plan, issue_fixture, prepare_frames};

/// Validate and declare the native executor and future wrapper for unit and reportable Result entries.
#[test]
fn async_entry_declares_its_executor_and_constructor_without_mir() -> Result<(), Box<dyn std::error::Error>> {
    for (source, executor) in [
        (
            "async def main() -> None:\n    return None\n",
            "incan_native_runtime::run_future_entry",
        ),
        (
            "async def main() -> Result[None, str]:\n    return Ok(None)\n",
            "incan_native_runtime::run_result_future_entry",
        ),
        (
            "async def main() -> Result[None, FrozenStr]:\n    return Ok(None)\n",
            "incan_native_runtime::run_result_future_entry",
        ),
        (
            "async def main() -> Result[None, FrozenList[int]]:\n    return Ok(None)\n",
            "incan_native_runtime::run_result_future_entry",
        ),
        (
            "async def main() -> Result[None, Union[FrozenStr, FrozenBytes]]:\n    return Ok(None)\n",
            "incan_native_runtime::run_result_future_entry",
        ),
        (
            "async def main() -> Result[None, Type[int]]:\n    return Ok(None)\n",
            "incan_native_runtime::run_result_future_entry",
        ),
    ] {
        let directory = tempfile::tempdir()?;
        let directory = directory.path();
        issue_fixture(directory, source)?;
        let (tables, headers, checked) = prepare_frames(directory, "program", &[])?;
        let eager = eager_fixture_plan(directory, source, "program", &[])?;
        let indexes = crate::native_declarations::DeclarationIndexes::new(&eager.functions, &eager.externals);
        let declarations = crate::native_declarations::DeclarationInputs::from_plan(&eager, &indexes);
        crate::validation::validate(&declarations, &eager.functions, false)?;
        assert_eq!(tables.programs, eager.programs);
        assert_eq!(tables.externals, eager.externals);
        assert!(headers.iter().map(|frame| frame.name.as_str()).eq([
            "__incan_async_body_main",
            "main",
            "__incan_main_future",
        ]));
        for position in [2, 1] {
            let product = checked.claim_from(position, &tables)?;
            assert!(headers[position].matches(&product));
            if position == 1 {
                assert!(product.blocks.iter().any(|block| {
                    use incan_mir_plan_native::{CalleeKind, TerminatorKind};
                    matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
                        if matches!(&callee.kind, CalleeKind::Instantiated(path, ..) | CalleeKind::External(path)
                            if path == executor))
                }));
                println!("checked-native-body\tmain\t{executor}");
            }
            assert_eq!(
                postcard::to_allocvec(&**product)?,
                postcard::to_allocvec(&*eager.functions[position])?
            );
            assert!(checked.checked_input(0)?.is_some());
        }
        assert_eq!(&*checked.requested.lock().map_err(|why| why.to_string())?, &[2, 1]);
        let (evaluator, externals) = checked.native.open(0)?;
        assert_eq!(externals.as_slice(), &tables.externals[1..]);
        assert!(headers[0].matches(&evaluator));
        assert_eq!(
            postcard::to_allocvec(&**evaluator)?,
            postcard::to_allocvec(&*eager.functions[0])?
        );
    }
    Ok(())
}

/// Resolve requested sync and coroutine tests in collection order from their declared signatures.
#[test]
fn checked_test_roster_uses_only_declared_entry_signatures() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def zeta() -> None:\n    return None\n\nasync def alpha() -> Result[None, str]:\n    return Ok(None)\n\ndef invalid() -> int:\n    return 17\n";
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, source)?;
    let tests = ["alpha", "zeta"];
    let (plan, headers, checked) = prepare_frames(directory, "test", &tests)?;
    let eager = eager_fixture_plan(directory, source, "test", &tests)?;
    assert_eq!(plan.tests, ["__incan_test_alpha", "zeta"]);
    assert_eq!(plan.tests, eager.tests);
    assert!(plan.programs.is_empty());
    assert!(headers.iter().any(|frame| frame.name == "__incan_test_alpha"));
    assert_eq!(checked.executables.opened()?, 3);

    let tests = ["invalid", "omitted"];
    let prepared = prepare_frames(directory, "test", &tests)
        .err()
        .ok_or("prepared test roster accepted int output")?;
    let eager = eager_fixture_plan(directory, source, "test", &tests)
        .err()
        .ok_or("eager test roster accepted int output")?;
    assert_eq!(prepared.to_string(), eager.to_string());
    Ok(())
}
