//! Project the selected program's physical grant into the shared platform containment.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use incan_authority::receipt_channel::bind_receipt_output;

use super::{Grant, canonical_paths};
use crate::process_boundary::spawn_unmasked;

/// Host rights already selected by the invocation's authority decision source.
pub struct ProgramContainment {
    /// Physical files or directory trees whose contents the program can read.
    pub read: Vec<String>,
    /// Physical files or directory trees the program can change.
    pub write: Vec<String>,
    /// Physical executable files available for further process launches.
    pub execute: Vec<String>,
    /// The complete environment carried into the child.
    pub environment: Vec<(OsString, OsString)>,
    /// A launcher-owned receipt journal, kept apart from the program's filesystem grant.
    pub receipt_output: Option<String>,
}

/// Start one governed program with an explicit environment and three caller-owned streams.
///
/// The selected executable is supplied separately from the grant. The initial start must be allowed even when
/// there are no process grants. Callers must supply the already filtered environment and exclude network grants
/// that the host cannot enforce. The returned child is retained by the existing Oven launch owner.
pub fn contained_program(
    command: &mut Command,
    program: String,
    rights: ProgramContainment,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
) -> io::Result<Child> {
    let program = Path::new(&program).canonicalize()?;
    if program != Path::new(command.get_program()).canonicalize()? || !program.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the governed executable must be the selected physical regular file",
        ));
    }
    let mut execute = canonical_paths(rights.execute)?;
    if execute.iter().any(|path| !path.is_file()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host.process.spawn requires an executable file scope",
        ));
    }
    let may_spawn = !execute.is_empty();
    if !execute.contains(&program) {
        if may_spawn {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "host.process.spawn scope excludes the entry executable required by the host execution rule",
            ));
        }
        execute.push(program.clone());
    }
    let grant = Grant {
        read: canonical_paths(rights.read)?,
        directories: Vec::new(),
        write: canonical_paths(rights.write)?,
        execute,
    };
    command.env_clear().envs(rights.environment);
    #[cfg(target_os = "linux")]
    {
        super::linux::prepare_program(command, &program, &grant, may_spawn)?;
        bind_receipt_output(command, rights.receipt_output)?;
        command.stdin(stdin).stdout(stdout).stderr(stderr);
        spawn_unmasked(command)
            .map_err(|error| io::Error::new(error.kind(), format!("governed program start: {error}")))
    }
    #[cfg(target_os = "macos")]
    {
        let mut wrapped = super::macos::prepare_program(command, &grant, may_spawn)?;
        bind_receipt_output(&mut wrapped, rights.receipt_output)?;
        wrapped.stdin(stdin).stdout(stdout).stderr(stderr);
        spawn_unmasked(&mut wrapped)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (grant, may_spawn, stdin, stdout, stderr);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no governed program containment mechanism for this host",
        ))
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
