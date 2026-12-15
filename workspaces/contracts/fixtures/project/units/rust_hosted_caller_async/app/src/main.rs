use caller_case_policy::caller::{METADATA, incan::evaluate};
use std::future::Future;
use std::task::{Context, Poll, Waker};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut decision = std::pin::pin!(evaluate(19));
    let mut context = Context::from_waker(Waker::noop());
    match decision.as_mut().poll(&mut context) {
        Poll::Ready(value) => assert_eq!(value?, 20),
        Poll::Pending => return Err("an immediately ready decision blocked".into()),
    }
    let metadata: String = METADATA.chars().filter(|ch| !ch.is_whitespace()).collect();
    assert!(metadata.contains(r#""mode":"async""#));
    assert!(metadata.contains(r#""items":["evaluate"]"#));
    Ok(())
}

/// Exercise the async projection without generating a blocking entry point.
#[test]
fn async_only_caller() -> Result<(), Box<dyn std::error::Error>> {
    main()
}
