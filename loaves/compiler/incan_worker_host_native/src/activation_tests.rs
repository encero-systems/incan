//! Activation keys, source projection and early refusals, compared with the reference worker host's outputs
//! (`run1/golden/worker-activation-1.log`, label `runtime-worker-ref-8`).

use incan_worker_host_bindings::home_view_descriptor;
use internal_models_native::namespace_references::NamespaceReference;
use internal_models_native::records::{RecordKey, encode_record_key};

use crate::checked_activation::{projected_owner_source, resolve_checking_activation};
use crate::checking_preparation::{completed_checker_key, prepare_checking};
use crate::namespace_frames::{namespace_frame_reader, read_namespace_frame};
use crate::record_protocol::{Evaluate, Prepare};

const D1: &str = "0000000000000000000000000000000000000000000000000000000000000001";
const HOME: &str = "/nonexistent-runtime-home";
/// The checker's current producer profile, read from its one definition so that these tests follow a profile change.
const CHECKER: &str = internal_models_native::checker_records::CHECKER_PROFILE;

/// Builds a current-context record key under `incan.identity/1` whose origin is non-ASCII, so key digests cover UTF-8.
fn key(family: &str, identity: &str, facet: &str) -> RecordKey {
    RecordKey {
        family: family.into(),
        identity: identity.into(),
        identity_profile: "incan.identity/1".into(),
        origin: "project é".into(),
        facet: facet.into(),
        context: "current".into(),
    }
}

/// Prepares a `check-body` stage of `snapshot` for producer `profile` in the nonexistent home, returning the prepared
/// root or the refusal.
fn prepare(snapshot: &str, profile: &str) -> Result<String, String> {
    let request = Prepare {
        stage: "check-body".into(),
        snapshot: snapshot.into(),
        demand_root: D1.into(),
        producer_profile: profile.into(),
    };
    prepare_checking(HOME, &request).map(|prepared| prepared.prepared_root)
}

/// Resolves a checking activation in the nonexistent home with this reservation and cancellation generation, returning
/// its refusal, if any.
fn evaluate(reservation: &str, generation: i64) -> Option<String> {
    let evaluation = Evaluate {
        work_root: D1.into(),
        snapshot: D1.into(),
        prepared_root: D1.into(),
        reservation: reservation.into(),
        cancellation_generation: generation,
    };
    resolve_checking_activation(HOME, &evaluation).err()
}

/// Reads the first four bytes of `segment` as the namespace frame of `key` from the nonexistent home, returning its
/// refusal, if any.
fn frame(key: RecordKey, segment: &str) -> Option<String> {
    let reference = NamespaceReference {
        key,
        segment: segment.into(),
        offset: 0,
        length: 4,
        frame_digest: Vec::new(),
        inline_value: false,
        value_digest: D1.into(),
    };
    let mut reader = namespace_frame_reader(HOME);
    read_namespace_frame(&mut reader, &reference).err()
}

/// Pins the completed-checking key of a local and a final record key, and the refusal of a key field that holds a
/// store delimiter.
#[test]
fn completed_checker_keys_keep_their_spelling() -> Result<(), String> {
    // The key is named by its encoded record key, so no record-model type crosses into an Incan caller.
    let prefix = "incan.compiler.completed-checking\t";
    assert_eq!(
        completed_checker_key(&encode_record_key(&key("local", "owner-1", "main"))?),
        format!("{prefix}4f52e91e5fdd88ce05f98fb3c06034752490937364b494a463c88d2005c84921")
    );
    assert_eq!(
        completed_checker_key(&encode_record_key(&key("final", "pkg.mod::f", "f"))?),
        format!("{prefix}cac56e4035588ee290764e3fe13c6d080d929d054d4217b0d4a7398cf071af06")
    );
    assert_eq!(
        encode_record_key(&key("local", "bad\tidentity", "main"))
            .err()
            .as_deref(),
        Some("compiler record key fields cannot contain store delimiters")
    );
    Ok(())
}

/// Pins that a projected owner source starts on its own line after the module header, adding a newline only when the
/// header does not end with one, and stands alone under an empty header.
#[test]
fn owner_sources_keep_their_own_line_after_the_header() {
    let owner = "def f() -> None: pass";
    assert_eq!(projected_owner_source("", owner), owner);
    assert_eq!(
        projected_owner_source("import a\n", owner),
        format!("import a\n{owner}")
    );
    assert_eq!(projected_owner_source("import a", owner), format!("import a\n{owner}"));
}

/// Pins the refusals preparation gives before any store read: another producer profile, a home with no bakery binding
/// and a snapshot with no descriptor.
#[test]
fn checking_preparation_refuses_before_reading_the_store() {
    assert_eq!(
        prepare(D1, "incan.other/1").err().as_deref(),
        Some("unsupported checking producer profile")
    );
    let missing = format!("missing-binding: {HOME}/{}", home_view_descriptor());
    assert_eq!(prepare(D1, CHECKER).err().as_deref(), Some(missing.as_str()));
    assert_eq!(
        prepare("short", CHECKER).err().as_deref(),
        Some("missing-descriptor: short")
    );
}

/// Pins that evaluation refuses an empty reservation or a negative cancellation generation, and with both in place
/// refuses a home with no bakery binding.
#[test]
fn checking_evaluation_requires_a_reservation_and_a_bound_snapshot() {
    let refusal = "checking evaluation requires a reservation and cancellation generation";
    assert_eq!(evaluate("", 0).as_deref(), Some(refusal));
    assert_eq!(evaluate("r", -1).as_deref(), Some(refusal));
    let missing = format!("missing-binding: {HOME}/{}", home_view_descriptor());
    assert_eq!(evaluate("r", 0).as_deref(), Some(missing.as_str()));
}

/// Pins the refusals of a namespace frame read: a segment name of the wrong length or with a non-hex digit, a key field
/// holding a store delimiter, and a segment file the store does not have.
#[test]
fn namespace_frames_refuse_invalid_segments_and_missing_stores() {
    let page = || key("namespace", "m", "page");
    let invalid_name = format!("{}G", &D1[..63]);
    assert_eq!(
        frame(page(), "abc").as_deref(),
        Some("namespace frame segment has an invalid length")
    );
    assert_eq!(
        frame(page(), &invalid_name).as_deref(),
        Some("namespace frame segment has an invalid name")
    );
    assert_eq!(
        frame(key("namespace", "m\nx", "page"), "abc").as_deref(),
        Some("compiler record key fields cannot contain store delimiters")
    );
    let segment = format!("/nonexistent-runtime-home/segments/{D1}.seg");
    assert_eq!(
        frame(page(), D1),
        Some(format!(
            "store integrity error in {segment}: store io {segment}: No such file or directory (os error 2)"
        ))
    );
}

/// Pins the `Debug` text of a fresh namespace frame reader: its home directory and no mapped segments yet.
#[test]
fn namespace_frame_readers_describe_their_bakery_anchor() {
    let reader = namespace_frame_reader(HOME);
    assert_eq!(
        format!("{reader:?}"),
        "NamespaceFrameReader { directory: \"/nonexistent-runtime-home\", mapped_segments: 0 }"
    );
}

/// Ported from `test_projected_owner_source_preserves_the_module_boundary` in the Incan host's tests.
#[test]
fn projected_owner_source_preserves_the_module_boundary() {
    let header = "from std.json import JsonError, JsonErrorKind, parse_jsonl\nfrom std.serde.json import Serialize";
    let owner =
        "def supported_schema(schema_version: int) -> bool:\n    return schema_version >= 1 and schema_version <= 9";
    let expected = format!("{header}\n{owner}");
    assert_eq!(projected_owner_source(header, owner), expected);
    assert_eq!(projected_owner_source(&format!("{header}\n"), owner), expected);
    assert_eq!(projected_owner_source("", owner), owner);
}
