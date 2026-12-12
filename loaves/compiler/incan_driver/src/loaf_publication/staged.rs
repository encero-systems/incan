//! Private Loaf artifacts carried across native compilation as paths.

use super::{PreparedLoafPublication, withdraw_member, write_member};
use crate::error::{CliError, CliResult};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

const STAGE_PREFIX: &str = ".incan-loaf-";
const CHECKED_ARCHIVE_BUFFER_BYTES: usize = 1024 * 1024;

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
        LoafPublicationStage::new(dir)?.finish(self)
    }
}

/// Private staging whose checked archive can be written while its authored bodies are still available.
pub struct LoafPublicationStage {
    stage: tempfile::TempDir,
    checked_archive: Option<(String, usize)>,
}

impl LoafPublicationStage {
    /// Begin on the output volume so native success can publish the completed files by rename.
    pub fn new(dir: &Path) -> CliResult<Self> {
        let stage = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempdir_in(dir)
            .map_err(|error| CliError::failure(format!("cannot stage Loaf in {}: {error}", dir.display())))?;
        Ok(Self {
            stage,
            checked_archive: None,
        })
    }

    /// Write the checked archive to its eventual staging member. A Loaf with no checked bodies has no member.
    pub fn encode_checked_archive<T>(
        &mut self,
        package: &str,
        encode: impl FnOnce(&mut dyn Write) -> CliResult<T>,
    ) -> CliResult<T> {
        let extension = incan_frontend::loaf_index::CHECKED_BODY_ARCHIVE_EXTENSION;
        let name = format!("{}.{extension}", incan_loaf_names::artifact_stem(package));
        let mut archive = CheckedArchive {
            path: self.stage.path().join(&name),
            writer: None,
            written: 0,
        };
        let encoded = encode(&mut archive)?;
        archive.flush().map_err(|error| {
            CliError::failure(format!(
                "cannot flush checked archive {}: {error}",
                archive.path.display()
            ))
        })?;
        self.checked_archive = (archive.written != 0).then_some((name, archive.written));
        Ok(encoded)
    }

    /// Finish staging other members after publication facts settle. The native handoff still carries only paths.
    pub fn finish(self, publication: PreparedLoafPublication) -> CliResult<StagedLoafPublication> {
        let directory = self
            .stage
            .path()
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| CliError::failure("Loaf staging directory has no name"))?
            .to_owned();
        let mut members = Vec::new();
        let mut staged_bytes = 0;
        let mut staged_files = 0;
        let mut checked_archive = self.checked_archive;
        for (name, contents) in publication.members() {
            let mut written = contents.is_some();
            if checked_archive.as_ref().is_some_and(|(archive, _)| archive == &name)
                && let Some((_, bytes)) = checked_archive.take()
            {
                if written {
                    return Err(CliError::failure("checked archive was staged twice"));
                }
                written = true;
                staged_bytes += bytes;
                staged_files += 1;
            }
            if let Some(bytes) = contents {
                write_member(&self.stage.path().join(&name), &bytes)?;
                staged_bytes += bytes.len();
                staged_files += 1;
            }
            members.push(StagedMember { name, written });
        }
        if checked_archive.is_some() {
            return Err(CliError::failure("checked archive does not belong to the staged Loaf"));
        }
        tracing::trace!(target: "incan::invocation", staged_bytes, staged_files, "staged Loaf publication");
        let scratch = PublicationScratch {
            path: self.stage.keep(),
            owned: true,
        };
        Ok(StagedLoafPublication {
            directory,
            members,
            scratch: Some(scratch),
        })
    }
}

/// Open the private archive on its first encoded byte and buffer a bounded amount of its output.
struct CheckedArchive {
    path: PathBuf,
    writer: Option<BufWriter<File>>,
    written: usize,
}

impl Write for CheckedArchive {
    /// Append the encoded bytes without opening an archive for an empty publication.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let writer = match &mut self.writer {
            Some(writer) => writer,
            slot @ None => slot.insert(BufWriter::with_capacity(
                CHECKED_ARCHIVE_BUFFER_BYTES,
                File::create(&self.path)?,
            )),
        };
        let written = writer.write(bytes)?;
        self.written = self
            .written
            .checked_add(written)
            .ok_or_else(|| io::Error::other("checked archive exceeds the host address space"))?;
        Ok(written)
    }

    /// Complete buffered output before the staging owner can pass the measured archive to native compilation.
    fn flush(&mut self) -> io::Result<()> {
        self.writer.as_mut().map_or(Ok(()), Write::flush)
    }
}

impl StagedLoafPublication {
    /// Identify the private directory that the handoff owner must move into the native worker's product exchange.
    pub fn directory_name(&self) -> &str {
        &self.directory
    }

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
