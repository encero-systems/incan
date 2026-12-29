use serde_json::{Value, json};

use super::{ReportEnvelope, report_document, run_report_text};
use crate::authority::InvocationAuthority;
use crate::receipt_records::tests::{header, two_receipts};
use crate::receipt_records::{BatchHeader, PROGRAM_RECEIPT_BYTES, encode_batch};
use crate::receipts::tests::{decision, host_identity};
use crate::receipts::{OperationReceipt, PlanValues, ReceiptFacts, ReceiptStatus, ScopeSensitivity, ScopeValue};
use crate::run_evidence::tests::governed_launch;
use crate::run_evidence::{
    DeliveredProgram, LaunchRecord, RUN_EVIDENCE_BYTES, RunEvidence, encode_program, encode_run_end,
};
use crate::{AuthorityDenialReason, AuthorityMode};

/// The envelope of a test command that exited with `exit_code`.
fn envelope(exit_code: i32) -> ReportEnvelope<'static> {
    ReportEnvelope {
        command: "test",
        entrypoint: "tests/test_report.incn",
        toolchain_version: "0.0.0-test",
        exit_code,
    }
}

/// A governed program that delivered `pipe` on its receipt pipe.
fn program(pipe: Vec<u8>) -> DeliveredProgram {
    DeliveredProgram {
        place: 0,
        launch: LaunchRecord::of(&governed_launch("/private/launch-root-77a1")),
        receipts: pipe,
        over: false,
        fault: None,
        silent: None,
    }
}

/// A program's pipe holding receipts 1 and 2 and its final batch.
fn finished_pipe() -> Result<Vec<u8>, String> {
    let mut pipe = encode_batch(header(2, false), two_receipts(1))?;
    pipe.extend(encode_batch(header(2, true), Vec::new())?);
    Ok(pipe)
}

/// The report of `programs`, placed in the order given, with the launcher's last frame saying it launched `launched`.
fn report(programs: &[DeliveredProgram], launched: Option<u64>, exit_code: i32) -> Result<Value, String> {
    let mut stream = Vec::new();
    for (delivered, place) in programs.iter().zip(1..) {
        let mut delivered = delivered.clone();
        delivered.place = place;
        stream.extend(encode_program(delivered)?);
    }
    if let Some(launched) = launched {
        stream.extend(encode_run_end(launched)?);
    }
    let text = run_report_text(&stream, false, &envelope(exit_code))?;
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

/// The diagnostic codes of a report, in order.
fn codes(document: &Value) -> Vec<Value> {
    document["diagnostics"]
        .as_array()
        .map(|all| all.iter().map(|diagnostic| diagnostic["code"].clone()).collect())
        .unwrap_or_default()
}

/// The report lists the issued, granted and refused capabilities and exactly the receipts the program delivered.
#[test]
fn report_json_lists_requested_granted_denied() -> Result<(), String> {
    let pipe = finished_pipe()?;
    let document = report(&[program(pipe.clone())], Some(1), 0)?;
    assert_eq!(document["mode"], json!("governed"));
    assert_eq!(document["authority_reporting"], json!("enabled"));
    assert_eq!(
        document["requested_capabilities"],
        json!(["host.env.read:key=REPORT_ALLOWED", "host.fs.read:path"])
    );
    assert_eq!(document["granted_capabilities"], document["requested_capabilities"]);
    assert!(!document.to_string().contains("launch-root-77a1"));
    assert_eq!(
        document["denied_capabilities"],
        json!([{"capability": "host.env.read", "reason": "out_of_scope", "receipts": ["1.2"]}])
    );
    let summary = document["receipts"]
        .as_array()
        .map(|receipts| {
            receipts
                .iter()
                .map(|receipt| {
                    (
                        receipt["id"].clone(),
                        receipt["status"].clone(),
                        receipt["scope"][0].clone(),
                    )
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert_eq!(
        summary,
        [
            (
                json!("1.1"),
                json!("allowed"),
                json!({"dimension": "key", "value": "REPORT_ALLOWED", "sensitivity": "public", "withheld": false})
            ),
            (
                json!("1.2"),
                json!("denied"),
                json!({"dimension": "key", "sensitivity": "internal", "withheld": true})
            ),
        ]
    );
    assert_eq!(document["complete"], json!(true));
    assert_eq!(document["diagnostics"], json!([]));
    assert_eq!(
        document["cost"],
        json!({
            "programs": 1,
            "receipts": 2,
            "receipt_batches": 2,
            "receipt_bytes": pipe.len(),
            "dropped_receipts": 0,
        })
    );
    Ok(())
}

/// Each program of a test run is its own receipt group, numbered in launch order, whatever its frames say.
#[test]
fn every_program_of_a_run_has_its_own_receipt_identities() -> Result<(), String> {
    let document = report(&[program(finished_pipe()?), program(finished_pipe()?)], Some(2), 0)?;
    let ids = document["receipts"]
        .as_array()
        .map(|receipts| receipts.iter().map(|receipt| receipt["id"].clone()).collect::<Vec<_>>())
        .unwrap_or_default();
    assert_eq!(ids, [json!("1.1"), json!("1.2"), json!("2.1"), json!("2.2")]);
    assert_eq!(document["cost"]["programs"], json!(2));
    assert_eq!(document["denied_capabilities"][0]["receipts"], json!(["1.2", "2.2"]));
    assert_eq!(document["complete"], json!(true));
    Ok(())
}

/// Programs that wrote to one pipe in turn, each counting from 1, still have one identity per receipt.
#[test]
fn receipts_of_programs_that_share_a_pipe_have_their_own_identities() -> Result<(), String> {
    let mut one = encode_batch(header(0, false), Vec::new())?;
    one.extend(encode_batch(header(2, true), two_receipts(1))?);
    let document = report(&[program(one.repeat(2))], Some(1), 0)?;
    assert_eq!(document["denied_capabilities"][0]["receipts"], json!(["1.2", "1.4"]));
    assert_eq!(document["complete"], json!(true));
    Ok(())
}

/// A permissive run reports that authority reporting is disabled, and has no receipt section at all.
#[test]
fn a_permissive_report_has_no_receipts() -> Result<(), String> {
    let mut launch = InvocationAuthority::standalone();
    launch.mode = AuthorityMode::Permissive;
    let permissive = DeliveredProgram {
        launch: LaunchRecord::of(&launch),
        ..program(encode_batch(header(0, true), Vec::new())?)
    };
    let document = report(&[permissive], Some(1), 0)?;
    assert_eq!(document["authority_reporting"], json!("disabled"));
    for absent in [
        "receipts",
        "denied_capabilities",
        "requested_capabilities",
        "complete",
        "cost",
    ] {
        assert!(document.get(absent).is_none(), "{absent}");
    }
    Ok(())
}

/// `complete` is true only when every launched program delivered its final batch with no drops inside the bounds.
/// A program that delivered nothing and that the launcher did not find silent, one killed after its opening batch, one
/// killed before its last batch, one that dropped a batch, one over the launcher's bound, and a launcher that did not
/// report every program each make it false.
#[test]
fn complete_holds_only_when_every_program_delivered_everything() -> Result<(), String> {
    let finished = program(finished_pipe()?);
    let silent = program(Vec::new());
    let killed_at_once = program(encode_batch(header(0, false), Vec::new())?);
    let killed = program(encode_batch(header(2, false), two_receipts(1))?);
    let dropping = program(encode_batch(
        BatchHeader {
            total: 130,
            dropped: 128,
            last: true,
        },
        two_receipts(129),
    )?);
    let mut over = program(finished_pipe()?);
    over.over = true;
    let mut faulted = program(finished_pipe()?);
    faulted.fault = Some("the pipe could not be read".into());
    let over_gap = format!(
        "it sent more than the launcher kept: at most {PROGRAM_RECEIPT_BYTES} bytes of one program, and \
         {RUN_EVIDENCE_BYTES} bytes of the programs whose pipes are open at once"
    );
    let short = program(encode_batch(header(3, true), two_receipts(1))?);
    for (case, gap) in [
        (silent, "it did not deliver its final receipts"),
        (killed_at_once, "it did not deliver its final receipts"),
        (killed, "it did not deliver its final receipts"),
        (dropping, "it dropped 128 receipts because its pipe was full"),
        (over, over_gap.as_str()),
        (
            faulted,
            "the launcher holds none of its receipts: the pipe could not be read",
        ),
        (short, "it counted 3 receipts and delivered 2"),
    ] {
        let document = report(&[finished.clone(), case], Some(2), 0)?;
        assert_eq!(document["complete"], json!(false), "{gap}");
        assert_eq!(
            document["diagnostics"][0]["message"],
            json!(format!("program 2: {gap}"))
        );
        assert_eq!(document["programs"][1]["complete"], json!(false));
    }
    let unreported = report(&[finished.clone()], None, 0)?;
    assert_eq!(unreported["complete"], json!(false));
    assert_eq!(codes(&unreported), [json!("LAUNCHER_EVIDENCE_MISSING")]);
    let fewer = report(&[finished], Some(2), 1)?;
    assert_eq!(fewer["complete"], json!(false));
    assert_eq!(codes(&fewer), [json!("COMMAND_FAILED"), json!("RECEIPTS_INCOMPLETE")]);
    let cut = report_document(
        RunEvidence {
            over: true,
            launched: Some(0),
            ..RunEvidence::default()
        },
        &envelope(0),
    );
    assert_eq!(cut["complete"], json!(false));
    Ok(())
}

/// A secret read from the environment and used as another variable's name, an HTTP method or a read path reaches
/// neither the program's bytes nor the report, while the report says what was withheld.
#[test]
fn env_secret_redacted_in_receipt_and_report() -> Result<(), String> {
    let secret = "fixture-protected-token-5d1a";
    let decisions = [
        decision(
            host_identity("env", "read"),
            AuthorityMode::Governed,
            Some(AuthorityDenialReason::OutOfScope),
            &[("key", secret)],
        ),
        decision(
            host_identity("http", "request"),
            AuthorityMode::Governed,
            Some(AuthorityDenialReason::NotGranted),
            &[("method", secret)],
        ),
        decision(
            host_identity("fs", "read"),
            AuthorityMode::Governed,
            None,
            &[("path", secret)],
        ),
    ];
    let plan = PlanValues::of(&governed_launch("/srv").grants);
    let receipts = decisions
        .into_iter()
        .zip(1..)
        .map(|(decision, sequence)| OperationReceipt::from_decision(sequence, decision, &plan))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|violation| violation.to_string())?;
    let pipe = encode_batch(header(3, true), receipts)?;
    assert!(!pipe.windows(secret.len()).any(|window| window == secret.as_bytes()));
    let document = report(&[program(pipe)], Some(1), 0)?;
    assert!(!document.to_string().contains(secret));
    assert_eq!(document["redaction"]["withheld_values"], json!(3));
    assert_eq!(
        document["redaction"]["withheld"],
        json!([
            {"capability": "host.env.read", "dimension": "key", "sensitivity": "internal", "count": 1},
            {"capability": "host.fs.read", "dimension": "path", "sensitivity": "internal", "count": 1},
            {"capability": "host.http.request", "dimension": "method", "sensitivity": "internal", "count": 1},
        ])
    );
    Ok(())
}

/// What a program sends never widens what is shown: a value arriving public that the launcher's plan does not name
/// for that capability and dimension is withheld as an internal one and counted, and the frame is still read.
#[test]
fn a_public_value_the_plan_does_not_name_is_withheld() -> Result<(), String> {
    let forged = "FORGED_KEY_NAME_91c2";
    let receipt = OperationReceipt::restore(ReceiptFacts {
        sequence: 1,
        capability: "host.env.read".into(),
        operation: "std.environ.get".into(),
        mode: AuthorityMode::Observe,
        status: ReceiptStatus::Observed,
        reason: None,
        span: (0, 1),
        ceiling: false,
        scope: vec![
            ScopeValue::restore("key".into(), Some(forged.into()), ScopeSensitivity::Public)
                .map_err(|violation| violation.to_string())?,
        ],
    })
    .map_err(|violation| violation.to_string())?;
    let observe = DeliveredProgram {
        launch: LaunchRecord::of(&InvocationAuthority::standalone()),
        ..program(encode_batch(header(1, true), vec![receipt])?)
    };
    let document = report(&[observe], Some(1), 0)?;
    assert!(!document.to_string().contains(forged));
    assert_eq!(document["complete"], json!(true));
    assert_eq!(
        document["receipts"][0]["scope"],
        json!([{"dimension": "key", "sensitivity": "internal", "withheld": true}])
    );
    assert_eq!(document["redaction"]["withheld_values"], json!(1));
    Ok(())
}

/// A program the launcher found not recording is listed with that reason, and `complete` is computed over the programs
/// that recorded.
#[test]
fn a_program_found_not_recording_is_listed_and_left_out_of_complete() -> Result<(), String> {
    let reason = "it ended without taking up its receipt channel";
    let native = DeliveredProgram {
        silent: Some(reason.into()),
        ..program(Vec::new())
    };
    let document = report(&[program(finished_pipe()?), native], Some(2), 0)?;
    assert_eq!(document["complete"], json!(true));
    assert_eq!(document["diagnostics"], json!([]));
    assert_eq!(
        document["programs"][1],
        json!({"program": 2, "mode": "governed", "receipts": 0, "records": false, "reason": reason})
    );
    assert_eq!(document["programs"][0]["records"], json!(true));
    Ok(())
}
