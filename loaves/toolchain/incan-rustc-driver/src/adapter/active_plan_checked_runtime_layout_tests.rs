//! Native runtime layout declarations shared with the checked frame provider.

use incan_lowering::{PreparedOrdinaryFrames, SourceInputs};
use incan_mir_plan_native::{PlanType, TupleElement};
use incan_semantics_core::body_ir::RuntimeCallableBinding;

use super::{check_fixture_for, eager_fixture_plan_for};

/// Select the concrete zip carrier from a checked governed result before opening any frame.
#[test]
fn governed_zip_layouts_are_declared_before_checked_frame_demand() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "pub model Pairs[Left, Right]:\n    left: Left\n    right: Right\n\n",
        "pub def paired(value: Pairs[int, str]) -> Pairs[int, str]:\n    return value\n",
    );
    let mut module = check_fixture_for(source, Some("incan_native_runtime"))?;
    let result = module
        .bodies
        .iter()
        .find(|body| body.name == "paired")
        .and_then(|body| body.canonical.clone())
        .ok_or("missing checked zip result declaration")?;
    module.runtime_callable_bindings.push(RuntimeCallableBinding {
        path: "incan_native_runtime::zip_lists".into(),
        canonical: result,
    });
    let directory = tempfile::tempdir()?;
    let file = directory.path().join("lease.incn");
    let inputs = SourceInputs {
        sources: vec![source.to_owned()],
        files: vec![file.to_str().ok_or("invalid zip fixture path")?.to_owned()],
        ..Default::default()
    };
    let (checked, tables) = PreparedOrdinaryFrames::prepare(std::slice::from_ref(&module), inputs, 0, "library")?;
    let [zip] = tables.zip_carriers.as_slice() else {
        return Err("the checked native declaration omitted the exact zip carrier".into());
    };
    assert_eq!(zip.left, TupleElement::Int);
    assert_eq!(zip.right, TupleElement::String);
    assert!(matches!(zip.target, PlanType::Model(..)));
    assert!(checked.owners().any(|name| name.contains("paired")));
    let placed = eager_fixture_plan_for(directory.path(), source, "library", &[], module)?;
    assert_eq!(tables.zip_carriers, placed.zip_carriers);
    Ok(())
}
