//! An anonymous pipe whose ends are files, for code that reads or writes only files.

use std::fs::File;
use std::io;

/// The read end and the write end of a new anonymous pipe.
///
/// A read waits for bytes and gives the end of the file once every write end is closed. The pipe holds little, so the
/// two ends belong on two threads. Neither end can seek. A child that is started later inherits neither end, so it
/// cannot keep the pipe open.
pub fn pipe_files() -> io::Result<(File, File)> {
    let (reader, writer) = io::pipe()?;
    #[cfg(unix)]
    {
        use std::os::fd::OwnedFd;
        Ok((File::from(OwnedFd::from(reader)), File::from(OwnedFd::from(writer))))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::OwnedHandle;
        Ok((
            File::from(OwnedHandle::from(reader)),
            File::from(OwnedHandle::from(writer)),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::pipe_files;
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Bytes arrive in order, and a closed write end is the end of the file.
    #[test]
    fn bytes_arrive_in_order_and_then_the_end() -> TestResult {
        let (mut reader, mut writer) = pipe_files()?;
        writer.write_all(b"first ")?;
        writer.write_all(b"second")?;
        drop(writer);
        let mut text = String::new();
        reader.read_to_string(&mut text)?;
        assert_eq!(text, "first second");
        assert_eq!(reader.read(&mut [0; 8])?, 0);
        Ok(())
    }

    /// A stream far larger than the pipe passes from one thread to another unchanged.
    #[test]
    fn a_large_stream_passes_between_threads() -> TestResult {
        let (mut reader, mut writer) = pipe_files()?;
        let sent: Vec<u8> = (0..5_000_000_u32)
            .map(|number| number.to_le_bytes()[0] ^ number.to_le_bytes()[1])
            .collect();
        let expected = sent.clone();
        let sender = std::thread::spawn(move || writer.write_all(&sent));
        let mut received = Vec::new();
        reader.read_to_end(&mut received)?;
        sender.join().map_err(|_| "the writer panicked")??;
        assert!(received == expected);
        Ok(())
    }

    /// Started by the test below: run until the input ends.
    #[test]
    #[ignore = "started as a child process by a_child_does_not_keep_the_pipe_open"]
    fn a_child_that_waits() -> TestResult {
        std::io::stdin().read_to_end(&mut Vec::new())?;
        Ok(())
    }

    /// The end of the file arrives while a child that was started with the pipe open still runs.
    #[test]
    fn a_child_does_not_keep_the_pipe_open() -> TestResult {
        let (mut reader, writer) = pipe_files()?;
        let mut child = Command::new(std::env::current_exe()?)
            .args(["pipes::tests::a_child_that_waits", "--exact", "--ignored"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        drop(writer);
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(reader.read(&mut [0; 8])));
        let read = ended.recv_timeout(std::time::Duration::from_secs(20));
        let running = child.try_wait()?.is_none();
        drop(child.stdin.take());
        child.wait()?;
        assert_eq!(read??, 0);
        assert!(running);
        Ok(())
    }

    /// Windows itself says that neither handle is inheritable.
    #[cfg(windows)]
    #[test]
    fn neither_handle_is_inheritable() -> TestResult {
        use std::os::windows::io::AsRawHandle;

        const HANDLE_FLAG_INHERIT: u32 = 1;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Read a handle's flags; zero on failure.
            fn GetHandleInformation(handle: *mut std::ffi::c_void, flags: *mut u32) -> i32;
        }
        let (reader, writer) = pipe_files()?;
        for end in [&reader, &writer] {
            let mut flags = u32::MAX;
            // SAFETY: the handle is open and the flags are writable.
            assert_ne!(unsafe { GetHandleInformation(end.as_raw_handle(), &raw mut flags) }, 0);
            assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
        }
        Ok(())
    }
}
