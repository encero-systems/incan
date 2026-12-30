//! Private Loaf artifacts carried across native compilation as paths.

use super::{PreparedLoafPublication, withdraw_member, write_member};
use crate::error::{CliError, CliResult};
use incan_std_primitives::held_files::replace_file_when_free;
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
    /// Lend the concrete publication members to the matched native handoff's declared record adapter.
    pub fn handoff_members(&self) -> impl Iterator<Item = (&str, bool)> {
        self.members.iter().map(|member| (member.name.as_str(), member.written))
    }

    /// Restore transferred publication facts without adopting cleanup until the consuming request knows its output.
    pub fn from_handoff(directory: String, members: Vec<(String, bool)>) -> CliResult<Self> {
        if !directory.starts_with(STAGE_PREFIX)
            || !is_leaf(&directory)
            || members.iter().any(|(name, _)| !is_leaf(name))
        {
            return Err(CliError::failure(
                "invalid Loaf staging facts in native handoff; prepare the request again",
            ));
        }
        Ok(Self {
            directory,
            members: members
                .into_iter()
                .map(|(name, written)| StagedMember { name, written })
                .collect(),
            scratch: None,
        })
    }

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

    /// Publish after native success by moving the already written bytes. The last member is the manifest, which
    /// names a complete set: the old manifest is withdrawn before any member moves and the new one moves last, so a
    /// publication that stops between two moves leaves no manifest beside a mixed set of old and new members. On
    /// Windows a read-only old member is made writable before it is replaced or withdrawn, and a member that another
    /// program holds for a moment is waited for.
    pub fn publish(self, dir: &Path) -> CliResult<()> {
        let scratch = self
            .scratch
            .as_ref()
            .ok_or_else(|| CliError::failure("Loaf staging has no owner"))?;
        let Some((manifest, members)) = self.members.split_last() else {
            return Ok(());
        };
        let withdraw = |destination: &Path| {
            replaceable(destination)?;
            withdraw_member(destination)
        };
        withdraw(&dir.join(&manifest.name))?;
        for member in members.iter().chain([manifest]) {
            let destination = dir.join(&member.name);
            if member.written {
                replaceable(&destination)?;
                replace_file_when_free(&scratch.path.join(&member.name), &destination)
                    .map_err(|error| CliError::failure(format!("cannot publish {}: {error}", destination.display())))?;
            } else {
                withdraw(&destination)?;
            }
        }
        Ok(())
    }
}

/// Make an existing member writable where a read-only file cannot be replaced or removed: on Windows, which refuses
/// both for a file with the read-only attribute. Elsewhere a rename or removal depends on the folder alone, and the
/// member is left as it is.
fn replaceable(path: &Path) -> CliResult<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    let failed = |error: io::Error| CliError::failure(format!("cannot replace {}: {error}", path.display()));
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(failed(error)),
    };
    let mut permissions = metadata.permissions();
    if metadata.is_file() && permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions).map_err(failed)?;
    }
    Ok(())
}

/// A transferred name can select only one direct child of the output or staging directory.
fn is_leaf(name: &str) -> bool {
    Path::new(name).file_name() == Some(std::ffi::OsStr::new(name))
}

#[cfg(test)]
mod tests {
    use super::{PublicationScratch, StagedLoafPublication, StagedMember};

    /// A publication that stops between two moves leaves no manifest: the old one is withdrawn before the first move,
    /// so no reader takes the old manifest for the mixed set of new and old members beside it.
    #[test]
    fn a_stopped_publication_leaves_no_manifest_beside_a_mixed_set() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let output = root.path().join("out");
        let stage = output.join(".incan-loaf-stage");
        std::fs::create_dir_all(&stage)?;
        for name in ["body", "facts", "manifest"] {
            std::fs::write(output.join(name), b"old")?;
        }
        std::fs::write(stage.join("body"), b"new")?;
        std::fs::write(stage.join("manifest"), b"new")?;
        let member = |name: &str| StagedMember {
            name: name.into(),
            written: true,
        };
        let publication = StagedLoafPublication {
            directory: ".incan-loaf-stage".into(),
            members: vec![member("body"), member("facts"), member("manifest")],
            scratch: Some(PublicationScratch {
                path: stage.clone(),
                owned: true,
            }),
        };
        assert!(publication.publish(&output).is_err(), "the staged facts are missing");
        assert_eq!(std::fs::read(output.join("body"))?, b"new");
        assert_eq!(std::fs::read(output.join("facts"))?, b"old");
        assert!(!output.join("manifest").exists(), "the old manifest names a mixed set");
        Ok(())
    }
}
