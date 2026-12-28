//! Seatbelt enforcement using the host's sandbox-exec launcher.

use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output};

use super::{Grant, capture};

/// Wrap the already selected executable and its arguments, directory, and explicit environment in the launcher.
pub(super) fn run(command: &Command, grant: &Grant) -> io::Result<(u32, Output)> {
    let mut wrapped = prepare_compiler(command, grant)?;
    capture(&mut wrapped).map_err(|error| super::start_error(error, "sandbox-exec"))
}

/// Prepare the compiler launcher before the caller attaches its pipes.
pub(super) fn prepare_compiler(command: &Command, grant: &Grant) -> io::Result<Command> {
    prepare(command, grant, true, true)
}

/// Prepare the sandbox launcher with the program's independent read, write and process rights.
pub(super) fn prepare_program(command: &Command, grant: &Grant, may_spawn: bool) -> io::Result<Command> {
    prepare(command, grant, false, may_spawn)
}

/// Construct the common Seatbelt launcher, keeping the compiler profile's runtime requirements separate.
fn prepare(command: &Command, grant: &Grant, compiler: bool, may_spawn: bool) -> io::Result<Command> {
    let directory = if compiler {
        Some(match command.get_current_dir() {
            Some(path) => path.canonicalize()?,
            None => std::env::current_dir()?.canonicalize()?,
        })
    } else {
        None
    };
    let mut wrapped = Command::new("/usr/bin/sandbox-exec");
    wrapped
        .arg("-p")
        .arg(profile(grant, directory.as_deref(), compiler, may_spawn)?)
        .arg(command.get_program())
        .args(command.get_args());
    if let Some(directory) = directory.as_deref().or(command.get_current_dir()) {
        wrapped.current_dir(directory);
    }
    wrapped.env_clear();
    for (name, value) in command.get_envs() {
        if let Some(value) = value {
            wrapped.env(name, value);
        }
    }

    // SAFETY: getdtablesize only reads this process's descriptor table size.
    let ceiling = unsafe { libc::getdtablesize() };
    let pipe = grant.child_pipe();
    // SAFETY: the callback runs in the forked child before exec. It only reads the captured numeric bound and plain
    // pipe numbers and calls async-signal-safe fcntl, then `create_job_pipe` after that sweep. Marking each extra
    // descriptor close-on-exec preserves Rust's error pipe if the exec fails.
    unsafe {
        wrapped.pre_exec(move || {
            for fd in 3..ceiling {
                if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::EBADF) {
                        return Err(error);
                    }
                }
            }
            // The grant's private job pipe is created here, after the sweep, and is the only descriptor kept.
            super::create_job_pipe(pipe)
        });
    }
    Ok(wrapped)
}

/// Spell the grant as a default-deny profile. Path clauses describe physical files and intentional subtrees.
fn profile(grant: &Grant, directory: Option<&Path>, compiler: bool, may_spawn: bool) -> io::Result<String> {
    let mut profile = String::from(
        "(version 1)\n(deny default)\n(allow sysctl-read)\n(allow file-read-metadata)\n\
         (allow file-read-data (literal \"/\"))\n\
         (deny network*)\n(deny mach-lookup)\n",
    );
    if may_spawn {
        profile.push_str("(allow process-fork)\n");
    }
    if let Some(directory) = directory {
        // Darwin checks a literal data read on the working directory when rustc resolves its absolute spelling.
        rule(&mut profile, "file-read-data", directory, false)?;
    }
    for path in &grant.directories {
        rule(&mut profile, "file-read-data", path, false)?;
    }
    for path in &grant.read {
        rule(&mut profile, "file-read*", path, path.is_dir())?;
    }
    for path in &grant.write {
        let operations = if compiler {
            "file-read* file-write*"
        } else {
            "file-write*"
        };
        rule(&mut profile, operations, path, compiler || path.is_dir())?;
    }
    for path in &grant.execute {
        let operations = if compiler {
            "process-exec file-read*"
        } else {
            "process-exec"
        };
        rule(&mut profile, operations, path, false)?;
    }
    Ok(profile)
}

/// Quote a physical pathname as a Scheme string. Refuse control characters with ambiguous profile spellings.
fn rule(profile: &mut String, operation: &str, path: &Path, recursive: bool) -> io::Result<()> {
    let path = path
        .as_os_str()
        .to_str()
        .filter(|path| !path.chars().any(char::is_control))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid sandbox-exec path"))?;
    let path = path.replace('\\', "\\\\").replace('"', "\\\"");
    let filter = if recursive { "subpath" } else { "literal" };
    profile.push_str(&format!("(allow {operation} ({filter} \"{path}\"))\n"));
    Ok(())
}
