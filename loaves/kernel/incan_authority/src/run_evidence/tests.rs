use std::path::PathBuf;

use super::{DeliveredProgram, LaunchRecord, encode_program, encode_run_end, read_run_evidence};
use crate::AuthorityMode;
use crate::authority::{InvocationAuthority, ScopeConstraint, ScopeMatch, ScopedGrant};
use crate::receipts::tests::host_identity;

/// A governed launch that grants one environment key and reading inside `root`.
pub(crate) fn governed_launch(root: &str) -> InvocationAuthority {
    let constraint = |dimension: &str, matcher| ScopeConstraint {
        dimension: dimension.into(),
        matcher,
    };
    InvocationAuthority {
        executable_digest: "digest".into(),
        mode: AuthorityMode::Governed,
        grants: vec![
            ScopedGrant {
                capability: host_identity("env", "read"),
                scope: vec![constraint("key", ScopeMatch::Exact("REPORT_ALLOWED".into()))],
            },
            ScopedGrant {
                capability: host_identity("fs", "read"),
                scope: vec![constraint("path", ScopeMatch::PathWithin(PathBuf::from(root)))],
            },
        ],
        ceiling: None,
    }
}

/// The launcher's record comes from the grant it issued, and a path grant shows its dimension alone.
#[test]
fn the_launch_record_renders_the_issued_grant() {
    let root = "/private/launch-root-77a1";
    let record = LaunchRecord::of(&governed_launch(root));
    assert_eq!(record.mode, AuthorityMode::Governed);
    assert_eq!(
        record.requested,
        ["host.env.read:key=REPORT_ALLOWED", "host.fs.read:path"]
    );
    assert_eq!(record.granted, record.requested);
    assert_eq!(record.ceiling, None);
    assert_eq!(
        record.named.entries(),
        [(
            "host.env.read".to_owned(),
            "key".to_owned(),
            "REPORT_ALLOWED".to_owned()
        )]
    );
    assert!(!format!("{record:?}").contains(root));
    let standalone = LaunchRecord::of(&InvocationAuthority::standalone());
    assert_eq!(standalone.mode, AuthorityMode::Observe);
    assert!(standalone.requested.is_empty() && standalone.granted.is_empty());
}

/// Programs' frames and the launcher's last frame read back as written, in launch order whatever order the frames
/// came in.
#[test]
fn evidence_reads_back_as_written() -> Result<(), String> {
    let second = DeliveredProgram {
        place: 2,
        launch: LaunchRecord::of(&governed_launch("/srv")),
        receipts: vec![1, 2, 3],
        over: true,
        fault: Some("read failed".into()),
        silent: None,
    };
    let first = DeliveredProgram {
        place: 1,
        launch: LaunchRecord::of(&InvocationAuthority::standalone()),
        receipts: Vec::new(),
        over: false,
        fault: None,
        silent: Some("it ended without taking up its receipt channel".into()),
    };
    let mut stream = encode_program(second.clone())?;
    stream.extend(encode_program(first.clone())?);
    stream.extend(encode_run_end(2)?);
    let evidence = read_run_evidence(&stream, false);
    assert_eq!(evidence.programs, [first, second]);
    assert_eq!(evidence.launched, Some(2));
    assert_eq!(evidence.refused, None);
    let cut = read_run_evidence(stream.get(..stream.len() - 1).unwrap_or_default(), true);
    assert_eq!((cut.launched, cut.over, cut.programs.len()), (None, true, 2));
    assert!(cut.refused.is_some());
    Ok(())
}
