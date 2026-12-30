//! Reuse a Bakery-admitted library archive when its normalized native inputs match the checked publication.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::library_exports::LibraryFacade;
use crate::native_plan_report::PlanDigest;
use crate::spans::NativeDocumentation;

/// The optional text companion of a sealed native library.
pub(crate) const RECEIPT: &str = ".native-library-inputs";

/// The one shared request model and compiler-local state computed after authored-source admission.
pub(crate) struct Request {
    selected: internal_models::NativeLibraryReuseRequest,
    projected_sources: Option<[u8; 32]>,
}

impl Request {
    /// Read the matched Oven's typed request once, retaining its already authenticated payload selection.
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let bytes = crate::frontend::native_request_bytes(path)?;
        Ok(Self {
            selected: internal_models::decode_native_library_reuse_request(&bytes)?,
            projected_sources: None,
        })
    }

    /// Prepared standard units use the same authored source intake independently of archive reuse.
    pub(crate) fn authored_only(&self) -> bool {
        self.selected.authored_only
    }

    /// Authenticate Oven's path and digest selection before checked module capture can associate declarations.
    pub(crate) fn authored_inputs(&self) -> Result<Option<BTreeMap<String, [u8; 32]>>, String> {
        if self.selected.authored_only && (self.selected.authored.is_none() || self.selected.receipt.is_some()) {
            return Err("authored-only Loaf input requires an authored source receipt by itself".into());
        }
        let Some(authored) = &self.selected.authored else {
            return Ok(None);
        };
        let bytes = std::fs::read(&authored.path).map_err(|error| error.to_string())?;
        if hex::encode(Sha256::digest(&bytes)) != authored.digest {
            return Err("authored Loaf source inputs differ from the selected Oven receipt".into());
        }
        internal_models_native::library_authored_inputs::decode(&bytes).map(Some)
    }

    /// Set the crate metadata before the mixed compiler resolves Rust declarations. Retain the checked source
    /// digest for the later archive receipt, where the fully resolved Plan also participates.
    pub(crate) fn mixed_disambiguator(
        &mut self,
        root: &Path,
        modules: &[incan_frontend::ParsedModule],
        positions: &NativeDocumentation,
        debug_sources: Option<&mut BTreeMap<String, String>>,
    ) -> Result<String, String> {
        let sources: BTreeMap<_, _> = modules
            .iter()
            .map(|module| (module.file_path.to_string_lossy(), module.source.as_str()))
            .collect();
        let geometry = projected_sources(root, positions, |file| sources.get(file).copied(), debug_sources)?;
        let mut digest = Sha256::new();
        add(&mut digest, b"incan.mixed-library-metadata/1");
        add(&mut digest, self.selected.scope.as_bytes());
        add(&mut digest, &geometry);
        self.projected_sources = Some(geometry);
        Ok(format!(
            "-Cmetadata=incan-mixed-library-{}",
            hex::encode(digest.finalize())
        ))
    }

    /// Select a compiler-owned native receipt, or materialize the previously authenticated archive in staging.
    pub(crate) fn prepare(
        self,
        output: &Path,
        root: &Path,
        compiler_metadata: &str,
        facades: &[LibraryFacade],
        sources: &BTreeMap<String, String>,
        positions: &NativeDocumentation,
    ) -> Result<Prepared, String> {
        let key = self.key(root, compiler_metadata, facades, sources, positions)?;
        let mut reused = false;
        if let Some(candidate) = self.selected.receipt {
            reused = select_candidate(candidate, output, &key)?;
        }
        Ok(Prepared { key, reused })
    }

    /// Key normalized source geometry and bytes, the settled native Plan, native facades, and Oven's exact
    /// compiler/description/artifact selection. The authored documentation and source-record digests stay out.
    fn key(
        &self,
        root: &Path,
        compiler_metadata: &str,
        facades: &[LibraryFacade],
        sources: &BTreeMap<String, String>,
        positions: &NativeDocumentation,
    ) -> Result<String, String> {
        let mut digest = Sha256::new();
        add(&mut digest, b"incan.native-library-inputs/2");
        add(&mut digest, self.selected.scope.as_bytes());
        add(&mut digest, compiler_metadata.as_bytes());
        add(
            &mut digest,
            &postcard::to_stdvec(facades).map_err(|error| error.to_string())?,
        );
        let geometry = match self.projected_sources {
            Some(geometry) => geometry,
            None => projected_sources(root, positions, |file| sources.get(file).map(String::as_str), None)?,
        };
        add(&mut digest, &geometry);
        Ok(hex::encode(digest.finalize()))
    }
}

/// Digest exactly the same file bindings and native bytes for each placement of a library.
fn projected_sources<'a>(
    root: &Path,
    positions: &NativeDocumentation,
    mut text: impl FnMut(&str) -> Option<&'a str>,
    mut debug_sources: Option<&mut BTreeMap<String, String>>,
) -> Result<[u8; 32], String> {
    let mut digest = Sha256::new();
    for (file, position_map) in positions {
        let path = crate::frontend::source_keys::source_key(root, Path::new(file))
            .ok_or_else(|| format!("native library source is outside the declaring Loaf: {file}"))?;
        let source = text(file).ok_or_else(|| format!("native library source capture is absent: {file}"))?;
        add(&mut digest, path.as_bytes());
        let mut projected = Sha256::new();
        if let Some(debug_sources) = debug_sources.as_deref_mut() {
            let mut debug_source = String::new();
            position_map.write_projected(source, |fragment| {
                projected.update(fragment.as_bytes());
                debug_source.push_str(fragment);
            })?;
            debug_sources.insert(file.clone(), debug_source);
        } else {
            position_map.write_projected(source, |fragment| projected.update(fragment.as_bytes()))?;
        }
        add(&mut digest, &projected.finalize());
    }
    Ok(digest.finalize().into())
}

/// Read the receipt bound by Oven. Authenticate the native bytes before placing a matching archive.
fn select_candidate(
    candidate: internal_models::NativeLibraryCandidate,
    output: &Path,
    key: &str,
) -> Result<bool, String> {
    let stored = std::fs::read(&candidate.key).map_err(|error| error.to_string())?;
    if hex::encode(Sha256::digest(&stored)) != candidate.key_digest {
        return Err("retained native library receipt differs from the Bakery fact".into());
    }
    if stored != key.as_bytes() {
        return Ok(false);
    }
    // Linking the original inode changes its observed generation. Verify one private archive as it is written
    // and preserve the retained payload's generation for readers that still select its earlier publication.
    let parent = output.parent().ok_or("native library archive has no parent")?;
    let mut selected = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    let mut archive = File::open(&candidate.archive).map_err(|error| error.to_string())?;
    let mut bytes = PlanDigest::new(selected.as_file_mut());
    io::copy(&mut archive, &mut bytes).map_err(|error| error.to_string())?;
    if hex::encode(bytes.finish().1) != candidate.archive_digest {
        return Err("retained native library bytes differ from the Bakery fact".into());
    }
    crate::adapter::publish_new(selected, output).map_err(|error| error.to_string())?;
    tracing::debug!(target: "incan::invocation", path = %output.display(), "reused native library archive");
    Ok(true)
}

/// A selected native receipt stays private until the archive is available and the Loaf publishes.
#[derive(Serialize, Deserialize)]
pub(crate) struct Prepared {
    key: String,
    pub(crate) reused: bool,
}

impl Prepared {
    /// Lend the already selected receipt facts to the declared positioned packet.
    pub(crate) fn handoff_facts(&self) -> (&str, bool) {
        (&self.key, self.reused)
    }

    /// Restore the selected key without publishing it before native success.
    pub(crate) fn from_handoff(key: String, reused: bool) -> Self {
        Self { key, reused }
    }

    /// Publish beside the actual archive, including when a governed worker relocated it into its output exchange.
    pub(crate) fn write(self, archive: &Path) -> io::Result<()> {
        let directory = archive
            .parent()
            .ok_or_else(|| io::Error::other("native library archive has no parent"))?;
        std::fs::write(directory.join(RECEIPT), self.key)
    }
}

/// Bind input boundaries even for fields containing arbitrary byte sequences.
fn add(digest: &mut Sha256, bytes: &[u8]) {
    digest.update(bytes.len().to_le_bytes());
    digest.update(bytes);
}

#[cfg(test)]
mod tests {
    use super::{Request, select_candidate};
    use internal_models::NativeLibraryCandidate;
    use sha2::{Digest, Sha256};

    /// A retained archive is copied to its output when its receipt has the requested key and both files have the
    /// recorded digests. Another key places nothing, and changed bytes refuse and place nothing.
    #[test]
    fn a_retained_archive_is_placed_only_for_its_own_key_and_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let store = tempfile::tempdir()?;
        let (key, archive) = (store.path().join("inputs"), store.path().join("libunit.rlib"));
        std::fs::write(&key, "key")?;
        std::fs::write(&archive, "archive")?;
        let candidate = |archive_text: &str| NativeLibraryCandidate {
            key: key.to_string_lossy().into_owned(),
            key_digest: hex::encode(Sha256::digest("key")),
            archive: archive.to_string_lossy().into_owned(),
            archive_digest: hex::encode(Sha256::digest(archive_text)),
        };
        let output = tempfile::tempdir()?;
        let placed = output.path().join("libunit.rlib");
        assert_eq!(select_candidate(candidate("archive"), &placed, "other"), Ok(false));
        assert!(select_candidate(candidate("changed"), &placed, "key").is_err());
        assert_eq!(std::fs::read_dir(output.path())?.count(), 0);
        assert_eq!(select_candidate(candidate("archive"), &placed, "key"), Ok(true));
        assert_eq!(std::fs::read(&placed)?, b"archive");
        assert_eq!(std::fs::read(&archive)?, b"archive");
        assert_eq!(std::fs::read_dir(output.path())?.count(), 1);
        let request_path = output.path().join("request.crumb");
        let request = internal_models::NativeLibraryReuseRequest {
            scope: "scope".into(),
            receipt: None,
            authored: Some(internal_models::AuthoredInputReference {
                path: key.to_string_lossy().into_owned(),
                digest: hex::encode(Sha256::digest("key")),
            }),
            authored_only: true,
        };
        let bytes = internal_models::encode_native_library_reuse_request(&request)?;
        std::fs::write(&request_path, &bytes)?;
        let selected = Request::read(&request_path)?;
        assert!(selected.authored_only());
        // Request decoding never replaces the existing authored-receipt authentication.
        assert!(selected.authored_inputs().is_err());
        std::fs::write(&request_path, &bytes[..bytes.len() - 1])?;
        assert!(Request::read(&request_path).is_err());
        Ok(())
    }
}
