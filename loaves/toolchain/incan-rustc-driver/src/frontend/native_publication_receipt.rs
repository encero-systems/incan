//! Library publication inputs that remain separate from rustc's executable body leases.

use std::collections::BTreeMap;
use std::path::Path;

use incan_frontend::library_manifest::LibraryManifest;
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::LinkedStaticAccessors;
use incan_semantics_core::executable_representation::{
    ExecutableDeclarationFacts, PreparedSurface, PublicationRefusal,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Authenticated locations of checked Loaf publication artifacts selected by the checking process.
#[derive(Serialize, Deserialize)]
pub(super) struct NativePublicationReceipt {
    manifest: [u8; 32],
    surface: [u8; 32],
    receivers: [u8; 32],
    bodies: [u8; 32],
    graph: Option<[u8; 32]>,
    evidence: [u8; 32],
}

/// Checked facts needed to assemble the final library marker after its native compilation.
#[derive(Serialize, Deserialize)]
struct PublicationEvidence {
    declarations: BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>,
    statics: BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
    uncovered: Vec<PublicationRefusal>,
}

/// The publishable unit data restored in the process that owns the native link.
pub(super) struct NativePublication {
    pub(super) manifest: LibraryManifest,
    pub(super) surface: PreparedSurface,
    pub(super) graph: Option<Vec<u8>>,
}

impl NativePublicationReceipt {
    /// Stage the checked surface artifacts as files, without serializing them into the process packet.
    pub(super) fn stage(
        directory: &Path,
        manifest: &LibraryManifest,
        surface: PreparedSurface,
        graph: Option<Vec<u8>>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let PreparedSurface {
            bytes,
            receiver_bytes,
            checked_bodies,
            declaration_facts,
            linked_statics,
            uncovered,
        } = surface;
        Ok(Self {
            manifest: publish(directory, "library-manifest", manifest.encode_checked_receipt()?)?,
            surface: publish(directory, "library-surface", bytes)?,
            receivers: publish(directory, "library-receivers", receiver_bytes)?,
            bodies: publish(directory, "library-checked-bodies", checked_bodies)?,
            graph: graph
                .map(|bytes| publish(directory, "library-graph", bytes))
                .transpose()?,
            evidence: publish(
                directory,
                "library-publication-evidence",
                postcard::to_allocvec(&PublicationEvidence {
                    declarations: declaration_facts,
                    statics: linked_statics,
                    uncovered,
                })?,
            )?,
        })
    }

    /// Restore the exact publication artifacts this request selected, independent of any checked executables.
    pub(super) fn open(self, directory: &Path) -> Result<NativePublication, Box<dyn std::error::Error>> {
        let raw_manifest = read(directory, "library-manifest", self.manifest)?;
        let manifest = LibraryManifest::decode_checked_receipt(&raw_manifest)?;
        let evidence = read(directory, "library-publication-evidence", self.evidence)?;
        let evidence: PublicationEvidence = postcard::from_bytes(&evidence)?;
        let surface = PreparedSurface {
            bytes: read(directory, "library-surface", self.surface)?,
            receiver_bytes: read(directory, "library-receivers", self.receivers)?,
            checked_bodies: read(directory, "library-checked-bodies", self.bodies)?,
            declaration_facts: evidence.declarations,
            linked_statics: evidence.statics,
            uncovered: evidence.uncovered,
        };
        let graph = self
            .graph
            .map(|digest| read(directory, "library-graph", digest))
            .transpose()?;
        Ok(NativePublication {
            manifest,
            surface,
            graph,
        })
    }
}

/// Release each publication buffer after issuing its exact authenticated location.
fn publish(directory: &Path, name: &str, bytes: Vec<u8>) -> Result<[u8; 32], std::io::Error> {
    let digest = Sha256::digest(&bytes).into();
    std::fs::write(directory.join(name), bytes)?;
    Ok(digest)
}

/// Authenticate the opened artifact before returning ownership of the one allocation to the publisher.
fn read(directory: &Path, name: &str, expected: [u8; 32]) -> Result<Vec<u8>, std::io::Error> {
    let bytes = std::fs::read(directory.join(name))?;
    let observed: [u8; 32] = Sha256::digest(&bytes).into();
    if observed != expected {
        return Err(std::io::Error::other(format!(
            "checked library publication changed: {name}"
        )));
    }
    Ok(bytes)
}
