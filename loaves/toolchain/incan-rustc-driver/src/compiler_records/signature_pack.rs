//! Stage one shared signature publication beside the standard archives written to a portable toolchain.

use std::fs;
use std::path::{Path, PathBuf};

use internal_models_native::library_fact_archive::{FACT_SET_EXTENSION, encode_shared};
use internal_models_native::library_fact_families::RecordFamily;
use internal_models_native::shared_signature_extents::{SIGNATURE_EXTENTS_FILE, SignatureExtentWriter};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Oven selects the stage only for its private portable pack. Ordinary compiler exports never modify inputs.
pub(super) struct SignaturePack {
    source: PathBuf,
    destination: PathBuf,
    writer: SignatureExtentWriter,
}

impl SignaturePack {
    /// Retain the already-packed publication on repack, or create one shared file before reading any Loaf.
    pub(super) fn select(source: &Path) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some(stage) = std::env::var_os("INCAN_PACKED_SIGNATURE_STAGE") else {
            return Ok(None);
        };
        let source_root = source.join("loaves");
        let destination = PathBuf::from(stage).join("loaves");
        if !source_root.is_dir() || !destination.is_dir() {
            return Err("portable signature sharing requires staged standard Loaf roots".into());
        }
        if source_root.join(SIGNATURE_EXTENTS_FILE).is_file() {
            return Ok(None);
        }
        let writer = SignatureExtentWriter::create(&destination)?;
        Ok(Some(Self {
            source: source_root,
            destination,
            writer,
        }))
    }

    /// The installation-wide atlas contains only the two shipped profiles of compiled standard Loaves.
    pub(super) fn destination(&self, manifest: &Path) -> Option<PathBuf> {
        let relative = manifest.strip_prefix(&self.source).ok()?;
        let mut path = relative.iter();
        path.next()?;
        match path.next()?.to_str()? {
            "debug" | "release" => {}
            _ => return None,
        }
        path.next()?;
        if path.next().is_some() {
            return None;
        }
        Some(self.destination.join(relative))
    }

    /// Replace the private staged transports and their original content receipts in the same packing transaction.
    pub(super) fn publish(
        &mut self,
        manifest: &Path,
        records: Vec<(String, RecordFamily, Vec<u8>)>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (archive, directory) = encode_shared(records, &mut self.writer)?;
        let facts_path = manifest.with_extension("incnfacts");
        let mut facts: Value = serde_json::from_slice(&fs::read(&facts_path)?)?;
        let facts_fields = facts.as_object_mut().ok_or("invalid staged Loaf facts receipt")?;
        let payload = format!("{:x}", Sha256::digest(&archive));
        facts_fields.insert("record_directory".into(), json!(directory));
        facts_fields.insert("record_set_payload".into(), json!(payload));
        let facts = serde_json::to_vec(&facts)?;
        replace_transport(&manifest.with_extension(FACT_SET_EXTENSION), &archive, &payload)?;
        let facts_digest = format!("{:x}", Sha256::digest(&facts));
        replace_transport(&facts_path, &facts, &facts_digest)
    }

    /// Complete the newly published atlas before the archive selects it.
    pub(super) fn finish(self) -> std::io::Result<()> {
        self.writer.finish()
    }
}

/// Restate the exact physical bytes while preserving the original compilation's producer and semantic receipt.
fn replace_transport(path: &Path, bytes: &[u8], digest: &str) -> Result<(), Box<dyn std::error::Error>> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("no staged Loaf file name")?;
    let publication = path.with_file_name(format!("{name}.oven-unit"));
    let mut metadata: Value = serde_json::from_slice(&fs::read(&publication)?)?;
    let fields = metadata.as_object_mut().ok_or("invalid staged unit publication")?;
    fields.insert("payload".into(), json!(digest));
    fields.insert("observation".into(), json!(""));
    let pending = path.with_file_name(format!(".{name}.signature-pending"));
    fs::write(&pending, bytes)?;
    fs::rename(pending, path)?;
    fs::write(publication, serde_json::to_vec(&metadata)?)?;
    Ok(())
}
