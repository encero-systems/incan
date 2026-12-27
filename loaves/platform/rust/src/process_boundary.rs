//! Unix process, pipe and socket operations that require the unsafe OS interface forbidden by RFC 005.

use std::fs::File;
use std::io;
use std::io::{PipeReader, PipeWriter, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(target_os = "linux")]
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
pub use std::os::unix::net::{UnixListener as LocalListener, UnixStream as LocalStream};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Start a command with an empty signal mask in the child, including when its parent is multithreaded.
pub fn spawn_unmasked(command: &mut Command) -> io::Result<Child> {
    // SAFETY: the post-fork callback uses only stack storage and async-signal-safe POSIX functions.
    unsafe {
        command.pre_exec(|| {
            let mut mask: libc::sigset_t = zeroed();
            if libc::sigemptyset(&raw mut mask) != 0
                || libc::sigprocmask(libc::SIG_SETMASK, &raw const mask, std::ptr::null_mut()) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn()
}

/// Pipe ends whose blocked transfers their owner can end from another thread.
///
/// A pump thread blocks in a read or a write on a child's pipe. After the owner reaps the child, a descendant that
/// inherited the pipe can keep it open, and the pump would wait for that descendant. [`PipeCancellation::cancel`] ends
/// every pending and later transfer through the attached pipe ends at once. It creates one wake pipe, which the
/// cancellation and its attached ends release when the last of them is dropped.
pub struct PipeCancellation {
    /// Set before the wake pipe closes, so a transfer that finds its pipe ready still stops.
    cancelled: Arc<AtomicBool>,
    /// The wake pipe's reading end, which every attached end waits on beside its own descriptor.
    woken: Arc<PipeReader>,
    /// The wake pipe's writing end. Closing it makes `woken` readable for every waiting transfer.
    wake: Option<PipeWriter>,
}

/// One attached, nonblocking pipe end. A transfer waits for its own descriptor or for cancellation.
pub struct CancellablePipe {
    /// The owned pipe end, switched to nonblocking transfers when attached.
    file: File,
    /// The shared cancellation state.
    cancelled: Arc<AtomicBool>,
    /// The shared wake pipe's reading end.
    woken: Arc<PipeReader>,
}

impl PipeCancellation {
    /// Open the wake pipe that every attached pipe end waits on.
    pub fn new() -> io::Result<Self> {
        let (woken, wake) = io::pipe()?;
        Ok(Self {
            cancelled: Arc::default(),
            woken: Arc::new(woken),
            wake: Some(wake),
        })
    }

    /// Take ownership of a child's pipe end and make its transfers cancellable.
    pub fn attach(&mut self, end: impl Into<OwnedFd>) -> io::Result<CancellablePipe> {
        let file = File::from(end.into());
        let descriptor = file.as_raw_fd();
        // SAFETY: the descriptor is live and owned by `file`; F_GETFL reads its integer status flags.
        let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
        // SAFETY: F_SETFL takes the integer status flags read above with only O_NONBLOCK added.
        if flags < 0 || unsafe { libc::fcntl(descriptor, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(CancellablePipe {
            file,
            cancelled: Arc::clone(&self.cancelled),
            woken: Arc::clone(&self.woken),
        })
    }

    /// End every pending and later transfer through the attached pipe ends. Repeated calls change nothing.
    pub fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        drop(self.wake.take());
    }
}

impl CancellablePipe {
    /// Run one nonblocking transfer, waiting for the pipe to be ready for `events` or for cancellation.
    fn transfer(
        &mut self,
        events: libc::c_short,
        mut operation: impl FnMut(&mut File) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(io::Error::other("the owner cancelled this pipe transfer"));
            }
            match operation(&mut self.file) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => self.wait(events)?,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }

    /// Wait until the pipe is ready for `events`, or the wake pipe closes. A signal ends the wait early, and the
    /// caller then checks for cancellation and retries the transfer.
    fn wait(&self, events: libc::c_short) -> io::Result<()> {
        let mut entries = [
            libc::pollfd {
                fd: self.file.as_raw_fd(),
                events,
                revents: 0,
            },
            libc::pollfd {
                fd: self.woken.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: entries are two writable, initialized pollfd records whose descriptors stay owned by self.
        if unsafe { libc::poll(entries.as_mut_ptr(), 2, -1) } >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(());
        }
        Err(error)
    }
}

impl Read for CancellablePipe {
    /// Read what the pipe has, waiting for input, end of file or cancellation.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.transfer(libc::POLLIN, |file| file.read(buffer))
    }
}

impl Write for CancellablePipe {
    /// Write what the pipe accepts, waiting for room, a closed reader or cancellation.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.transfer(libc::POLLOUT, |file| file.write(buffer))
    }

    /// A pipe end holds no buffered bytes.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The number a wait names this end by. The caller only observes it; the stream keeps the descriptor.
pub fn stream_descriptor(stream: &LocalStream) -> i64 {
    i64::from(stream.as_raw_fd())
}

/// The number a wait names this listener by. The caller only observes it; the listener keeps the descriptor.
pub fn listener_descriptor(listener: &LocalListener) -> i64 {
    i64::from(listener.as_raw_fd())
}

/// Whether the entry at `path` is a Unix-domain socket file; with `follow`, a link is read through to its target.
pub fn is_socket(path: &str, follow: bool) -> io::Result<bool> {
    use std::os::unix::fs::FileTypeExt;

    let found = if follow {
        std::fs::metadata(path)?
    } else {
        std::fs::symlink_metadata(path)?
    };
    Ok(found.file_type().is_socket())
}

/// The folder for this owner's sockets when a home's own path is too long for a socket address: `/tmp/i-<owner>`. Its
/// caller makes it private and refuses it when another user owns it.
pub fn short_endpoint_folder(owner: &str) -> io::Result<String> {
    Ok(format!("/tmp/i-{owner}"))
}

/// Hand `stream` to a child as one of its standard streams, so the child holds one end of a connection its parent
/// made. The stream is moved: the parent keeps no copy of this end.
pub fn stream_as_stdio(stream: LocalStream) -> io::Result<std::process::Stdio> {
    Ok(std::process::Stdio::from(OwnedFd::from(stream)))
}

/// The connection this process was started with as its standard input, by a parent that used [`stream_as_stdio`]. The
/// standard input stays open; the stream is a second descriptor for it.
pub fn inherited_stream() -> io::Result<LocalStream> {
    use std::os::fd::AsFd;

    Ok(LocalStream::from(io::stdin().as_fd().try_clone_to_owned()?))
}

/// Whether a failed accept ran out of descriptors, of this process (`EMFILE`) or of the system (`ENFILE`), so the
/// listener waits for one instead of failing.
pub fn descriptors_exhausted(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))
}

/// Whether a failed nonblocking dial is still connecting (`EINPROGRESS`), so a later wait can find it connected.
pub fn connect_in_progress(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EINPROGRESS)
}

/// Check that one descriptor is free before an accept takes a waiting caller: macOS can dequeue and close the caller
/// when accept runs out of descriptors. The probe's descriptor is released before this returns. Refuses with the
/// open's error, which [`descriptors_exhausted`] reads.
pub fn accept_capacity() -> io::Result<()> {
    File::open("/dev/null").map(drop)
}

/// Attempt one Unix socket dial without blocking when the listener's backlog is full.
pub fn dial_nonblocking(path: &str) -> io::Result<UnixStream> {
    // SAFETY: sockaddr_un contains only integers and the zero initialization terminates its path.
    let mut address: libc::sockaddr_un = unsafe { zeroed() };
    if path.is_empty() || path.len() >= address.sun_path.len() || path.as_bytes().contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid Unix socket path"));
    }
    address.sun_family = libc::AF_UNIX.try_into().map_err(io::Error::other)?;
    for (out, byte) in address.sun_path.iter_mut().zip(path.bytes()) {
        *out = libc::c_char::from_ne_bytes([byte]);
    }
    let size = std::mem::offset_of!(libc::sockaddr_un, sun_path) + path.len() + 1;
    #[cfg(target_os = "macos")]
    {
        address.sun_len = size.try_into().map_err(io::Error::other)?;
    }
    let fd = socket()?;
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(true)?;
    let length = size.try_into().map_err(io::Error::other)?;
    // SAFETY: address holds a fully initialized Unix address, and stream owns the live descriptor.
    if unsafe { libc::connect(stream.as_raw_fd(), (&raw const address).cast(), length) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stream)
}

/// Open a close-on-exec Unix socket, with the same SIGPIPE behavior as Rust's UnixStream.
fn socket() -> io::Result<OwnedFd> {
    #[cfg(target_os = "linux")]
    let flags = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = libc::SOCK_STREAM;
    // SAFETY: the constant domain, type and protocol name a Unix stream socket.
    let fd = unsafe { libc::socket(libc::AF_UNIX, flags, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: socket returned a new descriptor and its ownership transfers to OwnedFd.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: fd is live and F_SETFD takes the integer descriptor flags.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(target_os = "macos")]
    {
        let enabled: libc::c_int = 1;
        let length = size_of::<libc::c_int>().try_into().map_err(io::Error::other)?;
        // SAFETY: SO_NOSIGPIPE takes a pointer to a live integer and its exact size.
        if unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&raw const enabled).cast(),
                length,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(owned)
}

/// Wait on one borrowed socket for input or output. A closed socket, hangup or error wakes its owner.
pub fn wait_socket(stream: &UnixStream, writing: bool, milliseconds: i64) -> io::Result<bool> {
    let mut entry = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: if writing { libc::POLLOUT } else { libc::POLLIN },
        revents: 0,
    };
    let timeout = libc::c_int::try_from(milliseconds.max(0)).unwrap_or(libc::c_int::MAX);
    // SAFETY: entry is one writable, initialized pollfd whose descriptor remains owned by stream.
    let ready = unsafe { libc::poll(&raw mut entry, 1, timeout) };
    if ready >= 0 {
        return Ok(ready > 0);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted {
        return Ok(false);
    }
    Err(error)
}

/// Write the remaining borrowed slice once and report how far the nonblocking send progressed.
pub fn write_socket(stream: &UnixStream, data: &[u8], offset: usize) -> io::Result<usize> {
    let remaining = data
        .get(offset..)
        .ok_or_else(|| io::Error::other("invalid socket write offset"))?;
    let mut writer = stream;
    writer.write(remaining)
}

/// Append at most `remaining` immediately available bytes to `payload`. A shared socket needs no exclusive borrow.
pub fn read_socket(stream: &UnixStream, payload: &mut Vec<u8>, remaining: u64) -> io::Result<usize> {
    stream.take(remaining).read_to_end(payload)
}

/// The effective user of the process at the other end of a connection.
#[cfg(target_os = "macos")]
pub(crate) fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let (mut user, mut group) = (0, 0);
    // SAFETY: the descriptor is live and the call fills both writable ids.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut user, &raw mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(user)
}

/// The effective user of the process at the other end of a connection.
#[cfg(target_os = "linux")]
pub(crate) fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    Ok(peer_credentials(stream)?.uid)
}

/// Report unsupported peer identity observations explicitly.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn peer_uid(_stream: &UnixStream) -> io::Result<u32> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "no Unix peer user probe"))
}

/// Obtain the process that established this endpoint from the kernel, never from a protocol message.
#[cfg(target_os = "macos")]
pub fn peer_pid(stream: &UnixStream) -> io::Result<i64> {
    let mut pid: libc::pid_t = 0;
    let mut length = size_of::<libc::pid_t>().try_into().map_err(io::Error::other)?;
    // SAFETY: LOCAL_PEERPID fills the writable pid and length supplied to getsockopt.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &raw mut length,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(i64::from(pid))
}

/// Obtain the process that established this endpoint from the kernel, never from a protocol message.
#[cfg(target_os = "linux")]
pub fn peer_pid(stream: &UnixStream) -> io::Result<i64> {
    Ok(i64::from(peer_credentials(stream)?.pid))
}

/// The process, user and group the kernel recorded for the other end of a connection.
#[cfg(target_os = "linux")]
fn peer_credentials(stream: &UnixStream) -> io::Result<libc::ucred> {
    // SAFETY: this layout consists only of integers, and SO_PEERCRED fills the writable structure and size.
    let mut credentials: libc::ucred = unsafe { zeroed() };
    let mut length = size_of::<libc::ucred>().try_into().map_err(io::Error::other)?;
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &raw mut length,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(credentials)
}

/// Report unsupported peer identity observations explicitly.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn peer_pid(_stream: &UnixStream) -> io::Result<i64> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "no Unix peer process probe"))
}

/// Read `pid` as a process number of this host, or refuse a number that does not fit one. A negative number fits the
/// signed `pid_t` but names a process group, never a process.
fn host_pid(pid: i64) -> io::Result<libc::pid_t> {
    libc::pid_t::try_from(pid).ok().filter(|pid| *pid >= 0).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{pid} is not a process number on this host"),
        )
    })
}

/// One process's kernel identity, observed for as long as the probe is held. On Linux the probe keeps the process's
/// stat file open from the start, so a later observation opens no descriptor and still works at the descriptor limit.
#[derive(Clone, Debug)]
pub struct ProcessProbe {
    #[cfg(target_os = "linux")]
    stat: Option<Arc<File>>,
    #[cfg(not(target_os = "linux"))]
    pid: i64,
}

impl ProcessProbe {
    /// Begin observing `pid`. A process that is already gone gives a probe that reports it gone; a number that no
    /// process on this host can have is an error.
    #[cfg(target_os = "linux")]
    pub fn open(pid: i64) -> io::Result<ProcessProbe> {
        host_pid(pid)?;
        let stat = match File::open(format!("/proc/{pid}/stat")) {
            Ok(file) => Some(Arc::new(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(ProcessProbe { stat })
    }

    /// Begin observing `pid`. The kernel answers each observation without a descriptor. A number that no process on
    /// this host can have is an error.
    #[cfg(not(target_os = "linux"))]
    pub fn open(pid: i64) -> io::Result<ProcessProbe> {
        host_pid(pid)?;
        Ok(ProcessProbe { pid })
    }

    /// Read the process's kernel start time; None once it ended, including while it awaits reaping, but not while
    /// another thread runs after its first one ended. The held stat file of a reaped process reads as gone, even after
    /// its PID was reused.
    #[cfg(target_os = "linux")]
    pub fn stamp(&self) -> io::Result<Option<i64>> {
        let Some(file) = &self.stat else {
            return Ok(None);
        };
        let mut stat = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            match file.read_at(&mut chunk, u64::try_from(stat.len()).map_err(io::Error::other)?) {
                Ok(0) => break,
                Ok(count) => stat.extend_from_slice(chunk.get(..count).unwrap_or_default()),
                Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        stat_stamp(&String::from_utf8_lossy(&stat))
    }

    /// Read the process's kernel start time; None once it ended, including while it awaits reaping.
    #[cfg(not(target_os = "linux"))]
    pub fn stamp(&self) -> io::Result<Option<i64>> {
        process_stamp(self.pid)
    }
}

/// Read a live process's kernel start time. A dead, zombie or reused PID cannot satisfy the original stamp.
#[cfg(target_os = "macos")]
fn process_stamp(pid: i64) -> io::Result<Option<i64>> {
    let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: proc_bsdinfo contains only integers and byte arrays, and proc_pidinfo fills its entire structure.
    let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
    let size = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).map_err(io::Error::other)?;
    // SAFETY: the initialized structure is writeable for size bytes as required by PROC_PIDTBSDINFO.
    let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if read != size {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ESRCH | libc::ENOENT) => Ok(None),
            _ => Err(error),
        };
    }
    // Darwin's SZOMB denotes a terminated child that has yet to be reaped.
    if info.pbi_status == 5 {
        return Ok(None);
    }
    let stamp = info
        .pbi_start_tvsec
        .saturating_mul(1_000_000)
        .saturating_add(info.pbi_start_tvusec);
    Ok(Some(i64::try_from(stamp).map_err(io::Error::other)?))
}

/// Read a process's start time from its stat line, or none once the process has ended under the rule the process
/// walk follows (`linux_process_ended`). Parse after the final parenthesis because comm may contain spaces and
/// parentheses.
#[cfg(target_os = "linux")]
fn stat_stamp(stat: &str) -> io::Result<Option<i64>> {
    let (_, fields) = stat
        .rsplit_once(')')
        .ok_or_else(|| io::Error::other("malformed process stat"))?;
    let fields: Vec<&str> = fields.split_whitespace().collect();
    if crate::process_table::linux_process_ended(&fields) {
        return Ok(None);
    }
    let started = fields
        .get(19)
        .ok_or_else(|| io::Error::other("missing process start time"))?;
    Ok(Some(started.parse().map_err(io::Error::other)?))
}

/// Report unsupported process identity observations explicitly.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_stamp(_pid: i64) -> io::Result<Option<i64>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no process start time probe",
    ))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    use super::PipeCancellation;

    /// Cancellation ends a read and a write that wait on pipes whose other ends stay open and idle.
    #[test]
    fn cancellation_ends_waiting_pipe_transfers() -> Result<(), Box<dyn std::error::Error>> {
        let (input, _held_writer) = std::io::pipe()?;
        let (_held_reader, output) = std::io::pipe()?;
        let mut cancellation = PipeCancellation::new()?;
        let mut reader = cancellation.attach(input)?;
        let mut writer = cancellation.attach(output)?;
        let read = std::thread::spawn(move || reader.read(&mut [0; 16]).is_err());
        let write = std::thread::spawn(move || writer.write_all(&vec![0; 1 << 20]).is_err());
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        cancellation.cancel();
        let ended = [read.join(), write.join()];
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(ended, [Ok(true), Ok(true)]));
        Ok(())
    }
}
