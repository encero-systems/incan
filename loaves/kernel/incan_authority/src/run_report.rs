//! The run report of `run` and `test`: one JSON document built from a run's evidence.
//!
//! The document is for people and CI; the toolchain never reads it back. Its capability lists come from the launcher's
//! own record of the grant it issued to each program, and its receipts are what each program's own runtime recorded
//! and the launcher received on that program's pipe. Nothing in it is copied from a program's output.
//!
//! The evidence is read once, frame by frame. Each decoded receipt becomes its [`ReportedReceipt`] and is dropped, and
//! every count, group and gap of the report is kept as it is read. The document is then handed out a few lines at a
//! time ([`RunReport::next_lines`]); each entry is let go once printed, and the whole text is never held.

use std::collections::BTreeMap;

use serde::{Serialize, Serializer};

use crate::receipt_records::{
    PROGRAM_RECEIPT_BYTES, PROGRAM_RECEIPTS, ProgramReceipts, ReadAllowance, read_program_within,
};
use crate::receipts::{OperationReceipt, PlanValues, ScopeSensitivity};
use crate::run_evidence::{
    DeliveredProgram, LaunchGap, MemberEvidence, RUN_EVIDENCE_BYTES, RunEvidence, read_run_evidence,
};

pub use document_lines::RunReport;
use document_lines::{DocumentField, items, redaction, value};
use launch_grants::{LaunchGrants, ListedMember, MemberName};
pub(crate) use reported_receipt::ReportedReceipt;

#[path = "run_report/document_lines.rs"]
mod document_lines;
#[path = "run_report/launch_grants.rs"]
mod launch_grants;
#[path = "run_report/reported_receipt.rs"]
mod reported_receipt;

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

/// Read a run's `evidence`, kept up to [`RUN_EVIDENCE_BYTES`] (`over` says it was cut there), into its report.
pub fn run_report(evidence: &[u8], over: bool, envelope: &ReportEnvelope<'_>) -> Result<RunReport, String> {
    let mut run = ReportedPrograms::new();
    let read = read_run_evidence(evidence, over, |member, program| run.add(member, program));
    Ok(RunReport::of(run.fields(&read, envelope)?))
}

/// One receipt's identity in the report: its program's place, then its position as it arrived. Several programs may
/// have written to one pipe, each counting from 1, so a receipt's own number is not one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ReceiptId {
    program: u64,
    position: u32,
}

impl Serialize for ReceiptId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{}.{}", self.program, self.position))
    }
}

/// One launched program as the report lists it. The fields of every entry are declared in the order they print.
#[derive(Serialize)]
struct ListedProgram {
    #[serde(skip_serializing_if = "Option::is_none")]
    complete: Option<bool>,
    /// The workspace member it belongs to, when the command ran more than one.
    #[serde(skip_serializing_if = "Option::is_none")]
    member: Option<MemberName>,
    mode: &'static str,
    program: u64,
    /// Why a program that did not record is listed as not recording.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    receipts: usize,
    records: bool,
    /// Why this program's evidence is incomplete.
    #[serde(skip)]
    gap: Option<String>,
    /// Which of the run's members it belongs to, by their order.
    #[serde(skip)]
    part: usize,
}

/// One refused capability and reason, with the receipts that say so.
#[derive(Serialize)]
struct DeniedCapability {
    capability: String,
    reason: &'static str,
    receipts: Vec<ReceiptId>,
}

/// How many values of one capability's dimension were withheld.
#[derive(Serialize)]
struct WithheldDimension {
    capability: String,
    count: u64,
    dimension: String,
    sensitivity: &'static str,
}

/// What the run's recording cost.
#[derive(Default, Serialize)]
struct RecordingCost {
    dropped_receipts: u64,
    programs: usize,
    receipt_batches: u64,
    receipt_bytes: u64,
    receipts: usize,
}

/// A stable diagnostic category and its message; no program output is ever copied into one.
#[derive(Serialize)]
struct Diagnostic {
    code: &'static str,
    message: String,
}

/// Everything the report keeps of the programs read so far: one entry per receipt, and the totals beside them.
struct ReportedPrograms {
    /// One allowance for the whole run, so what the report holds stays within fixed limits however many programs ran.
    allowance: ReadAllowance,
    /// The launches' grants by member, in the members' order; one part for a run that selected none.
    grants: Vec<LaunchGrants>,
    listed: Vec<ListedProgram>,
    receipts: Vec<(u64, Vec<ReportedReceipt>)>,
    denied: BTreeMap<(String, &'static str), Vec<ReceiptId>>,
    withheld: BTreeMap<(String, String, ScopeSensitivity), u64>,
    cost: RecordingCost,
}

impl ReportedPrograms {
    /// A run no program of which was read yet.
    fn new() -> Self {
        Self {
            allowance: ReadAllowance::run(),
            grants: Vec::new(),
            listed: Vec::new(),
            receipts: Vec::new(),
            denied: BTreeMap::new(),
            withheld: BTreeMap::new(),
            cost: RecordingCost::default(),
        }
    }

    /// Read the receipts of one launched program of the run's `part`-th member into their entries and totals, and let
    /// everything else of it go.
    fn add(&mut self, part: usize, program: DeliveredProgram) {
        let DeliveredProgram {
            place,
            launch,
            receipts,
            over,
            fault,
            silent,
        } = program;
        let (denied, withheld) = (&mut self.denied, &mut self.withheld);
        let mut position = 0_u32;
        let read = read_program_within(&receipts, &mut self.allowance, |receipt| {
            position = position.saturating_add(1);
            let id = ReceiptId {
                program: place,
                position,
            };
            count_groups(&receipt, id, &launch.named, denied, withheld);
            ReportedReceipt::of(receipt, &launch.named)
        });
        let gap = match silent {
            Some(_) => None,
            None => gap(fault.as_deref(), over, &read),
        };
        self.cost.programs += 1;
        self.cost.receipts += read.receipts.len();
        self.cost.receipt_batches += read.batches;
        self.cost.receipt_bytes += read.bytes;
        self.cost.dropped_receipts += read.header.map_or(0, |header| header.dropped);
        self.listed.push(ListedProgram {
            // A program that did not record is listed with why, and has no completeness of its own.
            complete: silent.is_none().then_some(gap.is_none()),
            member: None,
            mode: launch.mode.as_str(),
            program: place,
            records: silent.is_none(),
            reason: silent,
            receipts: read.receipts.len(),
            gap,
            part,
        });
        if self.grants.len() <= part {
            self.grants.resize_with(part + 1, LaunchGrants::default);
        }
        if let Some(grants) = self.grants.get_mut(part) {
            grants.add(launch);
        }
        if !read.receipts.is_empty() {
            self.receipts.push((place, read.receipts));
        }
    }

    /// The document's fields in the order they print: the command's envelope, and either `authority_reporting:
    /// disabled` or the evidence sections.
    fn fields(mut self, evidence: &RunEvidence, envelope: &ReportEnvelope<'_>) -> Result<Vec<DocumentField>, String> {
        // Programs arrive as their pipes end; the report lists them in launch order.
        self.listed.sort_by_key(|program| program.program);
        self.receipts.sort_by_key(|(place, _)| *place);
        let run = LaunchGrants::of_all(&self.grants);
        let disabled = run.disabled();
        let members = self.members(evidence);
        let diagnostics = self.diagnostics(evidence, envelope, disabled);
        let complete = !diagnostics.iter().any(|diagnostic| diagnostic.code != COMMAND_FAILED);
        let mode = run.mode();
        let mut fields = vec![value(
            "authority_reporting",
            if disabled { &"disabled" } else { &"enabled" },
        )?];
        if disabled {
            fields.extend([
                value("command", &envelope.command)?,
                items("diagnostics", diagnostics),
                value("entrypoint", &envelope.entrypoint)?,
                value("exit_code", &envelope.exit_code)?,
                value("mode", &mode)?,
            ]);
        } else {
            if let Some(ceiling) = run.ceiling {
                fields.push(items("ceiling", ceiling));
            }
            let denied = self.denied.into_iter().map(|((capability, reason), mut receipts)| {
                receipts.sort_unstable();
                DeniedCapability {
                    capability,
                    reason,
                    receipts,
                }
            });
            let withheld_values = self.withheld.values().sum();
            let withheld = self
                .withheld
                .into_iter()
                .map(|((capability, dimension, sensitivity), count)| WithheldDimension {
                    capability,
                    count,
                    dimension,
                    sensitivity: sensitivity.as_str(),
                });
            let receipts = self.receipts.into_iter().flat_map(|(program, entries)| {
                entries
                    .into_iter()
                    .zip(1_u32..)
                    .map(move |(entry, position)| entry.numbered(ReceiptId { program, position }))
            });
            fields.extend([
                value("command", &envelope.command)?,
                value("complete", &complete)?,
                value("cost", &self.cost)?,
                items("denied_capabilities", denied),
                items("diagnostics", diagnostics),
                value("entrypoint", &envelope.entrypoint)?,
                value("exit_code", &envelope.exit_code)?,
                items("granted_capabilities", run.granted),
            ]);
            if !members.is_empty() {
                fields.push(items("members", members));
            }
            fields.extend([
                value("mode", &mode)?,
                items("programs", self.listed),
                items("receipts", receipts),
                redaction(withheld, withheld_values),
                items("requested_capabilities", run.requested),
            ]);
        }
        fields.push(value("schema_version", &RUN_REPORT_SCHEMA_VERSION)?);
        fields.push(value("toolchain_version", &envelope.toolchain_version)?);
        Ok(fields)
    }

    /// The selected members' own entries, in the order they run, when the command selected more than one; each program
    /// is then named by its member too. One member's report is the report of that member's own run.
    fn members(&mut self, evidence: &RunEvidence) -> Vec<ListedMember> {
        if evidence.members.len() < 2 {
            return Vec::new();
        }
        let names = evidence
            .members
            .iter()
            .map(|member| MemberName::of(&member.name))
            .collect::<Vec<_>>();
        let mut complete = evidence
            .members
            .iter()
            .map(MemberEvidence::is_whole)
            .collect::<Vec<_>>();
        for program in &mut self.listed {
            program.member = names.get(program.part).cloned();
            if let (Some(_), Some(complete)) = (&program.gap, complete.get_mut(program.part)) {
                *complete = false;
            }
        }
        self.grants.resize_with(names.len(), LaunchGrants::default);
        names
            .into_iter()
            .zip(std::mem::take(&mut self.grants))
            .zip(complete)
            .map(|((name, grants), complete)| ListedMember::of(name, grants, complete))
            .collect()
    }

    /// What the report says went wrong, in order. Every diagnostic but the command's own failure makes a reporting run
    /// incomplete.
    fn diagnostics(
        &mut self,
        evidence: &RunEvidence,
        envelope: &ReportEnvelope<'_>,
        disabled: bool,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let mut add = |code, message| diagnostics.push(Diagnostic { code, message });
        if envelope.exit_code != 0 {
            add(COMMAND_FAILED, "the command returned a failure status".to_owned());
        }
        if evidence.launches.gap() == Some(LaunchGap::NoCount) {
            add(
                LAUNCHER_EVIDENCE_MISSING,
                "the Oven that ran the command did not report the programs it launched".to_owned(),
            );
        }
        for member in &evidence.members {
            if member.launches.and_then(|launches| launches.gap()) == Some(LaunchGap::NoCount) {
                add(
                    LAUNCHER_EVIDENCE_MISSING,
                    format!(
                        "member {}: the Oven that ran it did not report the programs it launched",
                        member.name
                    ),
                );
            }
        }
        if evidence.over {
            add(
                RECEIPTS_INCOMPLETE,
                format!("the run's evidence was over the {RUN_EVIDENCE_BYTES} bytes the report keeps"),
            );
        }
        if evidence.refused.is_some() {
            add(
                RECEIPTS_INCOMPLETE,
                "the run's evidence stops at a frame that cannot be read".to_owned(),
            );
        }
        if evidence.launches.gap() == Some(LaunchGap::Fewer) {
            add(
                RECEIPTS_INCOMPLETE,
                "the launcher reported fewer programs than it launched".to_owned(),
            );
        }
        for member in &evidence.members {
            let missing = match member.launches.map(|launches| launches.gap()) {
                Some(Some(LaunchGap::Fewer)) => "the launcher reported fewer programs than it launched",
                None if evidence.over || evidence.refused.is_some() => "the evidence ends before its turn",
                None => "it was not started",
                Some(None | Some(LaunchGap::NoCount)) => continue,
            };
            add(RECEIPTS_INCOMPLETE, format!("member {}: {missing}", member.name));
        }
        if !disabled {
            for program in &mut self.listed {
                if let Some(gap) = program.gap.take() {
                    add(RECEIPTS_INCOMPLETE, format!("program {}: {gap}", program.program));
                }
            }
        }
        diagnostics
    }
}

/// The diagnostic of a command that failed, which says nothing about the evidence.
const COMMAND_FAILED: &str = "COMMAND_FAILED";
/// The diagnostic of an Oven that did not say how many programs it launched.
const LAUNCHER_EVIDENCE_MISSING: &str = "LAUNCHER_EVIDENCE_MISSING";
/// The diagnostic of evidence the report does not have.
const RECEIPTS_INCOMPLETE: &str = "RECEIPTS_INCOMPLETE";

/// Add `receipt` to the group of its refused capability and reason, and each withheld value to its dimension's count.
fn count_groups(
    receipt: &OperationReceipt,
    id: ReceiptId,
    plan: &PlanValues,
    denied: &mut BTreeMap<(String, &'static str), Vec<ReceiptId>>,
    withheld: &mut BTreeMap<(String, String, ScopeSensitivity), u64>,
) {
    let capability = receipt.capability();
    if let Some(reason) = receipt.reason() {
        denied
            .entry((capability.to_owned(), reason.as_str()))
            .or_default()
            .push(id);
    }
    for scope in receipt.scope() {
        if let (None, sensitivity) = scope.under_plan(capability, plan) {
            *withheld
                .entry((capability.to_owned(), scope.dimension().to_owned(), sensitivity))
                .or_default() += 1;
        }
    }
}

/// Why a recording program's evidence is incomplete, or `None` when it delivered its final batch with every receipt it
/// counted, dropped none and stayed inside the bounds.
fn gap(fault: Option<&str>, over: bool, read: &ProgramReceipts<ReportedReceipt>) -> Option<String> {
    if let Some(fault) = fault {
        return Some(format!("the launcher holds none of its receipts: {fault}"));
    }
    if over {
        return Some(format!(
            "it sent more than the launcher kept: at most {PROGRAM_RECEIPT_BYTES} bytes of one program, and \
             {RUN_EVIDENCE_BYTES} bytes of the programs whose pipes are open at once"
        ));
    }
    if read.over {
        return Some(format!(
            "it sent more than the {PROGRAM_RECEIPTS} receipts the report keeps"
        ));
    }
    if let Some(cut) = &read.cut {
        return Some(cut.clone());
    }
    if read.refused.is_some() {
        return Some("its receipts stop at a frame that cannot be read".to_owned());
    }
    if read.mixed {
        return Some(
            "several programs wrote to its receipt channel, and not each after the one before had finished".to_owned(),
        );
    }
    let header = match read.header {
        Some(header) if header.last => header,
        _ => return Some("it did not deliver its final receipts".to_owned()),
    };
    if header.dropped > 0 {
        return Some(format!(
            "it dropped {} receipts because its pipe was full",
            header.dropped
        ));
    }
    let delivered = u64::try_from(read.receipts.len()).unwrap_or(u64::MAX);
    (delivered != header.total).then(|| format!("it counted {} receipts and delivered {delivered}", header.total))
}

#[cfg(test)]
#[path = "run_report/tests.rs"]
mod tests;
