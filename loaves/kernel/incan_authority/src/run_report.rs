//! The run report of `run` and `test`: one JSON document built from a run's evidence.
//!
//! The document is for people and CI; the toolchain never reads it back. Its capability lists come from the launcher's
//! own record of the grant it issued to each program, and its receipts are what each program's own runtime recorded
//! and the launcher received on that program's pipe. Nothing in it is copied from a program's output.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::AuthorityMode;
use crate::receipt_records::{
    PROGRAM_RECEIPT_BYTES, PROGRAM_RECEIPTS, ProgramReceipts, ReadAllowance, read_program_within,
};
use crate::receipts::{OperationReceipt, PlanValues, ScopeSensitivity};
use crate::run_evidence::{DeliveredProgram, RUN_EVIDENCE_BYTES, RunEvidence, read_run_evidence};

/// The run report's schema version.
pub const RUN_REPORT_SCHEMA_VERSION: u64 = 1;

/// What the command itself says about the run, beside its evidence.
pub struct ReportEnvelope<'a> {
    /// `run` or `test`.
    pub command: &'a str,
    /// The source or project the command ran.
    pub entrypoint: &'a str,
    /// The toolchain's version.
    pub toolchain_version: &'a str,
    /// The command's exit status.
    pub exit_code: i32,
}

/// One launched program: what the launcher issued and kept, and the receipts read from what it kept.
struct ProgramEvidence {
    delivered: DeliveredProgram,
    read: ProgramReceipts,
}

impl ProgramEvidence {
    /// Why this program's evidence is incomplete, or `None` when it delivered its final batch with every receipt it
    /// counted, dropped none and stayed inside the bounds.
    fn gap(&self) -> Option<String> {
        if self.delivered.silent.is_some() {
            return None;
        }
        if let Some(fault) = &self.delivered.fault {
            return Some(format!("the launcher holds none of its receipts: {fault}"));
        }
        if self.delivered.over {
            return Some(format!(
                "it sent more than the launcher kept: at most {PROGRAM_RECEIPT_BYTES} bytes of one program, and \
                 {RUN_EVIDENCE_BYTES} bytes of the programs whose pipes are open at once"
            ));
        }
        if self.read.over {
            return Some(format!(
                "it sent more than the {PROGRAM_RECEIPTS} receipts the report keeps"
            ));
        }
        if let Some(cut) = &self.read.cut {
            return Some(cut.clone());
        }
        if self.read.refused.is_some() {
            return Some("its receipts stop at a frame that cannot be read".to_owned());
        }
        if self.read.mixed {
            return Some(
                "several programs wrote to its receipt channel, and not each after the one before had finished"
                    .to_owned(),
            );
        }
        let header = match self.read.header {
            Some(header) if header.last => header,
            _ => return Some("it did not deliver its final receipts".to_owned()),
        };
        if header.dropped > 0 {
            return Some(format!(
                "it dropped {} receipts because its pipe was full",
                header.dropped
            ));
        }
        let delivered = u64::try_from(self.read.receipts.len()).unwrap_or(u64::MAX);
        (delivered != header.total).then(|| format!("it counted {} receipts and delivered {delivered}", header.total))
    }
}

/// Write the report of a run whose evidence is `evidence`, kept up to [`RUN_EVIDENCE_BYTES`] (`over` says it was cut
/// there), as one pretty-printed JSON document.
pub fn run_report_text(evidence: &[u8], over: bool, envelope: &ReportEnvelope<'_>) -> Result<String, String> {
    serde_json::to_string_pretty(&report_document(read_run_evidence(evidence, over), envelope))
        .map_err(|error| format!("cannot write the run report: {error}"))
}

/// Build the report: the command's envelope, then either `authority_reporting: disabled` or the evidence sections.
pub fn report_document(evidence: RunEvidence, envelope: &ReportEnvelope<'_>) -> Value {
    let launched = evidence.launched;
    let mut diagnostics = Vec::new();
    if envelope.exit_code != 0 {
        diagnostics.push(diagnostic("COMMAND_FAILED", "the command returned a failure status"));
    }
    if launched.is_none() {
        diagnostics.push(diagnostic(
            "LAUNCHER_EVIDENCE_MISSING",
            "the Oven that ran the command did not report the programs it launched",
        ));
    }
    if evidence.over {
        diagnostics.push(diagnostic(
            "RECEIPTS_INCOMPLETE",
            &format!("the run's evidence was over the {RUN_EVIDENCE_BYTES} bytes the report keeps"),
        ));
    }
    if evidence.refused.is_some() {
        diagnostics.push(diagnostic(
            "RECEIPTS_INCOMPLETE",
            "the run's evidence stops at a frame that cannot be read",
        ));
    }
    // One allowance for the whole run, and each program's kept bytes are let go once read, so the decoded receipts
    // and the report built from them stay within fixed limits however many programs ran.
    let mut allowance = ReadAllowance::run();
    let programs = evidence
        .programs
        .into_iter()
        .map(|mut delivered| ProgramEvidence {
            read: read_program_within(&std::mem::take(&mut delivered.receipts), &mut allowance),
            delivered,
        })
        .collect::<Vec<_>>();
    let reported = u64::try_from(programs.len()).unwrap_or(u64::MAX);
    if launched.is_some_and(|launched| launched != reported) {
        diagnostics.push(diagnostic(
            "RECEIPTS_INCOMPLETE",
            "the launcher reported fewer programs than it launched",
        ));
    }
    let modes = programs
        .iter()
        .map(|program| program.delivered.launch.mode)
        .collect::<BTreeSet<_>>();
    let mode = match modes.len() {
        0 => Value::Null,
        1 => modes.iter().next().map_or(Value::Null, |mode| json!(mode.as_str())),
        _ => json!("mixed"),
    };
    let mut report = Map::new();
    report.insert("schema_version".into(), json!(RUN_REPORT_SCHEMA_VERSION));
    report.insert("toolchain_version".into(), json!(envelope.toolchain_version));
    report.insert("command".into(), json!(envelope.command));
    report.insert("entrypoint".into(), json!(envelope.entrypoint));
    report.insert("mode".into(), mode);
    report.insert("exit_code".into(), json!(envelope.exit_code));
    let disabled = !modes.is_empty() && modes.iter().all(|mode| *mode == AuthorityMode::Permissive);
    if disabled {
        report.insert("authority_reporting".into(), json!("disabled"));
    } else {
        report.insert("authority_reporting".into(), json!("enabled"));
        let gaps = evidence_sections(&programs, &mut report);
        for (number, gap) in &gaps {
            diagnostics.push(diagnostic("RECEIPTS_INCOMPLETE", &format!("program {number}: {gap}")));
        }
        let complete = launched == Some(reported) && !evidence.over && evidence.refused.is_none() && gaps.is_empty();
        report.insert("complete".into(), json!(complete));
    }
    report.insert("diagnostics".into(), Value::Array(diagnostics));
    Value::Object(report)
}

/// The sections of a reporting run: capabilities, programs, receipts, redaction and cost. Returns each program's gap.
fn evidence_sections(programs: &[ProgramEvidence], report: &mut Map<String, Value>) -> Vec<(u64, String)> {
    let launches = || programs.iter().map(|program| &program.delivered.launch);
    let requested = launches().flat_map(|launch| &launch.requested).collect::<BTreeSet<_>>();
    let granted = launches().flat_map(|launch| &launch.granted).collect::<BTreeSet<_>>();
    report.insert("requested_capabilities".into(), json!(requested));
    report.insert("granted_capabilities".into(), json!(granted));
    if launches().any(|launch| launch.ceiling.is_some()) {
        let ceiling = launches()
            .filter_map(|launch| launch.ceiling.as_ref())
            .flatten()
            .collect::<BTreeSet<_>>();
        report.insert("ceiling".into(), json!(ceiling));
    }
    // Each refused capability and reason, and each withheld dimension, is one entry, found by its key.
    let mut denied: BTreeMap<(&str, &'static str), Vec<String>> = BTreeMap::new();
    let mut withheld: BTreeMap<(&str, &str, ScopeSensitivity), u64> = BTreeMap::new();
    let mut receipts = Vec::new();
    let mut listed = Vec::new();
    let mut gaps = Vec::new();
    let (mut batches, mut bytes, mut dropped) = (0_u64, 0_u64, 0_u64);
    for program in programs {
        let number = program.delivered.place;
        let plan = &program.delivered.launch.named;
        let gap = program.gap();
        let mut entry = Map::new();
        entry.insert("program".into(), json!(number));
        entry.insert("mode".into(), json!(program.delivered.launch.mode.as_str()));
        entry.insert("receipts".into(), json!(program.read.receipts.len()));
        entry.insert("records".into(), json!(program.delivered.silent.is_none()));
        // A program that did not record is listed with why, and has no completeness of its own.
        match &program.delivered.silent {
            Some(silent) => entry.insert("reason".into(), json!(silent)),
            None => entry.insert("complete".into(), json!(gap.is_none())),
        };
        listed.push(Value::Object(entry));
        if let Some(gap) = gap {
            gaps.push((number, gap));
        }
        batches += program.read.batches;
        bytes += program.read.bytes;
        dropped += program.read.header.map_or(0, |header| header.dropped);
        // Numbered as they arrived: several programs may have written to one pipe, each counting from 1.
        for (receipt, position) in program.read.receipts.iter().zip(1_u64..) {
            let id = format!("{number}.{position}");
            if let Some(reason) = receipt.reason() {
                denied
                    .entry((receipt.capability(), reason.as_str()))
                    .or_default()
                    .push(id.clone());
            }
            for value in receipt.scope() {
                if let (None, sensitivity) = value.under_plan(receipt.capability(), plan) {
                    *withheld
                        .entry((receipt.capability(), value.dimension(), sensitivity))
                        .or_default() += 1;
                }
            }
            receipts.push(receipt_entry(&id, receipt, plan));
        }
    }
    report.insert("programs".into(), Value::Array(listed));
    let denied = denied
        .into_iter()
        .map(|((capability, reason), ids)| json!({"capability": capability, "reason": reason, "receipts": ids}))
        .collect::<Vec<_>>();
    report.insert("denied_capabilities".into(), Value::Array(denied));
    let operations = receipts.len();
    report.insert("receipts".into(), Value::Array(receipts));
    let withheld_values: u64 = withheld.values().sum();
    let withheld = withheld
        .into_iter()
        .map(|((capability, dimension, sensitivity), count)| {
            json!({
                "capability": capability,
                "dimension": dimension,
                "sensitivity": sensitivity.as_str(),
                "count": count,
            })
        })
        .collect::<Vec<_>>();
    report.insert(
        "redaction".into(),
        json!({
            "withheld_values": withheld_values,
            "withheld": withheld,
            "operation_values": "not recorded",
        }),
    );
    report.insert(
        "cost".into(),
        json!({
            "programs": programs.len(),
            "receipts": operations,
            "receipt_batches": batches,
            "receipt_bytes": bytes,
            "dropped_receipts": dropped,
        }),
    );
    gaps
}

/// One receipt as the report shows it; a withheld scope value appears as its dimension alone.
fn receipt_entry(id: &str, receipt: &OperationReceipt, plan: &PlanValues) -> Value {
    let scope = receipt
        .scope()
        .iter()
        .map(|value| {
            let (shown, sensitivity) = value.under_plan(receipt.capability(), plan);
            let mut entry = Map::new();
            entry.insert("dimension".into(), json!(value.dimension()));
            if let Some(shown) = shown {
                entry.insert("value".into(), json!(shown));
            }
            entry.insert("sensitivity".into(), json!(sensitivity.as_str()));
            entry.insert("withheld".into(), json!(shown.is_none()));
            Value::Object(entry)
        })
        .collect::<Vec<_>>();
    let (start, end) = receipt.span();
    let mut entry = Map::new();
    entry.insert("id".into(), json!(id));
    entry.insert("capability".into(), json!(receipt.capability()));
    entry.insert("operation".into(), json!(receipt.operation()));
    entry.insert("mode".into(), json!(receipt.mode().as_str()));
    entry.insert("status".into(), json!(receipt.status().as_str()));
    if let Some(reason) = receipt.reason() {
        entry.insert("reason".into(), json!(reason.as_str()));
    }
    entry.insert("source_span".into(), json!({"start": start, "end": end}));
    entry.insert("ceiling".into(), json!(receipt.ceiling()));
    entry.insert("scope".into(), Value::Array(scope));
    Value::Object(entry)
}

/// A stable diagnostic category and its message; no program output is ever copied into one.
fn diagnostic(code: &str, message: &str) -> Value {
    json!({"code": code, "message": message})
}

#[cfg(test)]
#[path = "run_report/tests.rs"]
mod tests;
