/// The Rust test entry receives the same projected environment and filesystem grant as an Incan test.
#[test]
fn governed_rust_harness_uses_the_same_launch_grant() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(std::env::var("INCAN_AUTHORITY_FIXTURE")?, "owned-fixture");
    assert!(std::env::var_os("INCAN_AUTHORITY_FORBIDDEN").is_none());
    assert_eq!(std::fs::read_to_string("allowed/value.txt")?.trim(), "fixture");
    assert!(std::fs::read_to_string("outside.txt").is_err());
    assert!(std::net::TcpListener::bind("127.0.0.1:0").is_err());
    if let Ok(mut child) = std::process::Command::new(std::env::current_exe()?)
        .arg("--list")
        .spawn()
    {
        child.wait()?;
        return Err(std::io::Error::other("the harness started a process without a grant").into());
    }
    Ok(())
}
