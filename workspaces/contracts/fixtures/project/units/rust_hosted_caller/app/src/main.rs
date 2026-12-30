use caller_case_policy::caller::blocking::evaluate_remote as evaluate_blocking;
use caller_case_policy::caller::{
    METADATA,
    errors::evaluate_remote::CallError,
    incan::{Grant, Status, blocking, default_quantity, evaluate},
};
use std::collections::HashSet;

/// Exercise blocking caller behavior, derived nominal types and the embedded typed metadata.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let decision: i64 = evaluate(19, 1)?;
    assert_eq!(decision, default_quantity()?);
    assert_eq!(blocking()?, 7);
    assert_eq!(decision, 20);
    let grants = HashSet::from([Grant { score: 20 }]);
    assert!(grants.contains(&Grant { score: 20 }));
    let statuses = HashSet::from([Status::Accepted, Status::Refused]);
    assert!(statuses.contains(&Status::Accepted));
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_time().build()?;
    let _runtime_scope = runtime.enter();
    assert!(matches!(evaluate_blocking(19), Err(CallError::Domain(reason)) if reason == "denied"));
    assert!(METADATA.starts_with(b"CRMB"));
    assert!(METADATA.windows(b"blocking".len()).any(|value| value == b"blocking"));
    assert!(
        METADATA
            .windows(b"blocking::evaluate_remote".len())
            .any(|value| value == b"blocking::evaluate_remote")
    );
    Ok(())
}

/// Run the complete Rust-hosted synchronous caller fixture.
#[test]
fn synchronous_binary_calls_incan() -> Result<(), Box<dyn std::error::Error>> {
    main()
}
