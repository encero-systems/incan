/// Use the inferred alias and retain both its public spelling and defining declaration in typed metadata.
#[test]
fn inferred_caller_integration_harness() -> Result<(), Box<dyn std::error::Error>> {
    use caller_case_policy::caller::{METADATA, incan::check_grant};

    assert_eq!(check_grant(19)?, 20);
    assert!(METADATA.starts_with(b"CRMB"));
    assert!(
        METADATA
            .windows(b"check_grant".len())
            .any(|value| value == b"check_grant")
    );
    assert!(METADATA.windows(b"evaluate".len()).any(|value| value == b"evaluate"));
    Ok(())
}
