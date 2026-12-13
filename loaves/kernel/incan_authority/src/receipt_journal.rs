//! Versioned receipt transport and the canonical projection used by the run report.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::receipts::{OperationReceipt, ReceiptStatus};
use crate::{AuthorityMode, CanonicalSymbolId};

/// A launcher channel frame. An attempt precedes its settlement so an interruption remains detectable.
#[derive(Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "kebab-case")]
enum Frame {
    Invocation {
        process: String,
        mode: AuthorityMode,
    },
    Attempt {
        process: String,
        sequence: u64,
    },
    Receipt {
        process: String,
        receipt: Box<OperationReceipt>,
    },
}

/// A child writer whose unpublished frames never travel through the program's stdout or stderr.
pub struct ReceiptJournal {
    file: File,
    process: String,
}

impl ReceiptJournal {
    /// Identify one writer, independently of other test children using the same journal.
    pub fn open(file: File, process: String, mode: AuthorityMode) -> Result<Self, String> {
        let journal = Self { file, process };
        journal.write(&Frame::Invocation {
            process: journal.process.clone(),
            mode,
        })?;
        Ok(journal)
    }

    /// Mark a reporting operation before the provider runs or the refusal is returned.
    pub fn started(&self, sequence: u64) -> Result<(), String> {
        self.write(&Frame::Attempt {
            process: self.process.clone(),
            sequence,
        })
    }

    /// Append the validated receipt under its original attempt identity.
    pub fn completed(&self, receipt: &OperationReceipt) -> Result<(), String> {
        #[derive(Serialize)]
        struct WrittenReceipt<'a> {
            record: &'static str,
            process: &'a str,
            receipt: &'a OperationReceipt,
        }
        self.write(&WrittenReceipt {
            record: "receipt",
            process: &self.process,
            receipt,
        })
    }

    /// Write one frame with one append call so sibling test processes share no mutable file offset.
    fn write(&self, frame: &impl Serialize) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(frame).map_err(|_| "cannot encode receipt journal frame")?;
        bytes.push(b'\n');
        let written = (&self.file)
            .write(&bytes)
            .map_err(|_| "cannot append receipt journal frame")?;
        if written != bytes.len() {
            return Err("incomplete receipt journal append".into());
        }
        Ok(())
    }
}

/// A locally observed execution binding. The separately anchored report makes the coverage explicit.
#[derive(Serialize)]
struct LocalExecution<'a> {
    classification: &'static str,
    boundary: &'a CanonicalSymbolId,
    normalized_inputs_commitment: String,
    result_commitment: Option<String>,
    outcome: ReceiptStatus,
    invoked: bool,
}

/// The projected receipt and its execution binding, identified within its writer's invocation.
#[derive(Serialize)]
struct ReportReceipt<'a> {
    receipt_id: String,
    invocation: &'a str,
    #[serde(flatten)]
    receipt: &'a OperationReceipt,
    execution_attestation: LocalExecution<'a>,
}

/// Exact ordered execution bindings authenticated by the local report anchor.
#[derive(Serialize)]
struct ReceiptCoverage<'a> {
    receipt_id: &'a str,
    execution_evidence: String,
}

/// A capability that the run refused, with checked identity and reason retained in its linked receipt.
#[derive(Serialize)]
struct Denial<'a> {
    capability: &'a str,
    receipt_id: &'a str,
    reason: &'a str,
}

/// Aggregate the validated journal into the authority portion of an Oven report.
pub fn read_run_evidence(path: &str) -> Result<String, String> {
    let source = File::open(path).map_err(|_| "cannot open receipt journal")?;
    let evidence = Collected::read(BufReader::new(source));
    evidence.report()
}

/// State recovered from one journal. Frames that cannot be validated make evidence incomplete.
#[derive(Default)]
struct Collected {
    modes: BTreeMap<String, AuthorityMode>,
    attempts: BTreeSet<(String, u64)>,
    receipts: Vec<(String, OperationReceipt)>,
    malformed: bool,
}

impl Collected {
    /// Replay typed transport in publication order, retaining the validated prefix of a broken channel.
    fn read(mut source: impl BufRead) -> Self {
        let mut frames = Self::default();
        let mut line = Vec::new();
        loop {
            line.clear();
            match source.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) if line.last() == Some(&b'\n') => {
                    if !serde_json::from_slice::<Frame>(&line).is_ok_and(|frame| frames.accept(frame)) {
                        frames.malformed = true;
                        break;
                    }
                }
                _ => {
                    frames.malformed = true;
                    break;
                }
            }
        }
        frames
    }

    /// Accept an invocation, its next attempt, or the one settlement for an open attempt.
    fn accept(&mut self, frame: Frame) -> bool {
        match frame {
            Frame::Invocation { process, mode } => {
                mode != AuthorityMode::Permissive && self.modes.insert(process, mode).is_none()
            }
            Frame::Attempt { process, sequence } => {
                self.modes.contains_key(&process) && self.attempts.insert((process, sequence))
            }
            Frame::Receipt { process, receipt } => {
                if self.modes.get(&process) != Some(&receipt.authority().mode)
                    || !self.attempts.remove(&(process.clone(), receipt.sequence_id()))
                {
                    return false;
                }
                self.receipts.push((process, *receipt));
                true
            }
        }
    }

    /// Build capability sets, denial links, redaction counts and exact receipt-set coverage.
    fn report(&self) -> Result<String, String> {
        let receipts = self
            .receipts
            .iter()
            .map(|(process, receipt)| project(process, receipt))
            .collect::<Result<Vec<_>, _>>()?;
        let mut requested = BTreeSet::new();
        let mut granted = BTreeSet::new();
        let mut denied = Vec::new();
        let mut redactions = BTreeMap::new();
        let mut covered = Vec::with_capacity(receipts.len());
        for entry in &receipts {
            let authority = entry.receipt.authority();
            let capability = authority.provenance.suggested_grant.as_str();
            requested.insert(capability);
            if authority.grant.effective_grants.contains(entry.receipt.capability()) {
                granted.insert(capability);
            }
            if let Some(reason) = authority.denial_reason() {
                denied.push(Denial {
                    capability,
                    receipt_id: &entry.receipt_id,
                    reason: reason.as_str(),
                });
            }
            for attribute in entry
                .receipt
                .attributes()
                .iter()
                .filter(|attribute| attribute.is_redacted())
            {
                *redactions.entry(attribute.sensitivity().as_str()).or_insert(0_u64) += 1;
            }
            covered.push(ReceiptCoverage {
                receipt_id: &entry.receipt_id,
                execution_evidence: commit("incan-execution-evidence-v1", &entry.execution_attestation)?,
            });
        }
        let receipt_set_commitment = commit("incan-ordered-receipt-set-v1", &covered)?;
        let modes: BTreeSet<_> = self.modes.values().map(|mode| mode.as_str()).collect();
        serde_json::to_string(&serde_json::json!({
            "complete": !self.malformed && self.attempts.is_empty(),
            "observed_modes": modes,
            "requested_capabilities": requested,
            "granted_capabilities": granted,
            "denied_capabilities": denied,
            "receipts": receipts,
            "receipt_set_commitment": receipt_set_commitment,
            "report_anchor": {
                "classification": "local",
                "receipt_set_commitment": receipt_set_commitment,
                "coverage": covered,
            },
            "redaction_summary": redactions,
        }))
        .map_err(|_| "cannot encode run evidence".into())
    }
}

/// Encode a completed operation exactly as the run report represents its typed evidence.
pub fn archive_document(process: &str, receipt: &OperationReceipt) -> Result<String, String> {
    serde_json::to_string(&project(process, receipt)?).map_err(|_| "cannot encode durable receipt evidence".into())
}

/// Bind the canonical receipt, normalized input projection, and actual outcome to one provider invocation.
fn project<'a>(process: &'a str, receipt: &'a OperationReceipt) -> Result<ReportReceipt<'a>, String> {
    let receipt_id = commit("incan-operation-receipt-v1", &(process, receipt))?;
    let inputs: Vec<_> = receipt
        .attributes()
        .iter()
        .filter(|attribute| attribute.key().starts_with("scope.") || attribute.key().starts_with("input."))
        .collect();
    let outputs: Vec<_> = receipt
        .attributes()
        .iter()
        .filter(|attribute| attribute.key().starts_with("result."))
        .collect();
    let invoked = receipt.authority().is_allowed() && receipt.status() != ReceiptStatus::Skipped;
    let execution_attestation = LocalExecution {
        classification: "local",
        boundary: receipt.operation(),
        normalized_inputs_commitment: commit("incan-normalized-inputs-v1", &inputs)?,
        result_commitment: invoked
            .then(|| commit("incan-result-descriptor-v1", &(receipt.status(), outputs)))
            .transpose()?,
        outcome: receipt.status(),
        invoked,
    };
    Ok(ReportReceipt {
        receipt_id,
        invocation: process,
        receipt,
        execution_attestation,
    })
}

/// Commit to canonical versioned JSON fields in their typed serialization order.
fn commit(domain: &str, value: &impl Serialize) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update([0]);
    serde_json::to_writer(&mut hash, value).map_err(|_| "cannot encode receipt commitment input")?;
    Ok(hex::encode(hash.finalize()))
}
