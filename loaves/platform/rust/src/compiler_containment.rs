//! OS containment for a single compiler child. Oven constructs the grant from the selected unit (#1486, #3512).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod program;

pub use program::{ProgramContainment, contained_program};

/// Start one foreground compiler under an immutable filesystem grant. Its only inherited channels are the
/// null input and captured output streams. Linux reports pre-exec setup failures through the spawn error pipe.
pub fn contained_compiler(
    command: &mut Command,
    read: Vec<String>,
    directories: Vec<String>,
    write: Vec<String>,
    execute: Vec<String>,
) -> io::Result<(u32, Output, Vec<String>)> {
    let grant = Grant::new(read, directories, write, execute)?;
    #[cfg(target_os = "linux")]
    {
        linux::run(command, &grant)
    }
    #[cfg(target_os = "macos")]
    {
        let (pid, output) = macos::run(command, &grant)?;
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
    let grant = Grant::new(read, directories, write, execute)?;
    #[cfg(target_os = "linux")]
    {
        linux::spawn(command, &grant)
    }
    #[cfg(target_os = "macos")]
    {
        spawn_piped(&mut macos::prepare_compiler(command, &grant)?)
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
    pub fn relaxed(command: &mut Command) -> io::Result<Self> {
        Self::connect(spawn_piped(command)?)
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
fn spawn_piped(command: &mut Command) -> io::Result<Child> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

/// Physical filesystem objects authorized by the coordinator before the child starts.
struct Grant {
    read: Vec<PathBuf>,
    directories: Vec<PathBuf>,
    write: Vec<PathBuf>,
    execute: Vec<PathBuf>,
}

impl Grant {
    /// Validate every selected filesystem object before either launcher can spawn the compiler.
    fn new(read: Vec<String>, directories: Vec<String>, write: Vec<String>, execute: Vec<String>) -> io::Result<Self> {
        Ok(Self {
            read: canonical_paths(read)?,
            directories: canonical_paths(directories)?,
            write: canonical_paths(write)?,
            execute: canonical_paths(execute)?,
        })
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
fn capture(command: &mut Command) -> io::Result<(u32, Output)> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    Ok((pid, child.wait_with_output()?))
}
