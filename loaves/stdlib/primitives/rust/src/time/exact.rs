//! One asynchronous wait that ends when asked instead of at the next clock tick.
//!
//! Windows ends an ordinary timed wait at a tick, about every 16 milliseconds, and the async runtime waits that way. A
//! high-resolution waitable timer ends on time without changing the tick of the system, which would cost battery. The
//! system's thread pool watches the timer, so a wait blocks no thread of this process.

use std::ffi::c_void;
use std::future::Future;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::pin::Pin;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

/// `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`, which Windows knows since version 1803 of Windows 10.
const HIGH_RESOLUTION: u32 = 0x2;
/// `TIMER_MODIFY_STATE | SYNCHRONIZE`: the rights to set the timer and to wait for it.
const SET_AND_WAIT: u32 = 0x10_0002;

/// `PTP_WAIT_CALLBACK`: what the thread pool calls once the timer has ended.
type Callback = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, u32);

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Create an unnamed timer.
    fn CreateWaitableTimerExW(attributes: *const c_void, name: *const u16, flags: u32, access: u32) -> RawHandle;
    /// Start the timer; a negative time is relative to now, in steps of 100 nanoseconds.
    fn SetWaitableTimer(
        timer: RawHandle,
        due: *const i64,
        period: i32,
        completion: *const c_void,
        argument: *const c_void,
        resume: i32,
    ) -> i32;
    /// Create an object through which the thread pool calls `callback` with `context`.
    fn CreateThreadpoolWait(callback: Callback, context: *mut c_void, environment: *const c_void) -> *mut c_void;
    /// Watch `object`, or nothing. True when an earlier watch was canceled, whose callback then never runs.
    fn SetThreadpoolWaitEx(
        wait: *mut c_void,
        object: RawHandle,
        timeout: *const c_void,
        reserved: *const c_void,
    ) -> i32;
    /// Give the object back, at the latest when a callback that still runs returns. One that is due but has not begun
    /// can then never run.
    fn CloseThreadpoolWait(wait: *mut c_void);
}

/// What the callback and the waiting task know of a wait.
#[derive(Default)]
struct State {
    /// The callback ran: the time has passed.
    ended: bool,
    /// The wait was dropped while the callback was still due, so the callback gives the thread pool's object back.
    left_to_callback: bool,
    /// Whom the callback wakes.
    waker: Option<Waker>,
}

/// The state that the callback and the waiting task share.
#[derive(Default)]
struct Shared(Mutex<State>);

impl Shared {
    /// The state; nothing that holds it can leave it half written.
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A started wait. Dropping it ends it.
pub(super) struct ExactWait {
    shared: Arc<Shared>,
    wait: *mut c_void,
    _timer: OwnedHandle,
}

// SAFETY: a thread pool object belongs to no thread, and only `drop` uses it.
unsafe impl Send for ExactWait {}
// SAFETY: a shared reference reaches only the state, which its lock guards.
unsafe impl Sync for ExactWait {}

/// Record that the time has passed and wake the task. The context is the callback's own count of the shared state.
unsafe extern "system" fn ended(_instance: *mut c_void, context: *mut c_void, wait: *mut c_void, _result: u32) {
    // SAFETY: `start` made the context from an `Arc` for this one callback, and `drop` takes it back only when the
    // system says that the callback will not run.
    let shared = unsafe { Arc::from_raw(context.cast_const().cast::<Shared>()) };
    let (waker, left_to_callback) = {
        let mut state = shared.state();
        state.ended = true;
        (state.waker.take(), state.left_to_callback)
    };
    if left_to_callback {
        // SAFETY: `drop` left the open object to this one callback; the system keeps it until the callback returns.
        unsafe { CloseThreadpoolWait(wait) };
    }
    // Woken without the lock, since a waker may run the task at once.
    if let Some(waker) = waker {
        waker.wake();
    }
}

impl ExactWait {
    /// Start a wait of `duration`. An error means that this Windows has no such timer or no more of them.
    pub(super) fn start(duration: Duration) -> io::Result<Self> {
        // SAFETY: null attributes and a null name select the defaults.
        let timer = unsafe { CreateWaitableTimerExW(null(), null(), HIGH_RESOLUTION, SET_AND_WAIT) };
        if timer.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call returned a new handle that nothing else owns.
        let timer = unsafe { OwnedHandle::from_raw_handle(timer) };
        // Rounded up, so that no wait ends early.
        let due = -i64::try_from(duration.as_nanos().div_ceil(100)).map_err(io::Error::other)?;
        // SAFETY: the timer is open and the time lives for the call; there is no completion routine.
        if unsafe { SetWaitableTimer(timer.as_raw_handle(), &raw const due, 0, null(), null(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let shared = Arc::new(Shared::default());
        let context = Arc::into_raw(Arc::clone(&shared));
        // SAFETY: the callback matches the type, and the context stays valid until it has run.
        let wait = unsafe { CreateThreadpoolWait(ended, context.cast_mut().cast(), null()) };
        if wait.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: no object exists that could call the callback, so its count is this function's again.
            drop(unsafe { Arc::from_raw(context) });
            return Err(error);
        }
        // SAFETY: both objects are open; `drop` stops the watch before it closes the timer.
        unsafe { SetThreadpoolWaitEx(wait, timer.as_raw_handle(), null(), null()) };
        Ok(Self {
            shared,
            wait,
            _timer: timer,
        })
    }
}

impl Future for ExactWait {
    type Output = ();

    /// Ready once the time has passed; until then the last task that asked is woken then.
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        let mut state = self.shared.state();
        if state.ended {
            return Poll::Ready(());
        }
        state.waker = Some(context.waker().clone());
        Poll::Pending
    }
}

impl Drop for ExactWait {
    /// Stop the watch. This never waits for a callback, which may be the one that drops this value.
    fn drop(&mut self) {
        // SAFETY: the object is open. The timer's handle closes after this, when nothing watches it any more.
        let canceled = unsafe { SetThreadpoolWaitEx(self.wait, null_mut(), null(), null()) } != 0;
        if canceled {
            // SAFETY: a canceled callback never runs, so the count that `start` gave it is still held.
            drop(unsafe { Arc::from_raw(Arc::as_ptr(&self.shared)) });
        }
        let (waker, due) = {
            let mut state = self.shared.state();
            let due = !canceled && !state.ended;
            state.left_to_callback = due;
            (state.waker.take(), due)
        };
        // Dropped without the lock, since a waker may be the last to hold its task.
        drop(waker);
        // A callback that is due closes the object itself: closed here, it might never run and keep the state for good.
        if !due {
            // SAFETY: the object is open and nobody else closes it: the callback was canceled or has read the state.
            unsafe { CloseThreadpoolWait(self.wait) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ExactWait, Shared};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex, PoisonError, Weak, mpsc};
    use std::task::{Context, Poll, Wake, Waker};
    use std::time::Duration;

    /// Waits until nothing but the test knows the state any more: the callback has run or will never run.
    fn forgotten(shared: &Weak<Shared>) -> bool {
        (0..500).any(|_| {
            std::thread::sleep(Duration::from_millis(2));
            shared.strong_count() == 0
        })
    }

    /// A wait dropped at any moment, before, while or after its time passes, leaves nothing behind.
    #[test]
    fn a_dropped_wait_leaves_nothing() -> std::io::Result<()> {
        for round in 0..400_u64 {
            let wait = ExactWait::start(Duration::from_micros(round * 5))?;
            let shared = Arc::downgrade(&wait.shared);
            if round % 2 == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            drop(wait);
            assert!(forgotten(&shared), "round {round}");
        }
        Ok(())
    }

    /// A wait dropped just as its time passes, when the callback is due but has not begun, leaves nothing behind
    /// either. Several threads keep the thread pool busy, so many callbacks are still due at the drop.
    #[test]
    fn a_wait_dropped_as_it_ends_leaves_nothing() -> std::io::Result<()> {
        let kept = std::thread::scope(|scope| {
            let drops = [(); 16].map(|()| {
                scope.spawn(|| -> std::io::Result<usize> {
                    let mut states = Vec::new();
                    for _ in 0..500 {
                        let wait = ExactWait::start(Duration::ZERO)?;
                        states.push(Arc::downgrade(&wait.shared));
                    }
                    Ok(states.iter().filter(|shared| !forgotten(shared)).count())
                })
            });
            drops
                .into_iter()
                .map(|thread| {
                    thread
                        .join()
                        .unwrap_or_else(|_| Err(std::io::Error::other("a thread panicked")))
                })
                .sum::<std::io::Result<usize>>()
        })?;
        assert_eq!(kept, 0);
        Ok(())
    }

    /// A waker that runs the task inside the callback, as a simple executor may, and drops the wait there.
    struct Inline(Mutex<Option<Pin<Box<ExactWait>>>>, Mutex<mpsc::Sender<bool>>);

    impl Wake for Inline {
        /// Poll the wait where it is woken, then drop it.
        fn wake(self: Arc<Self>) {
            let taken = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
            let ready = taken
                .is_some_and(|mut wait| wait.as_mut().poll(&mut Context::from_waker(Waker::noop())) == Poll::Ready(()));
            let _ = self.1.lock().unwrap_or_else(PoisonError::into_inner).send(ready);
        }
    }

    /// The callback that wakes a task may also end the wait.
    #[test]
    fn a_wait_may_end_inside_its_own_callback() -> Result<(), Box<dyn std::error::Error>> {
        let (send, received) = mpsc::channel();
        let task = Arc::new(Inline(Mutex::new(None), Mutex::new(send)));
        let mut wait = Box::pin(ExactWait::start(Duration::from_millis(60))?);
        let shared = Arc::downgrade(&wait.shared);
        let waker = Waker::from(Arc::clone(&task));
        assert!(wait.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());
        *task.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(wait);
        assert!(received.recv_timeout(Duration::from_secs(10))?);
        assert!(forgotten(&shared));
        Ok(())
    }
}
