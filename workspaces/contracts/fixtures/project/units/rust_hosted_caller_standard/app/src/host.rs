use caller_standard_policy::caller::incan::record_warning;
use incan::caller::errors::std::{environ, toml};
use incan::caller::{CallerError, CallerErrorKind, METADATA, RECEIPT_ID};
use incan::std::{
    collections::OrdinalMap,
    environ::get,
    logging::{ColorPolicy, Level, LogFormat, LogStyle, basic_config},
    r#async::yield_now,
    toml::parse,
};
use std::future::Future;

/// Type-check the projected future through the host before dropping it.
fn host_owns_future(future: impl Future<Output = Result<(), CallerError>>) {
    drop(future);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _parsed = parse("ready = true".to_owned())?;
    assert!(matches!(parse("ready = ".to_owned()), Err(toml::parse::CallError::Domain(_))));
    host_owns_future(yield_now());
    match get("INCAN_CALLER_FIXTURE".to_owned()) {
        Err(environ::get::CallError::Boundary(failure)) => {
            assert_eq!(failure.kind, CallerErrorKind::Capability);
            assert_eq!(failure.site.path, "incan::std::environ::get");
        }
        _ => return Err("expected a host capability refusal".into()),
    }
    assert!(METADATA.contains(RECEIPT_ID));
    assert!(METADATA.contains("std::toml::parse"));
    basic_config(Level::WARN, LogFormat::HUMAN, LogStyle::MINIMAL, ColorPolicy::NEVER, "stdout".to_owned())?;
    record_warning()?;
    println!("ordinal map visible: {}", std::mem::size_of::<OrdinalMap<String>>() > 0);
    Ok(())
}

/// Run the Rust host against the installed standard caller facade.
#[test]
fn installed_standard_caller() -> Result<(), Box<dyn std::error::Error>> {
    main()
}
