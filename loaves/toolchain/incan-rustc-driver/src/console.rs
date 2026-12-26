//! Request-scoped console streams. The serial worker restores its original streams before replying,
//! including after a caught panic, so diagnostics cannot become a later request's output.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as host;
#[cfg(windows)]
use windows as host;
#[cfg(windows)]
pub(crate) use windows::empty_error_file;

/// Saved original streams, restored before the request's completion frame is sent.
pub(crate) struct Capture {
    stdout: host::Original,
    stderr: host::Original,
    /// The request's files, open while the standard streams point at them.
    sinks: [File; 2],
    cwd: Option<PathBuf>,
    restored: bool,
}

impl Capture {
    /// Open private append-only sinks and redirect only this serialized request's process console.
    pub(crate) fn open(stdout: &Path, stderr: &Path, cwd: &Path) -> io::Result<Self> {
        Self::redirect(stdout, stderr, Some(cwd))
    }

    /// Keep a contained native compiler in the project directory its owner selected on spawn.
    pub(crate) fn open_current(stdout: &Path, stderr: &Path) -> io::Result<Self> {
        Self::redirect(stdout, stderr, None)
    }

    /// Replace the streams and change directory only for requests that supply a new working directory.
    fn redirect(stdout: &Path, stderr: &Path, cwd: Option<&Path>) -> io::Result<Self> {
        let sinks = [host::sink(stdout)?, host::sink(stderr)?];
        io::stdout().flush()?;
        io::stderr().flush()?;
        let saved = Self {
            stdout: host::original(host::STDOUT)?,
            stderr: host::original(host::STDERR)?,
            sinks,
            cwd: cwd.map(|_| std::env::current_dir()).transpose()?,
            restored: false,
        };
        if let Some(cwd) = cwd {
            std::env::set_current_dir(cwd)?;
        }
        let [out, err] = &saved.sinks;
        host::point(host::STDOUT, out)?;
        host::point(host::STDERR, err)?;
        Ok(saved)
    }

    /// Restore every process resource, preserving the first failure so the worker can retire before another request.
    pub(crate) fn restore(mut self) -> io::Result<()> {
        self.restored = true;
        self.restore_resources()
    }

    /// Attempt every restoration even if an earlier flush, stream replacement or directory change fails.
    fn restore_resources(&self) -> io::Result<()> {
        io::stdout()
            .flush()
            .and(io::stderr().flush())
            .and(host::restore(host::STDOUT, &self.stdout))
            .and(host::restore(host::STDERR, &self.stderr))
            .and(self.cwd.as_deref().map_or(Ok(()), std::env::set_current_dir))
    }
}

impl Drop for Capture {
    /// Flush request-local buffers and restore both originals even when compilation unwinds.
    fn drop(&mut self) {
        if !self.restored {
            let _ = self.restore_resources();
        }
    }
}

#[cfg(all(test, windows))]
mod screen_tests;
#[cfg(test)]
mod tests {
    use super::Capture;
    use std::fs;
    use std::io::{self, Write};
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// The variable that makes the test below the redirecting child, and names its folder.
    const CHILD: &str = "INCAN_TEST_REQUEST_CONSOLE";

    /// Write one line to each standard stream, past the test harness's own capture.
    fn say(text: &str) -> io::Result<()> {
        writeln!(io::stdout(), "out {text}")?;
        writeln!(io::stderr(), "err {text}")
    }

    /// Two requests in one process: each request's lines, and those of a program it starts, reach that request's files
    /// only, an unwinding request gives the streams back too, and the working folder is the request's while it runs.
    fn requests(folder: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let project = folder.join("project").canonicalize()?;
        let before = std::env::current_dir()?;
        say("before")?;
        let console = Capture::open(&folder.join("1.out"), &folder.join("1.err"), &project)?;
        say("first")?;
        assert_eq!(std::env::current_dir()?.canonicalize()?, project);
        let started = Command::new(std::env::current_exe()?)
            .args(["--exact", "no test has this name"])
            .stdin(Stdio::null())
            .status()?;
        assert!(started.success());
        console.restore()?;
        assert_eq!(std::env::current_dir()?, before);
        say("between")?;
        let unwound = std::panic::catch_unwind(|| {
            let _console = Capture::open_current(&folder.join("2.out"), &folder.join("2.err"));
            let _ = say("second");
            std::panic::resume_unwind(Box::new("ended early"));
        });
        assert!(unwound.is_err());
        say("after")?;
        Ok(())
    }

    /// The error file a process started with holds only what came after it was last emptied, from the file's start, and
    /// an error stream that is a pipe is left alone.
    #[cfg(windows)]
    #[test]
    fn an_error_file_is_emptied_between_requests() -> Result<(), Box<dyn std::error::Error>> {
        const EMPTIES: &str = "INCAN_TEST_EMPTIES_ERRORS";
        if std::env::var_os(EMPTIES).is_some() {
            super::empty_error_file()?;
            writeln!(io::stderr(), "a first request, longer than the second")?;
            super::empty_error_file()?;
            writeln!(io::stderr(), "a second")?;
            return Ok(());
        }
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("worker.errors");
        let mut child = Command::new(std::env::current_exe()?);
        child
            .args(["an_error_file_is_emptied_between_requests", "--nocapture"])
            .env(EMPTIES, "1");
        assert!(
            child
                .stdout(Stdio::null())
                .stderr(fs::File::create(&path)?)
                .status()?
                .success()
        );
        assert_eq!(fs::read_to_string(&path)?, "a second\n");
        let piped = String::from_utf8(child.stderr(Stdio::piped()).output()?.stderr)?;
        assert_eq!(piped, "a first request, longer than the second\na second\n");
        Ok(())
    }

    /// It runs in a process of its own because the streams and the working folder belong to the whole process.
    #[test]
    fn each_request_keeps_its_own_console() -> Result<(), Box<dyn std::error::Error>> {
        if let Some(folder) = std::env::var_os(CHILD) {
            return requests(Path::new(&folder));
        }
        let folder = tempfile::tempdir()?;
        fs::create_dir(folder.path().join("project"))?;
        fs::write(folder.path().join("2.out"), "kept\n")?;
        let output = Command::new(std::env::current_exe()?)
            .args(["each_request_keeps_its_own_console", "--nocapture"])
            .env(CHILD, folder.path())
            .output()?;
        let stderr = String::from_utf8(output.stderr)?;
        assert!(output.status.success(), "{stderr}");
        let read = |name: &str| fs::read_to_string(folder.path().join(name));
        let first = read("1.out")?;
        assert!(first.starts_with("out first\n"), "{first}");
        assert!(first.contains("running 0 tests"), "{first}");
        assert_eq!(read("1.err")?, "err first\n");
        assert_eq!(read("2.out")?, "kept\nout second\n");
        assert_eq!(read("2.err")?, "err second\n");
        let own = |text: &str| {
            text.lines()
                .filter(|line| line.starts_with("err "))
                .collect::<Vec<_>>()
                .join(",")
        };
        assert_eq!(own(&stderr), "err before,err between,err after");
        #[cfg(windows)]
        for name in ["1.out", "1.err", "2.err"] {
            let path = folder.path().join(name);
            assert!(incan_platform_clock::only_owner_reaches(
                path.to_str().ok_or("not Unicode")?
            )?);
        }
        Ok(())
    }
}
