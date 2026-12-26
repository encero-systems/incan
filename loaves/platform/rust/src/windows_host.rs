//! Windows process and socket operations that require the unsafe OS interface forbidden by RFC 005.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

mod readable_wait;

/// Create a process whose first thread waits to be resumed.
const CREATE_SUSPENDED: u32 = 0x4;
/// `JobObjectExtendedLimitInformation`: the kind of information that [`JobLimits`] is.
const JOB_EXTENDED_LIMITS: i32 = 9;
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
const JOB_KILL_ON_CLOSE: u32 = 0x2000;
/// Select the threads of every process for a system-wide snapshot, which has no narrower choice.
const SNAPSHOT_THREADS: u32 = 0x4;
/// `PSS_CAPTURE_THREADS`: select the threads of one process for a snapshot of it.
const CAPTURE_THREADS: u32 = 0x80;
/// `PSS_WALK_THREADS`: read the threads of a process snapshot.
const WALK_THREADS: i32 = 3;
/// The right to resume a thread.
const THREAD_SUSPEND_RESUME: u32 = 0x2;
/// `POLLRDNORM | POLLRDBAND`: what `POLLIN` means to `WSAPoll`.
const POLL_READABLE: i16 = 0x300;
/// The error for a right a handle lacks, and for ending a process that is already ending.
const ERROR_ACCESS_DENIED: i32 = 5;
/// `POLLWRNORM`: what `POLLOUT` means to `WSAPoll`.
const POLL_WRITABLE: i16 = 0x10;
/// `WSAEINTR`: another thread ended every request on the socket.
const INTERRUPTED: i32 = 10004;
/// Winsock 2.2, the version every supported Windows has.
const WINSOCK_VERSION: u16 = 0x202;

/// The exit code an owner's kill gives each process it ends. It is an error code of the range Windows reserves for
/// applications, so neither the system nor an ordinary program returns it.
pub(crate) const KILL_EXIT_CODE: i32 = 0xE049_4E43_u32.cast_signed();

/// `THREADENTRY32`: one thread of a snapshot.
#[repr(C)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    thread: u32,
    process: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

/// `PSS_THREAD_ENTRY`: one thread of a process snapshot. The call refuses a buffer of any other size.
#[repr(C)]
#[derive(Default)]
struct CapturedThread {
    exit_status: u32,
    environment_block: usize,
    process: u32,
    thread: u32,
    affinity: usize,
    priority: i32,
    base_priority: i32,
    last_call_argument: usize,
    last_call: u16,
    /// The creation, exit, kernel and user times, each as its low and high half.
    times: [u32; 8],
    start_address: usize,
    capture_time: [u32; 2],
    flags: u32,
    suspend_count: u16,
    context_size: u16,
    context: usize,
}

/// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`: what a job limits, as its flags say.
#[repr(C)]
#[derive(Default)]
struct JobLimits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    working_sets: [usize; 2],
    active_processes: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
    transfers: [u64; 6],
    memory: [usize; 4],
}

/// `WSAPOLLFD`: one socket to wait on.
#[repr(C)]
struct PollSocket {
    socket: usize,
    events: i16,
    returned: i16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Create an unnamed Job Object that the started child and its descendants will belong to.
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
    /// Put a started, still suspended child into its job.
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    /// Set the job's limits, here that closing its last handle ends every process in it.
    fn SetInformationJobObject(job: RawHandle, class: i32, information: *const c_void, size: u32) -> i32;
    /// Name this process, for the calls that read or change its own state.
    fn GetCurrentProcess() -> RawHandle;
    /// End one process with an exit code.
    fn TerminateProcess(process: RawHandle, exit_code: u32) -> i32;
    /// End every process in a job with one exit code.
    fn TerminateJobObject(job: RawHandle, exit_code: u32) -> i32;
    /// Take a snapshot of one process, here of its threads; the result is an error code.
    fn PssCaptureSnapshot(process: RawHandle, flags: u32, context_flags: u32, snapshot: *mut RawHandle) -> u32;
    /// Release a snapshot that `process` holds; the result is an error code.
    fn PssFreeSnapshot(process: RawHandle, snapshot: RawHandle) -> u32;
    /// Create the position from which a snapshot is read, with the default allocator; the result is an error code.
    fn PssWalkMarkerCreate(allocator: *const c_void, marker: *mut RawHandle) -> u32;
    /// Release a reading position; the result is an error code.
    fn PssWalkMarkerFree(marker: RawHandle) -> u32;
    /// Read the next record of a snapshot and move the position on; the result is an error code.
    fn PssWalkSnapshot(snapshot: RawHandle, kind: i32, marker: RawHandle, record: *mut c_void, size: u32) -> u32;
    /// Take a snapshot of the threads of every process, for a child whose own snapshot is refused.
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> RawHandle;
    /// Read the first thread of a snapshot.
    fn Thread32First(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
    /// Read the next thread of a snapshot.
    fn Thread32Next(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
    /// Open the started child's first thread so that it can be resumed.
    fn OpenThread(access: u32, inherit: i32, thread: u32) -> RawHandle;
    /// Let a thread that was created suspended run.
    fn ResumeThread(thread: RawHandle) -> u32;
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    /// Start this process's use of Windows sockets, once, before the first poll.
    fn WSAStartup(version: u16, data: *mut c_void) -> i32;
    /// Wait until one of the given sockets can be read or written, or the timeout passes.
    fn WSAPoll(sockets: *mut PollSocket, count: u32, timeout: i32) -> i32;
}

/// A Job Object: every process started in it stays in it, and its handle ends them all.
#[derive(Debug)]
pub(crate) struct Job(OwnedHandle);

impl Job {
    /// Create an empty, unnamed job that only this handle reaches.
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: null attributes and a null name select the defaults.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call returned a new handle that nothing else owns.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(job) }))
    }

    /// Let the system end every process in the job when the last handle to it closes, also because its holder ended.
    pub(crate) fn end_with_its_handle(&self) -> io::Result<()> {
        // All limits but this one stay unset, and zero means unset.
        let limits = JobLimits {
            flags: JOB_KILL_ON_CLOSE,
            ..JobLimits::default()
        };
        let size = u32::try_from(size_of::<JobLimits>()).map_err(io::Error::other)?;
        // SAFETY: the job handle is owned and open, and `limits` is a whole record of the size given.
        let set = unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JOB_EXTENDED_LIMITS,
                (&raw const limits).cast(),
                size,
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Put the calling process in the job, and with it everything it starts from now on.
    pub(crate) fn hold_this_process(&self) -> io::Result<()> {
        // SAFETY: the job handle is owned and open, and the other names this process without being a real handle.
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), GetCurrentProcess()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// End every process in the job with [`KILL_EXIT_CODE`]; a job with no process left is not an error.
    pub(crate) fn kill(&self) -> io::Result<()> {
        // SAFETY: the job handle is owned and open.
        if unsafe { TerminateJobObject(self.0.as_raw_handle(), KILL_EXIT_CODE.cast_unsigned()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// End one child with [`KILL_EXIT_CODE`]; a child that has already ended is not an error.
pub(crate) fn kill_child(child: &Child) -> io::Result<()> {
    // SAFETY: the child's process handle is owned and open.
    if unsafe { TerminateProcess(child.as_raw_handle(), KILL_EXIT_CODE.cast_unsigned()) } == 0 {
        let error = io::Error::last_os_error();
        // The handle of a started child carries every right, so a denied kill means the child is ending or has ended.
        if error.raw_os_error() != Some(ERROR_ACCESS_DENIED) {
            return Err(error);
        }
    }
    Ok(())
}

/// Start `command` inside a new job. The child is created suspended and resumed once the job holds it, so nothing it
/// starts can miss the job. A child that cannot enter the job or resume is ended before the error returns. With
/// `window` it uses this process's console, or a new shown one when this process has none; without, a hidden one.
pub(crate) fn spawn_in_job(command: &mut Command, window: bool) -> io::Result<(Child, Job)> {
    let job = Job::new()?;
    let hidden = if window { 0 } else { crate::process_group::NO_WINDOW };
    let spawned = command.creation_flags(CREATE_SUSPENDED | hidden).spawn();
    // A later plain start of the same command must not create a child that nobody resumes.
    command.creation_flags(0);
    let mut child = spawned?;
    // SAFETY: both handles are owned and open for the call.
    let assigned = unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) };
    let entered = if assigned == 0 {
        Err(io::Error::last_os_error())
    } else {
        resume(&child)
    };
    if let Err(error) = entered {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok((child, job))
}

/// Resume the first thread of `child`, which was created suspended and has run nothing.
///
/// The child's own threads are listed, which takes a fraction of a millisecond. Only where that is refused are the
/// threads of every process listed, which takes longer than the start itself.
fn resume(child: &Child) -> io::Result<()> {
    let first = first_captured_thread(child.as_raw_handle()).or_else(|_| first_listed_thread(child.id()))?;
    // SAFETY: the call takes plain integers.
    let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, first) };
    if thread.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
    // SAFETY: the thread handle is owned and carries the resume right.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Turn the error code that a process snapshot call returns into a result.
fn snapshot_result(code: u32) -> io::Result<()> {
    if code == 0 {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(code.cast_signed()))
}

/// A snapshot of one process's threads, released when dropped.
struct ThreadCapture(RawHandle);

impl Drop for ThreadCapture {
    /// Release the snapshot, which belongs to this process and not to the one it shows.
    fn drop(&mut self) {
        // SAFETY: this process captured the snapshot and releases it once.
        unsafe { PssFreeSnapshot(GetCurrentProcess(), self.0) };
    }
}

/// A position in a snapshot, released when dropped.
struct CapturePosition(RawHandle);

impl Drop for CapturePosition {
    /// Release the position; the snapshot it read is unaffected.
    fn drop(&mut self) {
        // SAFETY: the position was created by this process and is released once.
        unsafe { PssWalkMarkerFree(self.0) };
    }
}

/// The id of the first thread of `process`, read from a snapshot of that process alone.
fn first_captured_thread(process: RawHandle) -> io::Result<u32> {
    let mut snapshot = std::ptr::null_mut();
    // SAFETY: `snapshot` is writable for the call; an invalid process handle is refused with an error code.
    snapshot_result(unsafe { PssCaptureSnapshot(process, CAPTURE_THREADS, 0, &raw mut snapshot) })?;
    let snapshot = ThreadCapture(snapshot);
    let mut position = std::ptr::null_mut();
    // SAFETY: a null allocator selects the default one, and `position` is writable for the call.
    snapshot_result(unsafe { PssWalkMarkerCreate(std::ptr::null(), &raw mut position) })?;
    let position = CapturePosition(position);
    let mut entry = CapturedThread::default();
    let size = u32::try_from(size_of::<CapturedThread>()).map_err(io::Error::other)?;
    // SAFETY: the snapshot and the position are open, and `entry` is a whole writable record of the size given.
    snapshot_result(unsafe { PssWalkSnapshot(snapshot.0, WALK_THREADS, position.0, (&raw mut entry).cast(), size) })?;
    Ok(entry.thread)
}

/// The id of the first thread of the process `process`, found among the threads of every process.
fn first_listed_thread(process: u32) -> io::Result<u32> {
    // SAFETY: the call takes plain integers.
    let snapshot = unsafe { CreateToolhelp32Snapshot(SNAPSHOT_THREADS, 0) };
    if snapshot.addr() == usize::MAX {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = ThreadEntry {
        size: u32::try_from(size_of::<ThreadEntry>()).map_err(io::Error::other)?,
        usage: 0,
        thread: 0,
        process: 0,
        base_priority: 0,
        delta_priority: 0,
        flags: 0,
    };
    // SAFETY: the snapshot is open and `entry` states its own size, as the call requires.
    let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &raw mut entry) };
    while found != 0 {
        if entry.process == process {
            return Ok(entry.thread);
        }
        // SAFETY: as for the first entry.
        found = unsafe { Thread32Next(snapshot.as_raw_handle(), &raw mut entry) };
    }
    Err(io::Error::other(format!("process {process} has no thread to resume")))
}

/// Start a command. Windows has no signal mask a child could inherit, so a plain start gives what the Unix function of
/// this name promises.
pub fn spawn_unmasked(command: &mut Command) -> io::Result<Child> {
    command.spawn()
}

/// The value [`read_nofile`] reports for an unlimited count.
pub const NOFILE_UNLIMITED: u64 = u64::MAX;

/// Report no open-file limit: Windows bounds a process's handles only by memory, and Rust's files, pipes and sockets
/// are handles.
pub fn read_nofile() -> io::Result<(u64, u64)> {
    Ok((NOFILE_UNLIMITED, NOFILE_UNLIMITED))
}

/// Refuse to set an open-file limit, because Windows has none to set.
pub fn set_nofile(_soft: u64, _hard: u64) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows has no open-file limit to set",
    ))
}

/// Wait until one of the sockets `descriptors` can be read without blocking, has hung up or failed, or `timeout_ms`
/// passes; a negative timeout waits without bound. Whether one did. A negative descriptor is ignored, as a closed
/// connection's is. Nothing is read or consumed. The descriptors are socket handles: `WSAPoll` waits on nothing else.
/// A connection that this process itself shuts down does not end the wait, as it ends that of `wait_socket`. The time
/// ends within about a millisecond, never early, where the list holds at most 63 sockets and all of them are
/// connections of the Platform. With a listener or a socket of other code in it the time ends at a clock tick, some
/// milliseconds early or late.
pub fn wait_readable(descriptors: &[i64], timeout_ms: i64) -> io::Result<bool> {
    start_winsock()?;
    // `WSAPoll` reports an ignored entry as an invalid one, so closed descriptors are left out.
    let mut polled = descriptors
        .iter()
        .filter_map(|&descriptor| usize::try_from(descriptor).ok())
        .map(|socket| PollSocket {
            socket,
            events: POLL_READABLE,
            returned: 0,
        })
        .collect::<Vec<_>>();
    if polled.is_empty() {
        // `WSAPoll` refuses an empty list; with nothing to wait on only the time passes.
        let Ok(milliseconds) = u64::try_from(timeout_ms) else {
            loop {
                std::thread::park();
            }
        };
        std::thread::sleep(Duration::from_millis(milliseconds));
        return Ok(false);
    }
    let started = Instant::now();
    loop {
        let passed = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let rest = if timeout_ms < 0 {
            -1
        } else {
            timeout_ms.saturating_sub(passed).max(0)
        };
        let found = match u64::try_from(rest) {
            Ok(milliseconds @ 1..) => readable_wait::input_within(&mut polled, Duration::from_millis(milliseconds)),
            _ => system_poll(&mut polled, rest),
        };
        match found {
            // Another thread ended what this process had waiting on a socket, to shut one direction down.
            Err(error) if error.raw_os_error() == Some(INTERRUPTED) => {}
            result => return result,
        }
    }
}

/// Wait on one socket until it can be read or written, has hung up or failed, or `timeout_ms` passes,
/// which ends at a clock tick, some milliseconds early or late.
pub(crate) fn poll_socket(socket: usize, writing: bool, timeout_ms: i64) -> io::Result<bool> {
    let events = if writing { POLL_WRITABLE } else { POLL_READABLE };
    system_poll(
        &mut [PollSocket {
            socket,
            events,
            returned: 0,
        }],
        timeout_ms,
    )
}

/// Ask `WSAPoll` about the sockets of `polled`, which names at least one. A negative timeout waits without bound, and
/// another one ends at a tick of the system's clock, some milliseconds early or late.
fn system_poll(polled: &mut [PollSocket], timeout_ms: i64) -> io::Result<bool> {
    let timeout = i32::try_from(timeout_ms.max(-1)).unwrap_or(i32::MAX);
    let count = u32::try_from(polled.len()).map_err(|_| io::Error::other("too many sockets to wait on"))?;
    // SAFETY: `polled` holds `count` initialized records that live for the call; it writes only their `returned`.
    let ready = unsafe { WSAPoll(polled.as_mut_ptr(), count, timeout) };
    if ready < 0 {
        // Winsock keeps its error where the last operating system error is read.
        return Err(io::Error::last_os_error());
    }
    Ok(ready > 0)
}

/// Start Winsock once for this process. A socket may come from code that started it already; starts are counted.
pub(crate) fn start_winsock() -> io::Result<()> {
    static STARTED: OnceLock<i32> = OnceLock::new();
    let code = *STARTED.get_or_init(|| {
        // `WSADATA` takes 408 bytes on 64-bit Windows, with pointer alignment.
        let mut data = [0_u64; 64];
        // SAFETY: the buffer is larger and at least as aligned as the record the call writes.
        unsafe { WSAStartup(WINSOCK_VERSION, data.as_mut_ptr().cast()) }
    });
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CREATE_SUSPENDED, GetCurrentProcess, NOFILE_UNLIMITED, first_captured_thread, first_listed_thread, read_nofile,
        resume, set_nofile, spawn_in_job, wait_readable,
    };
    use crate::windows_sockets::connect_without_overlap;
    use crate::{LocalListener, LocalStream, stream_descriptor};
    use std::io::{self, Read, Write};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// Windows has no open-file limit: both limits read as equal and unlimited, and none can be set.
    #[test]
    fn there_is_no_open_file_limit() -> io::Result<()> {
        assert_eq!(read_nofile()?, (NOFILE_UNLIMITED, NOFILE_UNLIMITED));
        assert_eq!(
            set_nofile(1, 1).map_err(|error| error.kind()),
            Err(io::ErrorKind::Unsupported)
        );
        Ok(())
    }

    /// A command that started in a job starts normally afterwards: its child runs without being resumed.
    #[test]
    fn a_command_can_start_plainly_after_a_job() -> io::Result<()> {
        let mut command = Command::new("cmd");
        command.args(["/d", "/c", "exit 0"]);
        assert!(spawn_in_job(&mut command, true)?.0.wait()?.success());
        assert!(command.spawn()?.wait()?.success());
        Ok(())
    }

    /// The child's own thread list and the system's name the same thread of a suspended child, and resuming the child
    /// lets it run to its end.
    #[test]
    fn a_suspended_child_is_resumed_by_its_own_thread() -> io::Result<()> {
        let mut command = Command::new("cmd");
        command.args(["/d", "/c", "exit 7"]).creation_flags(CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        let captured = first_captured_thread(child.as_raw_handle());
        let listed = first_listed_thread(child.id());
        let still_suspended = child.try_wait()?.is_none();
        if let Err(error) = resume(&child) {
            child.kill()?;
            return Err(error);
        }
        assert_eq!(child.wait()?.code(), Some(7));
        assert!(still_suspended);
        assert_eq!(captured?, listed?);
        Ok(())
    }

    /// In a process with several threads both lists begin with the same one, so a child that another program gave a
    /// thread before it was resumed is treated alike by either.
    #[test]
    fn both_thread_lists_begin_with_the_same_thread() -> io::Result<()> {
        std::thread::scope(|threads| {
            // Every added thread waits until its sender is dropped, also when an assertion fails.
            let mut holders = Vec::new();
            for _ in 0..4 {
                let (holder, held) = mpsc::channel::<()>();
                threads.spawn(move || held.recv());
                holders.push(holder);
            }
            // SAFETY: the call only names this process, and that name is valid while the process runs.
            let captured = first_captured_thread(unsafe { GetCurrentProcess() })?;
            assert_eq!(captured, first_listed_thread(std::process::id())?);
            Ok(())
        })
    }

    /// A process whose own snapshot is refused has an error to fall back on, not a wrong thread.
    #[test]
    fn a_refused_snapshot_is_an_error() {
        assert!(first_captured_thread(std::ptr::null_mut()).is_err());
    }

    /// A wait passes over a descriptor that is negative, takes nothing from the one it reports, ends for a peer that is
    /// gone, and is bounded only by a time that is not negative.
    #[test]
    fn a_wait_reports_input_and_a_hang_up() -> io::Result<()> {
        let (mut near, far) = LocalStream::pair()?;
        let waited = [-1, stream_descriptor(&far), -7];
        assert!(!wait_readable(&waited, 0)?);
        std::thread::scope(|threads| {
            let writer = threads.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                near.write_all(b"ab")
            });
            assert!(wait_readable(&waited, -1)?);
            writer.join().map_err(|_| io::Error::other("the writer panicked"))?
        })?;
        assert!(wait_readable(&waited, 0)?, "the wait took the input");
        let mut read = [0; 2];
        (&far).read_exact(&mut read)?;
        assert_eq!((&read, wait_readable(&waited, 0)?), (b"ab", false));
        drop(near);
        assert!(wait_readable(&waited, 5_000)?);
        Ok(())
    }

    /// A wait on nothing lasts its whole time.
    #[test]
    fn a_wait_on_nothing_lasts_its_time() -> io::Result<()> {
        for none in [&[][..], &[-1]] {
            let started = Instant::now();
            assert!(!wait_readable(none, 60)?);
            assert!(started.elapsed() >= Duration::from_millis(60));
        }
        Ok(())
    }

    /// A wait on a silent socket ends when its time has passed: never earlier, and not at the next clock tick, which is
    /// up to 16 milliseconds away.
    #[test]
    fn a_wait_ends_when_its_time_has_passed() -> io::Result<()> {
        let (near, _far) = LocalStream::pair()?;
        let read = stream_descriptor(&near);
        for bound in [1, 5, 20] {
            let mut lasted = Vec::new();
            for _ in 0..20 {
                let started = Instant::now();
                assert!(!wait_readable(&[read], bound)?);
                lasted.push(started.elapsed());
            }
            lasted.sort();
            let asked = Duration::from_millis(bound.unsigned_abs());
            assert!(lasted[0] >= asked, "{bound} ms ended after {:?}", lasted[0]);
            // The middle one, since a busy computer can hold up any single wait.
            assert!(
                lasted[10] < asked + Duration::from_millis(5),
                "{bound} ms took {:?}",
                lasted[10]
            );
        }
        Ok(())
    }

    /// Of several sockets the one with input ends the wait at once, wherever it stands in the list.
    #[test]
    fn any_of_the_sockets_ends_a_wait() -> io::Result<()> {
        let pairs = (0..5).map(|_| LocalStream::pair()).collect::<io::Result<Vec<_>>>()?;
        let waited: Vec<i64> = pairs.iter().map(|(near, _)| stream_descriptor(near)).collect();
        for (near, far) in &pairs {
            std::thread::scope(|threads| {
                let writer = threads.spawn(|| {
                    std::thread::sleep(Duration::from_millis(30));
                    (&*far).write_all(b"a").map(|()| Instant::now())
                });
                assert!(wait_readable(&waited, 10_000)?);
                let woken = Instant::now();
                let written = writer.join().map_err(|_| io::Error::other("the writer panicked"))??;
                assert!(woken.saturating_duration_since(written) < Duration::from_secs(1));
                Ok::<(), io::Error>(())
            })?;
            (&*near).read_exact(&mut [0; 1])?;
        }
        Ok(())
    }

    /// Shutting down one direction of a socket in another thread neither ends nor fails a wait for its input.
    #[test]
    fn an_ended_direction_does_not_disturb_a_wait() -> io::Result<()> {
        let (near, far) = LocalStream::pair()?;
        let read = stream_descriptor(&near);
        std::thread::scope(|threads| {
            let other = threads.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                near.shutdown(std::net::Shutdown::Write)?;
                std::thread::sleep(Duration::from_millis(50));
                (&far).write_all(b"a")
            });
            let started = Instant::now();
            assert!(wait_readable(&[read], 10_000)?);
            assert!(started.elapsed() >= Duration::from_millis(100));
            other
                .join()
                .map_err(|_| io::Error::other("the other thread panicked"))?
        })
    }

    /// A wait beside another thread that reads the same socket takes nothing from it, whichever began first, and goes
    /// on where the other one took the input.
    #[test]
    fn a_wait_leaves_input_to_a_reader() -> io::Result<()> {
        for reader_first in [true, false] {
            let (near, far) = LocalStream::pair()?;
            let read = stream_descriptor(&near);
            std::thread::scope(|threads| {
                let start = |first: bool| {
                    if !first {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                };
                let reader = threads.spawn(move || {
                    start(reader_first);
                    let mut taken = [0; 4];
                    (&near).read(&mut taken).map(|count| (near, taken, count))
                });
                let waiter = threads.spawn(move || {
                    start(!reader_first);
                    wait_readable(&[read], 300)
                });
                std::thread::sleep(Duration::from_millis(100));
                (&far).write_all(b"abc")?;
                let (_near, taken, count) = reader.join().map_err(|_| io::Error::other("the reader panicked"))??;
                assert_eq!((&taken[..count], count), (&b"abc"[..], 3));
                // The input was there for a moment, so either answer is right; the wait has to end.
                waiter
                    .join()
                    .map_err(|_| io::Error::other("the wait panicked"))?
                    .map(|_| ())
            })?;
        }
        Ok(())
    }

    /// A list with a listener, which takes no receive, is waited on with the system's own tick: its caller ends the
    /// wait, and so does the time.
    #[test]
    fn a_listener_is_waited_on_too() -> io::Result<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let read =
            i64::try_from(std::os::windows::io::AsRawSocket::as_raw_socket(&listener)).map_err(io::Error::other)?;
        let (near, _far) = LocalStream::pair()?;
        let waited = [stream_descriptor(&near), read];
        assert!(!wait_readable(&waited, 20)?);
        let _caller = std::net::TcpStream::connect(listener.local_addr()?)?;
        assert!(wait_readable(&waited, 10_000)?);
        Ok(())
    }

    /// A socket of other code that takes no overlapped request, on which a receive would wait until input comes, still
    /// ends a wait at its bound, alone and beside a connection of the Platform.
    #[test]
    fn a_socket_of_other_code_keeps_the_bound() -> Result<(), Box<dyn std::error::Error>> {
        let folder = incan_stdlib_tempfile::tempdir()?;
        let path = folder.path().join("s");
        let path = path.to_str().ok_or("not Unicode")?;
        let listener = LocalListener::bind(path)?;
        let other = connect_without_overlap(path)?;
        let (far, _) = listener.accept()?;
        let (near, _far) = LocalStream::pair()?;
        let read = i64::try_from(std::os::windows::io::AsRawSocket::as_raw_socket(&other))?;
        std::thread::scope(|threads| {
            // Ends a wait that would not end by itself, so a failure is no endless test.
            let writer = threads.spawn(|| {
                std::thread::sleep(Duration::from_millis(1500));
                (&far).write_all(b"a")
            });
            let started = Instant::now();
            let found = [
                wait_readable(&[read], 20)?,
                wait_readable(&[stream_descriptor(&near), read], 20)?,
            ];
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "two waits of 20 ms took {:?}",
                started.elapsed()
            );
            assert_eq!(found, [false, false]);
            writer.join().map_err(|_| io::Error::other("the writer panicked"))??;
            assert!(wait_readable(&[read], 1_000)?);
            Ok(())
        })
    }
}
