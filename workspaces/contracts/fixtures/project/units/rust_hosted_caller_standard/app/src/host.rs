use incan::caller::{CallerError, CallerErrorKind, METADATA, RECEIPT_ID};
use incan::std::{collections::OrdinalMap, environ::get, r#async::yield_now, toml::parse};
use std::future::Future;

/// Type-check the projected future through the host before dropping it.
fn host_owns_future(future: impl Future<Output = Result<(), CallerError>>) {
    drop(future);
}

fn main() -> Result<(), CallerError> {
    assert!(parse("ready = true".to_owned())?.is_ok());
    assert!(parse("ready = ".to_owned())?.is_err());
    host_owns_future(yield_now());
    match get("INCAN_CALLER_FIXTURE".to_owned()) {
        Err(failure) => {
            assert_eq!(failure.kind, CallerErrorKind::Capability);
            assert_eq!(failure.site.path, "incan::std::environ::get");
        }
        Ok(_) => panic!("the governed Rust host admitted an environment read without a grant"),
    }
    assert!(METADATA.contains(RECEIPT_ID));
    assert!(METADATA.contains("std::toml::parse"));
    println!("ordinal map visible: {}", std::mem::size_of::<OrdinalMap<String>>() > 0);
    Ok(())
}

/// Run the Rust host against the installed standard caller facade.
#[test]
fn installed_standard_caller() -> Result<(), CallerError> {
    main()
}
