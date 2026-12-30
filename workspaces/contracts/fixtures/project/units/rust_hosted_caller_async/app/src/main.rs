use caller_case_policy::caller::{METADATA, incan::evaluate};
use std::future::Future;
use std::task::{Context, Poll, Waker};

/// Poll an immediately ready Incan future and retain its typed async caller facts.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut decision = std::pin::pin!(evaluate(19));
    let mut context = Context::from_waker(Waker::noop());
    match decision.as_mut().poll(&mut context) {
        Poll::Ready(value) => assert_eq!(value?, 20),
        Poll::Pending => return Err("an immediately ready decision blocked".into()),
    }
    assert!(METADATA.starts_with(b"CRMB"));
    assert!(METADATA.windows(b"async".len()).any(|value| value == b"async"));
    assert!(METADATA.windows(b"evaluate".len()).any(|value| value == b"evaluate"));
    Ok(())
}

/// Run the async-only caller boundary fixture.
#[test]
fn async_only_caller() -> Result<(), Box<dyn std::error::Error>> {
    main()
}
