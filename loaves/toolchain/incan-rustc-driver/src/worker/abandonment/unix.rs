//! The Unix side of the caller watch: descriptors and `poll`.

use std::io;
use std::os::fd::{AsRawFd, RawFd};

/// The caller's connection.
pub(super) type Caller = RawFd;
/// The end whose closing wakes the observer.
pub(super) type Wake = io::PipeWriter;
/// The end that the observer waits on.
pub(super) type Woken = io::PipeReader;

/// Make the two ends of a wake pipe.
pub(super) fn wake_pair() -> io::Result<(Woken, Wake)> {
    io::pipe()
}

/// Wait until the caller's side of the connection closes (true) or the watch ends and closes the wake pipe (false).
/// A caller sends nothing more while it waits; bytes it sends anyway stay for the host, and the observer then waits on
/// the wake pipe alone for 100 ms at a time, so readable bytes do not keep this thread busy.
pub(super) fn caller_left(caller: Caller, woken: &Woken) -> bool {
    let wake = woken.as_raw_fd();
    loop {
        let mut descriptors = [readable(caller), readable(wake)];
        // SAFETY: both descriptors are initialized and open for this call: the host keeps the caller's connection open
        // until the watch ends, and the observing thread owns the wake pipe's reading end.
        if unsafe { libc::poll(descriptors.as_mut_ptr(), 2, -1) } < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        if descriptors[1].revents != 0 {
            return false;
        }
        if descriptors[0].revents & libc::POLLHUP != 0 {
            return true;
        }
        let mut byte = [0_u8; 1];
        // SAFETY: the buffer is one writable byte and the descriptor is the caller's open connection.
        if unsafe { libc::recv(caller, byte.as_mut_ptr().cast(), 1, libc::MSG_PEEK) } == 0 {
            return true;
        }
        let mut wake_only = [readable(wake)];
        // SAFETY: the observing thread owns the wake pipe's reading end for the duration of this call.
        if unsafe { libc::poll(wake_only.as_mut_ptr(), 1, 100) } > 0 {
            return false;
        }
    }
}

/// A poll entry that waits for `descriptor` to become readable or hang up.
fn readable(descriptor: RawFd) -> libc::pollfd {
    libc::pollfd {
        fd: descriptor,
        events: libc::POLLIN,
        revents: 0,
    }
}
