//! Unix process and socket operations that require the unsafe OS interface forbidden by RFC 005.

use std::io;
use std::io::{Read, Write};
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
#[cfg(target_os = "linux")]
use std::{fs::File, os::unix::fs::FileExt, sync::Arc};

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
    Ok(i64::from(credentials.pid))
}

/// Report unsupported peer identity observations explicitly.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn peer_pid(_stream: &UnixStream) -> io::Result<i64> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "no Unix peer process probe"))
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
    /// Begin observing `pid`. A process that is already gone gives a probe that reports it gone.
    #[cfg(target_os = "linux")]
    pub fn open(pid: i64) -> io::Result<ProcessProbe> {
        let stat = match File::open(format!("/proc/{pid}/stat")) {
            Ok(file) => Some(Arc::new(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(ProcessProbe { stat })
    }

    /// Begin observing `pid`. The kernel answers each observation without a descriptor.
    #[cfg(not(target_os = "linux"))]
    pub fn open(pid: i64) -> io::Result<ProcessProbe> {
        Ok(ProcessProbe { pid })
    }

    /// Read the process's kernel start time; None once it ended, including while it awaits reaping. The held stat
    /// file of a reaped process reads as gone, even after its PID was reused.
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

/// Read a process's start time from its stat line. Parse after the final parenthesis because comm may contain spaces.
#[cfg(target_os = "linux")]
fn stat_stamp(stat: &str) -> io::Result<Option<i64>> {
    let (_, fields) = stat
        .rsplit_once(')')
        .ok_or_else(|| io::Error::other("malformed process stat"))?;
    let mut fields = fields.split_whitespace();
    if matches!(fields.next(), Some("Z" | "X" | "x")) {
        return Ok(None);
    }
    let started = fields
        .nth(18)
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
