//! The private job pipe a contained compiler is handed at start, and the jobs it takes from its caller's pool.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::process::{Command, Output};

use super::{Grant, end_unknown, run_contained};

/// The most extra jobs one start takes. POSIX guarantees an empty pipe holds at least `PIPE_BUF` bytes, which is never
/// under 512, and places a write of at most `PIPE_BUF` bytes whole, so the child fills its fresh pipe in one write
/// that cannot block before exec.
pub(super) const MOST_EXTRA_JOBS: u32 = 512;
const VARIABLE: &str = "CARGO_MAKEFLAGS";

/// Start one foreground compiler as `contained_compiler` does, handing it at most `most` extra jobs taken from `pool`
/// through a private job pipe, and returning them to `pool` once the compiler is known to have ended.
///
/// - Accounting: the compiler's own job is free, as for any rustc of the request. A start that takes n tokens writes n
///   into its pipe and runs with n + 1 jobs; an empty pool still leaves it one. `most` is capped at `MOST_EXTRA_JOBS`.
///   The jobs a compile takes are fixed for its life: a later-freed token does not reach it.
/// - The pool: `pool` must be a pipe opened with `O_NONBLOCK`; a blocking handle or one that is not a pipe is refused.
///   It is read until `most` tokens are taken or nothing is there, so a start never waits for a token another reader
///   took. The bytes taken are the bytes returned.
/// - Two facts: the compile's result and the pool's account are reported apart. Jobs that cannot be written back are
///   counted and explained beside a successful compile's output, and appended to a failed start's own error, which
///   keeps its kind and text first; neither turns a good compile into a failure.
/// - Privacy: the parent reserves two descriptor numbers by opening the null device close-on-exec, and the child
///   creates the pipe after its sweep, places its ends on those numbers and fills it, with async-signal-safe calls
///   only. A failure there aborts the start. The parent never holds the pipe, so no other start can inherit it; a
///   same-user process outside containment that reopens it through `/proc` is not an adversary in this model.
/// - `CARGO_MAKEFLAGS` names the two numbers for this start only, replacing the caller's value, which a guard puts back
///   afterwards, also when the start unwinds (the command is left without the variable if the caller had not set it).
///   The command is started once: on Linux it keeps the containment step it was given.
/// - The compiler is never signaled. If it has ended but its exit status was lost, its jobs return and the start fails.
///   If its end cannot be observed, its jobs stay out of the pool and the error says so: fewer jobs is the safe
///   direction.
///
/// The result adds how many jobs the compiler could run, how many could not be returned to the pool and why (zero and
/// empty when all were). None of them nor the descriptor numbers may enter a receipt, record, fingerprint or identity.
pub fn contained_compiler_with_jobs(
    command: &mut Command,
    read: Vec<String>,
    directories: Vec<String>,
    write: Vec<String>,
    execute: Vec<String>,
    pool: &File,
    most: u32,
) -> io::Result<(u32, Output, Vec<String>, u32, u32, String)> {
    let mut grant = Grant::new(read, directories, write, execute)?;
    let mut taken = TakenJobs::from_pool(pool, most.min(MOST_EXTRA_JOBS))?;
    let started = {
        let restore = CallerVariable::hold(command);
        JobPipe::reserve(taken.count()).and_then(|pipe| {
            restore.command.env(VARIABLE, pipe.makeflags());
            grant.job_pipe = Some(pipe);
            run_contained(restore.command, &grant)
        })
    };
    match started {
        Ok((pid, output, denied)) => {
            let jobs = taken.count() + 1;
            let (lost, reason) = taken.give_back().unwrap_or_default();
            Ok((pid, output, denied, jobs, lost, reason))
        }
        Err(error) if end_unknown(&error) => {
            let kept = taken.keep();
            Err(io::Error::new(
                error.kind(),
                format!("{error}; its {kept} jobs stay out of the pool"),
            ))
        }
        Err(error) => match taken.give_back() {
            None => Err(error),
            Some((_, reason)) => Err(io::Error::new(error.kind(), format!("{error}; {reason}"))),
        },
    }
}

/// The caller's own `CARGO_MAKEFLAGS`, put back on its command when the start ends or unwinds.
struct CallerVariable<'a> {
    command: &'a mut Command,
    value: Option<Option<OsString>>,
}

impl<'a> CallerVariable<'a> {
    /// Keep the caller's `CARGO_MAKEFLAGS` of `command`, set or not, to put back when the guard drops.
    fn hold(command: &'a mut Command) -> Self {
        let value = command
            .get_envs()
            .find(|(name, _)| *name == VARIABLE)
            .map(|(_, value)| value.map(ToOwned::to_owned));
        Self { command, value }
    }
}

impl Drop for CallerVariable<'_> {
    fn drop(&mut self) {
        match self.value.take() {
            Some(Some(value)) => self.command.env(VARIABLE, value),
            _ => self.command.env_remove(VARIABLE),
        };
    }
}

/// Open the job pool at `path` for reading and writing without blocking: the handle `contained_compiler_with_jobs`
/// takes its jobs through. It is a description of its own, so the pool's other handles keep their flags. What was
/// opened must be a named pipe; anything else, such as a regular file, is refused before a byte is read or written.
pub fn open_job_pool(path: &str) -> io::Result<File> {
    let pool = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    require_named_pipe(&pool)?;
    Ok(pool)
}

/// Refuse a pool handle whose opened description is not a pipe, judged by the handle rather than by any path.
fn require_named_pipe(pool: &File) -> io::Result<()> {
    if pool.metadata()?.file_type().is_fifo() {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "a job pool must be a named pipe",
    ))
}

/// Tokens taken from a pool for one start, kept as the bytes read, with the caller's own handle they return through,
/// so the start holds no descriptor more.
struct TakenJobs<'a> {
    pool: &'a File,
    tokens: Vec<u8>,
}

impl<'a> TakenJobs<'a> {
    /// Read up to `most` tokens from a non-blocking `pool`, stopping when the read reports that nothing is there.
    fn from_pool(pool: &'a File, most: u32) -> io::Result<Self> {
        // SAFETY: F_GETFL only reads the status flags of the caller's live descriptor.
        let flags = unsafe { libc::fcntl(pool.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if flags & libc::O_NONBLOCK == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a job pool handle must be opened with O_NONBLOCK",
            ));
        }
        require_named_pipe(pool)?;
        let mut taken = Self {
            pool,
            tokens: Vec::new(),
        };
        let mut buffer = [0u8; MOST_EXTRA_JOBS as usize];
        while taken.tokens.len() < most as usize {
            let wanted = most as usize - taken.tokens.len();
            match taken.pool.read(&mut buffer[..wanted]) {
                Ok(0) => break,
                Ok(count) => taken.tokens.extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(taken)
    }

    /// The number of tokens taken.
    fn count(&self) -> u32 {
        self.tokens.len() as u32
    }

    /// Write every token back; tokens that cannot be written are counted and explained, never dropped silently.
    fn give_back(&mut self) -> Option<(u32, String)> {
        let tokens = std::mem::take(&mut self.tokens);
        let mut written = 0;
        let mut failure = String::from("the pool took no more");
        while written < tokens.len() {
            match self.pool.write(&tokens[written..]) {
                Ok(0) => break,
                Ok(count) => written += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    failure = error.to_string();
                    break;
                }
            }
        }
        let lost = (tokens.len() - written) as u32;
        (lost > 0).then(|| {
            (
                lost,
                format!("{lost} jobs could not be returned to the pool: {failure}"),
            )
        })
    }

    /// Hold the tokens back for good, returning how many.
    fn keep(&mut self) -> u32 {
        let kept = self.count();
        self.tokens.clear();
        kept
    }
}

impl Drop for TakenJobs<'_> {
    /// Only an unwinding start reaches here with tokens; return them as far as the pool takes them.
    fn drop(&mut self) {
        if !self.tokens.is_empty() {
            let _ = self.give_back();
        }
    }
}

/// The two descriptor numbers a contained compiler's job pipe will occupy, reserved in the parent.
///
/// Each is the null device opened close-on-exec in one step, so no start inherits it; the child replaces both with
/// the ends of the pipe it creates. Nothing constructs one from a descriptor the caller holds.
pub(super) struct JobPipe {
    read: File,
    write: File,
    extra: u32,
}

impl JobPipe {
    /// Reserve the pipe's two descriptor numbers by opening the null device twice, for `extra` jobs; refuses numbers a
    /// standard stream would take.
    fn reserve(extra: u32) -> io::Result<Self> {
        let read = File::open("/dev/null")?;
        let write = File::open("/dev/null")?;
        if read.as_raw_fd() <= 2 || write.as_raw_fd() <= 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a job pipe end would take a standard stream's descriptor",
            ));
        }
        Ok(Self { read, write, extra })
    }

    /// The make flags that name the two numbers as the child sees them; the compiler's own job is the `+ 1`.
    fn makeflags(&self) -> String {
        let (read, write) = (self.read.as_raw_fd(), self.write.as_raw_fd());
        format!("-j{} --jobserver-auth={read},{write}", self.extra + 1)
    }

    /// The two numbers and the extra jobs, capped at `MOST_EXTRA_JOBS`, that the child creates its pipe with.
    pub(super) fn child(&self) -> ChildJobPipe {
        ChildJobPipe {
            read: self.read.as_raw_fd(),
            write: self.write.as_raw_fd(),
            extra: self.extra.min(MOST_EXTRA_JOBS),
        }
    }
}

/// What a child needs to create its job pipe between fork and exec: plain numbers only.
#[derive(Clone, Copy)]
pub(super) struct ChildJobPipe {
    read: RawFd,
    write: RawFd,
    extra: u32,
}

/// In a child after its sweep: create the job pipe, place its ends on the reserved numbers open across exec, and
/// write its extra jobs in one write. Only async-signal-safe calls, and no allocation; a failure aborts the start.
///
/// # Safety
///
/// Call it only in a forked child between fork and exec, after the descriptor sweep: it replaces whatever the two
/// reserved numbers name with the pipe's ends.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) unsafe fn create_job_pipe(pipe: Option<ChildJobPipe>) -> io::Result<()> {
    let Some(pipe) = pipe else {
        return Ok(());
    };
    let mut ends = [0 as RawFd; 2];
    // SAFETY: pipe, dup2 and close act on this child's own descriptors. The reserved numbers are open in the child, so
    // a new pipe end never lands on them, and dup2 leaves the targets open across exec.
    unsafe {
        if libc::pipe(ends.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        for (end, target) in [(ends[0], pipe.read), (ends[1], pipe.write)] {
            if libc::dup2(end, target) < 0 || libc::close(end) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    let tokens = [b'+'; MOST_EXTRA_JOBS as usize];
    let wanted = pipe.extra as usize;
    if wanted == 0 {
        return Ok(());
    }
    loop {
        // SAFETY: the buffer is live for the call and `wanted` is at most its length and at most PIPE_BUF.
        let written = unsafe { libc::write(pipe.write, tokens.as_ptr().cast(), wanted) };
        if written >= 0 {
            if written as usize == wanted {
                return Ok(());
            }
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
