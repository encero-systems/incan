//! Poll-local entry for lexical capability scopes and ordinary owner-based restoration.

use std::cell::RefCell;
use std::future::{Future, poll_fn};
use std::sync::{Arc, Mutex};

use incan_authority::authority::{AuthorityGrantSet, AuthorityRestrictions};

use super::boundary_restriction;

type Frame = Arc<Mutex<Vec<Arc<AuthorityGrantSet>>>>;

thread_local! {
    static BLOCKING: RefCell<Option<Frame>> = const { RefCell::new(None) };
    static POLLING: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// Retain the checked grant until the source block's hidden owner is dropped.
pub fn enter_capability_scope(declaration: &str, values: &[&str]) -> Box<dyn Fn() + Send + Sync> {
    let grant = boundary_restriction(declaration, values);
    let frame = POLLING
        .with(|polling| polling.borrow().last().cloned())
        .unwrap_or_else(|| {
            BLOCKING.with(|blocking| Arc::clone(blocking.borrow_mut().get_or_insert_with(Frame::default)))
        });
    let scope = Arc::new(std::iter::once(grant).collect());
    frame
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Arc::clone(&scope));
    let owner = ScopeOwner { frame, scope };
    // MIR owns this callable only as a guard. Its captured owner performs cleanup on ordinary drop and unwind.
    Box::new(move || owner.hold())
}

/// Keep one lexical frame with the future, installing it only while that future is being polled.
pub async fn poll_with_capability_scope<F: Future>(future: F) -> F::Output {
    let frame = Frame::default();
    tokio::pin!(future);
    poll_fn(|context| {
        let _poll = ActivePoll::enter(&frame);
        future.as_mut().poll(context)
    })
    .await
}

/// Intersect the live lexical limits with the captured limits from ordinary task dispatch.
pub(super) fn extend(initial: Option<AuthorityRestrictions>) -> Option<AuthorityRestrictions> {
    BLOCKING.with(|blocking| {
        let initial = blocking.borrow().iter().fold(initial, extend_frame);
        POLLING.with(|polling| polling.borrow().iter().fold(initial, extend_frame))
    })
}

/// Share each live grant set when deriving the authority snapshot inherited by a child.
fn extend_frame(initial: Option<AuthorityRestrictions>, frame: &Frame) -> Option<AuthorityRestrictions> {
    frame
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .fold(initial, |current, grant| {
            Some(current.unwrap_or_default().restrict_shared(Arc::clone(grant)))
        })
}

struct ScopeOwner {
    frame: Frame,
    scope: Arc<AuthorityGrantSet>,
}

impl ScopeOwner {
    /// Keep the owner captured by the native callable carrier.
    fn hold(&self) {
        let _ = &self.scope;
    }
}

impl Drop for ScopeOwner {
    /// Release only this scope, even when cancellation drops it from a different executor thread.
    fn drop(&mut self) {
        let mut frame = self.frame.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        frame.retain(|grant| !Arc::ptr_eq(grant, &self.scope));
    }
}

struct ActivePoll;

impl ActivePoll {
    /// Expose a coroutine frame for the duration of this poll, inside any already active parent.
    fn enter(frame: &Frame) -> Self {
        POLLING.with(|polling| polling.borrow_mut().push(Arc::clone(frame)));
        Self
    }
}

impl Drop for ActivePoll {
    /// Withdraw this coroutine before another future can be polled on the same thread.
    fn drop(&mut self) {
        POLLING.with(|polling| {
            polling.borrow_mut().pop();
        });
    }
}
