//! OS containment for a single compiler child. Oven constructs the grant from the selected unit (#1486, #3512).

use std::io;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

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
    let grant = Grant {
        read: canonical_paths(read)?,
        directories: canonical_paths(directories)?,
        write: canonical_paths(write)?,
        execute: canonical_paths(execute)?,
    };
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

/// Physical filesystem objects authorized by the coordinator before the child starts.
struct Grant {
    read: Vec<PathBuf>,
    directories: Vec<PathBuf>,
    write: Vec<PathBuf>,
    execute: Vec<PathBuf>,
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
