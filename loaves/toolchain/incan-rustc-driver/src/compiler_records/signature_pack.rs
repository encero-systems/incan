//! Stage one shared signature publication beside the standard archives written to a portable toolchain.

use std::fs;
use std::path::{Path, PathBuf};

use internal_models_native::library_fact_archive::{FACT_SET_EXTENSION, FactSetReceipt, encode_shared};
use internal_models_native::library_fact_families::RecordFamily;
use internal_models_native::shared_signature_extents::{SIGNATURE_EXTENTS_FILE, SignatureExtentWriter};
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
        mut facts: FactSetReceipt,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (archive, directory, external) = encode_shared(records, &mut self.writer)?;
        let facts_path = manifest.with_extension("incnfacts");
        let payload = format!("{:x}", Sha256::digest(&archive));
        facts.record_directory = directory;
        facts.record_set_payload = payload;
        if external {
            facts.signature_atlas = SIGNATURE_EXTENTS_FILE.to_owned();
        }
        let facts = facts.encode()?;
        replace_transport(&manifest.with_extension(FACT_SET_EXTENSION), &archive)?;
        replace_transport(&facts_path, &facts)
    }

    /// Complete the newly published atlas before the archive selects it.
    pub(super) fn finish(self) -> std::io::Result<()> {
        self.writer.finish()
    }
}

/// Replace only the transported bytes. The packing owner restates its original producer receipts.
fn replace_transport(path: &Path, bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;

    let parent = path.parent().ok_or("staged transport has no publication directory")?;
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    pending.write_all(bytes)?;
    let permissions = fs::metadata(path)?.permissions();
    pending.as_file().set_permissions(permissions.clone())?;
    // Windows refuses to replace a read-only file. The staged file carries the attribute over.
    #[cfg(windows)]
    if permissions.readonly() {
        let mut writable = permissions;
        writable.set_readonly(false);
        fs::set_permissions(path, writable)?;
    }
    crate::adapter::publish_staged(pending, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::replace_transport;
    use std::fs;

    /// A staged transport takes its new bytes and keeps its permissions, also when nobody may write it, as in a pack
    /// made from sealed files. A transport that is not there is refused, and no pending file stays.
    #[test]
    fn a_read_only_transport_is_replaced_and_stays_read_only() -> Result<(), Box<dyn std::error::Error>> {
        let stage = tempfile::tempdir()?;
        let transport = stage.path().join("std.incnfacts");
        fs::write(&transport, "authored")?;
        let mut permissions = fs::metadata(&transport)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&transport, permissions.clone())?;
        replace_transport(&transport, b"shared")?;
        assert_eq!(fs::read(&transport)?, b"shared");
        assert_eq!(fs::metadata(&transport)?.permissions(), permissions);
        assert!(replace_transport(&stage.path().join("absent"), b"shared").is_err());
        assert_eq!(fs::read_dir(stage.path())?.count(), 1);
        Ok(())
    }
}
