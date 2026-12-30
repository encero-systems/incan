//! Unix-domain stream sockets on Windows, which has them but gives them no type in Rust's standard library.
//!
//! The types carry the methods of the standard library's Unix types that Incan's local connections use, with the same
//! meaning, so one caller serves every host.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{
    AsRawHandle, AsRawSocket, FromRawHandle, FromRawSocket, OwnedHandle, OwnedSocket, RawHandle,
};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use crate::windows_host::{poll_socket, start_winsock};
use ending::Ending;

mod ending;

/// The Unix-domain address family.
const FAMILY: u16 = 1;
/// A stream socket.
const STREAM: i32 = 1;
/// `WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT`: an ordinary socket no child process inherits.
const SOCKET_FLAGS: u32 = 0x1 | 0x80;
/// The bytes of a socket address's path, with its terminating zero.
const PATH_BYTES: usize = 108;
/// How many callers may wait to be accepted, as the standard library asks for on Unix.
const BACKLOG: i32 = 128;
/// `FIONBIO`: switch a socket between blocking and nonblocking calls.
const SET_NONBLOCKING: i32 = 0x8004_667E_u32.cast_signed();
/// `SIO_AF_UNIX_GETPEERPID`: the process at the other end of a Unix-domain connection.
const PEER_PROCESS: u32 = 0x5800_0100;
/// `MSG_PEEK`: read without consuming.
const PEEK: i32 = 0x2;
/// `WSAENOBUFS`: a listener's queue is full.
const QUEUE_FULL: i32 = 10_055;
/// `WSAEPROVIDERFAILEDINIT`: the library that serves a kind of socket did not load.
const NO_PROVIDER: i32 = 10_106;
/// `SOL_SOCKET`.
const SOCKET_LEVEL: i32 = 0xFFFF;
/// `SO_RCVTIMEO`.
const RECEIVE_TIMEOUT: i32 = 0x1006;
/// `PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE`: enough to read a process's times and whether it ended.
const OBSERVE_PROCESS: u32 = 0x1000 | 0x0010_0000;
/// The error for a process id that names no process.
const ERROR_INVALID_PARAMETER: i32 = 87;
/// The wait result of a handle that is not signaled: the process runs.
const WAIT_TIMEOUT: u32 = 258;
/// The wait result of a failed call.
const WAIT_FAILED: u32 = u32::MAX;

/// `FILE_ATTRIBUTE_REPARSE_POINT`.
const REPARSE_POINT: u32 = 0x400;
/// `IO_REPARSE_TAG_AF_UNIX`: the reparse tag of a Unix-domain socket file.
const SOCKET_TAG: u32 = 0x8000_0023;
/// `FILE_READ_ATTRIBUTES`: enough to read what kind of entry a file is, which no other open file denies.
const READ_ATTRIBUTES: u32 = 0x80;
/// `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`: open the entry itself, a folder included.
const OPEN_ENTRY: u32 = 0x0020_0000 | 0x0200_0000;
/// `DELETE`: the right to remove a file.
const DELETE: u32 = 0x1_0000;
/// `FILE_FLAG_DELETE_ON_CLOSE`: the file goes with the last handle of this opening.
const DELETE_ON_CLOSE: u32 = 0x0400_0000;
/// `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`.
const SHARE_ALL: u32 = 7;
/// What the name of a pair's socket file starts with; 16 hexadecimal digits follow.
const MEETING: &str = "pair-";
/// The errors for a file that is gone, is being removed, or that another opening shares with nobody.
const LOST: [i32; 3] = [2, 5, 32];
/// How many meeting points in a row may be lost before the error is reported.
const MOST_LOST: u32 = 16;
/// `FileAttributeTagInfo`.
const ATTRIBUTE_TAG: i32 = 9;

/// `FILE_ATTRIBUTE_TAG_INFO`: an entry's attributes, and its reparse tag when it is a reparse point.
#[repr(C)]
#[derive(Default)]
struct AttributeTag {
    attributes: u32,
    reparse_tag: u32,
}

/// `SOCKADDR_UN`: a socket's path in UTF-8, ended by a zero.
#[repr(C)]
struct Address {
    family: u16,
    path: [u8; PATH_BYTES],
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    /// Make a socket of the given family and kind; the largest number when it fails.
    fn WSASocketW(family: i32, kind: i32, protocol: i32, info: *const c_void, group: u32, flags: u32) -> usize;
    /// Ask a socket the question that `code` names, here for the process at the other end; 0 on success.
    fn WSAIoctl(
        socket: usize,
        code: u32,
        input: *const c_void,
        input_size: u32,
        output: *mut c_void,
        output_size: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
        completion: *const c_void,
    ) -> i32;
    /// Give a socket its path and make the socket file there; 0 on success.
    fn bind(socket: usize, address: *const Address, length: i32) -> i32;
    /// Let callers connect to a bound socket and queue up to `backlog` of them; 0 on success.
    fn listen(socket: usize, backlog: i32) -> i32;
    /// Take the next caller's connection as a new socket; the largest number when it fails.
    fn accept(socket: usize, address: *mut c_void, length: *mut i32) -> usize;
    /// Connect a socket to the listener at a path; 0 on success.
    fn connect(socket: usize, address: *const Address, length: i32) -> i32;
    /// End one or both directions of a connection, which wakes waits on it; 0 on success.
    fn shutdown(socket: usize, how: i32) -> i32;
    /// Switch a socket between blocking and nonblocking calls; 0 on success.
    fn ioctlsocket(socket: usize, command: i32, argument: *mut u32) -> i32;
    /// Set the longest time a blocking read of a socket waits; 0 on success.
    fn setsockopt(socket: usize, level: i32, name: i32, value: *const c_void, length: i32) -> i32;
    /// Take waiting bytes, or only look at them, into `buffer`; the count, 0 at the end, -1 on failure.
    fn recv(socket: usize, buffer: *mut u8, length: i32, flags: i32) -> i32;
    /// Send bytes of `buffer`; the count the connection took, or -1 on failure.
    fn send(socket: usize, buffer: *const u8, length: i32, flags: i32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Change the `mask` flags of a handle to `flags`, here so that no child inherits a socket; 0 on failure.
    fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    /// Open the process with this id to read its times and whether it ended; null when it cannot be opened.
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
    /// The id of an open process; 0 on failure.
    fn GetProcessId(process: RawHandle) -> u32;
    /// Write when an open process was created, and its other times, which nothing here reads; 0 on failure.
    fn GetProcessTimes(
        process: RawHandle,
        created: *mut u64,
        exited: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
    /// Wait at most this long for a process to end, here not at all; whether it has.
    fn WaitForSingleObject(handle: RawHandle, milliseconds: u32) -> u32;
    /// Write the attributes and the reparse tag of an open entry into `information`; 0 on failure.
    fn GetFileInformationByHandleEx(file: RawHandle, class: i32, information: *mut AttributeTag, size: u32) -> i32;
}

/// Report the last socket error unless `status` is zero, which every status call here returns on success.
fn check(status: i32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Own the socket a call returned, or report why it returned none. No child process inherits it.
fn owned(socket: usize) -> io::Result<OwnedSocket> {
    if socket == usize::MAX {
        return Err(io::Error::last_os_error());
    }
    let raw = u64::try_from(socket).map_err(io::Error::other)?;
    // SAFETY: the call returned a new socket that nothing else owns.
    let socket = unsafe { OwnedSocket::from_raw_socket(raw) };
    // SAFETY: a socket is a handle, and this clears only its inheritance flag (`HANDLE_FLAG_INHERIT`).
    if unsafe { SetHandleInformation(std::ptr::with_exposed_provenance_mut(number(&socket)?), 1, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket)
}

/// The number Winsock calls take for a socket.
fn number(socket: &OwnedSocket) -> io::Result<usize> {
    usize::try_from(socket.as_raw_socket()).map_err(io::Error::other)
}

/// Open an unconnected Unix-domain stream socket.
///
/// Windows finds the library that serves a socket through `SystemRoot`. Its own error for a process without that
/// variable does not say so, so this one does.
fn open() -> io::Result<OwnedSocket> {
    start_winsock()?;
    // SAFETY: the call takes plain integers and a null protocol record, which selects the default.
    owned(unsafe { WSASocketW(i32::from(FAMILY), STREAM, 0, std::ptr::null(), 0, SOCKET_FLAGS) }).map_err(|error| {
        if error.raw_os_error() == Some(NO_PROVIDER) && std::env::var_os("SystemRoot").is_none() {
            return io::Error::other(format!(
                "SystemRoot is not set, and Windows makes no socket without it: {error}"
            ));
        }
        error
    })
}

/// The address of a socket path, or an error for one that is empty, holds a zero byte or is longer than 107 bytes.
fn address(path: &str) -> io::Result<(Address, i32)> {
    let mut address = Address {
        family: FAMILY,
        path: [0; PATH_BYTES],
    };
    if path.len() >= PATH_BYTES {
        let (length, most) = (path.len(), PATH_BYTES - 1);
        let reason = format!("the socket path {path} takes {length} bytes; Windows has room for {most}");
        return Err(io::Error::new(io::ErrorKind::InvalidInput, reason));
    }
    if path.is_empty() || path.as_bytes().contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid Unix socket path"));
    }
    for (out, byte) in address.path.iter_mut().zip(path.bytes()) {
        *out = byte;
    }
    Ok((address, i32::try_from(size_of::<Address>()).map_err(io::Error::other)?))
}

/// Switch a socket between blocking and nonblocking calls.
fn set_nonblocking(socket: &OwnedSocket, nonblocking: bool) -> io::Result<()> {
    let mut argument = u32::from(nonblocking);
    // SAFETY: the socket is open and the call reads and writes one integer.
    check(unsafe { ioctlsocket(number(socket)?, SET_NONBLOCKING, &raw mut argument) })
}

/// The length a transfer call takes: at most what its integer holds, so a longer buffer moves in parts.
fn length(bytes: usize) -> i32 {
    i32::try_from(bytes).unwrap_or(i32::MAX)
}

/// The socket file at which the two ends of one pair meet. Windows removes the file with this value, also when the
/// process is ended while it has one.
struct MeetingPoint {
    path: String,
    listener: LocalListener,
    /// The open file that takes the socket file with it. Nothing reads it.
    _held: File,
}

impl MeetingPoint {
    /// Listen in `folder` under the first name of `names` that nothing there has, and hold the file. Between those two
    /// steps [`clear_meeting_points`] in another process can take the file for one that was left, so a file that is
    /// gone or busy by then is given up for another name.
    fn open(folder: &str, mut names: impl FnMut() -> io::Result<String>) -> io::Result<Self> {
        let mut lost = 0;
        loop {
            let path = format!("{folder}\\{}", names()?);
            let listener = match LocalListener::bind(&path) {
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
                bound => bound?,
            };
            match hold(&path, SHARE_ALL) {
                Ok(held) => {
                    return Ok(Self {
                        path,
                        listener,
                        _held: held,
                    });
                }
                Err(error) if lost == MOST_LOST || !error.raw_os_error().is_some_and(|code| LOST.contains(&code)) => {
                    return Err(error);
                }
                Err(_) => lost += 1,
            }
        }
    }
}

/// Open a socket file so that Windows removes it when it is closed, by the process or by the process's end. `share`
/// says what others may do with it meanwhile.
fn hold(path: &str, share: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(share)
        .custom_flags(OPEN_ENTRY | DELETE_ON_CLOSE)
        .open(path)
}

/// Remove the meeting points in `folder` that nothing has open: those of processes that were ended after the socket
/// file was made and before it was held.
///
/// A meeting point in use is held with the right to delete it, and Windows then refuses to open it for a caller that
/// shares it with nobody. So opening it that way both asks whether it is in use and keeps its maker from holding it
/// from then on. The listener itself does not count as having the file open. What cannot be read or removed stays for
/// a later call.
fn clear_meeting_points(folder: &str) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let number = name.to_str().and_then(|name| name.strip_prefix(MEETING));
        if number.is_none_or(|number| number.len() != 16 || !number.bytes().all(|digit| digit.is_ascii_hexdigit())) {
            continue;
        }
        if let Some(path) = entry.path().to_str()
            && is_socket(path, false).unwrap_or(false)
        {
            drop(hold(path, 0));
        }
    }
}

/// Where a connection came from. A Unix-domain caller has no address of its own.
#[derive(Clone, Copy, Debug)]
pub struct PeerAddress;

/// Weak references to this process's own connections, by number; a pending wait upgrades one to retain its socket.
static CONNECTIONS: Mutex<BTreeMap<usize, Weak<Connection>>> = Mutex::new(BTreeMap::new());

/// A number in [`CONNECTIONS`], which goes with this value.
#[derive(Debug)]
struct Listed(usize);

impl Drop for Listed {
    /// Take the number off the list.
    fn drop(&mut self) {
        CONNECTIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// The socket of a connection that this module made or accepted, so it takes overlapped requests. Its number is listed
/// while it is open: the fields are dropped in this order, and Windows gives a closed number to the next socket.
#[derive(Debug)]
struct Connection {
    _listed: Option<Listed>,
    socket: OwnedSocket,
}

impl Connection {
    /// List the new `socket` without making the registry retain it after its last stream or pending wait ends.
    fn new(socket: OwnedSocket) -> Arc<Self> {
        let number = number(&socket).ok();
        let connection = Arc::new(Self {
            _listed: number.map(Listed),
            socket,
        });
        if let Some(number) = number {
            CONNECTIONS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(number, Arc::downgrade(&connection));
        }
        connection
    }
}

impl std::ops::Deref for Connection {
    type Target = OwnedSocket;

    /// The socket itself.
    fn deref(&self) -> &OwnedSocket {
        &self.socket
    }
}

/// Retain a socket while an overlapped request may still write to its request storage.
pub(crate) struct ConnectionLease {
    _connection: Arc<Connection>,
}

/// Borrow an owned connection for one pending wait. Upgrading under the registry lock prevents the socket from
/// closing or its number being reused between admission, receive submission and cancellation.
pub(crate) fn connection_lease(socket: usize) -> Option<ConnectionLease> {
    CONNECTIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&socket)
        .and_then(Weak::upgrade)
        .map(|connection| ConnectionLease {
            _connection: connection,
        })
}

/// Connect a socket that takes no overlapped request, as only code outside this module makes one.
#[cfg(test)]
pub(crate) fn connect_without_overlap(path: &str) -> io::Result<OwnedSocket> {
    let (address, size) = address(path)?;
    // SAFETY: as in `open`, without the flag.
    let socket = owned(unsafe { WSASocketW(i32::from(FAMILY), STREAM, 0, std::ptr::null(), 0, 0x80) })?;
    // SAFETY: the socket is open and the address is complete and lives for the call.
    check(unsafe { connect(number(&socket)?, &raw const address, size) })?;
    Ok(socket)
}

/// One end of a connection between two processes of this computer. Beside its socket it keeps which directions it shut
/// down itself. Its clones share both: a second handle of a socket is one that Windows lets a child inherit, and a
/// child that has it keeps the connection open.
///
/// A clone that the standard library makes of a socket, such as `TcpStream::try_clone`, is such a second handle, and
/// every program started on Windows while it exists inherits it; [`LocalStream::try_clone`] is the one to use.
#[derive(Debug)]
pub struct LocalStream(Arc<Connection>, Arc<Ending>);

impl LocalStream {
    /// The end that a new connection's socket is.
    fn new(socket: OwnedSocket) -> Self {
        Self(Connection::new(socket), Arc::default())
    }

    /// Make two connected ends. They meet at a socket file with a random name in the user's private endpoint folder,
    /// which no environment variable names. The file is gone before this returns, and a caller other than this process
    /// is refused.
    pub fn pair() -> io::Result<(Self, Self)> {
        let folder = crate::endpoint_folder()?;
        clear_meeting_points(&folder);
        Self::pair_in(&folder, || {
            let mut fresh = [0; 8];
            crate::windows_ownership::random(&mut fresh)?;
            Ok(format!("{MEETING}{:016x}", u64::from_ne_bytes(fresh)))
        })
    }

    /// Make two ends that meet in `folder` under the first name of `names` that is free there.
    fn pair_in(folder: &str, names: impl FnMut() -> io::Result<String>) -> io::Result<(Self, Self)> {
        let point = MeetingPoint::open(folder, names)?;
        let near = Self::connect(&point.path)?;
        let (far, _) = point.listener.accept()?;
        if peer_pid(&far)? != i64::from(std::process::id()) {
            return Err(io::Error::other(
                "another process took this process's private connection",
            ));
        }
        Ok((near, far))
    }

    /// Connect to a listener's socket path. A path with no file is not found, which Windows itself reports as refused.
    pub fn connect(path: &str) -> io::Result<Self> {
        let (address, size) = address(path)?;
        let socket = open()?;
        // SAFETY: the socket is open and the address is complete and lives for the call.
        if let Err(error) = check(unsafe { connect(number(&socket)?, &raw const address, size) }) {
            // Windows reports a missing file as it reports a file nobody listens at.
            std::fs::symlink_metadata(path)?;
            // The listener is alive but its queue is full, which Unix reports to a nonblocking caller this way.
            if error.raw_os_error() == Some(QUEUE_FULL) {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, error));
            }
            return Err(error);
        }
        Ok(Self::new(socket))
    }

    /// Switch this end between blocking and nonblocking calls.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        set_nonblocking(&self.0, nonblocking)
    }

    /// Bound each blocking read; no duration waits without bound, and a zero one is refused, as on Unix.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let milliseconds = match timeout {
            None => 0,
            Some(Duration::ZERO) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a read timeout cannot be zero",
                ));
            }
            // Zero would mean no bound, so a shorter time becomes one millisecond.
            Some(time) => u32::try_from(time.as_millis()).unwrap_or(u32::MAX).max(1),
        };
        // SAFETY: the option takes one 32-bit count of milliseconds, which lives for the call.
        check(unsafe {
            setsockopt(
                number(&self.0)?,
                SOCKET_LEVEL,
                RECEIVE_TIMEOUT,
                (&raw const milliseconds).cast(),
                4,
            )
        })
    }

    /// End one or both directions. What waits in them on this end or a clone of it wakes, also while the peer keeps its
    /// own end open, and the peer reads the end of the stream. Ending only the reading can also end a send that another
    /// thread is blocked in, with an error, and Windows ends the whole connection once the peer sends more.
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        let (how, reading, writing) = match how {
            Shutdown::Read => (0, true, false),
            Shutdown::Write => (1, false, true),
            Shutdown::Both => (2, true, true),
        };
        let socket = number(&self.0)?;
        // SAFETY: the socket is open.
        check(unsafe { shutdown(socket, how) })?;
        self.1
            .end(std::ptr::with_exposed_provenance_mut(socket), reading, writing);
        Ok(())
    }

    /// Another owner of the same end, which stays open until the last one is dropped.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(Arc::clone(&self.0), Arc::clone(&self.1)))
    }

    /// Read waiting bytes without consuming them.
    pub fn peek(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.receive(buffer, PEEK)
    }

    /// Read what is waiting; zero bytes are the end of the stream.
    fn receive(&self, buffer: &mut [u8], flags: i32) -> io::Result<usize> {
        let socket = number(&self.0)?;
        self.1.receive(|| {
            // SAFETY: the buffer is writable for the length given, and the socket is open.
            let count = unsafe { recv(socket, buffer.as_mut_ptr(), length(buffer.len()), flags) };
            usize::try_from(count).map_err(|_| io::Error::last_os_error())
        })
    }
}

impl Read for &LocalStream {
    /// Read what is waiting, or wait for it on a blocking end.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.receive(buffer, 0)
    }
}

impl Write for &LocalStream {
    /// Send what the connection takes.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let socket = number(&self.0)?;
        self.1.send(|| {
            // SAFETY: the buffer is readable for the length given, and the socket is open.
            let count = unsafe { send(socket, buffer.as_ptr(), length(buffer.len()), 0) };
            usize::try_from(count).map_err(|_| io::Error::last_os_error())
        })
    }

    /// A socket holds no buffered bytes.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for LocalStream {
    /// Read what is waiting, or wait for it on a blocking end.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buffer)
    }
}

impl Write for LocalStream {
    /// Send what the connection takes.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        (&*self).write(buffer)
    }

    /// A socket holds no buffered bytes.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A socket that other processes of this computer connect to by its path.
#[derive(Debug)]
pub struct LocalListener(OwnedSocket);

impl LocalListener {
    /// Listen at a path that does not exist yet. The socket file takes its access rights from its folder. A name that
    /// Windows would silently turn into another one is refused.
    pub fn bind(path: &str) -> io::Result<Self> {
        incan_std_primitives::path_spelling::check_new_name(path.as_ref())?;
        let (address, size) = address(path)?;
        let socket = open()?;
        // SAFETY: the socket is open and the address is complete and lives for the call.
        check(unsafe { bind(number(&socket)?, &raw const address, size) })?;
        // SAFETY: the socket is open and bound.
        check(unsafe { listen(number(&socket)?, BACKLOG) })?;
        Ok(Self(socket))
    }

    /// Switch accepting between waiting for a caller and reporting that none waits.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        set_nonblocking(&self.0, nonblocking)
    }

    /// Take the next caller. Its connection starts blocking, as on Unix, whatever this listener is.
    pub fn accept(&self) -> io::Result<(LocalStream, PeerAddress)> {
        // SAFETY: the socket is open, and null pointers ask for no address.
        let socket = owned(unsafe { accept(number(&self.0)?, std::ptr::null_mut(), std::ptr::null_mut()) })?;
        // Windows gives the connection the listener's mode.
        set_nonblocking(&socket, false)?;
        Ok((LocalStream::new(socket), PeerAddress))
    }
}

/// The number a wait names this end by. The caller only observes it; the stream keeps the socket.
pub fn stream_descriptor(stream: &LocalStream) -> i64 {
    i64::try_from(stream.0.as_raw_socket()).unwrap_or(-1)
}

/// The number a wait names this listener by. The caller only observes it; the listener keeps the socket.
pub fn listener_descriptor(listener: &LocalListener) -> i64 {
    i64::try_from(listener.0.as_raw_socket()).unwrap_or(-1)
}

/// Whether the entry at `path` is a Unix-domain socket file: an entry with the `IO_REPARSE_TAG_AF_UNIX` reparse tag. On
/// Windows such a file reads as a plain file to the standard library. The entry itself is read, whatever `follow` says:
/// a socket file is never reached through a link here, so a link in its place is not a socket.
pub fn is_socket(path: &str, _follow: bool) -> io::Result<bool> {
    let entry = OpenOptions::new()
        .access_mode(READ_ATTRIBUTES)
        .custom_flags(OPEN_ENTRY)
        .open(path)?;
    let mut found = AttributeTag::default();
    let size = u32::try_from(size_of::<AttributeTag>()).map_err(io::Error::other)?;
    // SAFETY: the file is open for the call, and the record is writable for the size given.
    if unsafe { GetFileInformationByHandleEx(entry.as_raw_handle(), ATTRIBUTE_TAG, &raw mut found, size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(found.attributes & REPARSE_POINT != 0 && found.reparse_tag == SOCKET_TAG)
}

/// The folder for this user's sockets when a home's own path is too long for a socket address: the user's one
/// [`endpoint_folder`](crate::endpoint_folder), which is private from here on. It depends on this process's account
/// alone, so the caller's check of the owner has nothing left to find.
pub fn short_endpoint_folder(_owner: &str) -> io::Result<String> {
    crate::endpoint_folder()
}

/// Hand `stream` to a child as one of its standard streams: refused on Windows, where a socket is not passed to a
/// child as a standard handle yet. The caller reports the refusal; nothing falls back to another channel.
pub fn stream_as_stdio(stream: LocalStream) -> io::Result<std::process::Stdio> {
    drop(stream);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "a connection cannot be handed to a child on Windows yet",
    ))
}

/// The connection this process was started with as its standard input: refused on Windows, as [`stream_as_stdio`]
/// is.
pub fn inherited_stream() -> io::Result<LocalStream> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "a connection cannot be inherited on Windows yet",
    ))
}

/// Whether a failed accept ran out of descriptors: never on Windows, which has no descriptor limit.
pub fn descriptors_exhausted(_error: &io::Error) -> bool {
    false
}

/// Whether a failed dial is still connecting: never on Windows, where a dial of a local socket answers at once.
pub fn connect_in_progress(_error: &io::Error) -> bool {
    false
}

/// Check that an accept can take a waiting caller: always, on Windows, which has no descriptor limit to probe.
pub fn accept_capacity() -> io::Result<()> {
    Ok(())
}

/// Connect once and return a nonblocking end. Connecting itself blocks: Windows reports why a connection failed only
/// to a blocking caller, and answers for a socket of this computer at once, also when the listener's queue is full.
pub fn dial_nonblocking(path: &str) -> io::Result<LocalStream> {
    let stream = LocalStream::connect(path)?;
    stream.set_nonblocking(true)?;
    Ok(stream)
}

/// Wait on one borrowed socket for input or output. A closed socket, hangup, error or shutdown of either end wakes its
/// owner.
///
/// The bound ends at a tick of the system's clock, about every 16 milliseconds. So a wait can end about that long after
/// its bound, and one with a bound shorter than a tick can end before it; a caller that needs at least that time
/// compares the clock itself.
pub fn wait_socket(stream: &LocalStream, writing: bool, milliseconds: i64) -> io::Result<bool> {
    let socket = number(&stream.0)?;
    let started = Instant::now();
    stream.1.wait(writing, || {
        // A wait that starts again waits only for the rest of its time.
        let passed = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        poll_socket(socket, writing, milliseconds.saturating_sub(passed).max(0))
    })
}

/// Write the remaining borrowed slice once and report how far the nonblocking send progressed.
pub fn write_socket(stream: &LocalStream, data: &[u8], offset: usize) -> io::Result<usize> {
    let remaining = data
        .get(offset..)
        .ok_or_else(|| io::Error::other("invalid socket write offset"))?;
    let mut writer = stream;
    writer.write(remaining)
}

/// Append at most `remaining` immediately available bytes to `payload`. A shared socket needs no exclusive borrow.
pub fn read_socket(stream: &LocalStream, payload: &mut Vec<u8>, remaining: u64) -> io::Result<usize> {
    stream.take(remaining).read_to_end(payload)
}

/// Obtain the process that established this endpoint from the kernel, never from a protocol message.
pub fn peer_pid(stream: &LocalStream) -> io::Result<i64> {
    let mut process = 0_u32;
    let mut returned = 0_u32;
    // SAFETY: the call writes one 32-bit process id and the count of bytes it wrote.
    check(unsafe {
        WSAIoctl(
            number(&stream.0)?,
            PEER_PROCESS,
            std::ptr::null(),
            0,
            (&raw mut process).cast(),
            4,
            &raw mut returned,
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    })?;
    Ok(i64::from(process))
}

/// One process's kernel identity, observed for as long as the probe is held. The probe keeps the process's handle, so
/// its number cannot come to name another process while it is observed.
#[derive(Clone, Debug)]
pub struct ProcessProbe(Option<Arc<OwnedHandle>>);

impl ProcessProbe {
    /// Begin observing `pid`. A process that is already gone gives a probe that reports it gone.
    pub fn open(pid: i64) -> io::Result<Self> {
        let process = u32::try_from(pid).map_err(io::Error::other)?;
        // SAFETY: the call takes plain integers.
        let handle = unsafe { OpenProcess(OBSERVE_PROCESS, 0, process) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER) {
                Ok(Self(None))
            } else {
                Err(error)
            };
        }
        // SAFETY: the call returned a new handle that nothing else owns.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        // Windows ignores the two low bits of a process id, so a number between two ids opens a neighbor.
        // SAFETY: the handle is owned and open.
        if unsafe { GetProcessId(handle.as_raw_handle()) } != process {
            return Ok(Self(None));
        }
        Ok(Self(Some(Arc::new(handle))))
    }

    /// Read the process's kernel start time, in 100 ns steps; None once it ended.
    pub fn stamp(&self) -> io::Result<Option<i64>> {
        let Some(process) = &self.0 else {
            return Ok(None);
        };
        // SAFETY: the handle is owned and carries the right to wait.
        match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => {}
            WAIT_FAILED => return Err(io::Error::last_os_error()),
            _ => return Ok(None),
        }
        let mut times = [0_u64; 4];
        let [created, exited, kernel, user] = &mut times;
        // SAFETY: the handle is owned and carries the query right, and each output is one writable 64-bit time.
        if unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) } == 0 {
            return Err(io::Error::last_os_error());
        }
        i64::try_from(*created).map(Some).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Read, Write};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use super::{
        LocalListener, LocalStream, MeetingPoint, SHARE_ALL, address, clear_meeting_points, hold, short_endpoint_folder,
    };

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Names the folder that a started process must find or use.
    const FOLDER: &str = "INCAN_TEST_ENDPOINT_FOLDER";
    /// The variable without which Windows starts no socket.
    const SYSTEM: &str = "SystemRoot";

    /// A pair carries bytes both ways, and its file is gone once it is made.
    fn assert_pair((mut near, mut far): (LocalStream, LocalStream)) -> TestResult {
        let mut byte = [0];
        near.write_all(b"a")?;
        far.read_exact(&mut byte)?;
        assert_eq!(&byte, b"a");
        far.write_all(b"b")?;
        near.read_exact(&mut byte)?;
        assert_eq!(&byte, b"b");
        Ok(())
    }

    /// Ending the writing wakes a send and a wait for room that a full connection holds, and both then report the end.
    /// A read that is blocked meanwhile goes on and still takes what the peer sends.
    #[test]
    fn an_ended_direction_leaves_the_other() -> TestResult {
        let (near, mut far) = LocalStream::pair()?;
        let (mut sender, mut reader, waiter) = (near.try_clone()?, near.try_clone()?, near.try_clone()?);
        let (sent, received) = std::sync::mpsc::channel();
        let (read, taken) = std::sync::mpsc::channel();
        let sending = std::thread::spawn(move || {
            let block = [7; 65_536];
            loop {
                if let Err(error) = sender.write(&block) {
                    return error.kind();
                }
                let _ = sent.send(());
            }
        });
        // The connection is full once no block has gone for a while.
        while received.recv_timeout(Duration::from_millis(500)).is_ok() {}
        let waiting = std::thread::spawn(move || super::wait_socket(&waiter, true, 10_000));
        std::thread::spawn(move || {
            let mut byte = [0];
            read.send(reader.read(&mut byte).map(|count| (count, byte[0])))
        });
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        near.shutdown(std::net::Shutdown::Write)?;
        assert_eq!(
            sending.join().map_err(|_| "the sender panicked")?,
            ErrorKind::BrokenPipe
        );
        assert!(waiting.join().map_err(|_| "the waiter panicked")??);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a wait outlasted the shutdown"
        );
        assert!(
            taken.recv_timeout(Duration::from_millis(200)).is_err(),
            "the read ended too"
        );
        far.write_all(b"x")?;
        assert_eq!(taken.recv_timeout(Duration::from_secs(5))??, (1, b'x'));
        Ok(())
    }

    /// Names in use are passed over, whether a listener has them, an ended one left them or they are plain files, and
    /// what has them stays as it was.
    #[test]
    fn a_pair_takes_the_first_free_name() -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-pair-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let root = folder.to_str().ok_or("the temporary folder is not Unicode")?;
        let live = LocalListener::bind(&format!("{root}\\live"))?;
        drop(LocalListener::bind(&format!("{root}\\left"))?);
        std::fs::write(folder.join("plain"), "kept")?;
        let mut names = ["live", "left", "plain", "free", "unused"].into_iter();
        let pair = LocalStream::pair_in(root, || Ok(names.next().ok_or(ErrorKind::NotFound)?.to_owned()));
        let plain = std::fs::read_to_string(folder.join("plain"))?;
        let left = std::fs::read_dir(&folder)?.count();
        let reached = LocalStream::connect(&format!("{root}\\live")).is_ok();
        drop(live);
        std::fs::remove_dir_all(&folder)?;
        assert_pair(pair?)?;
        assert_eq!(names.next(), Some("unused"));
        assert_eq!((plain.as_str(), left, reached), ("kept", 3, true));
        Ok(())
    }

    /// The names in a folder, in order.
    fn names(folder: &Path) -> std::io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(folder)? {
            names.push(entry?.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    /// Not a test of its own: a process that is ended while it has a meeting point.
    #[test]
    #[ignore = "a process that another test starts"]
    fn waits_at_a_meeting_point() -> TestResult {
        let Ok(folder) = std::env::var(FOLDER) else {
            return Ok(());
        };
        let _point = MeetingPoint::open(&folder, || Ok("pair-0000000000000001".to_owned()))?;
        std::fs::write(Path::new(&folder).join("ready"), "")?;
        std::io::stdin().read_line(&mut String::new())?;
        Ok(())
    }

    /// A process that is ended at its meeting point leaves no file.
    #[test]
    fn an_ended_process_leaves_no_meeting_point() -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-ended-pair-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let mut child = Command::new(std::env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "windows_sockets::tests::waits_at_a_meeting_point",
            ])
            .env(FOLDER, &folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let started = Instant::now();
        while !folder.join("ready").exists() && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let before = names(&folder)?;
        child.kill()?;
        child.wait()?;
        let after = names(&folder)?;
        std::fs::remove_dir_all(&folder)?;
        assert_eq!(before, ["pair-0000000000000001", "ready"]);
        assert_eq!(after, ["ready"]);
        Ok(())
    }

    /// Only a meeting point that nothing has open is cleared: not one in use, a plain file, or a socket of another
    /// name.
    #[test]
    fn only_a_left_meeting_point_is_cleared() -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-cleared-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let root = folder.to_str().ok_or("the temporary folder is not Unicode")?;
        for name in ["pair-00000000000000aa", "pair-short", "0123-w.sock"] {
            drop(LocalListener::bind(&format!("{root}\\{name}"))?);
        }
        std::fs::write(folder.join("pair-00000000000000bb"), "kept")?;
        let point = MeetingPoint::open(root, || Ok("pair-00000000000000cc".to_owned()))?;
        clear_meeting_points(root);
        let kept = names(&folder)?;
        let reached = LocalStream::connect(&point.path).is_ok();
        drop(point);
        let after = names(&folder)?;
        std::fs::remove_dir_all(&folder)?;
        assert!(reached);
        assert_eq!(
            kept,
            [
                "0123-w.sock",
                "pair-00000000000000bb",
                "pair-00000000000000cc",
                "pair-short"
            ]
        );
        assert_eq!(after, ["0123-w.sock", "pair-00000000000000bb", "pair-short"]);
        Ok(())
    }

    /// A file that is being cleared cannot be held, and makers that clear while others make their pairs do not disturb
    /// each other.
    #[test]
    fn makers_that_clear_do_not_disturb_each_other() -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-lost-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let root = folder.to_str().ok_or("the temporary folder is not Unicode")?;
        let path = format!("{root}\\s");
        let listener = LocalListener::bind(&path)?;
        let cleared = hold(&path, 0)?;
        let busy = hold(&path, SHARE_ALL).err().and_then(|error| error.raw_os_error());
        drop(cleared);
        let gone = hold(&path, SHARE_ALL).err().and_then(|error| error.raw_os_error());
        drop(listener);

        // Makers that all clear the folder while the others make their pairs.
        let results: Vec<_> = std::thread::scope(|scope| {
            let makers: Vec<_> = (0..6_u64)
                .map(|maker| {
                    scope.spawn(move || {
                        for count in 0..100_u64 {
                            clear_meeting_points(root);
                            let mut number = maker << 32 | count << 8;
                            LocalStream::pair_in(root, || {
                                number += 1;
                                Ok(format!("pair-{number:016x}"))
                            })?;
                        }
                        Ok::<_, std::io::Error>(())
                    })
                })
                .collect();
            makers.into_iter().map(std::thread::ScopedJoinHandle::join).collect()
        });
        clear_meeting_points(root);
        let left = names(&folder)?;
        std::fs::remove_dir_all(&folder)?;
        assert_eq!((busy, gone), (Some(32), Some(2)));
        for result in results {
            result.map_err(|_| "a maker panicked")??;
        }
        assert!(left.is_empty(), "{left:?}");
        Ok(())
    }

    /// A maker whose file is cleared after it is made and before it is held goes on with another name.
    #[test]
    fn a_cleared_file_is_given_up_for_another_name() -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-given-up-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let root = folder.to_str().ok_or("the temporary folder is not Unicode")?;
        let wanted = format!("{root}\\wanted");
        let ended = AtomicBool::new(false);
        let given_up = std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    while !ended.load(Ordering::Relaxed) {
                        drop(hold(&wanted, 0));
                    }
                });
            }
            let started = Instant::now();
            let mut given_up = Ok(false);
            while matches!(given_up, Ok(false)) && started.elapsed() < Duration::from_secs(20) {
                // The name is free here, and only this thread takes it, so a second name means that the file was lost.
                if Path::new(&wanted).symlink_metadata().is_ok() {
                    continue;
                }
                let mut names = ["wanted", "other"].into_iter();
                given_up = LocalStream::pair_in(root, || Ok(names.next().ok_or(ErrorKind::NotFound)?.to_owned()))
                    .map(|_| names.next().is_none());
            }
            ended.store(true, Ordering::Relaxed);
            given_up
        });
        std::fs::remove_dir_all(&folder)?;
        assert!(given_up?, "no file was cleared at that moment");
        Ok(())
    }

    /// Not a test of its own: a process that another test starts with the variables it chooses.
    #[test]
    #[ignore = "a process that another test starts"]
    fn pairs_with_few_variables() -> TestResult {
        let Some(folder) = std::env::var_os(FOLDER) else {
            return Ok(());
        };
        assert!(std::env::vars_os().count() <= 2);
        if std::env::var_os(SYSTEM).is_some() {
            assert_eq!(folder.to_str(), Some(short_endpoint_folder("")?.as_str()));
            return assert_pair(LocalStream::pair()?);
        }
        let refused = LocalStream::pair()
            .err()
            .ok_or("a socket was made without the variable")?;
        assert!(refused.to_string().contains(SYSTEM), "{refused}");
        Ok(())
    }

    /// A process that got only `SystemRoot` uses the same folder as its starter and makes a pair. Without that variable
    /// too, the failure names it.
    #[test]
    fn a_pair_needs_only_the_system_variable() -> TestResult {
        let folder = short_endpoint_folder("")?;
        let system = std::env::var_os(SYSTEM).ok_or("this process has no SystemRoot")?;
        for with_system in [true, false] {
            let mut child = Command::new(std::env::current_exe()?);
            child
                .args([
                    "--ignored",
                    "--exact",
                    "windows_sockets::tests::pairs_with_few_variables",
                ])
                .env_clear()
                .env(FOLDER, &folder);
            if with_system {
                child.env(SYSTEM, &system);
            }
            let output = child.output()?;
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "with SystemRoot: {with_system}: {text}");
            assert!(text.contains("1 passed"), "{text}");
        }
        Ok(())
    }

    /// The longest path a socket address holds has 107 bytes, counted in UTF-8. A longer one is refused by name.
    #[test]
    fn a_path_too_long_for_a_socket_is_named() -> TestResult {
        let path = format!("C:\\{}", "\u{e9}".repeat(52));
        assert_eq!(path.len(), 107);
        address(&path)?;
        let longer = format!("{path}x");
        let refused = address(&longer).err().ok_or("a longer path was taken")?;
        assert!(refused.to_string().contains(&longer) && refused.to_string().contains("107"));
        Ok(())
    }
}
