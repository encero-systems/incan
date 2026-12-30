//! A bounded wait for input on sockets that ends when asked instead of at the next clock tick.
//!
//! `WSAPoll` ends its time at a tick, about every 16 milliseconds: a wait of 1 millisecond took 16, and one that began
//! just before a tick ended too early. So the time is kept by a high-resolution timer, which leaves the tick of the
//! system as it is, and each socket gets a receive of zero bytes, which ends when there is something to read or the
//! peer has hung up, and takes nothing. It only wakes the wait: what is ready is always asked of `WSAPoll`.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use super::{PollSocket, system_poll};
use crate::windows_sockets::{ConnectionLease, connection_lease};

/// `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`, which Windows knows since version 1803 of Windows 10.
const HIGH_RESOLUTION: u32 = 0x2;
/// `TIMER_MODIFY_STATE | SYNCHRONIZE`, and for an event `EVENT_MODIFY_STATE | SYNCHRONIZE`: to set it and wait for it.
const SET_AND_WAIT: u32 = 0x10_0002;
/// `CREATE_EVENT_MANUAL_RESET`, which an overlapped request asks of its event.
const STAYS_SET: u32 = 0x1;
/// `MAXIMUM_WAIT_OBJECTS` without the timer: the most sockets that one wait can watch.
const MOST_SOCKETS: usize = 63;
/// A wait without a bound.
const FOREVER: u32 = u32::MAX;
/// `WAIT_FAILED`.
const WAIT_FAILED: u32 = u32::MAX;
/// `WSA_IO_PENDING`: the receive goes on.
const PENDING: i32 = 997;
/// `OVERLAPPED`: where the system reports how a receive ended. It must stay in place until then.
#[repr(C)]
struct Request {
    internal: usize,
    internal_high: usize,
    offset: u64,
    event: RawHandle,
}

/// `WSABUF`.
#[repr(C)]
struct Buffer {
    size: u32,
    data: *mut u8,
}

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
    /// Create an unnamed event.
    fn CreateEventExW(attributes: *const c_void, name: *const u16, flags: u32, access: u32) -> RawHandle;
    /// Wait until one of the objects is signaled.
    fn WaitForMultipleObjects(count: u32, objects: *const RawHandle, all: i32, milliseconds: u32) -> u32;
    /// End the request on `file` that reports to `request`.
    fn CancelIoEx(file: RawHandle, request: *mut c_void) -> i32;
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    /// Receive into the buffers, and go on after the call where nothing has arrived yet.
    fn WSARecv(
        socket: usize,
        buffers: *const Buffer,
        count: u32,
        received: *mut u32,
        flags: *mut u32,
        request: *mut Request,
        completion: *const c_void,
    ) -> i32;
    /// Tell how a request ended, after waiting for that when `wait` is not 0.
    fn WSAGetOverlappedResult(
        socket: usize,
        request: *mut Request,
        transferred: *mut u32,
        wait: i32,
        flags: *mut u32,
    ) -> i32;
}

/// Take the handle that a call returned, or its error.
fn made(handle: RawHandle) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// A started receive of zero bytes. Dropping it ends it and waits for its end, so the system never writes to a request
/// that is gone.
struct Receive {
    _connection: ConnectionLease,
    submitted: bool,
    socket: usize,
    request: Box<Request>,
    event: OwnedHandle,
}

impl Receive {
    /// Start a receive on `socket`. An error means that this socket cannot be watched so: it is no connection of the
    /// Platform, or this process shut it down for reading. On a socket of other code the receive could take a message,
    /// or wait for input inside the call, past every bound.
    fn start(socket: usize) -> io::Result<Self> {
        let connection = connection_lease(socket).ok_or(io::ErrorKind::Unsupported)?;
        // SAFETY: null attributes and a null name select the defaults.
        let event = made(unsafe { CreateEventExW(null(), null(), STAYS_SET, SET_AND_WAIT) })?;
        let mut started = Self {
            _connection: connection,
            submitted: false,
            socket,
            request: Box::new(Request {
                internal: 0,
                internal_high: 0,
                offset: 0,
                // With the lowest bit set no completion port that the socket belongs to hears of this receive.
                event: event.as_raw_handle().map_addr(|handle| handle | 1),
            }),
            event,
        };
        let nothing = Buffer {
            size: 0,
            data: null_mut(),
        };
        let mut flags = 0;
        // SAFETY: the request stays in its box until the receive has ended, which `drop` waits for; the other places
        // are read and written during the call only.
        let failed = unsafe {
            WSARecv(
                socket,
                &raw const nothing,
                1,
                null_mut(),
                &raw mut flags,
                &raw mut *started.request,
                null(),
            )
        };
        if failed != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(PENDING) {
                return Err(error);
            }
        }
        started.submitted = true;
        Ok(started)
    }
}

impl Drop for Receive {
    /// Join only a submitted receive, retaining its socket until the system has stopped using the request storage.
    fn drop(&mut self) {
        if !self.submitted {
            return;
        }
        let request = &raw mut *self.request;
        let (mut transferred, mut flags) = (0, 0);
        // SAFETY: the request is this receive's own. One that has ended already is not found, which changes nothing.
        unsafe { CancelIoEx(std::ptr::with_exposed_provenance_mut(self.socket), request.cast()) };
        // SAFETY: as above, and the places live for the call. A canceled receive ends at once.
        unsafe { WSAGetOverlappedResult(self.socket, request, &raw mut transferred, 1, &raw mut flags) };
    }
}

/// Wait until one of the sockets has input or `bound` has passed; whether one has.
///
/// Where the time cannot be kept exactly, `WSAPoll` waits for what is left of it, up to its tick: for a list with a
/// socket that [`Receive::start`] refuses or with more than 63 sockets, and where Windows has no such timer.
pub(super) fn input_within(polled: &mut [PollSocket], bound: Duration) -> io::Result<bool> {
    let started = Instant::now();
    loop {
        if system_poll(polled, 0)? {
            return Ok(true);
        }
        let rest = bound.saturating_sub(started.elapsed());
        if rest.is_zero() {
            return Ok(false);
        }
        if watch(polled, rest).is_err() {
            let rest = bound.saturating_sub(started.elapsed()).as_nanos().div_ceil(1_000_000);
            return system_poll(polled, i64::try_from(rest).unwrap_or(i64::MAX));
        }
        // Another thread may have read what ended a receive, or have ended the receive itself; then the wait goes on.
    }
}

/// Return once one of the sockets may have input or `rest` has passed. No receive outlives the call.
fn watch(polled: &[PollSocket], rest: Duration) -> io::Result<()> {
    if polled.len() > MOST_SOCKETS {
        return Err(io::Error::from(io::ErrorKind::Unsupported));
    }
    // SAFETY: null attributes and a null name select the defaults.
    let timer = made(unsafe { CreateWaitableTimerExW(null(), null(), HIGH_RESOLUTION, SET_AND_WAIT) })?;
    // Rounded up, so that no wait ends early.
    let due = -i64::try_from(rest.as_nanos().div_ceil(100)).unwrap_or(i64::MAX);
    // SAFETY: the timer is open and the time lives for the call; there is no completion routine.
    if unsafe { SetWaitableTimer(timer.as_raw_handle(), &raw const due, 0, null(), null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let receives = polled
        .iter()
        .map(|socket| Receive::start(socket.socket))
        .collect::<io::Result<Vec<_>>>()?;
    let objects: Vec<RawHandle> = receives
        .iter()
        .map(|receive| receive.event.as_raw_handle())
        .chain([timer.as_raw_handle()])
        .collect();
    let count = u32::try_from(objects.len()).map_err(io::Error::other)?;
    // SAFETY: every object is open.
    if unsafe { WaitForMultipleObjects(count, objects.as_ptr(), 0, FOREVER) } == WAIT_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
