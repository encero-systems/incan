use std::io::{Read, Write};
use std::process::Command;

use incan_authority::authority::InvocationAuthority;
use incan_authority::receipt_records::{BatchHeader, PROGRAM_RECEIPT_BYTES, encode_batch};
use incan_authority::run_evidence::{LaunchRecord, RUN_EVIDENCE_BYTES};
use incan_authority::run_report::{ReportEnvelope, run_report};
use incan_std_primitives::file::pipe_files;
use serde_json::{Value, json};

use super::{RECEIPT_DESCRIPTOR_CHANNEL, RUN_EVIDENCE_CHANNEL, RunReceipts, bind_receipt_pipe};

/// A command that writes `text` to the descriptor its receipt channel names.
fn writer_of(text: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(format!("printf '{text}' >&\"${{{RECEIPT_DESCRIPTOR_CHANNEL}%%:*}}\""));
    command
}

/// A bound command's child writes through the named pipe; the run's evidence channel never reaches it, and an unbound
/// command gets neither channel.
#[test]
fn a_bound_child_writes_through_the_named_pipe() -> std::io::Result<()> {
    let (mut reader, writer) = pipe_files()?;
    let mut command = writer_of("sent");
    command.env(RUN_EVIDENCE_CHANNEL, "9:1:1");
    bind_receipt_pipe(&mut command, Some(writer))?;
    assert!(command.status()?.success());
    drop(command);
    let mut written = String::new();
    reader.read_to_string(&mut written)?;
    assert_eq!(written, "sent");
    let mut unbound = Command::new("/bin/sh");
    unbound
        .arg("-c")
        .arg(format!(
            "test -z \"${RECEIPT_DESCRIPTOR_CHANNEL}${RUN_EVIDENCE_CHANNEL}\""
        ))
        .env(RECEIPT_DESCRIPTOR_CHANNEL, "7:1:1")
        .env(RUN_EVIDENCE_CHANNEL, "9:1:1");
    bind_receipt_pipe(&mut unbound, None)?;
    assert!(unbound.status()?.success());
    let not_a_pipe = std::fs::File::open("/dev/null")?;
    let refused = bind_receipt_pipe(&mut Command::new("/bin/true"), Some(not_a_pipe));
    assert!(refused.is_err(), "anything but a pipe is refused");
    Ok(())
}

/// A contained program keeps its pipe across the containment's descriptor sweep and writes through it, with no grant
/// to read or write anything.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_contained_program_writes_through_the_kept_pipe() -> std::io::Result<()> {
    let (mut reader, writer) = pipe_files()?;
    let program = std::env::current_exe()?.canonicalize()?.to_string_lossy().into_owned();
    let (_, module) = module_path!().split_once("::").ok_or(std::io::ErrorKind::InvalidData)?;
    let probe = format!("{module}::contained_receipt_probe");
    let mut command = Command::new(&program);
    command.args(["--exact", &probe, "--ignored", "--nocapture"]);
    let rights = crate::ProgramContainment {
        read: Vec::new(),
        write: Vec::new(),
        execute: Vec::new(),
        startup: Vec::new(),
        environment: Vec::new(),
        receipts: Some(writer),
    };
    let child = crate::contained_program(
        &mut command,
        program,
        rights,
        std::process::Stdio::null(),
        std::process::Stdio::piped(),
        std::process::Stdio::piped(),
    )?;
    let output = child.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    drop(command);
    let mut written = String::new();
    reader.read_to_string(&mut written)?;
    assert_eq!(written, "sent");
    Ok(())
}

/// Run as the contained child of the test above: write through the descriptor the receipt channel names.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
#[ignore = "started by a_contained_program_writes_through_the_kept_pipe"]
fn contained_receipt_probe() -> std::io::Result<()> {
    use std::os::fd::FromRawFd;

    let value = std::env::var(RECEIPT_DESCRIPTOR_CHANNEL).map_err(std::io::Error::other)?;
    let named = incan_std_primitives::authority::ReceiptDescriptor::parse(&value)
        .ok_or_else(|| std::io::Error::other(format!("unreadable receipt channel {value}")))?;
    // SAFETY: the launcher keeps this descriptor open for this process; it is borrowed for one write and not closed
    // here.
    let pipe = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(named.descriptor) });
    (&*pipe).write_all(b"sent")
}

/// The report of the evidence `run` sends.
fn report_of(run: RunReceipts<Vec<u8>>) -> std::io::Result<Value> {
    serde_json::from_str(&report_text(&run.finish()?)?).map_err(std::io::Error::other)
}

/// The text of the report of `evidence`.
fn report_text(evidence: &[u8]) -> std::io::Result<String> {
    let envelope = ReportEnvelope {
        command: "test",
        entrypoint: "tests",
        toolchain_version: "0.0.0-test",
        exit_code: 0,
    };
    let mut report = run_report(evidence, false, &envelope).map_err(std::io::Error::other)?;
    let mut parts = Vec::new();
    while let Some(lines) = report.next_lines().map_err(std::io::Error::other)? {
        parts.push(lines);
    }
    Ok(parts.join("\n"))
}

/// The launch record of an observe launch with no grant.
fn observe() -> LaunchRecord {
    LaunchRecord::of(&InvocationAuthority::standalone())
}

/// The next observe program's pipe in `run`.
fn opened(run: &mut RunReceipts<Vec<u8>>) -> std::io::Result<std::fs::File> {
    run.open(observe())
        .ok_or_else(|| std::io::Error::other("the run gave the program no pipe"))
}

/// A batch with no receipts: a program's opening batch, or its final one when `last`.
fn empty_batch(last: bool) -> std::io::Result<Vec<u8>> {
    let header = BatchHeader {
        total: 0,
        dropped: 0,
        last,
    };
    encode_batch(header, Vec::new()).map_err(std::io::Error::other)
}

/// One pipe per launched program: a program that delivered everything is complete; one killed after its opening batch
/// makes the run incomplete, named by its place in launch order; one that never wrote is listed as not recording.
#[test]
fn every_launched_program_counts_toward_complete() -> std::io::Result<()> {
    let mut run = RunReceipts::new(Vec::new())?;
    let mut delivered = opened(&mut run)?;
    delivered.write_all(&empty_batch(true)?)?;
    drop(delivered);
    let opening = empty_batch(false)?
        .iter()
        .fold(String::new(), |spelled, byte| format!("{spelled}\\{byte:03o}"));
    let killed = format!("printf '{opening}' >&\"${{{RECEIPT_DESCRIPTOR_CHANNEL}%%:*}}\"; kill -KILL $$");
    for script in ["true", killed.as_str()] {
        let pipe = opened(&mut run)?;
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(script);
        bind_receipt_pipe(&mut command, Some(pipe))?;
        let _ = command.status()?;
    }
    let document = report_of(run)?;
    assert_eq!(document["complete"], json!(false));
    let complete = (0..3)
        .map(|index| document["programs"][index]["complete"].clone())
        .collect::<Vec<_>>();
    assert_eq!(complete, [json!(true), Value::Null, json!(false)]);
    assert_eq!(document["programs"][1]["records"], json!(false));
    assert_eq!(
        document["diagnostics"][0]["message"],
        json!("program 3: it did not deliver its final receipts")
    );
    Ok(())
}

/// A program that sends more than the launcher keeps is never held up: the launcher reads and discards the rest, and
/// the program's evidence is marked over its bound.
#[test]
fn a_program_over_its_bound_is_drained_and_marked() -> std::io::Result<()> {
    let mut run = RunReceipts::new(Vec::new())?;
    let mut pipe = opened(&mut run)?;
    let sender = std::thread::spawn(move || pipe.write_all(&vec![0; PROGRAM_RECEIPT_BYTES + 65_536]));
    sender
        .join()
        .map_err(|_| std::io::Error::other("the sender panicked"))??;
    let document = report_of(run)?;
    assert_eq!(document["complete"], json!(false));
    assert_eq!(
        document["diagnostics"][0]["message"],
        json!(format!(
            "program 1: it sent more than the launcher kept: at most {PROGRAM_RECEIPT_BYTES} bytes of one program, \
             and {RUN_EVIDENCE_BYTES} bytes of the programs whose pipes are open at once"
        ))
    );
    Ok(())
}

/// A program whose descendant keeps writing to the inherited pipe cannot hold the launcher: once the launcher stops,
/// the drain reads what is already in the pipe and ends, and the report prints.
#[test]
fn a_descendant_that_keeps_writing_does_not_hold_the_launcher() -> std::io::Result<()> {
    let mut run = RunReceipts::new(Vec::new())?;
    let pipe = opened(&mut run)?;
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(format!(
        "n=\"${{{RECEIPT_DESCRIPTOR_CHANNEL}%%:*}}\"; (yes >&\"$n\") & writer=$!; \
         (sleep 30; kill $writer) >/dev/null 2>&1 & exit 0"
    ));
    bind_receipt_pipe(&mut command, Some(pipe))?;
    let _ = command.status()?;
    let started = std::time::Instant::now();
    let document = report_of(run)?;
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(document["programs"][0]["complete"], json!(false));
    Ok(())
}

/// The number of pipes drained at once is fixed: a program launched while that many are open gets no pipe, its place
/// is kept, and its evidence says why.
#[test]
fn a_program_past_the_open_pipe_limit_gets_none_and_is_reported() -> std::io::Result<()> {
    let mut run = RunReceipts::new(Vec::new())?;
    let held = (0..super::run_receipts::OPEN_PIPES)
        .map(|_| opened(&mut run))
        .collect::<std::io::Result<Vec<_>>>()?;
    assert!(run.open(observe()).is_none());
    drop(held);
    let document = report_of(run)?;
    let last = super::run_receipts::OPEN_PIPES;
    assert_eq!(document["programs"][last]["program"], json!(last + 1));
    assert_eq!(document["programs"][last]["complete"], json!(false));
    let fault = format!(
        "more than {} programs held a receipt pipe at once",
        super::run_receipts::OPEN_PIPES
    );
    assert!(document["diagnostics"].to_string().contains(&fault));
    Ok(())
}

/// Run the ignored test `probe` of this file in a process of its own, as Oven runs one test of a Rust harness with no
/// policy selected, on the next program's pipe in `run`.
fn harness(run: &mut RunReceipts<Vec<u8>>, probe: &str) -> std::io::Result<()> {
    let (_, module) = module_path!().split_once("::").ok_or(std::io::ErrorKind::InvalidData)?;
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["--exact", &format!("{module}::{probe}"), "--ignored", "--nocapture"]);
    command.env_remove(incan_authority::authority::INVOCATION_AUTHORITY_CHANNEL);
    bind_receipt_pipe(&mut command, Some(opened(run)?))?;
    let output = command.output()?;
    let printed = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || !printed.contains("1 passed") {
        return Err(std::io::Error::other(format!("{probe}: {}\n{printed}", output.status)));
    }
    Ok(())
}

/// A Rust test harness that calls Incan code is a recording program like any other: the checked operation it reaches
/// through the Rust caller boundary is in the report, and the run is complete.
#[test]
fn a_harness_that_calls_incan_code_has_its_receipt_in_the_report() -> std::io::Result<()> {
    let mut run = RunReceipts::new(Vec::new())?;
    harness(&mut run, "hosted_operation_probe")?;
    let document = report_of(run)?;
    assert_eq!(document["programs"][0]["records"], json!(true));
    assert_eq!(document["programs"][0]["complete"], json!(true));
    assert_eq!(document["complete"], json!(true));
    let receipts = document["receipts"].as_array().cloned().unwrap_or_default();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["capability"], json!("host.env.read"));
    assert_eq!(receipts[0]["status"], json!("observed"));
    Ok(())
}

/// Run as the harness of the test above: decide one environment read as the generated Rust caller does before it calls
/// a checked provider.
#[test]
#[ignore = "started by a_harness_that_calls_incan_code_has_its_receipt_in_the_report"]
fn hosted_operation_probe() -> std::io::Result<()> {
    use incan_authority::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};
    use incan_std_primitives::errors::caller::{CallerSite, require_capability};

    let module_path: Vec<String> = vec!["runtime".into(), "host".into(), "env".into()];
    let mut capability = CanonicalSymbolId::module_declaration(
        module_path.clone(),
        "read",
        SemanticSourceTargetKind::Capability,
        HirSourceSpan::new(0, 0),
    );
    capability.origin = SymbolOrigin::Package {
        library: "std/primitives".into(),
        module_path,
    };
    let request = incan_authority::authority::AuthorityRequest {
        capability,
        operation: CanonicalSymbolId::module_declaration(
            vec!["std".into(), "environ".into()],
            "get",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(0, 0),
        ),
        request_span: HirSourceSpan::new(12, 30),
        requested_scope: Vec::new(),
        suggested_grant: "host.env.read".into(),
    };
    let encoded = serde_json::to_string(&request)?;
    let site = CallerSite {
        package: "std",
        export: "get",
        path: "incan::std::environ::get",
        function: "get",
        source: "std/environ.incn",
        receipt: "test",
    };
    require_capability(site, &encoded, &["key", "HOSTED_OPERATION"]).map_err(std::io::Error::other)
}

/// A native test harness that never takes up its pipe is listed as not recording, which the launcher finds from the
/// pipe alone, and the run stays complete.
#[test]
fn a_native_harness_is_listed_and_the_run_stays_complete() -> std::io::Result<()> {
    let mut run = RunReceipts::new(Vec::new())?;
    harness(&mut run, "native_probe")?;
    let document = report_of(run)?;
    assert_eq!(document["complete"], json!(true));
    assert_eq!(document["diagnostics"], json!([]));
    assert_eq!(document["programs"][0]["records"], json!(false));
    assert_eq!(
        document["programs"][0]["reason"],
        json!(super::run_receipts::NOT_RECORDING)
    );
    Ok(())
}

/// Run as the harness of the test above: a passing Rust test that reaches no Incan code.
#[test]
#[ignore = "started by a_native_harness_is_listed_and_the_run_stays_complete"]
fn native_probe() {}

/// A program that sent nothing but left its pipe held by a program it started may still have had receipts to come, so
/// it is incomplete rather than not recording.
#[test]
fn a_silent_program_whose_pipe_is_still_held_is_incomplete() -> std::io::Result<()> {
    let mut run = RunReceipts::new(Vec::new())?;
    let held = opened(&mut run)?;
    let document = report_of(run)?;
    drop(held);
    assert_eq!(document["complete"], json!(false));
    assert_eq!(document["programs"][0]["records"], json!(true));
    Ok(())
}

/// Set for the member probe that is killed before its last frame.
const KILLED_MEMBER: &str = "INCAN_TEST_KILLED_MEMBER";

/// This test binary started as the Oven of one member, which runs [`member_oven_probe`].
fn member_oven(killed: bool) -> std::io::Result<Command> {
    let (_, module) = module_path!().split_once("::").ok_or(std::io::ErrorKind::InvalidData)?;
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["--exact", &format!("{module}::member_oven_probe"), "--ignored"]);
    command.stdout(std::process::Stdio::null());
    if killed {
        command.env(KILLED_MEMBER, "1");
    }
    Ok(command)
}

/// The evidence a selecting Oven's run of `members` sends: each member's name, and whether its Oven is killed.
fn selected_evidence(members: &[(&str, bool)]) -> std::io::Result<Vec<u8>> {
    let (mut reader, writer) = pipe_files()?;
    let run = RunReceipts::new(writer)?;
    run.members_selected(members.iter().map(|(name, _)| (*name).to_owned()).collect())?;
    for (name, killed) in members {
        let mut command = member_oven(*killed)?;
        super::hand_on(&run, &mut command, name)?;
        assert_eq!(command.status()?.success(), !killed);
        run.member_ended(name);
    }
    drop(run.finish()?);
    let mut evidence = Vec::new();
    reader.read_to_end(&mut evidence)?;
    Ok(evidence)
}

/// Each member's Oven takes up the pipe it is handed in turn: both members' programs and receipts are in one report.
#[test]
fn members_send_their_evidence_on_one_pipe_in_turn() -> std::io::Result<()> {
    let text = report_text(&selected_evidence(&[("app", false), ("tool", false)])?)?;
    let document: Value = serde_json::from_str(&text)?;
    assert_eq!(document["complete"], json!(true), "{text}");
    let ids = document["receipts"]
        .as_array()
        .map(|receipts| receipts.iter().map(|receipt| receipt["id"].clone()).collect::<Vec<_>>())
        .unwrap_or_default();
    assert_eq!(ids, [json!("1.1"), json!("2.1")]);
    assert_eq!(document["members"][1]["member"], json!("tool"));
    Ok(())
}

/// A member whose Oven is killed before its last frame makes the report incomplete and is named in it.
#[test]
fn a_killed_member_is_named_and_the_report_is_incomplete() -> std::io::Result<()> {
    let text = report_text(&selected_evidence(&[("broken", true), ("whole", false)])?)?;
    let document: Value = serde_json::from_str(&text)?;
    assert_eq!(document["complete"], json!(false));
    assert_eq!(document["members"][1]["complete"], json!(true), "{text}");
    assert_eq!(
        document["diagnostics"][0]["message"],
        json!("member broken: the Oven that ran it did not report the programs it launched")
    );
    Ok(())
}

/// A selecting Oven that ends normally before it starts a selected member leaves a report that names that member.
#[test]
fn a_selected_member_that_never_starts_is_named() -> std::io::Result<()> {
    let run = RunReceipts::new(Vec::new())?;
    run.members_selected(vec!["app".to_owned(), "tool".to_owned()])?;
    let document = report_of(run)?;
    assert_eq!(document["complete"], json!(false));
    let messages = document["diagnostics"].to_string();
    for name in ["app", "tool"] {
        assert!(
            messages.contains(&format!("member {name}: it was not started")),
            "{messages}"
        );
    }
    Ok(())
}

/// A selection of one member reports, byte for byte, what that member's own run reports.
#[test]
fn a_selection_of_one_member_reports_as_its_own_run() -> std::io::Result<()> {
    let (mut reader, writer) = pipe_files()?;
    let mut command = member_oven(false)?;
    let (value, pipe) = super::descriptor_channel(writer)?;
    command.env(RUN_EVIDENCE_CHANNEL, value);
    super::keep_descriptor(&mut command, pipe);
    assert!(command.status()?.success());
    drop(command);
    let mut plain = Vec::new();
    reader.read_to_end(&mut plain)?;
    let plain = report_text(&plain)?;
    assert!(plain.contains("\"complete\": true"), "{plain}");
    assert_eq!(report_text(&selected_evidence(&[("app", false)])?)?, plain);
    Ok(())
}

/// Run as a member's Oven for the tests above: take up the evidence pipe, launch one program that makes a checked
/// operation, and send what it recorded, or be killed before the last frame.
#[test]
#[ignore = "started as a member's Oven by the tests above"]
fn member_oven_probe() -> std::io::Result<()> {
    super::adopt_receipt_run();
    let pipe = super::standalone_receipts()?.ok_or_else(|| std::io::Error::other("no evidence pipe was handed on"))?;
    let (_, module) = module_path!().split_once("::").ok_or(std::io::ErrorKind::InvalidData)?;
    let mut program = Command::new(std::env::current_exe()?);
    program.args(["--exact", &format!("{module}::hosted_operation_probe"), "--ignored"]);
    program.env_remove(incan_authority::authority::INVOCATION_AUTHORITY_CHANNEL);
    bind_receipt_pipe(&mut program, Some(pipe))?;
    assert!(program.status()?.success());
    drop(program);
    if std::env::var_os(KILLED_MEMBER).is_some() {
        // SAFETY: the signal ends this process, which the starting test expects.
        unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
    }
    super::finish_receipt_run();
    Ok(())
}
