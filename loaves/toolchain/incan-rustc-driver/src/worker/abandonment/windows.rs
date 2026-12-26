//! The Windows side of the caller watch: sockets and `WSAPoll`, which takes no pipe.

use std::io;
use std::os::windows::io::RawSocket;

use incan_platform_clock::{LocalStream, stream_descriptor};

/// The caller's connection.
pub(super) type Caller = RawSocket;
/// The end whose closing wakes the observer.
pub(super) type Wake = LocalStream;
/// The end that the observer waits on.
pub(super) type Woken = LocalStream;

/// `POLLRDNORM`: bytes can be read.
const READABLE: i16 = 0x100;
/// `POLLHUP`: the other end closed or its process ended.
const HUNG_UP: i16 = 0x2;
/// `MSG_PEEK`: read without taking the bytes.
const PEEK: i32 = 0x2;

/// `WSAPOLLFD`: one socket, what is asked of it and what was found.
#[repr(C)]
struct PollSocket {
    socket: usize,
    asked: i16,
    found: i16,
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    /// Wait until one of the sockets has something to report; -1 waits without end.
    fn WSAPoll(sockets: *mut PollSocket, count: u32, milliseconds: i32) -> i32;
    /// Receive waiting bytes.
    fn recv(socket: usize, buffer: *mut u8, length: i32, flags: i32) -> i32;
}

/// Make two connected ends, both this process's own.
pub(super) fn wake_pair() -> io::Result<(Woken, Wake)> {
    LocalStream::pair()
}

/// Wait until the caller's side of the connection closes (true) or the watch ends and closes the wake end (false).
/// A caller whose process ended counts as closed, whatever it left unread. A caller sends nothing more while it waits;
/// bytes it sends anyway stay for the host, and the observer then waits on the wake end alone for 100 ms at a time, so
/// readable bytes do not keep this thread busy.
pub(super) fn caller_left(caller: Caller, woken: &Woken) -> bool {
    let (Ok(caller), Ok(wake)) = (usize::try_from(caller), usize::try_from(stream_descriptor(woken))) else {
        return false;
    };
    loop {
        let mut sockets = [readable(caller), readable(wake)];
        // SAFETY: the two entries are initialized. Their sockets are open for this call: the host keeps the caller's
        // connection open until the watch ends, and the observing thread owns the woken end.
        if unsafe { WSAPoll(sockets.as_mut_ptr(), 2, -1) } < 0 || sockets[1].found != 0 {
            return false;
        }
        if sockets[0].found & HUNG_UP != 0 {
            return true;
        }
        let mut byte = [0_u8; 1];
        // SAFETY: the buffer is one writable byte and the socket is the caller's open connection.
        if unsafe { recv(caller, byte.as_mut_ptr(), 1, PEEK) } == 0 {
            return true;
        }
        let mut wake_only = [readable(wake)];
        // SAFETY: the observing thread owns the woken end for the duration of this call.
        if unsafe { WSAPoll(wake_only.as_mut_ptr(), 1, 100) } > 0 {
            return false;
        }
    }
}

/// A poll entry that waits for `socket` to become readable or hang up.
fn readable(socket: usize) -> PollSocket {
    PollSocket {
        socket,
        asked: READABLE,
        found: 0,
    }
}
