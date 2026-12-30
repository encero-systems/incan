use super::{Profile, Revision};

/// The original and stored-protocol digests of the positioned module profile, which name every module written
/// without a later alternative and, through the stored-protocol digest, every positioned interface module's address.
const ORIGINAL: &str = "9def685aba639273e3f316a5ea15fbd1c3a8d47407604822fa9d90f7ba2d2a90";
const STORED_PROTOCOL: &str = "4b2ca040d1847494ca42868060aa0ba72e7aef0ae5293e6c95b979ecd48b4b8f";

/// The lowercase hex spelling of `digest`.
fn hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// An appended alternative that names no revision of its own joins `Original` and changes these digests.
#[test]
fn earlier_module_revisions_keep_their_digests() -> Result<(), String> {
    let profile = Profile::get()?;
    assert_eq!(hex(profile.digest(Revision::Original)), ORIGINAL);
    assert_eq!(hex(profile.digest(Revision::StoredProtocol)), STORED_PROTOCOL);
    Ok(())
}

/// Borrowing and native consuming alternatives each have their own revision, and every revision has a distinct digest.
#[test]
fn the_borrowing_once_alternatives_have_their_own_revision() -> Result<(), String> {
    use super::super::schema_function_records::CALL_BORROWING_CLOSURE_ONCE;
    use super::super::schema_layout_type_records::BORROWING_CLOSURE_ONCE;
    let profile = Profile::get()?;
    let revisions = profile
        .shapes
        .iter()
        .filter_map(|shape| match &shape.body {
            super::Body::Enum(variants) => Some(variants),
            super::Body::Record(_) => None,
        })
        .flatten()
        .filter(|variant| [CALL_BORROWING_CLOSURE_ONCE, BORROWING_CLOSURE_ONCE].contains(&variant.identity))
        .map(|variant| variant.revision)
        .collect::<Vec<_>>();
    assert!(!revisions.is_empty());
    assert!(
        revisions.iter().all(|revision| *revision == Revision::BorrowingOnce),
        "{revisions:?}"
    );
    use super::super::schema_function_records::CALL_NATIVE_CLOSURE_ONCE;
    use super::super::schema_layout_type_records::NATIVE_CLOSURE_ONCE;
    let native: Vec<_> = profile
        .shapes
        .iter()
        .filter_map(|shape| match &shape.body {
            super::Body::Enum(variants) => Some(variants),
            super::Body::Record(_) => None,
        })
        .flatten()
        .filter(|variant| [CALL_NATIVE_CLOSURE_ONCE, NATIVE_CLOSURE_ONCE].contains(&variant.identity))
        .collect();
    assert_eq!(native.len(), 2);
    assert!(native.iter().all(|variant| variant.revision == Revision::NativeOnce));
    let digests = Revision::ALL.map(|revision| *profile.digest(revision));
    for (index, digest) in digests.iter().enumerate() {
        assert!(!digests[..index].contains(digest), "revision {index} repeats a digest");
    }
    Ok(())
}
