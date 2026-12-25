//! Project the selected program's physical grant into the shared platform containment.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::Grant;
use super::canonical_paths;
#[cfg(any(target_os = "linux", target_os = "macos"))]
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
}

/// Start one governed program with an explicit environment and three caller-owned streams.
///
/// The selected executable is supplied separately from the grant, and the initial start is allowed whatever the
/// process grants name: a spawn grant never has to name the launched executable. Callers must supply the already
/// filtered environment and exclude network grants that the host cannot enforce. A launch whose spawn grant names an
/// executable inside one of its write grants is refused before anything starts. The returned child is retained by the
/// existing Oven launch owner.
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
    let write = canonical_paths(rights.write)?;
    refuse_writable_executables(&execute, &write)?;
    // The process rights come from the grant alone. The launched executable belongs to the launch: the host executes it
    // inside the containment, so its execute rule is added here, with or without a grant to spawn.
    let may_spawn = !execute.is_empty();
    if !execute.contains(&program) {
        execute.push(program.clone());
    }
    let read = canonical_paths(rights.read)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let grant = Grant {
        read,
        directories: Vec::new(),
        write,
        execute,
        job_pipe: None,
    };
    command.env_clear().envs(rights.environment);
    #[cfg(target_os = "linux")]
    {
        super::linux::prepare_program(command, &program, &grant, may_spawn)?;
        command.stdin(stdin).stdout(stdout).stderr(stderr);
        spawn_unmasked(command)
            .map_err(|error| io::Error::new(error.kind(), format!("governed program start: {error}")))
    }
    #[cfg(target_os = "macos")]
    {
        let mut wrapped = super::macos::prepare_program(command, &grant, may_spawn)?;
        wrapped.stdin(stdin).stdout(stdout).stderr(stderr);
        spawn_unmasked(&mut wrapped)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (read, write, may_spawn, stdin, stdout, stderr);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no governed program containment mechanism for this host",
        ))
    }
}

/// Refuse the grants of a launch whose spawn grant names an executable inside one of its write grants, by the same rule
/// [`contained_program`] applies at the launch, with each path resolved as the launch resolves it. A launcher that
/// starts several launches under one selection, such as a test run, asks this once before its first launch. Returns
/// the refusal the launch would give, or an error for a path that does not resolve.
pub fn refuse_writable_executable_grants(write: Vec<String>, execute: Vec<String>) -> io::Result<()> {
    refuse_writable_executables(&canonical_paths(execute)?, &canonical_paths(write)?)
}

/// Refuse a launch whose spawn grant names an executable inside one of its write grants: the program could replace
/// that file and then start whatever it wrote as the granted executable. Both lists are canonical physical paths. The
/// launched executable is not in `execute` here, because no grant names it.
fn refuse_writable_executables(execute: &[PathBuf], write: &[PathBuf]) -> io::Result<()> {
    for executable in execute {
        if let Some(writable) = write.iter().find(|path| executable.starts_with(path)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the launch grants host.process.spawn for {} and host.fs.write for {}, which contains it: \
                     anything the program writes there could then be run as that executable. Grant an executable \
                     the program cannot write, or narrow the write grant so that it leaves {} out",
                    executable.display(),
                    writable.display(),
                    executable.display(),
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
