use serde_json::{Value, json};

use super::{ReportEnvelope, run_report};
use crate::authority::InvocationAuthority;
use crate::receipt_records::tests::{header, two_receipts};
use crate::receipt_records::{BatchHeader, PROGRAM_RECEIPT_BYTES, encode_batch};
use crate::receipts::tests::{decision, host_identity};
use crate::receipts::{OperationReceipt, PlanValues, ReceiptFacts, ReceiptStatus, ScopeSensitivity, ScopeValue};
use crate::run_evidence::tests::governed_launch;
use crate::run_evidence::{
    DeliveredProgram, LaunchRecord, RUN_EVIDENCE_BYTES, encode_member_end, encode_member_start, encode_program,
    encode_run_end, encode_selection,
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
    let text = printed(&stream, false, &envelope(exit_code))?;
    let document: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    // The lines handed out are the whole document in its pretty form, keys in order.
    let whole = serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?;
    assert_eq!(text, whole);
    Ok(document)
}

/// The text of the report of `evidence`, its lines put together as Oven prints them.
fn printed(evidence: &[u8], over: bool, envelope: &ReportEnvelope<'_>) -> Result<String, String> {
    let mut report = run_report(evidence, over, envelope)?;
    let mut parts = Vec::new();
    while let Some(lines) = report.next_lines()? {
        parts.push(lines);
    }
    Ok(parts.join("\n"))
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
    let cut = printed(&encode_run_end(0)?, true, &envelope(0))?;
    assert!(cut.contains("\n  \"complete\": false,\n"));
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

/// An observe program that asked for one environment key its launcher's plan does not name.
fn observing_program() -> Result<DeliveredProgram, String> {
    let receipt = OperationReceipt::restore(ReceiptFacts {
        sequence: 1,
        capability: "host.env.read".into(),
        operation: "std.environ.get".into(),
        mode: AuthorityMode::Observe,
        status: ReceiptStatus::Observed,
        reason: None,
        span: (4, 27),
        ceiling: true,
        scope: vec![
            ScopeValue::restore("key".into(), Some("UNNAMED".into()), ScopeSensitivity::Public)
                .map_err(|violation| violation.to_string())?,
        ],
    })
    .map_err(|violation| violation.to_string())?;
    let mut launch = LaunchRecord::of(&InvocationAuthority::standalone());
    launch.ceiling = Some(vec!["host.env.read".into()]);
    Ok(DeliveredProgram {
        launch,
        ..program(encode_batch(header(1, true), vec![receipt])?)
    })
}

/// The evidence of a governed program, an observing one, one that did not record and one killed before its last batch,
/// their frames in another order than their launches.
fn several_programs() -> Result<Vec<u8>, String> {
    let silent = DeliveredProgram {
        silent: Some("it ended without taking up its receipt channel".into()),
        ..program(Vec::new())
    };
    let killed = program(encode_batch(header(2, false), two_receipts(1))?);
    let mut evidence = Vec::new();
    for (place, delivered) in [
        (4, killed),
        (2, observing_program()?),
        (1, program(finished_pipe()?)),
        (3, silent),
    ] {
        evidence.extend(encode_program(DeliveredProgram { place, ..delivered })?);
    }
    evidence.extend(encode_run_end(4)?);
    Ok(evidence)
}

/// The evidence one Oven sends of one launched program, its last frame included.
fn one_oven(program: DeliveredProgram) -> Result<Vec<u8>, String> {
    Ok([
        encode_program(DeliveredProgram { place: 1, ..program })?,
        encode_run_end(1)?,
    ]
    .concat())
}

/// The evidence of a workspace selection: its members, then each member's own evidence, then that it ended; then the
/// selecting Oven's last frame, which launched nothing itself.
fn selection(members: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut evidence = encode_selection(members.iter().map(|(name, _)| (*name).to_owned()).collect())?;
    for (name, sent) in members {
        evidence.extend(encode_member_start((*name).to_owned())?);
        evidence.extend(sent);
        evidence.extend(encode_member_end((*name).to_owned())?);
    }
    evidence.extend(encode_run_end(0)?);
    Ok(evidence)
}

/// The report of `evidence` as a document.
fn document_of(evidence: &[u8]) -> Result<Value, String> {
    serde_json::from_str(&printed(evidence, false, &envelope(0))?).map_err(|error| error.to_string())
}

/// A report of two members has both members' programs, numbered on, and each member's own mode and grants.
#[test]
fn a_selection_of_two_members_reports_both() -> Result<(), String> {
    let evidence = selection(&[
        ("app", one_oven(program(finished_pipe()?))?),
        ("tool", one_oven(observing_program()?)?),
    ])?;
    let document = document_of(&evidence)?;
    assert_eq!(document["complete"], json!(true));
    assert_eq!(document["diagnostics"], json!([]));
    assert_eq!(document["mode"], json!("mixed"));
    assert_eq!(document["cost"]["programs"], json!(2));
    let listed = |field: &str| [&document["programs"][0][field], &document["programs"][1][field]].map(Value::clone);
    assert_eq!(listed("program"), [json!(1), json!(2)]);
    assert_eq!(listed("member"), [json!("app"), json!("tool")]);
    assert_eq!(document["receipts"][2]["id"], json!("2.1"));
    let granted = json!(["host.env.read:key=REPORT_ALLOWED", "host.fs.read:path"]);
    assert_eq!(
        document["members"],
        json!([
            {
                "complete": true,
                "granted_capabilities": granted,
                "member": "app",
                "mode": "governed",
                "programs": 1,
                "requested_capabilities": granted,
            },
            {
                "ceiling": ["host.env.read"],
                "complete": true,
                "granted_capabilities": [],
                "member": "tool",
                "mode": "observe",
                "programs": 1,
                "requested_capabilities": [],
            },
        ])
    );
    Ok(())
}

/// A member whose Oven ended without its last frame makes the run incomplete and is named; the other member is not.
#[test]
fn a_member_without_its_last_frame_makes_the_run_incomplete() -> Result<(), String> {
    let mut killed = one_oven(program(finished_pipe()?))?;
    killed.truncate(killed.len() - encode_run_end(1)?.len());
    let whole = one_oven(program(finished_pipe()?))?;
    for (sent, programs) in [(killed, 2), (Vec::new(), 1)] {
        let document = document_of(&selection(&[("broken", sent), ("whole", whole.clone())])?)?;
        assert_eq!(document["complete"], json!(false));
        assert_eq!(
            document["diagnostics"],
            json!([{
                "code": "LAUNCHER_EVIDENCE_MISSING",
                "message": "member broken: the Oven that ran it did not report the programs it launched",
            }])
        );
        assert_eq!(document["members"][0]["complete"], json!(false));
        assert_eq!(document["members"][1]["complete"], json!(true));
        assert_eq!(document["cost"]["programs"], json!(programs));
    }
    Ok(())
}

/// A member's Oven that ended inside one of its frames is named too, though nothing after that point can be read.
#[test]
fn a_member_that_ends_inside_a_frame_is_named() -> Result<(), String> {
    let whole = one_oven(program(finished_pipe()?))?;
    let mut torn = encode_program(program(finished_pipe()?))?;
    torn.truncate(torn.len() / 2);
    let members = [("whole", whole.clone()), ("torn", torn), ("after", whole)];
    let document = document_of(&selection(&members)?)?;
    assert_eq!(document["complete"], json!(false));
    assert_eq!(document["members"][0]["complete"], json!(true));
    assert_eq!(document["members"][1]["member"], json!("torn"));
    assert_eq!(document["members"][1]["complete"], json!(false));
    let messages = document["diagnostics"].to_string();
    assert!(
        messages.contains("member torn: the Oven that ran it did not report"),
        "{messages}"
    );
    assert!(messages.contains("stops at a frame that cannot be read"), "{messages}");
    assert_eq!(document["members"][2]["member"], json!("after"));
    assert_eq!(document["members"][2]["complete"], json!(false));
    assert!(
        messages.contains("member after: the evidence ends before its turn"),
        "{messages}"
    );
    Ok(())
}

/// A member is known to have ended only when the selecting Oven says so: where the evidence ends before that, it is
/// named and the run is incomplete, though its own Oven sent everything.
#[test]
fn a_member_whose_end_was_not_announced_is_named() -> Result<(), String> {
    let mut evidence = encode_member_start("app".to_owned())?;
    evidence.extend(one_oven(program(finished_pipe()?))?);
    let document = document_of(&evidence)?;
    assert_eq!(document["complete"], json!(false));
    assert_eq!(document["cost"]["programs"], json!(1));
    let messages = document["diagnostics"].to_string();
    assert!(
        messages.contains("member app: the Oven that ran it did not report"),
        "{messages}"
    );
    Ok(())
}

/// A selected member that was never started is listed and named, and makes the run incomplete.
#[test]
fn a_member_that_was_not_started_is_named() -> Result<(), String> {
    let evidence = [
        encode_selection(vec!["app".to_owned(), "tool".to_owned()])?,
        encode_member_start("app".to_owned())?,
        one_oven(program(finished_pipe()?))?,
        encode_member_end("app".to_owned())?,
        encode_run_end(0)?,
    ]
    .concat();
    let document = document_of(&evidence)?;
    assert_eq!(document["complete"], json!(false));
    assert_eq!(
        document["diagnostics"],
        json!([{"code": "RECEIPTS_INCOMPLETE", "message": "member tool: it was not started"}])
    );
    assert_eq!(document["members"][0]["complete"], json!(true));
    assert_eq!(
        document["members"][1],
        json!({
            "complete": false,
            "granted_capabilities": [],
            "member": "tool",
            "mode": null,
            "programs": 0,
            "requested_capabilities": [],
        })
    );
    Ok(())
}

/// A selection of one member prints the report of that member's own run.
#[test]
fn a_selection_of_one_member_prints_the_plain_report() -> Result<(), String> {
    let several = several_programs()?;
    let plain = printed(&several, false, &envelope(1))?;
    assert_eq!(printed(&selection(&[("app", several)])?, false, &envelope(1))?, plain);
    Ok(())
}

/// The report's text is fixed: a report of several programs, read out of order, prints these bytes and no others.
#[test]
fn the_lines_put_together_are_the_whole_document() -> Result<(), String> {
    assert_eq!(printed(&several_programs()?, false, &envelope(1))?, SEVERAL_PROGRAMS);
    Ok(())
}

/// The report of [`several_programs`].
const SEVERAL_PROGRAMS: &str = r#"{
  "authority_reporting": "enabled",
  "ceiling": [
    "host.env.read"
  ],
  "command": "test",
  "complete": false,
  "cost": {
    "dropped_receipts": 0,
    "programs": 4,
    "receipt_batches": 4,
    "receipt_bytes": 1115,
    "receipts": 5
  },
  "denied_capabilities": [
    {
      "capability": "host.env.read",
      "reason": "out_of_scope",
      "receipts": [
        "1.2",
        "4.2"
      ]
    }
  ],
  "diagnostics": [
    {
      "code": "COMMAND_FAILED",
      "message": "the command returned a failure status"
    },
    {
      "code": "RECEIPTS_INCOMPLETE",
      "message": "program 4: it did not deliver its final receipts"
    }
  ],
  "entrypoint": "tests/test_report.incn",
  "exit_code": 1,
  "granted_capabilities": [
    "host.env.read:key=REPORT_ALLOWED",
    "host.fs.read:path"
  ],
  "mode": "mixed",
  "programs": [
    {
      "complete": true,
      "mode": "governed",
      "program": 1,
      "receipts": 2,
      "records": true
    },
    {
      "complete": true,
      "mode": "observe",
      "program": 2,
      "receipts": 1,
      "records": true
    },
    {
      "mode": "governed",
      "program": 3,
      "reason": "it ended without taking up its receipt channel",
      "receipts": 0,
      "records": false
    },
    {
      "complete": false,
      "mode": "governed",
      "program": 4,
      "receipts": 2,
      "records": true
    }
  ],
  "receipts": [
    {
      "capability": "host.env.read",
      "ceiling": false,
      "id": "1.1",
      "mode": "governed",
      "operation": "app.main.probe",
      "scope": [
        {
          "dimension": "key",
          "sensitivity": "public",
          "value": "REPORT_ALLOWED",
          "withheld": false
        }
      ],
      "source_span": {
        "end": 140,
        "start": 120
      },
      "status": "allowed"
    },
    {
      "capability": "host.env.read",
      "ceiling": false,
      "id": "1.2",
      "mode": "governed",
      "operation": "app.main.probe",
      "reason": "out_of_scope",
      "scope": [
        {
          "dimension": "key",
          "sensitivity": "internal",
          "withheld": true
        }
      ],
      "source_span": {
        "end": 140,
        "start": 120
      },
      "status": "denied"
    },
    {
      "capability": "host.env.read",
      "ceiling": true,
      "id": "2.1",
      "mode": "observe",
      "operation": "std.environ.get",
      "scope": [
        {
          "dimension": "key",
          "sensitivity": "internal",
          "withheld": true
        }
      ],
      "source_span": {
        "end": 27,
        "start": 4
      },
      "status": "observed"
    },
    {
      "capability": "host.env.read",
      "ceiling": false,
      "id": "4.1",
      "mode": "governed",
      "operation": "app.main.probe",
      "scope": [
        {
          "dimension": "key",
          "sensitivity": "public",
          "value": "REPORT_ALLOWED",
          "withheld": false
        }
      ],
      "source_span": {
        "end": 140,
        "start": 120
      },
      "status": "allowed"
    },
    {
      "capability": "host.env.read",
      "ceiling": false,
      "id": "4.2",
      "mode": "governed",
      "operation": "app.main.probe",
      "reason": "out_of_scope",
      "scope": [
        {
          "dimension": "key",
          "sensitivity": "internal",
          "withheld": true
        }
      ],
      "source_span": {
        "end": 140,
        "start": 120
      },
      "status": "denied"
    }
  ],
  "redaction": {
    "operation_values": "not recorded",
    "withheld": [
      {
        "capability": "host.env.read",
        "count": 3,
        "dimension": "key",
        "sensitivity": "internal"
      }
    ],
    "withheld_values": 3
  },
  "requested_capabilities": [
    "host.env.read:key=REPORT_ALLOWED",
    "host.fs.read:path"
  ],
  "schema_version": 1,
  "toolchain_version": "0.0.0-test"
}"#;
