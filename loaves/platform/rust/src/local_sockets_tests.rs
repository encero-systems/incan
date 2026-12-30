//! Local connections and process probes behave the same on every host.

use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{
    LocalListener, LocalStream, ProcessProbe, dial_nonblocking, is_socket, listener_descriptor, peer_pid, read_socket,
    short_endpoint_folder, stream_descriptor, wait_readable, wait_socket, write_socket,
};

/// What a fallible test returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A socket path of this test process, removed with its value.
struct SocketPath(PathBuf);

impl SocketPath {
    /// A free path that carries `name`.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("incan-t{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    /// The path as the calls take it.
    fn text(&self) -> Result<&str, &'static str> {
        self.0.to_str().ok_or("the temporary folder is not Unicode")
    }
}

impl Drop for SocketPath {
    /// Remove the socket file.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A dial reaches a listener by its path, also one outside ASCII, and each end knows the process at the other.
#[test]
fn a_dial_reaches_its_listener() -> TestResult {
    let path = SocketPath::new("dial-é");
    let listener = LocalListener::bind(path.text()?)?;
    assert!(
        std::fs::symlink_metadata(&path.0).is_ok(),
        "the socket has another name"
    );
    listener.set_nonblocking(true)?;
    let none = listener.accept().err().map(|error| error.kind());
    assert_eq!(none, Some(ErrorKind::WouldBlock));
    assert!(!wait_readable(&[listener_descriptor(&listener)], 0)?);
    let near = dial_nonblocking(path.text()?)?;
    assert!(wait_readable(&[listener_descriptor(&listener)], 5_000)?);
    let (mut far, _address) = listener.accept()?;
    let this = i64::from(std::process::id());
    assert_eq!((peer_pid(&near)?, peer_pid(&far)?), (this, this));
    assert_eq!(write_socket(&near, b"-one frame", 1)?, 9);
    let mut received = [0; 9];
    far.read_exact(&mut received)?;
    assert_eq!(&received, b"one frame");
    Ok(())
}

/// A path without a file is not found, one whose listener is gone refuses, and an impossible path is invalid.
#[test]
fn a_dial_says_why_nobody_answers() -> TestResult {
    let path = SocketPath::new("gone");
    let kind = |path: &str| dial_nonblocking(path).err().map(|error| error.kind());
    assert_eq!(kind(path.text()?), Some(ErrorKind::NotFound));
    drop(LocalListener::bind(path.text()?)?);
    assert_eq!(kind(path.text()?), Some(ErrorKind::ConnectionRefused));
    assert!(
        LocalListener::bind(path.text()?).is_err(),
        "a used path was bound again"
    );
    assert_eq!(kind(""), Some(ErrorKind::InvalidInput));
    assert_eq!(kind(&"x".repeat(200)), Some(ErrorKind::InvalidInput));
    Ok(())
}

/// A listener whose queue is full answers a dial at once instead of blocking the caller.
#[test]
fn a_full_queue_does_not_block_a_dial() -> TestResult {
    let path = SocketPath::new("full");
    let listener = LocalListener::bind(path.text()?)?;
    // A Unix listener queues as many callers as the host allows, 4,096 on current Linux and more than the dials below
    // make; listening again with a queue of one lets a few dials fill it on every Unix host.
    #[cfg(unix)]
    {
        let descriptor = i32::try_from(listener_descriptor(&listener))?;
        // SAFETY: the descriptor is the live listener's, and listen only sets the length of its queue.
        if unsafe { libc::listen(descriptor, 1) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    let (sent, received) = std::sync::mpsc::channel();
    let target = path.text()?.to_owned();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        while held.len() < 2_000 {
            match dial_nonblocking(&target) {
                Ok(stream) => held.push(stream),
                Err(error) => {
                    let _ = sent.send(error.kind());
                    return;
                }
            }
        }
    });
    let kind = received.recv_timeout(Duration::from_secs(20))?;
    assert!(
        matches!(kind, ErrorKind::ConnectionRefused | ErrorKind::WouldBlock),
        "{kind:?}"
    );
    Ok(())
}

/// A nonblocking end reads what is there and then reports that nothing is; peeking consumes nothing.
#[test]
fn a_read_takes_only_waiting_bytes() -> TestResult {
    let (near, mut far) = LocalStream::pair()?;
    near.set_nonblocking(true)?;
    let mut payload = Vec::new();
    assert!(!wait_socket(&near, false, 20)?);
    let kind = |result: std::io::Result<usize>| result.err().map(|error| error.kind());
    assert_eq!(kind(read_socket(&near, &mut payload, 8)), Some(ErrorKind::WouldBlock));
    far.write_all(b"abcdef")?;
    assert!(wait_socket(&near, false, 5_000)?);
    // The standard library's own peek is unstable, so only the Windows type is asked here.
    #[cfg(windows)]
    assert_eq!(near.peek(&mut [0; 1])?, 1);
    assert_eq!(read_socket(&near, &mut payload, 4)?, 4);
    // The bytes read before the end of what is waiting stay in the buffer beside the error.
    assert_eq!(kind(read_socket(&near, &mut payload, 8)), Some(ErrorKind::WouldBlock));
    assert_eq!(payload, b"abcdef");
    drop(far);
    assert!(wait_socket(&near, false, 5_000)?);
    assert_eq!(read_socket(&near, &mut payload, 8)?, 0);
    Ok(())
}

/// A connection that takes no more bytes reports it, a wait for room ends only once the peer reads, and nothing is
/// lost.
#[test]
fn a_full_connection_waits_for_its_reader() -> TestResult {
    let (near, far) = LocalStream::pair()?;
    near.set_nonblocking(true)?;
    let block = [7_u8; 65_536];
    let mut written = 0;
    loop {
        match write_socket(&near, &block, 0) {
            Ok(count) => written += count,
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) => return Err(error.into()),
        }
        assert!(written < 1 << 28, "the connection never filled");
    }
    assert!(!wait_socket(&near, true, 50)?, "a full connection reported room");
    far.set_nonblocking(true)?;
    let mut payload = Vec::new();
    while payload.len() < written {
        match read_socket(&far, &mut payload, 1 << 28) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                wait_socket(&far, false, 1_000)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    assert_eq!(payload.len(), written);
    assert!(
        wait_socket(&near, true, 5_000)?,
        "an emptied connection reported no room"
    );
    Ok(())
}

/// Shutting one end down wakes a wait and a blocking read on that same end while the peer keeps its own end open, a
/// later wait returns at once, and the peer's blocking read sees the end of the stream.
#[test]
fn a_shutdown_wakes_both_ends() -> TestResult {
    let (near, mut far) = LocalStream::pair()?;
    let waiting = near.try_clone()?;
    let descriptor = stream_descriptor(&waiting);
    let mut blocked = near.try_clone()?;
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || sent.send(blocked.read(&mut [0; 1]).ok()));
    let waiter = std::thread::spawn(move || {
        let started = Instant::now();
        (
            wait_socket(&waiting, false, 10_000).is_ok_and(|ready| ready),
            started.elapsed(),
        )
    });
    // The reader gives its end back, so it is open for the whole test.
    let reader = std::thread::spawn(move || (far.read(&mut [0; 1]).ok(), far));
    std::thread::sleep(Duration::from_millis(100));
    assert!(descriptor >= 0);
    near.shutdown(Shutdown::Both)?;
    let (woken, after) = waiter.join().map_err(|_| "the waiter panicked")?;
    assert!(
        woken && after < Duration::from_secs(5),
        "the wait outlasted the shutdown"
    );
    assert_eq!(received.recv_timeout(Duration::from_secs(5))?, Some(0));
    assert!(wait_socket(&near, false, 0)?, "a later wait found the end open");
    let (end, _far) = reader.join().map_err(|_| "the reader panicked")?;
    assert_eq!(end, Some(0));
    Ok(())
}

/// A bounded blocking read ends with an error instead of waiting for a silent peer.
#[test]
fn a_bounded_read_ends() -> TestResult {
    let (mut near, _far) = LocalStream::pair()?;
    near.set_read_timeout(Some(Duration::from_millis(50)))?;
    let kind = near.read(&mut [0; 1]).err().map(|error| error.kind());
    assert!(
        matches!(kind, Some(ErrorKind::WouldBlock | ErrorKind::TimedOut)),
        "{kind:?}"
    );
    assert!(near.set_read_timeout(Some(Duration::ZERO)).is_err());
    Ok(())
}

/// Start a program that waits for a line, so it runs until its input is closed.
fn waiting_child() -> std::io::Result<std::process::Child> {
    let (shell, arguments) = if cfg!(windows) {
        ("cmd", ["/c", "set /p line="])
    } else {
        ("/bin/sh", ["-c", "read line"])
    };
    Command::new(shell)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
}

/// A probe gives a running process one unchanging start time, and none once it ended, however it is asked.
#[test]
fn a_probe_reports_a_process_until_it_ends() -> TestResult {
    let mut child = waiting_child()?;
    let pid = i64::from(child.id());
    let probe = ProcessProbe::open(pid)?;
    let started = probe.stamp()?;
    assert!(started.is_some());
    assert_eq!(probe.clone().stamp()?, started);
    assert_eq!(ProcessProbe::open(pid)?.stamp()?, started);
    drop(child.stdin.take());
    child.wait()?;
    assert_eq!(probe.stamp()?, None);
    assert_eq!(ProcessProbe::open(pid)?.stamp()?, None);
    Ok(())
}

/// A number that no process has gives a probe that reports it gone, also one that Windows rounds to a running process;
/// a number that no process can have, too large or negative, is an error.
#[test]
fn a_probe_of_no_process_reports_none() -> TestResult {
    if cfg!(windows) {
        for near in 1..4 {
            let pid = i64::from(std::process::id()) + near;
            assert_eq!(ProcessProbe::open(pid)?.stamp()?, None, "{near} above this process");
        }
        assert_eq!(ProcessProbe::open(i64::from(u32::MAX - 3))?.stamp()?, None);
    }
    assert!(ProcessProbe::open(1 << 40).is_err());
    assert!(
        ProcessProbe::open(-1).is_err(),
        "a negative number is probed as a process that ended"
    );
    Ok(())
}

/// A bound socket file reads as a socket and a plain file does not, also on Windows, where the standard library sees
/// a socket file as a plain one. A missing entry is an error, never "not a socket".
#[test]
fn a_socket_file_is_told_from_a_plain_file() -> TestResult {
    let socket = SocketPath::new("kind");
    let _listener = LocalListener::bind(socket.text()?)?;
    assert!(is_socket(socket.text()?, false)?);
    assert!(is_socket(socket.text()?, true)?);
    let plain = SocketPath::new("plain");
    std::fs::write(&plain.0, "")?;
    assert!(!is_socket(plain.text()?, false)?);
    assert!(is_socket(SocketPath::new("missing").text()?, false).is_err());
    Ok(())
}

/// A path names one entry: a pattern that would match a socket names none, and a folder, a file with a long path and
/// one of a listener that is gone are each told as they are.
#[test]
fn a_socket_check_reads_exactly_the_named_entry() -> TestResult {
    let folder = SocketPath::new("exact");
    let deep = folder.0.join("d".repeat(130)).join("e".repeat(130));
    std::fs::create_dir_all(&deep)?;
    let result = named_entries(&folder.0, &deep);
    std::fs::remove_dir_all(&folder.0)?;
    result
}

/// The assertions of the test above, over folders it removes afterwards.
fn named_entries(folder: &std::path::Path, deep: &std::path::Path) -> TestResult {
    let check = |path: PathBuf| is_socket(path.to_str().unwrap_or_default(), false);
    drop(LocalListener::bind(
        folder.join("s.sock").to_str().ok_or("not Unicode")?,
    )?);
    assert!(check(folder.join("s.sock"))?, "a socket file without a listener");
    assert!(check(folder.join("s.*")).is_err(), "a pattern named a socket");
    assert!(!check(folder.to_path_buf())?);
    std::fs::write(deep.join("plain"), "")?;
    assert!(!check(deep.join("plain"))?);
    let missing = check(deep.join("missing")).err().map(|error| error.kind());
    assert_eq!(missing, Some(ErrorKind::NotFound));
    Ok(())
}

/// The short folder for sockets is an absolute path that names nothing of another owner.
#[test]
fn the_short_socket_folder_is_absolute() -> TestResult {
    let folder = short_endpoint_folder("501")?;
    assert!(std::path::Path::new(&folder).is_absolute());
    if cfg!(unix) {
        assert_eq!(folder, "/tmp/i-501");
    }
    Ok(())
}

/// A read that ran out of time costs nothing: what the peer sends later arrives whole. Without a time a read waits
/// again.
#[test]
fn a_read_after_its_time_loses_nothing() -> TestResult {
    let (mut near, mut far) = LocalStream::pair()?;
    near.set_read_timeout(Some(Duration::from_millis(20)))?;
    let mut read = [0; 3];
    for _ in 0..5 {
        assert!(near.read(&mut read).is_err());
        far.write_all(b"abc")?;
        near.read_exact(&mut read)?;
        assert_eq!(std::mem::take(&mut read), *b"abc");
    }
    near.set_read_timeout(None)?;
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        far.write_all(b"def")
    });
    near.read_exact(&mut read)?;
    writer.join().map_err(|_| "the writer panicked")??;
    assert_eq!(&read, b"def");
    Ok(())
}

/// The end of a stream stays open while a clone of it does.
#[test]
fn a_clone_keeps_its_end_open() -> TestResult {
    let (near, mut far) = LocalStream::pair()?;
    let mut kept = near.try_clone()?;
    drop(near);
    kept.write_all(b"a")?;
    far.read_exact(&mut [0; 1])?;
    assert!(!wait_socket(&far, false, 20)?, "the peer saw an end");
    drop(kept);
    assert_eq!(far.read(&mut [0; 1])?, 0);
    Ok(())
}

/// A program that is started while a connection is open does not keep it: its peer sees the end once this process drops
/// its last owner of the end, though the program still runs.
#[test]
fn a_started_program_does_not_keep_a_connection() -> TestResult {
    let (near, mut far) = LocalStream::pair()?;
    let clone = near.try_clone()?;
    let mut child = waiting_child()?;
    drop((near, clone));
    let ended = wait_socket(&far, false, 2_000);
    child.kill()?;
    child.wait()?;
    assert!(ended?, "the started program kept the connection open");
    assert_eq!(far.read(&mut [0; 1])?, 0);
    Ok(())
}

/// A connection that a nonblocking listener takes waits for its input on Windows as on Unix.
#[cfg(windows)]
#[test]
fn a_taken_connection_waits_whatever_its_listener_does() -> TestResult {
    let path = SocketPath::new("taken");
    let listener = LocalListener::bind(path.text()?)?;
    listener.set_nonblocking(true)?;
    let mut near = LocalStream::connect(path.text()?)?;
    let (mut far, _address) = listener.accept()?;
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        near.write_all(b"late").map(|()| near)
    });
    let mut read = [0; 4];
    far.read_exact(&mut read)?;
    writer.join().map_err(|_| "the writer panicked")??;
    assert_eq!(&read, b"late");
    Ok(())
}

/// A link in the place of a socket is not a socket, whatever is asked, and is not followed.
#[cfg(windows)]
#[test]
fn a_link_is_no_socket() -> TestResult {
    let (target, link) = (SocketPath::new("led"), SocketPath::new("link"));
    std::fs::create_dir(&target.0)?;
    let inside = target.0.join("s");
    let _listener = LocalListener::bind(inside.to_str().ok_or("not Unicode")?)?;
    incan_std_primitives::links::create_junction(&target.0, &link.0)?;
    let seen = [false, true].map(|follow| is_socket(link.0.to_str().unwrap_or_default(), follow));
    let through = is_socket(link.0.join("s").to_str().ok_or("not Unicode")?, false);
    incan_std_primitives::links::remove_junction(&link.0)?;
    std::fs::remove_dir_all(&target.0)?;
    for socket in seen {
        assert!(!socket?);
    }
    assert!(through?, "a socket in a linked folder was not found");
    Ok(())
}

/// Windows refuses to hand a connection to a child and to take one from a starter, and names no other way.
#[cfg(windows)]
#[test]
fn a_connection_is_not_handed_to_a_child() -> TestResult {
    let (near, mut far) = LocalStream::pair()?;
    let refused = super::stream_as_stdio(near).err().map(|error| error.kind());
    assert_eq!(refused, Some(ErrorKind::Unsupported));
    assert_eq!(far.read(&mut [0; 1])?, 0, "the refused end stayed open");
    let refused = super::inherited_stream().err().map(|error| error.kind());
    assert_eq!(refused, Some(ErrorKind::Unsupported));
    Ok(())
}
