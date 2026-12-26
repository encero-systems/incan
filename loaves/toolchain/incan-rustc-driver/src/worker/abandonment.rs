//! The watch over an activation's caller while the compiler runs.

use incan_worker_host_native::CallerWatch;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as host;
#[cfg(windows)]
use windows as host;

/// Observes an activation's caller while the compiler runs and hands a caller that left to the host's `abandon`,
/// which withdraws the worker's socket and ends the process. Ending the watch closes its wake end, which ends the
/// observing thread at once, so an activation's reply never waits on the observer.
pub(super) struct Abandonment {
    wake: Option<host::Wake>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// A one-activation process ends its observer with itself after disarming it.
    retiring: bool,
}

impl Abandonment {
    /// Start observing the caller the host lent for this activation.
    pub(super) fn watch(watch: CallerWatch, retiring: bool) -> Self {
        let Ok(descriptor) = host::Caller::try_from(watch.descriptor) else {
            return Self::unobserved();
        };
        let mut observer = Self::observe(descriptor, move || incan_worker_host_native::abandon(&watch));
        observer.retiring = retiring;
        observer
    }

    /// Run `left` on an observing thread once the caller's side of `caller` closes, until the watch ends. Without a
    /// wake pair the activation runs unobserved, as one whose descriptor cannot be watched does.
    fn observe(caller: host::Caller, left: impl FnOnce() + Send + 'static) -> Self {
        let Ok((woken, wake)) = host::wake_pair() else {
            return Self::unobserved();
        };
        let thread = std::thread::spawn(move || {
            if host::caller_left(caller, &woken) {
                left();
            }
        });
        Self {
            wake: Some(wake),
            thread: Some(thread),
            retiring: false,
        }
    }

    /// A watch that observes nothing.
    fn unobserved() -> Self {
        Self {
            wake: None,
            thread: None,
            retiring: false,
        }
    }
}

impl Drop for Abandonment {
    /// Stop observing once the activation has ended, before its reply is sent: closing the wake end ends the
    /// observing thread's wait at once. Resident workers join before descriptor reuse; retiring workers end the
    /// disarmed observer with their process.
    fn drop(&mut self) {
        drop(self.wake.take());
        if let Some(thread) = self.thread.take()
            && !self.retiring
        {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use incan_platform_clock::{LocalStream, stream_descriptor};

    use super::{Abandonment, host};

    /// The caller's connection as the host lends it.
    fn lent(caller: &LocalStream) -> Result<host::Caller, std::num::TryFromIntError> {
        host::Caller::try_from(stream_descriptor(caller))
    }

    /// Ending an active watch wakes its observer before replying to the connected caller.
    #[test]
    fn ending_a_watch_does_not_wait_for_the_connected_caller() -> Result<(), Box<dyn std::error::Error>> {
        let (caller, _peer) = LocalStream::pair()?;
        let (left, reported) = mpsc::channel();
        let watch = Abandonment::observe(lent(&caller)?, move || {
            let _ = left.send(());
        });
        // The observer is now waiting on the caller, which stays connected, as during a short activation.
        std::thread::sleep(Duration::from_millis(20));
        let ending = Instant::now();
        drop(watch);
        let waited = ending.elapsed();
        assert!(waited < Duration::from_millis(50), "ending the watch waited {waited:?}");
        assert!(reported.try_recv().is_err(), "a connected caller was reported as gone");
        Ok(())
    }

    /// A departed caller is reported while the activation is still running.
    #[test]
    fn a_caller_that_leaves_during_the_activation_is_reported() -> Result<(), Box<dyn std::error::Error>> {
        let (caller, peer) = LocalStream::pair()?;
        let (left, reported) = mpsc::channel();
        let watch = Abandonment::observe(lent(&caller)?, move || {
            let _ = left.send(());
        });
        drop(peer);
        reported.recv_timeout(Duration::from_secs(5))?;
        drop(watch);
        Ok(())
    }

    /// Bytes that a waiting caller sends neither end the watch nor hide that the caller then leaves.
    #[test]
    fn a_caller_that_sent_bytes_is_still_watched() -> Result<(), Box<dyn std::error::Error>> {
        let (caller, mut peer) = LocalStream::pair()?;
        let (left, reported) = mpsc::channel();
        let watch = Abandonment::observe(lent(&caller)?, move || {
            let _ = left.send(());
        });
        std::io::Write::write_all(&mut peer, b"more")?;
        assert!(reported.recv_timeout(Duration::from_millis(250)).is_err());
        drop(peer);
        reported.recv_timeout(Duration::from_secs(5))?;
        drop(watch);
        Ok(())
    }

    /// A caller that leaves without reading what it was sent, which resets the connection, is reported whether or not
    /// it had sent bytes of its own.
    #[test]
    fn a_caller_that_leaves_bytes_unread_is_reported() -> Result<(), Box<dyn std::error::Error>> {
        for sends in [false, true] {
            let (mut caller, mut peer) = LocalStream::pair()?;
            std::io::Write::write_all(&mut caller, b"progress")?;
            if sends {
                std::io::Write::write_all(&mut peer, b"more")?;
            }
            let (left, reported) = mpsc::channel();
            let watch = Abandonment::observe(lent(&caller)?, move || {
                let _ = left.send(());
            });
            assert!(reported.recv_timeout(Duration::from_millis(150)).is_err());
            drop(peer);
            reported
                .recv_timeout(Duration::from_secs(5))
                .map_err(|error| format!("a caller that sent bytes ({sends}) was not reported: {error}"))?;
            drop(watch);
        }
        Ok(())
    }
}
