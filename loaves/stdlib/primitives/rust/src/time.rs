//! Tokio-backed time adapters for `std.primitives.async.time`.

use crate::task::{JoinHandle, TaskJoinError};
use std::fmt;
use std::future::Future;
#[cfg(windows)]
use std::task::Poll;
use std::time::Duration;

#[cfg(windows)]
mod exact;

/// The longest wait that is made exact on Windows. The async runtime ends a wait there up to two clock ticks late,
/// about 30 milliseconds, which matters less the longer the wait is, while each exact wait costs a system timer.
#[cfg(windows)]
const EXACT: Duration = Duration::from_millis(100);

/// Timeout error used by the public async timing helpers.
#[must_use]
#[derive(Clone, Copy, Default)]
pub struct TimeoutError;

impl TimeoutError {
    /// Incan-facing error message.
    pub fn message(&self) -> String {
        "operation timed out".to_string()
    }

    /// Timeout errors do not have an underlying cause.
    pub fn source(&self) -> Option<String> {
        None
    }
}

impl fmt::Debug for TimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TimeoutError")
    }
}

impl fmt::Display for TimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("operation timed out")
    }
}

impl std::error::Error for TimeoutError {}

/// Result of waiting on a spawned task with a deadline.
#[must_use = "inspect the outcome to preserve timed-out task handles"]
pub enum TimeoutJoinOutcome<T> {
    /// The task completed successfully before the deadline.
    Completed(T),
    /// The task completed before the deadline but failed while joining.
    JoinFailed(TaskJoinError),
    /// The deadline expired and the task handle is still live.
    TimedOut(JoinHandle<T>),
}

/// Clamp a floating-point second value to a valid `Duration`, treating negative/NaN/infinity as zero. More seconds than
/// a `Duration` holds become the longest one.
pub fn clamp_seconds(seconds: f64) -> Duration {
    if !seconds.is_finite() || seconds.is_sign_negative() {
        return Duration::from_secs(0);
    }

    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
}

/// Clamp an integer millisecond value to a valid `Duration`, treating negative values as zero.
pub fn clamp_millis(milliseconds: i64) -> Duration {
    // Every non-negative `i64` fits a `u64`; only a negative value fails the conversion.
    Duration::from_millis(u64::try_from(milliseconds).unwrap_or(0))
}

/// Wait for `duration`, counted from this call. A wait of zero lets the other tasks run once.
///
/// On Windows a wait of at most 100 milliseconds ends on time, within about a millisecond, and not at the next clock
/// tick. Where the system has no exact timer left, the async runtime's own wait takes its place.
pub fn sleep(duration: Duration) -> impl Future<Output = ()> + Send {
    #[cfg(not(windows))]
    {
        tokio::time::sleep(duration)
    }
    #[cfg(windows)]
    {
        let called = std::time::Instant::now();
        async move {
            if duration.is_zero() {
                return tokio::task::yield_now().await;
            }
            let left = duration.saturating_sub(called.elapsed());
            if left.is_zero() {
                return;
            }
            if left <= EXACT
                && let Ok(wait) = exact::ExactWait::start(left)
            {
                return wait.await;
            }
            tokio::time::sleep(left).await;
        }
    }
}

/// Wait for `task` for at most `duration`, and drop it when the time passes first. The task is asked first, so one that
/// is ready wins over a time that has passed. The time is as exact as that of [`sleep`]; on Windows a task that never
/// waits costs no timer.
pub async fn timeout<Task: Future>(duration: Duration, task: Task) -> Result<Task::Output, TimeoutError> {
    #[cfg(windows)]
    if duration <= EXACT {
        let mut task = std::pin::pin!(task);
        let mut limit = std::pin::pin!(sleep(duration));
        return std::future::poll_fn(|context| match task.as_mut().poll(context) {
            Poll::Ready(value) => Poll::Ready(Ok(value)),
            Poll::Pending => limit.as_mut().poll(context).map(|()| Err(TimeoutError)),
        })
        .await;
    }
    tokio::time::timeout(duration, task).await.map_err(|_| TimeoutError)
}

/// Wait for a spawned task up to a floating-point second deadline without cancelling the task on timeout.
pub async fn timeout_join<T>(seconds: f64, handle: JoinHandle<T>) -> TimeoutJoinOutcome<T>
where
    T: Send + 'static,
{
    timeout_join_duration(clamp_seconds(seconds), handle).await
}

/// Wait for a spawned task up to an integer millisecond deadline without cancelling the task on timeout.
pub async fn timeout_join_ms<T>(milliseconds: i64, handle: JoinHandle<T>) -> TimeoutJoinOutcome<T>
where
    T: Send + 'static,
{
    timeout_join_duration(clamp_millis(milliseconds), handle).await
}

/// Wait for a spawned task up to a concrete duration while preserving the handle when the deadline wins.
async fn timeout_join_duration<T>(duration: Duration, mut handle: JoinHandle<T>) -> TimeoutJoinOutcome<T>
where
    T: Send + 'static,
{
    tokio::select! {
        result = &mut handle => match result {
            Ok(value) => TimeoutJoinOutcome::Completed(value),
            Err(error) => TimeoutJoinOutcome::JoinFailed(error),
        },
        () = sleep(duration) => TimeoutJoinOutcome::TimedOut(handle),
    }
}

#[cfg(test)]
mod tests {
    use super::{TimeoutJoinOutcome, clamp_millis, clamp_seconds, sleep, timeout, timeout_join, timeout_join_ms};
    use crate::task::spawn;
    use std::future::Future;
    use std::time::{Duration, Instant};
    use tokio::sync::oneshot;

    fn test_error(message: impl Into<String>) -> Box<dyn std::error::Error> {
        Box::new(std::io::Error::other(message.into()))
    }

    #[tokio::test]
    async fn clamp_seconds_normalizes_negative_and_infinite() {
        assert_eq!(clamp_seconds(-1.0), Duration::from_secs(0));
        assert_eq!(clamp_seconds(f64::INFINITY), Duration::from_secs(0));
        assert_eq!(clamp_seconds(f64::NAN), Duration::from_secs(0));
        assert!(clamp_seconds(0.25).as_nanos() > 0);
    }

    #[tokio::test]
    async fn clamp_millis_normalizes_negative() {
        assert_eq!(clamp_millis(-1), Duration::from_millis(0));
        assert_eq!(clamp_millis(500), Duration::from_millis(500));
    }

    /// The middle one of 21 times that `wait` takes, which a busy machine disturbs least.
    async fn usual<Wait: Future>(mut wait: impl FnMut() -> Wait) -> Duration {
        let mut taken = Vec::new();
        for _ in 0..21 {
            let started = Instant::now();
            wait().await;
            taken.push(started.elapsed());
        }
        taken.sort();
        taken[10]
    }

    /// A wait shorter than a clock tick is neither shorter nor much longer than asked, alone or as a limit.
    #[tokio::test]
    async fn a_short_wait_takes_the_time_asked() {
        let asked = Duration::from_millis(3);
        for taken in [
            usual(|| sleep(asked)).await,
            usual(|| timeout(asked, std::future::pending::<()>())).await,
        ] {
            assert!((asked..Duration::from_millis(10)).contains(&taken), "{taken:?}");
        }
    }

    /// A wait counts from the call that makes it, not from the first time it is asked.
    #[tokio::test]
    async fn a_wait_counts_from_its_call() {
        let wait = sleep(Duration::from_millis(40));
        std::thread::sleep(Duration::from_millis(60));
        let started = Instant::now();
        wait.await;
        assert!(started.elapsed() < Duration::from_millis(35), "{:?}", started.elapsed());
        // The longest time there is can be waited for, and given up.
        assert!(timeout(Duration::from_millis(1), sleep(Duration::MAX)).await.is_err());
    }

    /// A wait of zero does not stop the thread, but another task gets to run.
    #[tokio::test]
    async fn a_wait_of_zero_lets_another_task_run() -> Result<(), Box<dyn std::error::Error>> {
        let (sender, mut receiver) = oneshot::channel::<i32>();
        let other = spawn(async move { sender.send(5).is_ok() });
        while receiver.try_recv().is_err() {
            sleep(Duration::ZERO).await;
        }
        assert!(other.await.map_err(|error| test_error(error.message()))?);
        Ok(())
    }

    /// A task that is ready wins over a time that has passed, and one that is not is dropped then.
    #[tokio::test]
    async fn a_ready_task_wins_over_its_limit() {
        assert!(matches!(timeout(Duration::ZERO, async { 7 }).await, Ok(7)));
        let (held, mut dropped) = oneshot::channel::<()>();
        let never = async move {
            let _held = held;
            std::future::pending::<()>().await;
        };
        assert!(timeout(Duration::from_millis(1), never).await.is_err());
        assert!(matches!(dropped.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
    }

    #[tokio::test]
    async fn timeout_join_returns_completed_task_result() -> Result<(), Box<dyn std::error::Error>> {
        let result = timeout_join(0.1, spawn(async { 7 })).await;

        match result {
            TimeoutJoinOutcome::Completed(value) => assert_eq!(value, 7),
            TimeoutJoinOutcome::JoinFailed(err) => {
                return Err(test_error(format!("expected task value, got join error: {err}")));
            }
            TimeoutJoinOutcome::TimedOut(_) => {
                return Err(test_error("expected task to complete before timeout"));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn timeout_join_preserves_handle_when_deadline_wins() -> Result<(), Box<dyn std::error::Error>> {
        assert_timeout_preserves_handle(false, 11).await
    }

    #[tokio::test]
    async fn timeout_join_ms_preserves_handle_when_deadline_wins() -> Result<(), Box<dyn std::error::Error>> {
        assert_timeout_preserves_handle(true, 13).await
    }

    async fn assert_timeout_preserves_handle(
        use_millis: bool,
        expected: i32,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (sender, receiver) = oneshot::channel::<i32>();
        let handle = spawn(async move { receiver.await.unwrap_or(0) });
        let result = if use_millis {
            timeout_join_ms(0, handle).await
        } else {
            timeout_join(0.0, handle).await
        };

        let handle = match result {
            TimeoutJoinOutcome::Completed(value) => {
                return Err(test_error(format!("expected timeout, got completed value: {value}")));
            }
            TimeoutJoinOutcome::JoinFailed(err) => {
                return Err(test_error(format!("expected timeout, got join error: {err}")));
            }
            TimeoutJoinOutcome::TimedOut(handle) => handle,
        };

        assert!(sender.send(expected).is_ok());
        match handle.await {
            Ok(value) => assert_eq!(value, expected),
            Err(err) => {
                return Err(test_error(format!(
                    "expected preserved handle to finish, got join error: {err}"
                )));
            }
        }
        Ok(())
    }

    /// A number of seconds that no duration holds is the longest one, so a wait of it never ends and never panics.
    #[tokio::test]
    async fn more_seconds_than_a_duration_holds_are_the_longest_one() {
        assert_eq!(clamp_seconds(1e300), Duration::MAX);
        assert_eq!(clamp_seconds(1.5), Duration::from_millis(1500));
        for no_time in [-1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(clamp_seconds(no_time), Duration::ZERO);
        }
        assert!(
            timeout(Duration::from_millis(20), sleep(clamp_seconds(1e300)))
                .await
                .is_err()
        );
        assert_eq!(timeout(clamp_seconds(1e300), async { 7 }).await.ok(), Some(7));
    }
}
