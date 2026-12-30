use caller_boundary_policy::caller::errors::{admit_process, evaluate, later};
use caller_boundary_policy::caller::incan::{
    Mode, Packet, Request, Status, accept, admit_process, byte_count, carriers, evaluate, keep_delay, later,
    number_packet, ratio, score, status, text_packet, view,
};
use caller_boundary_policy::caller::{CallerErrorKind, METADATA, RECEIPT_ID};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::task::{Context, Poll, Waker};

/// Exercise caller ownership, runtime errors and capability refusals against one typed receipt.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let absent = Request {
        value: 7,
        messages: vec![],
    };
    assert!(matches!(evaluate(absent), Err(evaluate::CallError::Domain(reason)) if reason == "message required"));
    let accepted = Request {
        value: 7,
        messages: vec!["hello".to_owned()],
    };
    assert_eq!(evaluate(accepted)?, Some(7));
    let number: Packet<i64> = number_packet(11)?;
    let text: Packet<String> = text_packet("both instantiations".to_owned())?;
    assert_eq!(number.value, 11);
    assert_eq!(text.value, "both instantiations");
    let (): () = accept(true)?;
    assert_eq!(std::mem::size_of_val(&score()?), std::mem::size_of::<i64>());
    let delay = std::time::Duration::from_secs(2);
    assert_eq!(keep_delay(delay)?, delay);
    assert!(matches!(status(Mode::Fast)?, Status::Ready));
    let counts = HashMap::from([("same".to_owned(), 3_i64)]);
    let unique = HashSet::from([6_i64, 9_i64]);
    let values = carriers(i8::MIN, u128::MAX, 1.5, counts.clone(), unique.clone(), vec![0, 255])?;
    assert_eq!(values, (i8::MIN, u128::MAX, 1.5, counts, unique, vec![0, 255]));
    let text = String::from("host string");
    let borrowed = view(&text)?;
    assert_eq!(borrowed.as_ptr(), text.as_ptr());
    assert_eq!(byte_count(&vec![1, 2, 3])?, 3);

    // The Rust host owns the panic hook, including when it elects to suppress its output.
    std::panic::set_hook(Box::new(|_| {}));
    let failure = ratio(0).err().ok_or("expected an Incan runtime failure")?;
    assert_eq!(failure.kind, CallerErrorKind::Runtime);
    assert_eq!(failure.site.export, "ratio");
    assert_eq!(failure.site.path, "caller_boundary_policy::caller::incan::ratio");
    assert_eq!(failure.site.receipt, RECEIPT_ID);
    assert!(METADATA.starts_with(b"CRMB"));
    assert!(
        METADATA
            .windows(RECEIPT_ID.len())
            .any(|value| value == RECEIPT_ID.as_bytes())
    );
    assert!(METADATA.windows(b"ratio".len()).any(|value| value == b"ratio"));
    match admit_process("fixture".to_owned()) {
        Err(admit_process::CallError::Boundary(denied)) => {
            assert_eq!(denied.kind, CallerErrorKind::Capability);
            assert_eq!(denied.site.export, "admit_process");
        }
        _ => return Err("expected a host capability refusal".into()),
    }

    let mut pending = std::pin::pin!(later(6));
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(pending.as_mut().poll(&mut context), Poll::Ready(Ok(7))));
    let mut pending = std::pin::pin!(later(-1));
    assert!(matches!(
        pending.as_mut().poll(&mut context),
        Poll::Ready(Err(later::CallError::Domain(reason))) if reason == "negative value"
    ));
    println!("domain, runtime, provenance, async, capability");
    Ok(())
}

/// Run the Rust host assertions through the projected boundary.
#[test]
fn checked_boundary() -> Result<(), Box<dyn std::error::Error>> {
    main()
}
