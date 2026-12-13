//! Rebind already selected native inputs to digest-named extents in the worker's fixed exchange.

use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use internal_models::NamespaceReference;

/// The immutable origin extents needed by one prepared unit, shared when several readers select the same bytes.
#[derive(Default)]
pub(super) struct CheckedRanges(BTreeMap<[u8; 32], CheckedExtent>);

struct CheckedExtent {
    segment: PathBuf,
    start: u64,
    length: u64,
}

impl CheckedRanges {
    /// Record the verified Bakery extent and rebind its key to an independently authenticated exchange file.
    pub(super) fn namespace(
        &mut self,
        bakery: &Path,
        mut reference: NamespaceReference,
    ) -> Result<NamespaceReference, String> {
        let valid = reference.segment.len() == 64
            && reference
                .segment
                .bytes()
                .all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f'));
        if !valid {
            return Err("checked graph namespace has an invalid segment name".into());
        }
        let digest: [u8; 32] = reference
            .frame_digest
            .as_slice()
            .try_into()
            .map_err(|_| "checked graph namespace has no complete frame digest")?;
        self.add(
            bakery.join("segments").join(format!("{}.seg", reference.segment)),
            u64::try_from(reference.offset).map_err(|_| "checked range starts before its segment")?,
            u64::try_from(reference.length).map_err(|_| "checked range has a negative byte count")?,
            digest,
        )?;
        reference.segment = hex::encode(digest);
        reference.offset = 0;
        Ok(reference)
    }

    /// Record one extent whose digest the worker verifies independently on demand.
    pub(super) fn add(&mut self, segment: PathBuf, start: u64, length: u64, digest: [u8; 32]) -> Result<(), String> {
        let spelling = segment.to_str().ok_or("checked range has a non-UTF-8 segment path")?;
        if spelling.contains(['\n', '\r', '\t']) || length == 0 || start.checked_add(length).is_none() {
            return Err("invalid checked native range".into());
        }
        self.0.entry(digest).or_insert(CheckedExtent { segment, start, length });
        Ok(())
    }

    /// Let Oven transfer only these extents without disclosing their original paths to the worker.
    pub(super) fn write(self, staging: &Path) -> Result<(), Box<dyn std::error::Error>> {
        if self.0.is_empty() {
            return Ok(());
        }
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(staging.join("checked-ranges.list"))?;
        let mut output = BufWriter::new(file);
        for (digest, range) in self.0 {
            writeln!(
                output,
                "{}\t{}\t{}\t{}",
                range.segment.display(),
                range.start,
                range.length,
                hex::encode(digest)
            )?;
        }
        output.flush()?;
        Ok(())
    }
}
