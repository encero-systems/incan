//! Junctions for the tests of a Windows host, where a symbolic link needs a right that an ordinary user lacks.

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

/// Make `junction` a link to the folder `target`, with the command shell, which needs no right for it.
pub(crate) fn make_junction(junction: &Path, target: &Path) -> io::Result<()> {
    let status = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .args([junction, target])
        .stdout(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!("mklink /J ended with {status}")));
    }
    Ok(())
}
