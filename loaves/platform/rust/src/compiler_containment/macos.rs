//! Seatbelt enforcement using the host's sandbox-exec launcher.

use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output};

use super::{Grant, capture};

/// Wrap the already selected executable and its arguments, directory, and explicit environment in the launcher.
pub(super) fn run(command: &Command, grant: &Grant) -> io::Result<(u32, Output)> {
    capture(&mut prepare(command, grant)?)
        .map_err(|error| io::Error::new(error.kind(), format!("sandbox-exec: {error}")))
}

/// Apply the same Seatbelt profile before either launcher attaches the requested pipes.
pub(super) fn prepare(command: &Command, grant: &Grant) -> io::Result<Command> {
    let directory = match command.get_current_dir() {
        Some(path) => path.canonicalize()?,
        None => std::env::current_dir()?.canonicalize()?,
    };
    let mut wrapped = Command::new("/usr/bin/sandbox-exec");
    wrapped
        .arg("-p")
        .arg(profile(grant, &directory)?)
        .arg(command.get_program())
        .args(command.get_args())
        .current_dir(directory);
    wrapped.env_clear();
    for (name, value) in command.get_envs() {
        if let Some(value) = value {
            wrapped.env(name, value);
        }
    }

    // SAFETY: the callback only reads the captured numeric bound and calls async-signal-safe fcntl. Marking each
    // extra descriptor close-on-exec preserves Rust's error pipe if the exec fails.
    let ceiling = unsafe { libc::getdtablesize() };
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
            Ok(())
        });
    }
    Ok(wrapped)
}

/// Spell the grant as a default-deny profile. Path clauses describe physical files and intentional subtrees.
fn profile(grant: &Grant, directory: &Path) -> io::Result<String> {
    let mut profile = String::from(
        "(version 1)\n(deny default)\n(allow process-fork)\n(allow sysctl-read)\n         (allow file-read-metadata)\n(allow file-read-data (literal \"/\"))\n\
         (deny network*)\n(deny mach-lookup)\n",
    );
    // Darwin checks a literal data read on the working directory when rustc resolves its absolute spelling.
    rule(&mut profile, "file-read-data", directory, false)?;
    for path in &grant.directories {
        rule(&mut profile, "file-read-data", path, false)?;
    }
    for path in &grant.read {
        rule(&mut profile, "file-read*", path, path.is_dir())?;
    }
    for path in &grant.write {
        rule(&mut profile, "file-read* file-write*", path, true)?;
    }
    for path in &grant.execute {
        rule(&mut profile, "process-exec file-read*", path, false)?;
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
