//! A bounded wait on sockets that ends when asked instead of at the next clock tick.
//!
//! `WSAPoll` ends its time at a tick, about every 16 milliseconds: a wait of 1 millisecond took 16, and one that began
//! just before a tick ended too early. So the time is kept by a high-resolution timer, which leaves the tick of the
//! system as it is, and the sockets are watched by the request that `WSAPoll` makes itself, `IOCTL_AFD_POLL`, here
//! without a time. Microsoft does not document that request; the async runtime (through `mio`) waits on every socket
//! with it. It only wakes the wait: what is ready is always asked of `WSAPoll`.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::null;
use std::time::{Duration, Instant};

use super::{INTERRUPTED, PollSocket, system_poll};

/// `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`, which Windows knows since version 1803 of Windows 10.
const HIGH_RESOLUTION: u32 = 0x2;
/// `TIMER_MODIFY_STATE | SYNCHRONIZE`: the rights to set the timer and to wait for it.
const SET_AND_WAIT: u32 = 0x10_0002;
/// `EVENT_MODIFY_STATE | SYNCHRONIZE`: the rights with which the system signals the event and this wait reads it.
const SIGNAL_AND_WAIT: u32 = 0x10_0002;
/// `IOCTL_AFD_POLL`: end when one of the named sockets has one of the named events.
const WATCH_SOCKETS: u32 = 0x0001_2024;
/// Input, urgent input, the peer's orderly and abrupt end, the closing of the socket here, a caller to accept and a
/// failed connection.
const INPUT_EVENTS: u32 = 0x1 | 0x2 | 0x8 | 0x10 | 0x20 | 0x80 | 0x100;
/// Room for output, an abrupt end, the closing of the socket here and a failed connection.
const OUTPUT_EVENTS: u32 = 0x4 | 0x10 | 0x20 | 0x100;
/// `STATUS_PENDING`: the request goes on.
const PENDING: i32 = 0x103;
/// `STATUS_CANCELLED`: another thread ended every request on the socket.
const CANCELED: i32 = 0xC000_0120_u32.cast_signed();
/// A wait without a bound.
const FOREVER: u32 = u32::MAX;

/// `AFD_POLL_HANDLE_INFO`: a socket, the events to watch it for, and what was found.
#[repr(C)]
#[derive(Clone, Copy)]
struct Watched {
    socket: usize,
    events: u32,
    status: i32,
}

/// `AFD_POLL_INFO` without its list: the longest time, the count of sockets and whether other watches end.
#[repr(C)]
struct WatchHead {
    longest: i64,
    count: u32,
    exclusive: u32,
}

/// `IO_STATUS_BLOCK`: how a request ended. The status is [`PENDING`] until then.
#[repr(C)]
struct Outcome {
    status: i32,
    bytes: usize,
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
    /// Create an unnamed event that one wait resets.
    fn CreateEventExW(attributes: *const c_void, name: *const u16, flags: u32, access: u32) -> RawHandle;
    /// Wait until one of the objects is signaled; the result is its place in the list.
    fn WaitForMultipleObjects(count: u32, objects: *const RawHandle, all: i32, milliseconds: u32) -> u32;
    /// Wait until the object is signaled.
    fn WaitForSingleObject(object: RawHandle, milliseconds: u32) -> u32;
    /// End the request on `file` that reports to `request`.
    fn CancelIoEx(file: RawHandle, request: *mut c_void) -> i32;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    /// Send a request to the driver behind `file`; the result is a status, negative on failure.
    fn NtDeviceIoControlFile(
        file: RawHandle,
        event: RawHandle,
        completion: *const c_void,
        context: *const c_void,
        outcome: *mut Outcome,
        code: u32,
        input: *const c_void,
        input_size: u32,
        output: *mut c_void,
        output_size: u32,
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

/// Wait until one of the sockets is ready or `bound` has passed; whether one is ready.
///
/// A wait that another thread ends together with every request on the first socket is `WSAEINTR`, as `WSAPoll` has it.
/// Where the system refuses the timer or the watch, the rest of the time is left to `WSAPoll` and its tick.
pub(super) fn poll_for(polled: &mut [PollSocket], bound: Duration) -> io::Result<bool> {
    let started = Instant::now();
    if system_poll(polled, 0)? {
        return Ok(true);
    }
    let watched = watch(polled, bound.saturating_sub(started.elapsed()));
    if system_poll(polled, 0)? {
        return Ok(true);
    }
    if matches!(watched, Ok(CANCELED)) {
        return Err(io::Error::from_raw_os_error(INTERRUPTED));
    }
    // Time is left only where nothing was watched, or where a watch ended for an event that `WSAPoll` does not report.
    let rest = bound.saturating_sub(started.elapsed()).as_nanos().div_ceil(1_000_000);
    if rest == 0 {
        return Ok(false);
    }
    system_poll(polled, i64::try_from(rest).unwrap_or(i64::MAX))
}

/// Watch the sockets until one has an event or `rest` has passed, and return the status the watch ended with.
fn watch(polled: &[PollSocket], rest: Duration) -> io::Result<i32> {
    // ---- The request: a head and one record for each socket ----
    let head = size_of::<WatchHead>();
    let bytes = head + size_of_val(polled) / size_of::<PollSocket>() * size_of::<Watched>();
    let size = u32::try_from(bytes).map_err(io::Error::other)?;
    let mut request = vec![0_u64; bytes.div_ceil(size_of::<u64>())];
    let start = request.as_mut_ptr();
    // SAFETY: the buffer has room for the head and one record per socket and the alignment of both, 8 bytes.
    unsafe {
        start.cast::<WatchHead>().write(WatchHead {
            longest: i64::MAX,
            count: u32::try_from(polled.len()).map_err(io::Error::other)?,
            exclusive: 0,
        });
        let list = start.byte_add(head).cast::<Watched>();
        for (place, socket) in polled.iter().enumerate() {
            let events = if socket.events == super::POLL_WRITABLE {
                OUTPUT_EVENTS
            } else {
                INPUT_EVENTS
            };
            list.add(place).write(Watched {
                socket: socket.socket,
                events,
                status: 0,
            });
        }
    }
    let Some(first) = polled.first() else {
        return Err(io::Error::other("no socket to watch"));
    };
    let device = std::ptr::with_exposed_provenance_mut::<c_void>(first.socket);

    // ---- The timer and the event ----
    // SAFETY: null attributes and a null name select the defaults.
    let timer = made(unsafe { CreateWaitableTimerExW(null(), null(), HIGH_RESOLUTION, SET_AND_WAIT) })?;
    // SAFETY: as above.
    let event = made(unsafe { CreateEventExW(null(), null(), 0, SIGNAL_AND_WAIT) })?;
    // Rounded up, so that no wait ends early.
    let due = -i64::try_from(rest.as_nanos().div_ceil(100)).unwrap_or(i64::MAX);
    // SAFETY: the timer is open and the time lives for the call; there is no completion routine.
    if unsafe { SetWaitableTimer(timer.as_raw_handle(), &raw const due, 0, null(), null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }

    // ---- The wait for either ----
    let mut outcome = Outcome {
        status: PENDING,
        bytes: 0,
    };
    // SAFETY: the buffer and the outcome live until this function returns, which it does only once the request ended.
    let sent = unsafe {
        NtDeviceIoControlFile(
            device,
            event.as_raw_handle(),
            null(),
            null(),
            &raw mut outcome,
            WATCH_SOCKETS,
            start.cast(),
            size,
            start.cast(),
            size,
        )
    };
    if sent != PENDING {
        return if sent < 0 {
            Err(io::Error::other(format!(
                "the system watches no sockets: status {sent:#x}"
            )))
        } else {
            Ok(sent)
        };
    }
    let objects = [event.as_raw_handle(), timer.as_raw_handle()];
    // SAFETY: both objects are open.
    let woken = unsafe { WaitForMultipleObjects(2, objects.as_ptr(), 0, FOREVER) };
    if woken != 0 {
        // SAFETY: the request reports to this outcome. One that ended meanwhile is not found, and its event is set.
        unsafe { CancelIoEx(device, (&raw mut outcome).cast()) };
    }
    loop {
        // SAFETY: the outcome is live; the system may write it, so each turn reads it anew.
        let status = unsafe { (&raw const outcome.status).read_volatile() };
        if status != PENDING {
            // An end that this wait asked for itself is the end of its time.
            return Ok(if woken == 0 { status } else { 0 });
        }
        // Until the request has ended the system may write to the buffer and the outcome, so neither is given back.
        // SAFETY: the event is open, and the system sets it when the request ends.
        unsafe { WaitForSingleObject(objects[0], 1_000) };
    }
}
