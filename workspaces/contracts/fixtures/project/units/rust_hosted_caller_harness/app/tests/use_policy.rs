#[test]
fn inferred_caller_integration_harness() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(caller_case_policy::caller::incan::evaluate(19)?, 20);
    Ok(())
}
