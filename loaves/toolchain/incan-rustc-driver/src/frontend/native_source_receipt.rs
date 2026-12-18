//! Lend checked text to native placement without encoding the text in the handoff receipt.

use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// One checked source slot. Captured authored files keep their existing request-owned storage.
#[derive(Serialize, Deserialize)]
pub(super) enum NativeSourceReceipt {
    /// The checked slot has no source text to lend.
    Empty,
    /// An authored input already held by the caller's immutable capture.
    Captured([u8; 32]),
    /// Text staged by checking, including generated test entries.
    Staged([u8; 32]),
}

impl NativeSourceReceipt {
    /// Issue exact source handles aligned with the checked declaration module roster.
    pub(super) fn stage(
        directory: &Path,
        files: &[String],
        texts: Vec<String>,
        captured: &BTreeSet<String>,
        share_capture: bool,
    ) -> Result<Vec<Self>, std::io::Error> {
        if files.len() != texts.len() {
            return Err(std::io::Error::other(
                "checked native sources differ from the module roster",
            ));
        }
        files
            .iter()
            .zip(texts)
            .enumerate()
            .map(|(slot, (file, text))| {
                if text.is_empty() {
                    return Ok(Self::Empty);
                }
                let digest = Sha256::digest(text.as_bytes()).into();
                if share_capture && captured.contains(file) {
                    return Ok(Self::Captured(digest));
                }
                let path = source_path(directory, slot);
                OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(path)?
                    .write_all(text.as_bytes())?;
                Ok(Self::Staged(digest))
            })
            .collect()
    }

    /// Restore the exact string once and return the verified digest for its checked publication owner.
    pub(super) fn open(
        self,
        directory: &Path,
        capture: Option<&Path>,
        slot: usize,
        file: &str,
    ) -> Result<(String, Option<[u8; 32]>), String> {
        let (source, expected) = match self {
            Self::Empty => return Ok((String::new(), None)),
            Self::Captured(expected) => {
                let capture = capture.ok_or("checked native source has no captured directory")?;
                let source = incan_driver::sources::read_captured_source(capture, file)
                    .map_err(|why| why.message)?
                    .ok_or_else(|| format!("checked native capture omits {file}"))?;
                (source, expected)
            }
            Self::Staged(expected) => {
                let source = source_path(directory, slot);
                let path = source.to_str().ok_or("checked native source path is not UTF-8")?;
                let source = incan_driver::sources::read_source(path).map_err(|why| why.message)?;
                (source, expected)
            }
        };
        let observed: [u8; 32] = Sha256::digest(source.as_bytes()).into();
        if observed != expected {
            return Err(format!("checked native source changed: {file}"));
        }
        Ok((source, Some(observed)))
    }
}

/// Address the lease by its checked source position inside this request's own staging directory.
fn source_path(directory: &Path, slot: usize) -> PathBuf {
    directory.join(format!("checked-source-{slot:08}.incn"))
}
