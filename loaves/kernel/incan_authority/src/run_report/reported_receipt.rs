//! One receipt as the report holds and prints it: the only form a run keeps of a receipt once it is decoded.

use serde::Serialize;

use super::ReceiptId;
use crate::receipts::{OperationReceipt, PlanValues, ReceiptStatus, ScopeValue};
use crate::{AuthorityDenialReason, AuthorityMode};

/// A decoded receipt's facts, moved out of it, with every scope value the launcher's plan does not name dropped. Its
/// program and position are where it is kept, so it holds neither.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ReportedReceipt {
    capability: String,
    operation: String,
    /// In a slice of exactly its length, so an entry holds no spare room.
    scope: Box<[ScopeValue]>,
    span: (u64, u64),
    mode: AuthorityMode,
    status: ReceiptStatus,
    reason: Option<AuthorityDenialReason>,
    ceiling: bool,
}

// The shares `receipt_records` charges for an entry count these sizes.
const _: () = assert!(size_of::<ReportedReceipt>() <= 88 && size_of::<ScopeValue>() <= 56);

impl ReportedReceipt {
    /// The entry of `receipt` under the launcher's `plan`.
    pub(crate) fn of(receipt: OperationReceipt, plan: &PlanValues) -> Self {
        let facts = receipt.into_facts();
        let scope = facts
            .scope
            .into_iter()
            .map(|value| value.shown_under(&facts.capability, plan))
            .collect();
        Self {
            scope,
            capability: facts.capability,
            operation: facts.operation,
            span: facts.span,
            mode: facts.mode,
            status: facts.status,
            reason: facts.reason,
            ceiling: facts.ceiling,
        }
    }

    /// This entry as it prints, named `id`.
    pub(super) fn numbered(self, id: ReceiptId) -> PrintedReceipt {
        PrintedReceipt {
            ceiling: self.ceiling,
            capability: self.capability,
            id,
            mode: self.mode.as_str(),
            operation: self.operation,
            reason: self.reason.map(AuthorityDenialReason::as_str),
            scope: self.scope.into_iter().map(PrintedScope::of).collect(),
            source_span: PrintedSpan {
                end: self.span.1,
                start: self.span.0,
            },
            status: self.status.as_str(),
        }
    }
}

/// One entry while it is printed, its fields in the order they print.
#[derive(Serialize)]
pub(super) struct PrintedReceipt {
    capability: String,
    ceiling: bool,
    id: ReceiptId,
    mode: &'static str,
    operation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    scope: Vec<PrintedScope>,
    source_span: PrintedSpan,
    status: &'static str,
}

/// The request's source span.
#[derive(Serialize)]
struct PrintedSpan {
    end: u64,
    start: u64,
}

/// One scope dimension; a withheld value appears as its dimension alone.
#[derive(Serialize)]
struct PrintedScope {
    dimension: String,
    sensitivity: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    withheld: bool,
}

impl PrintedScope {
    /// One kept scope value as it prints.
    fn of(kept: ScopeValue) -> Self {
        let sensitivity = kept.sensitivity().as_str();
        let (dimension, value) = kept.into_parts();
        Self {
            dimension,
            sensitivity,
            withheld: value.is_none(),
            value,
        }
    }
}
