//! Runtime ownership of the receipts emitted by checked provider calls.

use std::cell::RefCell;
use std::random::{Rng, SystemRng};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

use incan_authority::authority::{OperationAuthority, host_capability};
use incan_authority::receipt_channel::{RECEIPT_AUDIT_KEY, receive_receipt_output};
use incan_authority::receipt_journal::ReceiptJournal;
use incan_authority::receipts::{
    AttributeSensitivity, OperationReceipt, ReceiptAttribute, ReceiptStatus, ReplayClassification,
};
use incan_authority::{AuthorityDecision, AuthorityDenialReason, AuthorityMode};
use incan_lang::lang::stdlib::HostCapability;

use crate::receipt_redaction::protected;

thread_local! {
    static ACTIVE: RefCell<Vec<PendingReceipt>> = const { RefCell::new(Vec::new()) };
}

static JOURNAL: OnceLock<Option<ReceiptJournal>> = OnceLock::new();
static NEXT: AtomicI64 = AtomicI64::new(1);
static COMPLETED: Mutex<Vec<OperationReceipt>> = Mutex::new(Vec::new());

/// One admitted provider invocation whose ordinary result has yet to select the receipt status.
struct PendingReceipt {
    sequence: i64,
    decision: AuthorityDecision,
    parent: Option<u64>,
    attributes: Vec<ReceiptAttribute>,
}

impl PendingReceipt {
    /// Reserve a position at the attempt and capture the enclosing synchronous provider, when present.
    fn new(decision: AuthorityDecision) -> Self {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(sequence > 0, "operation receipt sequence is exhausted");
        if let Some(journal) = journal(decision.mode) {
            require_journal(journal.started(sequence.cast_unsigned()));
        }
        let parent = ACTIVE.with(|active| active.borrow().last().map(|pending| pending.sequence.cast_unsigned()));
        Self {
            sequence,
            decision,
            parent,
            attributes: Vec::new(),
        }
    }

    /// Settle the attempt through the shared, validated receipt contract before retaining it.
    fn complete(mut self, status: ReceiptStatus) {
        let operation = self.decision.provenance.operation.clone();
        let kind = operation.declaration_path();
        self.settle_authority_attributes();
        let replay = if self.attributes.iter().any(ReceiptAttribute::is_redacted) {
            ReplayClassification::Redacted
        } else {
            ReplayClassification::Unavailable
        };
        let receipt = match OperationReceipt::new(
            self.sequence.cast_unsigned(),
            operation,
            kind,
            status,
            self.decision,
            self.parent,
            self.attributes,
            replay,
        ) {
            Ok(receipt) => receipt,
            Err(error) => panic!("invalid runtime operation receipt: {error}"),
        };
        if let Some(journal) = journal(receipt.authority().mode) {
            require_journal(journal.completed(&receipt));
        }
        COMPLETED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(receipt);
    }

    /// Project the original policy and checked scopes without retaining protected values in the decision wire.
    fn settle_authority_attributes(&mut self) {
        let host = host_capability(&self.decision.capability);
        for (dim, value) in std::mem::take(&mut self.decision.grant.requested_scope) {
            let public = matches!(
                (host, dim.as_str()),
                (Some(HostCapability::EnvironmentRead), "key") | (Some(HostCapability::HttpRequest), "method")
            );
            let name = format!("scope.{dim}");
            if public {
                self.attributes.push(ReceiptAttribute::public(name, &value));
                self.decision.grant.requested_scope.push((dim, value));
            } else {
                self.attributes.push(protected(
                    self.sequence,
                    &name,
                    value.as_bytes(),
                    AttributeSensitivity::Internal,
                ));
            }
        }
        if let Some(link) = self.decision.provenance.invocation.take() {
            self.attributes.push(protected(
                self.sequence,
                "authority.invocation",
                link.as_bytes(),
                AttributeSensitivity::Internal,
            ));
        }
    }

    /// Keep a typed attribute once, with the most recent description from its publisher.
    fn attribute(&mut self, attribute: ReceiptAttribute) {
        if let Some(existing) = self
            .attributes
            .iter_mut()
            .find(|existing| existing.key() == attribute.key())
        {
            assert!(
                !existing.is_redacted() || attribute.is_redacted(),
                "a receipt attribute cannot be made public after withholding it",
            );
            *existing = attribute;
        } else {
            self.attributes.push(attribute);
        }
    }
}

/// Initialize a requested launch journal before authored code, including runs with zero operations.
pub(crate) fn initialize(mode: AuthorityMode) {
    if mode != AuthorityMode::Permissive {
        journal(mode);
    }
}

/// Bind one writer identity to the adopted descriptor, without extra work for an unreported launch.
fn journal(mode: AuthorityMode) -> Option<&'static ReceiptJournal> {
    JOURNAL
        .get_or_init(|| {
            let output = require_journal(receive_receipt_output().map_err(|error| error.to_string()))?;
            Some(require_journal(ReceiptJournal::open(
                output,
                process_identity().into(),
                mode,
            )))
        })
        .as_ref()
}

/// A sink failure is an incomplete run, never an apparent successful receipt publication.
fn require_journal<T>(result: Result<T, String>) -> T {
    match result {
        Ok(value) => value,
        Err(reason) => panic!("operation receipts are incomplete: {reason}"),
    }
}

/// Begin exactly one checked provider attempt. Zero is permissive, positive is pending, and negative is refused.
pub(crate) fn begin(authority: OperationAuthority) -> i64 {
    match authority {
        OperationAuthority::Allowed(None) => 0,
        OperationAuthority::Allowed(Some(decision)) => {
            let pending = PendingReceipt::new(decision);
            let sequence = pending.sequence;
            ACTIVE.with(|active| active.borrow_mut().push(pending));
            sequence
        }
        OperationAuthority::Denied { reason, decision } => {
            if let Some(decision) = decision {
                PendingReceipt::new(decision).complete(ReceiptStatus::Denied);
            }
            -(reason as i64 + 1)
        }
    }
}

/// Return the checked refusal spelling for the denial result without revisiting policy or creating another receipt.
pub fn provider_denial(ticket: i64) -> String {
    use AuthorityDenialReason::{
        BudgetExhausted, FixtureRequired, NotGranted, OutOfScope, OutsideCeiling, OutsideRestriction,
    };

    let reason = [
        NotGranted,
        OutsideCeiling,
        OutOfScope,
        BudgetExhausted,
        FixtureRequired,
        OutsideRestriction,
    ]
    .into_iter()
    .find(|reason| -(*reason as i64 + 1) == ticket);
    match reason {
        Some(reason) => reason.as_str().to_owned(),
        None => panic!("invalid provider denial token"),
    }
}

/// Complete the reporting attempt using the native result tag, without borrowing or moving its payload.
pub fn provider_finish(ticket: i64, result_tag: i64) {
    let pending = ACTIVE.with(|active| active.borrow_mut().pop());
    let Some(pending) = pending.filter(|pending| pending.sequence == ticket) else {
        panic!("operation receipt completed outside its provider scope");
    };
    let status = match (result_tag, pending.decision.mode) {
        (0, AuthorityMode::Observe) => ReceiptStatus::Observed,
        (0, AuthorityMode::Governed) => ReceiptStatus::Allowed,
        (1, AuthorityMode::Observe | AuthorityMode::Governed) => ReceiptStatus::Failed,
        _ => panic!("invalid provider receipt result"),
    };
    pending.complete(status);
}

/// Whether the current checked provider has an active reporting attempt.
pub fn receipt_active() -> bool {
    ACTIVE.with(|active| !active.borrow().is_empty())
}

/// Attach safe text to the innermost active checked provider. Outside reporting there is no active receipt.
pub fn record_text(key: &str, value: &str) {
    ACTIVE.with(|active| {
        if let Some(receipt) = active.borrow_mut().last_mut() {
            receipt.attribute(ReceiptAttribute::public(key, value));
        }
    });
}

/// Attach a keyed commitment to protected text without retaining its cleartext in the receipt.
pub fn record_secret(key: &str, value: &str) {
    record_secret_bytes(key, value.as_bytes());
}

/// Attach a keyed commitment to protected bytes without cloning the payload.
pub fn record_secret_bytes(key: &str, value: &[u8]) {
    ACTIVE.with(|active| {
        if let Some(receipt) = active.borrow_mut().last_mut() {
            receipt.attribute(protected(receipt.sequence, key, value, AttributeSensitivity::Secret));
        }
    });
}

/// Record the environment result using the caller's sensitivity selection and the reserved channel policy.
pub fn record_environment_value(key: &str, value: &str, secret: bool) {
    if secret || key == RECEIPT_AUDIT_KEY {
        record_secret("result.value", value);
    } else {
        record_text("result.value", value);
    }
}

/// Inspect the completed process receipts in publication order while borrowing the shared records.
pub fn with_completed_receipts<T>(visit: impl FnOnce(&[OperationReceipt]) -> T) -> T {
    let completed = COMPLETED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    visit(&completed)
}

static PROCESS_IDENTITY: OnceLock<String> = OnceLock::new();

/// Select one origin shared by launcher reports and authored typed archives.
fn process_identity() -> &'static str {
    PROCESS_IDENTITY.get_or_init(|| {
        let mut nonce = [0; 16];
        SystemRng::default().fill_bytes(&mut nonce);
        format!("{:032x}", u128::from_be_bytes(nonce))
    })
}

/// Return the origin of completed receipts for one authored archive. Permissive has no origin.
pub fn archive_source() -> String {
    if crate::authority::invocation_mode() == AuthorityMode::Permissive {
        return String::new();
    }
    process_identity().into()
}

/// Borrow and encode at most one bounded page of completed receipts after the recorded publication offset.
pub fn archive_page(after: i64, limit: i64) -> Result<Vec<String>, String> {
    let after = usize::try_from(after).map_err(|_| "invalid receipt continuation offset")?;
    let limit = usize::try_from(limit).map_err(|_| "invalid receipt page size")?;
    if !(1..=64).contains(&limit) {
        return Err("invalid receipt page size".into());
    }
    if crate::authority::invocation_mode() == AuthorityMode::Permissive {
        return Ok(Vec::new());
    }
    with_completed_receipts(|items| {
        let retained = items
            .get(after..)
            .ok_or("receipt continuation goes past the published head")?;
        retained
            .iter()
            .take(limit)
            .map(|receipt| incan_authority::receipt_journal::archive_document(process_identity(), receipt))
            .collect()
    })
}

#[cfg(test)]
#[path = "receipts_tests.rs"]
mod tests;
