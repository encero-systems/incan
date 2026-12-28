//! A call whose callee is of type Never and a destructuring of a value of type Never lower as the evaluation of that
//! value: the function's block ends at the call that does not return (#3862).

use super::never_defaults::stopping_module;

/// Lower `source` against `demo::stop() -> !` and return the rendered plan blocks of its function `run`.
fn run_blocks(source: &str) -> Result<String, Box<dyn std::error::Error>> {
    let module = stopping_module(source)?;
    let rendered = format!("{module:?}");
    assert!(!rendered.contains("without a checked function signature"), "{rendered}");
    let inputs = incan_lowering::SourceInputs {
        sources: vec![source.to_owned()],
        files: vec!["app.incn".to_owned()],
        ..Default::default()
    };
    let mut published = Vec::new();
    let plan = match incan_lowering::unit_plan(
        std::slice::from_ref(&module),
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
    let run = plan
        .functions
        .iter()
        .find(|function| function.name == "run")
        .ok_or("missing run plan")?;
    Ok(format!("{:?}", run.blocks))
}

/// The block ends at the call of `stop`.
fn assert_ends_at_stop(blocks: &str) {
    let stop = blocks.find("demo::stop");
    assert!(stop.is_some(), "no call of stop: {blocks}");
    assert!(stop.is_some_and(|at| blocks[at..].contains("Unreachable")), "{blocks}");
}

/// Calls and intrinsic carriers evaluate their diverging operand without performing the unreachable operation.
#[test]
fn a_call_with_a_never_operand_ends_at_that_operand() -> Result<(), Box<dyn std::error::Error>> {
    for value in ["stop()(1)", "Ok(stop())", "Err(stop())", "Some(stop())"] {
        let source =
            format!("from rust::demo import stop\n\ndef run() -> None:\n    value = {value}\n    println(value)\n");
        assert_ends_at_stop(&run_blocks(&source)?);
    }
    Ok(())
}

/// A destructuring after divergence produces no field reads or additional values.
#[test]
fn destructuring_a_never_value_ends_at_the_value() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import stop\n\ndef run() -> None:\n    first, second = stop()\n    println(first)\n    \
                  println(second)\n";
    assert_ends_at_stop(&run_blocks(source)?);
    Ok(())
}
