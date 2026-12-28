//! OS containment for a single compiler child. Oven constructs the grant from the selected unit (#1486, #3512).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

mod elf_loader;
#[cfg(unix)]
mod job_pipe;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(test, target_os = "macos"))]
mod macho_loader;
#[cfg(target_os = "macos")]
mod macos;
mod native_file;
mod program;

pub use elf_loader::own_program_loader;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use job_pipe::{ChildJobPipe, JobPipe, create_job_pipe};
pub use job_pipe::{contained_compiler_with_jobs, open_job_pool};
pub use program::{ProgramContainment, contained_program, refuse_writable_executable_grants};

/// Hosts without descriptor-numbered pipes start no contained compiler, so they open no job pool.
#[cfg(not(unix))]
mod job_pipe {
    use std::fs::File;
    use std::io;
    use std::process::{Command, Output};

    /// Refuse: this host has no job pool to open.
    pub fn open_job_pool(_path: &str) -> io::Result<File> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no job pool on this host"))
    }

    /// Refuse, as `contained_compiler` does on this host.
    pub fn contained_compiler_with_jobs(
        _command: &mut Command,
        _read: Vec<String>,
        _directories: Vec<String>,
        _write: Vec<String>,
        _execute: Vec<String>,
        _pool: &File,
        _most: u32,
    ) -> io::Result<(u32, Output, Vec<String>, u32, u32, String)> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no compiler containment mechanism for this host",
        ))
    }
}

/// Start one foreground compiler under an immutable filesystem grant. Its only inherited channels are the
/// null input and captured output streams; `contained_compiler_with_jobs` adds a private job pipe. Linux reports
/// pre-exec setup failures through the spawn error pipe. The command is started once: on Linux it keeps the
/// containment step it was given.
pub fn contained_compiler(
    command: &mut Command,
    read: Vec<String>,
    directories: Vec<String>,
    write: Vec<String>,
    execute: Vec<String>,
) -> io::Result<(u32, Output, Vec<String>)> {
    let grant = Grant::new(read, directories, write, execute)?;
    run_contained(command, &grant)
}

/// Dispatch a prepared grant to this host's containment mechanism.
fn run_contained(command: &mut Command, grant: &Grant) -> io::Result<(u32, Output, Vec<String>)> {
    #[cfg(target_os = "linux")]
    {
        linux::run(command, grant)
    }
    #[cfg(target_os = "macos")]
    {
        let (pid, output) = macos::run(command, grant)?;
        Ok((pid, output, Vec::new()))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (command, grant);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no compiler containment mechanism for this host",
        ))
    }
}

/// Start a persistent compiler with the same immutable grant as a foreground compiler. Its owner drains the
/// response streams and closes the request pipe when retiring it.
fn spawn_contained_compiler(
    command: &mut Command,
    read: Vec<String>,
    directories: Vec<String>,
    write: Vec<String>,
    execute: Vec<String>,
) -> io::Result<Child> {
    spawn_contained(command, &Grant::new(read, directories, write, execute)?)
}

/// Dispatch a prepared grant to this host's containment mechanism for a persistent compiler.
fn spawn_contained(command: &mut Command, grant: &Grant) -> io::Result<Child> {
    #[cfg(target_os = "linux")]
    {
        linux::spawn(command, grant)
    }
    #[cfg(target_os = "macos")]
    {
        spawn_piped(&mut macos::prepare_compiler(command, grant)?)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (command, grant);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no compiler containment mechanism for this host",
        ))
    }
}

/// Own the sole request writer and response reader of a compiler whose OS authority is fixed at spawn.
#[derive(Debug)]
pub struct CompilerPipe {
    child: Child,
    request: ChildStdin,
    response: BufReader<ChildStdout>,
    /// Holds a relaxed compiler and what it starts, and ends them when it is dropped or this process ends.
    #[cfg(windows)]
    job: Option<crate::windows_host::Job>,
}

impl CompilerPipe {
    /// Start a governed compiler and require its startup response before accepting a handoff.
    pub fn governed(
        command: &mut Command,
        read: Vec<String>,
        directories: Vec<String>,
        write: Vec<String>,
        execute: Vec<String>,
    ) -> io::Result<Self> {
        Self::connect(spawn_contained_compiler(command, read, directories, write, execute)?)
    }

    /// Start one explicitly relaxed request, using the same pipe and no containment claim.
    #[cfg(not(windows))]
    pub fn relaxed(command: &mut Command) -> io::Result<Self> {
        Self::connect(spawn_piped(command)?)
    }

    /// Start one explicitly relaxed request, using the same pipe and no containment claim. A job holds the compiler and
    /// what it starts, so its linker ends with it.
    #[cfg(windows)]
    pub fn relaxed(command: &mut Command) -> io::Result<Self> {
        let command = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (child, job) = crate::windows_host::spawn_in_job(command, true)?;
        job.end_with_its_handle()?;
        let mut compiler = Self::connect(child)?;
        compiler.job = Some(job);
        Ok(compiler)
    }

    /// Keep ownership of the child in the service that selected its grant.
    fn connect(mut child: Child) -> io::Result<Self> {
        let request = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing compiler request pipe"))?;
        let response = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing compiler response pipe"))?;
        let mut compiler = Self {
            child,
            request,
            response: BufReader::new(response),
            #[cfg(windows)]
            job: None,
        };
        if compiler.reply()? != "incan.rustc-handoff-worker/1" {
            return Err(io::Error::other("unrecognized compiler handoff worker"));
        }
        Ok(compiler)
    }

    /// Identify the retained child that completed a request.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Run one packet staged in the worker's exchange. A transport failure never submits that request again.
    pub fn compile(&mut self) -> io::Result<i32> {
        self.request.write_all(b"compile\n")?;
        self.request.flush()?;
        self.reply()?.parse::<i32>().map_err(io::Error::other)
    }

    /// Require one complete response and preserve startup diagnostics if the process exits instead.
    fn reply(&mut self) -> io::Result<String> {
        let mut line = String::new();
        if self.response.read_line(&mut line)? == 0 {
            let mut diagnostic = String::new();
            if let Some(errors) = &mut self.child.stderr {
                errors.read_to_string(&mut diagnostic)?;
            }
            return Err(io::Error::other(format!(
                "native compiler closed its response pipe: {}",
                diagnostic.trim()
            )));
        }
        Ok(line.trim_end().to_owned())
    }
}

impl Drop for CompilerPipe {
    /// Reap a retired compiler using its owned handle. If the owner exits, the request pipe also closes.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The request pipe and response streams are the only channels a persistent compiler inherits.
#[cfg(not(windows))]
fn spawn_piped(command: &mut Command) -> io::Result<Child> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

/// Physical filesystem objects authorized by the coordinator before the child starts.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct Grant {
    read: Vec<PathBuf>,
    directories: Vec<PathBuf>,
    write: Vec<PathBuf>,
    execute: Vec<PathBuf>,
    job_pipe: Option<JobPipe>,
}

/// A grant on a host without a containment: its paths are checked and nothing is kept, because no child starts under
/// it.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
struct Grant;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl Grant {
    /// Refuse a grant that names a missing object, as a host with a containment does.
    fn new(read: Vec<String>, directories: Vec<String>, write: Vec<String>, execute: Vec<String>) -> io::Result<Self> {
        for paths in [read, directories, write, execute] {
            canonical_paths(paths)?;
        }
        Ok(Self)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Grant {
    /// Validate every selected filesystem object before either launcher can spawn the compiler.
    fn new(read: Vec<String>, directories: Vec<String>, write: Vec<String>, execute: Vec<String>) -> io::Result<Self> {
        Ok(Self {
            read: canonical_paths(read)?,
            directories: canonical_paths(directories)?,
            write: canonical_paths(write)?,
            execute: canonical_paths(execute)?,
            job_pipe: None,
        })
    }

    /// What the child creates after its sweep: its private job pipe, if it is handed one.
    fn child_pipe(&self) -> Option<ChildJobPipe> {
        self.job_pipe.as_ref().map(JobPipe::child)
    }
}

/// Resolve paths before fork so both platforms constrain the object the invocation will actually reach.
fn canonical_paths(paths: Vec<String>) -> io::Result<Vec<PathBuf>> {
    let mut resolved = paths
        .into_iter()
        .map(|path| {
            std::fs::canonicalize(&path)
                .map_err(|error| io::Error::new(error.kind(), format!("compiler grant path {path}: {error}")))
        })
        .collect::<io::Result<Vec<_>>>()?;
    resolved.sort_unstable();
    resolved.dedup();
    Ok(resolved)
}

/// The child's terminal belongs to the PID returned by this spawn, and all streams settle together.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn capture(command: &mut Command) -> io::Result<(u32, Output)> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    // A reader that cannot start drops its stream, so the compiler sees a closed pipe instead of a full one.
    let stderr = child.stderr.take().map(|mut stream| {
        std::thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).map(|_| bytes)
        })
    });
    let mut stdout = Vec::new();
    let read = match child.stdout.take() {
        Some(mut stream) => stream.read_to_end(&mut stdout).map(|_| ()),
        None => Ok(()),
    };
    let status = ended(&mut child)?;
    read?;
    let stderr = match stderr {
        Some(reader) => reader?
            .join()
            .map_err(|_| io::Error::other("the stderr reader panicked"))??,
        None => Vec::new(),
    };
    Ok((pid, Output { status, stdout, stderr }))
}

/// Wait for `child`, never signaling it: after a failed wait its process id may already name another process.
///
/// The standard wait retries an interrupted call, so a failure means the compiler is no longer this process's child
/// to wait for. When the system says so, the compiler has ended and only its exit status is lost; any other failure
/// leaves its end unknown, which `end_unknown` recognizes so that nothing it held is handed to another process.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn ended(child: &mut Child) -> io::Result<std::process::ExitStatus> {
    child.wait().map_err(|error| {
        if error.raw_os_error() == Some(libc::ECHILD) {
            io::Error::new(
                error.kind(),
                format!("compiler {} ended, but its exit status was lost: {error}", child.id()),
            )
        } else {
            io::Error::other(EndUnknown(format!(
                "compiler {} may still run: its wait failed ({error})",
                child.id()
            )))
        }
    })
}

/// A started compiler whose end could not be observed.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Debug)]
struct EndUnknown(String);

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl std::fmt::Display for EndUnknown {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl std::error::Error for EndUnknown {}

/// Whether `error` reports a compiler whose end is unknown.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn end_unknown(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<EndUnknown>())
}

/// Add `context` to a start error, keeping an unknown end recognizable.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn start_error(error: io::Error, context: &str) -> io::Error {
    if end_unknown(&error) {
        return error;
    }
    io::Error::new(error.kind(), format!("{context}: {error}"))
}

/// Windows starts no contained compiler, so none is handed a job pipe there; `tests` proves the refusal.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod handover_tests;

#[cfg(all(test, not(any(target_os = "linux", target_os = "macos"))))]
mod tests {
    use super::{CompilerPipe, contained_compiler, contained_compiler_with_jobs, open_job_pool};
    use std::io::ErrorKind;
    use std::process::Command;

    /// Without a containment no compiler starts: every entry refuses as unsupported, and a missing grant path is still
    /// named first.
    #[test]
    fn a_host_without_a_containment_starts_no_compiler() -> std::io::Result<()> {
        let program = std::env::current_exe()?;
        let itself = vec![program.to_string_lossy().into_owned()];
        let mut command = Command::new(&program);
        let start = |command: &mut Command, read| contained_compiler(command, read, vec![], vec![], itself.clone());
        let refused = start(&mut command, vec![]).err().map(|error| error.kind());
        assert_eq!(refused, Some(ErrorKind::Unsupported));
        let missing = start(&mut command, vec!["no-such-grant-path".into()]).err();
        assert_eq!(missing.map(|error| error.kind()), Some(ErrorKind::NotFound));
        let governed = CompilerPipe::governed(&mut command, vec![], vec![], vec![], vec![]).err();
        assert_eq!(governed.map(|error| error.kind()), Some(ErrorKind::Unsupported));
        assert_eq!(
            open_job_pool("pool").err().map(|error| error.kind()),
            Some(ErrorKind::Unsupported)
        );
        let pool = std::fs::File::open(&program)?;
        let shared = contained_compiler_with_jobs(&mut command, vec![], vec![], vec![], vec![], &pool, 1).err();
        assert_eq!(shared.map(|error| error.kind()), Some(ErrorKind::Unsupported));
        Ok(())
    }

    /// Dropping a relaxed compiler ends the program it started, also when the compiler had ended before it.
    #[cfg(windows)]
    #[test]
    fn a_relaxed_compiler_takes_its_linker_with_it() -> Result<(), Box<dyn std::error::Error>> {
        let mark = (100_000 + std::process::id()).to_string();
        let runs = || -> std::io::Result<bool> {
            let listed = crate::process_arguments()?;
            Ok(listed.iter().any(|(_, arguments)| arguments.last() == Some(&mark)))
        };
        for after in ["rem", "exit"] {
            let start = if after == "exit" { "start /b " } else { "" };
            let script = format!("echo incan.rustc-handoff-worker/1& {start}ping -n 30 127.0.0.1 -w {mark}& {after}");
            let compiler = CompilerPipe::relaxed(Command::new("cmd").args(["/d", "/c", &script]))?;
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !runs()? && std::time::Instant::now() < limit {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(runs()?, "{script}");
            drop(compiler);
            while runs()? && std::time::Instant::now() < limit {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(!runs()?, "{script}");
        }
        Ok(())
    }
}
