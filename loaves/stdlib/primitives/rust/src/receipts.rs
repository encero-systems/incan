//! Runtime ownership of the receipts emitted by checked provider calls.

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use incan_authority::authority::OperationAuthority;
use incan_authority::receipts::{OperationReceipt, ReceiptStatus, ReplayClassification};
use incan_authority::{AuthorityDecision, AuthorityDenialReason, AuthorityMode};

thread_local! {
    static ACTIVE: RefCell<Vec<PendingReceipt>> = const { RefCell::new(Vec::new()) };
}

static NEXT: AtomicI64 = AtomicI64::new(1);
static COMPLETED: Mutex<Vec<OperationReceipt>> = Mutex::new(Vec::new());

/// One admitted provider invocation whose ordinary result has yet to select the receipt status.
struct PendingReceipt {
    sequence: i64,
    decision: AuthorityDecision,
    parent: Option<u64>,
}

impl PendingReceipt {
    /// Reserve a position at the attempt and capture the enclosing synchronous provider, when present.
    fn new(decision: AuthorityDecision) -> Self {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(sequence > 0, "operation receipt sequence is exhausted");
        let parent = ACTIVE.with(|active| active.borrow().last().map(|pending| pending.sequence.cast_unsigned()));
        Self {
            sequence,
            decision,
            parent,
        }
    }

    /// Settle the attempt through the shared, validated receipt contract before retaining it.
    fn complete(mut self, status: ReceiptStatus) {
        let operation = self.decision.provenance.operation.clone();
        let kind = operation.declaration_path();
        self.decision.grant.requested_scope.clear();
        let receipt = match OperationReceipt::new(
            self.sequence.cast_unsigned(),
            operation,
            kind,
            status,
            self.decision,
            self.parent,
            Vec::new(),
            ReplayClassification::Unavailable,
        ) {
            Ok(receipt) => receipt,
            Err(error) => panic!("invalid runtime operation receipt: {error}"),
        };
        COMPLETED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(receipt);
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

/// Inspect the completed process receipts in publication order while borrowing the shared records.
pub fn with_completed_receipts<T>(visit: impl FnOnce(&[OperationReceipt]) -> T) -> T {
    let completed = COMPLETED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    visit(&completed)
}

#[cfg(test)]
#[path = "receipts_tests.rs"]
mod tests;
