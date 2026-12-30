use std::path::PathBuf;

use super::{
    DeliveredProgram, LaunchGap, LaunchRecord, Launches, encode_member_end, encode_program, encode_run_end,
    read_run_evidence,
};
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

/// Programs' frames and the launcher's last frame read back as written, in the order the frames came in.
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
    let mut programs = Vec::new();
    let evidence = read_run_evidence(&stream, false, |_, program| programs.push(program));
    assert_eq!(programs, [second, first]);
    assert_eq!(
        evidence.launches,
        Launches {
            counted: Some(2),
            reported: 2
        }
    );
    assert!(evidence.members.is_empty());
    assert_eq!(evidence.refused, None);
    let mut read = 0;
    let cut = read_run_evidence(stream.get(..stream.len() - 1).unwrap_or_default(), true, |_, _| {
        read += 1
    });
    assert_eq!(
        (cut.launches.gap(), cut.over, read),
        (Some(LaunchGap::NoCount), true, 2)
    );
    assert!(cut.refused.is_some());
    Ok(())
}

/// Each member's Oven counts from 1, and its programs are numbered on after the members before it, one that ended
/// without its last frame included.
#[test]
fn programs_are_numbered_on_across_members() -> Result<(), String> {
    let program = |place| {
        encode_program(DeliveredProgram {
            place,
            launch: LaunchRecord::of(&InvocationAuthority::standalone()),
            receipts: Vec::new(),
            over: false,
            fault: None,
            silent: None,
        })
    };
    let stream = [
        program(2)?,
        program(1)?,
        encode_run_end(3)?,
        encode_member_end("short".into())?,
        program(1)?,
        encode_member_end("killed".into())?,
        program(1)?,
        encode_run_end(1)?,
        encode_member_end("whole".into())?,
        encode_run_end(0)?,
    ]
    .concat();
    let mut places = Vec::new();
    let evidence = read_run_evidence(&stream, false, |member, program| places.push((member, program.place)));
    assert_eq!(evidence.refused, None);
    assert_eq!(places, [(0, 2), (0, 1), (1, 4), (2, 5)]);
    let members = evidence
        .members
        .iter()
        .map(|member| {
            (
                member.name.as_str(),
                member.launches.and_then(|launches| launches.gap()),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        members,
        [
            ("short", Some(LaunchGap::Fewer)),
            ("killed", Some(LaunchGap::NoCount)),
            ("whole", None)
        ]
    );
    assert_eq!(evidence.launches.gap(), None);
    Ok(())
}
