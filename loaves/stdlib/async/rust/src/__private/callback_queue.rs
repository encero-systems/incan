//! Same-task polling for the bounded async iterator consumer (#4608).

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

type Invocation<'scope, R> = Pin<Box<dyn Future<Output = R> + Send + 'scope>>;

/// Transfer the checked boxed invocation into the queue without another allocation.
pub trait ScopedCallbackFuture<'scope, R> {
    /// Return the original future, retaining the lifetime of its captures.
    fn into_invocation(self) -> Invocation<'scope, R>;
}

impl<'scope, R> ScopedCallbackFuture<'scope, R> for Invocation<'scope, R> {
    fn into_invocation(self) -> Invocation<'scope, R> {
        self
    }
}

/// Own at most `limit` invocations. Dropping the queue cancels every pending invocation.
pub struct CallbackQueue<'scope, R> {
    limit: usize,
    pending: VecDeque<Invocation<'scope, R>>,
}

impl<'scope, R> CallbackQueue<'scope, R> {
    /// Return an empty queue for a positive limit. Validate this before advancing the source.
    pub fn new(limit: i64) -> Option<Self> {
        let limit = usize::try_from(limit).ok().filter(|&value| value != 0)?;
        Some(Self {
            limit,
            pending: VecDeque::new(),
        })
    }

    /// Whether a source item can be read and started without exceeding the limit.
    pub fn has_slot(&self) -> bool {
        self.pending.len() < self.limit
    }
}

/// Take one ready output in poll order. Cancelling this wait leaves pending invocations in the queue.
pub async fn poll_next<R>(queue: &mut CallbackQueue<'_, R>) -> Option<R> {
    poll_fn(|context| {
        if queue.pending.is_empty() {
            return Poll::Ready(None);
        }
        for (index, future) in queue.pending.iter_mut().enumerate() {
            if let Poll::Ready(output) = future.as_mut().poll(context) {
                queue.pending.remove(index);
                return Poll::Ready(Some(output));
            }
        }
        Poll::Pending
    })
    .await
}

/// Transfer the deferred invocation into a free slot, or drop it before polling if the queue is full.
pub fn enqueue<'scope, R, F>(queue: &mut CallbackQueue<'scope, R>, future: F) -> bool
where
    F: ScopedCallbackFuture<'scope, R>,
{
    if !queue.has_slot() {
        return false;
    }
    queue.pending.push_back(future.into_invocation());
    true
}
