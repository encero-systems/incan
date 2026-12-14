//! Wire addresses for checked callables behind the independently readable declaration surface.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;

use super::crumb_projection::{self, Kind};
use super::{BTreeMap, Body, CanonicalSymbolId, ExecutableRepresentationError, malformed, surface_build::owned_by};

/// A checked body addressed relative to the checked implementation archive. Its digest is authenticated by the
/// declaration or receiver metadata that selects it, so reading a member does not require opening the rest of the
/// body's Loaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedBodyRange {
    /// Byte offset in the Loaf's checked implementation archive.
    pub offset: u64,
    /// Number of bytes in the selected checked frame.
    pub length: u64,
    /// SHA-256 of exactly those bytes.
    pub digest: [u8; 32],
}

impl PublishedBodyRange {
    /// Decode exactly the checked callable authorized by the selecting metadata.
    pub fn decode(
        &self,
        identity: &CanonicalSymbolId,
        bytes: &[u8],
    ) -> Result<super::PublishedDeclaration, ExecutableRepresentationError> {
        if wire_length(bytes.len())? != self.length || <[u8; 32]>::from(Sha256::digest(bytes)) != self.digest {
            return Err(malformed("checked body differs from its selected range"));
        }
        let selected = super::surface_reading::decode_selected_declaration(identity, bytes, None)?;
        if selected.declaration.portable_body().is_none() {
            return Err(malformed("checked body range is not a callable projection"));
        }
        Ok(selected)
    }
}

/// One deterministic inventory of the defining compilation's checked callable bodies. A callable that the
/// compiler can instantiate has an audited projection. Other entries carry the producer's checked frame as written.
pub(super) struct CheckedBodies<'a> {
    bodies: BTreeMap<&'a CanonicalSymbolId, &'a Body>,
    projected: BTreeMap<CanonicalSymbolId, PublishedBodyRange>,
    payload: &'a mut dyn Write,
    position: u64,
}

impl<'a> CheckedBodies<'a> {
    /// Index the owned callable frames, independent of visibility, linkage, receiver kind, or genericity.
    pub(super) fn collect(
        modules: &'a [crate::body_ir::BodyIrModule],
        library: &str,
        payload: &'a mut dyn Write,
    ) -> Result<Self, ExecutableRepresentationError> {
        let mut bodies = BTreeMap::new();
        for body in modules.iter().flat_map(|module| &module.bodies) {
            let Some(identity) = &body.canonical else { continue };
            if owned_by(identity, library) && bodies.insert(identity, body).is_some() {
                return Err(malformed("two checked bodies claim the same published identity"));
            }
        }
        Ok(Self {
            bodies,
            projected: BTreeMap::new(),
            payload,
            position: 0,
        })
    }

    /// Assign a checked projection one address even when both instantiation and inheritance select it.
    pub(super) fn project(
        &mut self,
        identity: &CanonicalSymbolId,
        encode: impl FnOnce() -> Result<Vec<u8>, ExecutableRepresentationError>,
    ) -> Result<PublishedBodyRange, ExecutableRepresentationError> {
        if let Some(range) = self.projected.get(identity) {
            return Ok(*range);
        }
        let range = self.append(&encode()?)?;
        self.projected.insert(identity.clone(), range);
        Ok(range)
    }

    /// Finish the callable inventory, adding the checked frames without an instantiation projection.
    /// The catalog is a footer so a reader can open an authenticated range without loading the inventory.
    pub(super) fn finish(mut self) -> Result<(), ExecutableRepresentationError> {
        let bodies = std::mem::take(&mut self.bodies);
        if bodies.is_empty() && self.projected.is_empty() {
            return Ok(());
        }
        let mut catalog = BTreeMap::new();
        for (identity, body) in bodies {
            let (range, projected) = match self.projected.remove(identity) {
                Some(range) => (range, true),
                None => (self.append(&crumb_projection::write(Kind::CheckedBody, body)?)?, false),
            };
            catalog.insert(identity, (range, projected));
        }
        let catalog = crumb_projection::write(Kind::BodyCatalog, &catalog)?;
        self.write(&catalog)?;
        self.write(&wire_length(catalog.len())?.to_le_bytes())
    }

    /// Append one checked record and bind its address to its exact encoding.
    fn append(&mut self, bytes: &[u8]) -> Result<PublishedBodyRange, ExecutableRepresentationError> {
        let range = PublishedBodyRange {
            offset: self.position,
            length: wire_length(bytes.len())?,
            digest: Sha256::digest(bytes).into(),
        };
        self.write(bytes)?;
        Ok(range)
    }

    /// Advance the archive address only after the sink has accepted the complete encoded frame.
    fn write(&mut self, bytes: &[u8]) -> Result<(), ExecutableRepresentationError> {
        let next = self
            .position
            .checked_add(wire_length(bytes.len())?)
            .ok_or_else(|| malformed("checked archive exceeds the addressable size"))?;
        self.payload
            .write_all(bytes)
            .map_err(|error| ExecutableRepresentationError::CheckedArchiveWrite {
                reason: error.to_string(),
            })?;
        self.position = next;
        Ok(())
    }
}

/// Use the same portable length type on producers of every host pointer width.
fn wire_length(length: usize) -> Result<u64, ExecutableRepresentationError> {
    u64::try_from(length).map_err(|error| malformed(error.to_string()))
}
