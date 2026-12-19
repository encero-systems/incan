//! Rebind already selected native inputs to digest-named extents in the worker's fixed exchange.

use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use internal_models::{NamespaceReference, encode_record_key};
use sha2::{Digest, Sha256};

/// The immutable origin extents needed by one prepared unit, shared when several readers select the same bytes.
#[derive(Default)]
pub(super) struct CheckedRanges(BTreeMap<[u8; 32], CheckedExtent>);

struct CheckedExtent {
    segment: PathBuf,
    start: u64,
    length: u64,
    digest: [u8; 32],
    /// The exact key prefix when only the value is hashed.
    inline_key: Option<String>,
}

impl CheckedRanges {
    /// Record the verified Bakery extent and rebind its key to an independently authenticated exchange file.
    pub(super) fn namespace(
        &mut self,
        bakery: &Path,
        mut reference: NamespaceReference,
    ) -> Result<NamespaceReference, String> {
        if !incan_worker_host_native::valid_digest(&reference.segment) {
            return Err("checked graph namespace has an invalid segment name".into());
        }
        let digest: [u8; 32] = reference
            .frame_digest
            .as_slice()
            .try_into()
            .map_err(|_| "checked graph namespace has no complete frame digest")?;
        let inline_key = reference
            .inline_value
            .then(|| encode_record_key(&reference.key))
            .transpose()?;
        let name = inline_key
            .as_deref()
            .map_or(digest, |key| inline_range_name(&digest, key));
        self.insert(
            name,
            CheckedExtent {
                segment: bakery.join("segments").join(format!("{}.seg", reference.segment)),
                start: u64::try_from(reference.offset).map_err(|_| "checked range starts before its segment")?,
                length: u64::try_from(reference.length).map_err(|_| "checked range has a negative byte count")?,
                digest,
                inline_key,
            },
        )?;
        reference.segment = hex::encode(name);
        reference.offset = 0;
        Ok(reference)
    }

    /// Record one extent whose digest the worker verifies independently on demand.
    pub(super) fn add(&mut self, segment: PathBuf, start: u64, length: u64, digest: [u8; 32]) -> Result<(), String> {
        self.insert(
            digest,
            CheckedExtent {
                segment,
                start,
                length,
                digest,
                inline_key: None,
            },
        )
    }

    /// Keep a single source extent for each exchange name after checking its coordinates.
    fn insert(&mut self, name: [u8; 32], extent: CheckedExtent) -> Result<(), String> {
        let spelling = extent
            .segment
            .to_str()
            .ok_or("checked range has a non-UTF-8 segment path")?;
        if spelling.contains(['\n', '\r', '\t'])
            || extent.length == 0
            || extent.start.checked_add(extent.length).is_none()
        {
            return Err("invalid checked native range".into());
        }
        self.0.entry(name).or_insert(extent);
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
        for (name, range) in self.0 {
            let (kind, key) = match range.inline_key {
                Some(key) => ("inline-value", hex::encode(key)),
                None => ("frame", "-".into()),
            };
            writeln!(
                output,
                "{}\t{}\t{}\t{}\t{}\t{kind}\t{key}",
                range.segment.display(),
                range.start,
                range.length,
                hex::encode(range.digest),
                hex::encode(name),
            )?;
        }
        output.flush()?;
        Ok(())
    }
}

/// Equal value bytes under distinct record keys require distinct files because each file retains its full frame.
fn inline_range_name(digest: &[u8; 32], key: &str) -> [u8; 32] {
    let mut name = Sha256::new();
    name.update(b"incan.checked-inline-range/1:");
    name.update(digest);
    name.update(key.as_bytes());
    name.finalize().into()
}
