#[test]
fn inferred_caller_integration_harness() -> Result<(), Box<dyn std::error::Error>> {
    use caller_case_policy::caller::{METADATA, incan::check_grant};

    assert_eq!(check_grant(19)?, 20);
    assert!(METADATA.contains("\"check_grant\""));
    assert!(METADATA.contains("\"declaration_name\":\"evaluate\""));
    Ok(())
}
