//! Private Loaf artifacts carried across native compilation as paths.

use super::{PreparedLoafPublication, withdraw_member, write_member};
use crate::error::{CliError, CliResult};
use std::fs;
use std::path::{Path, PathBuf};

const STAGE_PREFIX: &str = ".incan-loaf-";

/// The ordered members staged beside a library output. The live request cleans the private directory on failure.
/// A rustc handoff carries its directory name and member names, with cleanup transferred to the receiving request.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct StagedLoafPublication {
    directory: String,
    members: Vec<StagedMember>,
    #[serde(skip)]
    scratch: Option<PublicationScratch>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StagedMember {
    name: String,
    written: bool,
}

struct PublicationScratch {
    path: PathBuf,
    owned: bool,
}

impl Drop for PublicationScratch {
    /// Remove unpublished staging after the request ends. A transferred directory belongs to the handoff.
    fn drop(&mut self) {
        if self.owned {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

impl PreparedLoafPublication {
    /// Write every encoded member once into private same-volume staging and release its buffer before rustc runs.
    pub fn stage(self, dir: &Path) -> CliResult<StagedLoafPublication> {
        let stage = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempdir_in(dir)
            .map_err(|error| CliError::failure(format!("cannot stage Loaf in {}: {error}", dir.display())))?;
        let directory = stage
            .path()
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| CliError::failure("Loaf staging directory has no name"))?
            .to_owned();
        let mut members = Vec::new();
        let mut staged_bytes = 0;
        let mut staged_files = 0;
        for (name, contents) in self.members() {
            let written = contents.is_some();
            if let Some(bytes) = contents {
                write_member(&stage.path().join(&name), &bytes)?;
                staged_bytes += bytes.len();
                staged_files += 1;
            }
            members.push(StagedMember { name, written });
        }
        tracing::trace!(target: "incan::invocation", staged_bytes, staged_files, "staged Loaf publication");
        let scratch = PublicationScratch {
            path: stage.keep(),
            owned: true,
        };
        Ok(StagedLoafPublication {
            directory,
            members,
            scratch: Some(scratch),
        })
    }
}

impl StagedLoafPublication {
    /// Give an already written handoff ownership of this staging directory.
    pub fn transfer(mut self) {
        if let Some(scratch) = self.scratch.as_mut() {
            scratch.owned = false;
        }
    }

    /// Take cleanup ownership after decoding a handoff, before any native operation can fail.
    pub fn adopt(&mut self, dir: &Path) -> CliResult<()> {
        if !self.directory.starts_with(STAGE_PREFIX)
            || !is_leaf(&self.directory)
            || self.members.iter().any(|member| !is_leaf(&member.name))
        {
            return Err(CliError::failure("invalid Loaf publication staging names"));
        }
        let path = dir.join(&self.directory);
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| CliError::failure(format!("cannot adopt {}: {error}", path.display())))?;
        if !metadata.is_dir() {
            return Err(CliError::failure(format!(
                "Loaf staging is not a directory: {}",
                path.display()
            )));
        }
        self.scratch = Some(PublicationScratch { path, owned: true });
        Ok(())
    }

    /// Publish after native success by moving the already written bytes. Move the manifest last.
    pub fn publish(self, dir: &Path) -> CliResult<()> {
        let scratch = self
            .scratch
            .as_ref()
            .ok_or_else(|| CliError::failure("Loaf staging has no owner"))?;
        for member in &self.members {
            let destination = dir.join(&member.name);
            if member.written {
                fs::rename(scratch.path.join(&member.name), &destination)
                    .map_err(|error| CliError::failure(format!("cannot publish {}: {error}", destination.display())))?;
            } else {
                withdraw_member(&destination)?;
            }
        }
        Ok(())
    }
}

/// A transferred name can select only one direct child of the output or staging directory.
fn is_leaf(name: &str) -> bool {
    Path::new(name).file_name() == Some(std::ffi::OsStr::new(name))
}
