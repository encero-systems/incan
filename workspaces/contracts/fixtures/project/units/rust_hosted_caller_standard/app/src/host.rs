use caller_standard_policy::caller::incan::record_warning;
use incan::caller::errors::std::{environ, toml};
use incan::caller::{CallerError, CallerErrorKind, METADATA, RECEIPT_ID};
use incan::std::{
    r#async::yield_now,
    collections::OrdinalMap,
    environ::get,
    logging::{ColorPolicy, Level, LogFormat, LogStyle, basic_config},
    toml::parse,
};
use std::future::Future;

/// Type-check the projected future through the host before dropping it.
fn host_owns_future(future: impl Future<Output = Result<(), CallerError>>) {
    drop(future);
}

/// Use the installed standard namespace and its directly embedded typed metadata.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _parsed = parse("ready = true".to_owned())?;
    assert!(matches!(
        parse("ready = ".to_owned()),
        Err(toml::parse::CallError::Domain(_))
    ));
    host_owns_future(yield_now());
    match get("INCAN_CALLER_FIXTURE".to_owned()) {
        Err(environ::get::CallError::Boundary(failure)) => {
            assert_eq!(failure.kind, CallerErrorKind::Capability);
            assert_eq!(failure.site.path, "incan::std::environ::get");
        }
        _ => return Err("expected a host capability refusal".into()),
    }
    assert!(METADATA.starts_with(b"CRMB"));
    assert!(
        METADATA
            .windows(RECEIPT_ID.len())
            .any(|value| value == RECEIPT_ID.as_bytes())
    );
    assert!(
        METADATA
            .windows(b"std::toml::parse".len())
            .any(|value| value == b"std::toml::parse")
    );
    basic_config(
        Level::WARN,
        LogFormat::HUMAN,
        LogStyle::MINIMAL,
        ColorPolicy::NEVER,
        "stdout".to_owned(),
    )?;
    record_warning()?;
    let keys = [String::from("first"), String::from("zürich"), String::from("third")];
    let ordinals = OrdinalMap::<String>::from_keys(&keys).map_err(|error| format!("{error:?}"))?;
    assert_eq!(ordinals.get(keys[0].clone()), Some(0));
    assert_eq!(ordinals.get(keys[1].clone()), Some(1));
    assert_eq!(ordinals.require(keys[2].clone()).ok(), Some(2));
    assert_eq!(ordinals.get(String::from("missing")), None);
    assert!(ordinals.require(String::from("missing")).is_err());
    Ok(())
}

/// Run the Rust host against the installed standard caller facade.
#[test]
fn installed_standard_caller() -> Result<(), Box<dyn std::error::Error>> {
    main()
}
