//! What a connection's own shutdown ends: on Unix every wait and transfer of that end wakes at once, while Windows
//! wakes them only when the peer closes too.
//!
//! Each blocking call says for which direction it runs. A shutdown marks its directions and then cancels what Windows
//! still holds for the socket until no call runs in them. That also interrupts a call of the other direction, which
//! starts again if it moves no bytes or takes only what has arrived.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::RawHandle;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// `WSAEINTR`: the call was cancelled.
const INTERRUPTED: i32 = 10004;
/// `WSAESHUTDOWN`: this end shut the direction down before.
const SHUT_DOWN: i32 = 10058;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Cancel every request of this process that waits on the socket's connection; a null `overlapped` selects all.
    fn CancelIoEx(handle: RawHandle, overlapped: *mut c_void) -> i32;
}

/// One direction of a connection.
#[derive(Debug, Default)]
struct Direction {
    /// Set once this end shut the direction down.
    ended: AtomicBool,
    /// How many calls may be waiting in the kernel for this direction.
    running: AtomicUsize,
}

/// Both directions of one end, shared by every handle of it.
#[derive(Debug, Default)]
pub(super) struct Ending {
    reading: Direction,
    writing: Direction,
}

/// One call that may wait; dropping it says that the call has returned.
struct Running<'a>(&'a Direction);

impl Drop for Running<'_> {
    /// Count the call as returned.
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether an error is the one a cancelled call returns.
fn interrupted(error: &io::Error) -> bool {
    error.raw_os_error() == Some(INTERRUPTED)
}

impl Direction {
    /// Run one call. It counts as running before it reads the mark, so a shutdown either is seen or sees the call.
    fn run<T>(&self, ended: impl FnOnce() -> io::Result<T>, call: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        self.running.fetch_add(1, Ordering::SeqCst);
        let running = Running(self);
        if self.ended.load(Ordering::SeqCst) {
            return ended();
        }
        let result = call();
        drop(running);
        result
    }
}

impl Ending {
    /// The direction a call waits in.
    fn direction(&self, writing: bool) -> &Direction {
        if writing { &self.writing } else { &self.reading }
    }

    /// Wait for one direction. One that this end shut down is ready, as on Unix, where the next transfer says why.
    pub(super) fn wait(&self, writing: bool, mut poll: impl FnMut() -> io::Result<bool>) -> io::Result<bool> {
        loop {
            match self.direction(writing).run(|| Ok(true), &mut poll) {
                Err(error) if interrupted(&error) => {}
                result => return result,
            }
        }
    }

    /// Take what has arrived. After this end shut its reading down that is the end of the stream, as on Unix.
    pub(super) fn receive(&self, mut call: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
        loop {
            match self.reading.run(|| Ok(0), &mut call) {
                Err(error) if interrupted(&error) => {}
                // The shutdown has happened, and its mark is not set yet.
                Err(error) if error.raw_os_error() == Some(SHUT_DOWN) => return Ok(0),
                result => return result,
            }
        }
    }

    /// Send once. A cancelled send is never repeated, because part of it may have gone out.
    pub(super) fn send(&self, call: impl FnOnce() -> io::Result<usize>) -> io::Result<usize> {
        let ended = || Err(io::Error::from_raw_os_error(SHUT_DOWN));
        match self.writing.run(ended, call) {
            Err(error) if interrupted(&error) && self.writing.ended.load(Ordering::SeqCst) => ended(),
            result => result,
        }
    }

    /// Mark the directions that `socket` has just shut down, and end every call that waits in them.
    pub(super) fn end(&self, socket: RawHandle, reading: bool, writing: bool) {
        for (direction, chosen) in [(&self.reading, reading), (&self.writing, writing)] {
            if chosen {
                direction.ended.store(true, Ordering::SeqCst);
            }
        }
        for (direction, chosen) in [(&self.reading, reading), (&self.writing, writing)] {
            while chosen && direction.running.load(Ordering::SeqCst) != 0 {
                // SAFETY: the caller keeps the socket open for this call, and a null pointer selects every request.
                unsafe { CancelIoEx(socket, std::ptr::null_mut()) };
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
