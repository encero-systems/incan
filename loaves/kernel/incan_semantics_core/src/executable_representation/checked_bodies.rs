//! Wire addresses for checked callables behind the independently readable declaration surface.

use std::io::Write;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::wire_digest::WireDigest;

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

/// One verified immutable archive of original checked bodies. Frame addresses are owned by the catalog.
pub struct CheckedBodySpool<Bytes> {
    backing: Bytes,
    ranges: BTreeMap<CanonicalSymbolId, (PublishedBodyRange, bool)>,
}

impl<Bytes: AsRef<[u8]>> CheckedBodySpool<Bytes> {
    /// Authenticate the exact bytes with the independent request digest and validate the Crumb catalog's ranges.
    pub fn open(backing: Bytes, digest: [u8; 32]) -> Result<Self, ExecutableRepresentationError> {
        let contents = backing.as_ref();
        if <[u8; 32]>::from(Sha256::digest(contents)) != digest {
            return Err(malformed("checked body spool differs from its request digest"));
        }
        let (prefix, footer) = contents
            .split_last_chunk::<8>()
            .ok_or_else(|| malformed("checked body spool has no catalog footer"))?;
        let length = usize::try_from(u64::from_le_bytes(*footer)).map_err(|why| malformed(why.to_string()))?;
        let start = prefix
            .len()
            .checked_sub(length)
            .ok_or_else(|| malformed("checked body spool catalog is outside the archive"))?;
        let (frames, catalog) = prefix.split_at(start);
        let ranges: BTreeMap<CanonicalSymbolId, (PublishedBodyRange, bool)> =
            crumb_projection::read(Kind::BodyCatalog, catalog)?;
        let mut end = 0u64;
        for (range, projected) in ranges.values() {
            if *projected || range.offset != end || range.length == 0 {
                return Err(malformed("checked body spool has a noncanonical frame range"));
            }
            end = end
                .checked_add(range.length)
                .ok_or_else(|| malformed("checked body spool frame length exceeds its wire address"))?;
        }
        if ranges.is_empty() || end != wire_length(frames.len())? {
            return Err(malformed("checked body spool catalog does not cover its frames"));
        }
        Ok(Self { backing, ranges })
    }

    /// Restore the original body for one declaration in the request's roster. A canonical name alone does not
    /// authorize another direct-call owner. Invocation fields stay with the selecting declaration.
    pub fn body(&self, declaration: &Body) -> Result<Option<Body>, ExecutableRepresentationError> {
        let identity = declaration
            .canonical
            .as_ref()
            .ok_or_else(|| malformed("checked body spool declaration has no owner"))?;
        let Some((range, _)) = self.ranges.get(identity) else {
            return Ok(None);
        };
        let start = usize::try_from(range.offset).map_err(|why| malformed(why.to_string()))?;
        let length = usize::try_from(range.length).map_err(|why| malformed(why.to_string()))?;
        let bytes = &self.backing.as_ref()[start..start + length];
        let body: Body = crumb_projection::read(Kind::CheckedBody, bytes)?;
        if body.canonical.as_ref() != Some(identity) || body.direct_call_id != declaration.direct_call_id {
            return Err(malformed("checked body spool frame differs from its selected owner"));
        }
        Ok(Some(body))
    }
}

/// Write only the checked bodies the caller selected without a published address.
/// The existing implementation archive format supplies one body record at a time and the same catalog footer.
/// An empty selection makes no writes and returns no digest.
pub fn write_checked_body_spool<'a>(
    output: impl Write,
    bodies: impl IntoIterator<Item = &'a Body>,
) -> Result<Option<[u8; 32]>, ExecutableRepresentationError> {
    let mut selected = BTreeMap::new();
    for body in bodies {
        let identity = body
            .canonical
            .as_ref()
            .ok_or_else(|| malformed("checked body spool frame has no owner"))?;
        if selected.insert(identity, body).is_some() {
            return Err(malformed("checked body spool repeats a canonical owner"));
        }
    }
    if selected.is_empty() {
        return Ok(None);
    }
    let mut archive = BodyArchive::new(WireDigest::new(output));
    let mut catalog = BTreeMap::new();
    for (identity, body) in selected {
        catalog.insert(identity, (archive.append_body(body)?, false));
    }
    let output = archive.finish(catalog)?;
    Ok(Some(output.finish().1))
}

/// One deterministic inventory of the defining compilation's checked callable bodies. A callable that the
/// compiler can instantiate has an audited projection. Other entries carry the producer's checked frame as written.
pub(super) struct CheckedBodies<'a> {
    bodies: BTreeMap<&'a CanonicalSymbolId, &'a Body>,
    projected: BTreeMap<CanonicalSymbolId, PublishedBodyRange>,
    archive: BodyArchive<Vec<u8>>,
}

impl<'a> CheckedBodies<'a> {
    /// Index the owned callable frames, independent of visibility, linkage, receiver kind, or genericity.
    pub(super) fn collect(
        modules: &'a [crate::body_ir::BodyIrModule],
        library: &str,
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
            archive: BodyArchive::new(Vec::new()),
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
        let range = self.archive.append(&encode()?)?;
        self.projected.insert(identity.clone(), range);
        Ok(range)
    }

    /// Finish the callable inventory, adding the checked frames without an instantiation projection.
    /// The catalog is a footer so a reader can open an authenticated range without loading the inventory.
    pub(super) fn finish(mut self) -> Result<Vec<u8>, ExecutableRepresentationError> {
        let bodies = std::mem::take(&mut self.bodies);
        if bodies.is_empty() && self.projected.is_empty() {
            return Ok(Vec::new());
        }
        let mut catalog = BTreeMap::new();
        for (identity, body) in bodies {
            let (range, projected) = match self.projected.remove(identity) {
                Some(range) => (range, true),
                None => (self.archive.append_body(body)?, false),
            };
            catalog.insert(identity, (range, projected));
        }
        self.archive.finish(catalog)
    }
}

/// The current checked implementation archive's ordered frames and Crumb footer.
struct BodyArchive<W> {
    writer: W,
    offset: u64,
}

impl<W: Write> BodyArchive<W> {
    /// Write to a Loaf's publication value or a spool's file in the same format.
    fn new(writer: W) -> Self {
        Self { writer, offset: 0 }
    }

    /// Encode a single authored frame without retaining any of the archive's other rows.
    fn append_body(&mut self, body: &Body) -> Result<PublishedBodyRange, ExecutableRepresentationError> {
        self.append(&crumb_projection::write(Kind::CheckedBody, body)?)
    }

    /// Append one checked record and bind its address to its exact encoding.
    fn append(&mut self, bytes: &[u8]) -> Result<PublishedBodyRange, ExecutableRepresentationError> {
        let length = wire_length(bytes.len())?;
        let range = PublishedBodyRange {
            offset: self.offset,
            length,
            digest: Sha256::digest(bytes).into(),
        };
        self.offset = self
            .offset
            .checked_add(length)
            .ok_or_else(|| malformed("checked body archive length exceeds its wire address"))?;
        self.writer.write_all(bytes).map_err(archive_io)?;
        Ok(range)
    }

    /// Publish the same trailing catalog used by a Loaf and flush its completed archive.
    fn finish(
        mut self,
        catalog: BTreeMap<&CanonicalSymbolId, (PublishedBodyRange, bool)>,
    ) -> Result<W, ExecutableRepresentationError> {
        let catalog = crumb_projection::write(Kind::BodyCatalog, &catalog)?;
        self.writer.write_all(&catalog).map_err(archive_io)?;
        self.writer
            .write_all(&wire_length(catalog.len())?.to_le_bytes())
            .map_err(archive_io)?;
        self.writer.flush().map_err(archive_io)?;
        Ok(self.writer)
    }
}

/// Surface destination errors at the executable representation boundary.
fn archive_io(error: std::io::Error) -> ExecutableRepresentationError {
    malformed(format!("cannot write checked body archive: {error}"))
}

/// Use the same portable length type on producers of every host pointer width.
fn wire_length(length: usize) -> Result<u64, ExecutableRepresentationError> {
    u64::try_from(length).map_err(|error| malformed(error.to_string()))
}
