//! Wire addresses for checked callables behind the independently readable declaration surface.

use std::borrow::Cow;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::CompilerNodeId;
use crate::body_ir::{BodyIrModule, StaticInitializer};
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

/// A checked owner's executable role within an invocation. A decorator's roles share the source identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CheckedBodyRole {
    /// A declaration's ordinary callable or visible decorated wrapper.
    Callable,
    /// The separately retained original of a decorated callable.
    OriginalCallable,
    /// A source static, constant, or module-level decorator replacement computation.
    StaticInitializer,
    /// A generic decorated callable's per-instance replacement computation.
    DecoratorInitializer,
}

impl CheckedBodyRole {
    /// Keep a typed role's stable spelling for archive and declaration addresses.
    fn qualifier(self) -> Option<&'static str> {
        match self {
            Self::Callable => None,
            Self::OriginalCallable => Some("original"),
            Self::StaticInitializer => Some("static-initializer"),
            Self::DecoratorInitializer => Some("decorator-initializer"),
        }
    }

    /// Address this role's checked layout record under the original direct-call declaration anchor.
    pub fn record_owner(self, owner: &CompilerNodeId) -> Cow<'_, str> {
        match self.qualifier() {
            Some(qualifier) => Cow::Owned(format!("{}/{qualifier}", owner.path())),
            None => Cow::Borrowed(owner.path()),
        }
    }

    /// Identify the checked input record while preserving the original declaration kind.
    pub fn record_node(self, owner: &CompilerNodeId) -> Cow<'_, CompilerNodeId> {
        match self.record_owner(owner) {
            Cow::Borrowed(_) => Cow::Borrowed(owner),
            Cow::Owned(path) => Cow::Owned(CompilerNodeId::new(owner.kind(), path)),
        }
    }

    /// Recover the direct-call owner from the matching role's checked record address.
    pub fn direct_owner(self, address: &CompilerNodeId) -> Option<CompilerNodeId> {
        let role = self.qualifier()?;
        let path = address.path().strip_suffix(role)?.strip_suffix('/')?;
        Some(CompilerNodeId::new(address.kind(), path))
    }

    /// Address a role in the existing archive catalog without changing the source identity in its checked frame.
    fn catalog_identity(self, owner: &CanonicalSymbolId) -> Cow<'_, CanonicalSymbolId> {
        let Some(role) = self.qualifier() else {
            return Cow::Borrowed(owner);
        };
        let mut digest = Sha256::new();
        digest.update(b"incan.checked-body-spool-role/1\0");
        digest.update(role);
        digest.update(b"\0");
        digest.update(crate::encode_checked_declaration_identity(owner));
        let mut address = owner.clone();
        address.declaration_span = address.declaration_span.with_expansion(Some(digest.finalize().into()));
        Cow::Owned(address)
    }
}

impl BodyIrModule {
    /// Borrow each independently executable checked contribution in declaration order.
    pub fn executable_roles(&self) -> impl Iterator<Item = (&Body, CheckedBodyRole)> {
        let callables = self.bodies.iter().map(|body| (body, CheckedBodyRole::Callable));
        let statics = self.static_declarations.iter().filter_map(|cell| match &cell.initial {
            StaticInitializer::Computed(body) => Some((body.as_ref(), CheckedBodyRole::StaticInitializer)),
            _ => None,
        });
        let decorators = self.decorated_bindings.iter().flat_map(|binding| {
            std::iter::once((&binding.original_body, CheckedBodyRole::OriginalCallable)).chain(
                binding
                    .initializer
                    .as_deref()
                    .map(|body| (body, CheckedBodyRole::DecoratorInitializer)),
            )
        });
        callables.chain(statics).chain(decorators)
    }

    /// Mutate authorized checked body fields in the same role order as the read-only roster.
    pub fn executable_roles_mut(&mut self) -> impl Iterator<Item = (&mut Body, CheckedBodyRole)> {
        let callables = self.bodies.iter_mut().map(|body| (body, CheckedBodyRole::Callable));
        let statics = self
            .static_declarations
            .iter_mut()
            .filter_map(|cell| match &mut cell.initial {
                StaticInitializer::Computed(body) => Some((body.as_mut(), CheckedBodyRole::StaticInitializer)),
                _ => None,
            });
        let decorators = self.decorated_bindings.iter_mut().flat_map(|binding| {
            std::iter::once((&mut binding.original_body, CheckedBodyRole::OriginalCallable)).chain(
                binding
                    .initializer
                    .as_deref_mut()
                    .map(|body| (body, CheckedBodyRole::DecoratorInitializer)),
            )
        });
        callables.chain(statics).chain(decorators)
    }
}

/// Authority issued with one immutable checked spool. The archive digest authenticates canonical frame
/// order, and each aligned direct-call owner binds that frame to its declaration scope without decoding it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedBodySpoolLease {
    digest: [u8; 32],
    #[serde(with = "shared_owners")]
    owners: std::sync::Arc<[CompilerNodeId]>,
}

/// Lend the same checked owner table to resident and deferred archive readers.
mod shared_owners {
    use super::{CompilerNodeId, Deserialize, Serialize};
    use std::sync::Arc;

    /// Encode the existing owner sequence without copying its node identities.
    pub(super) fn serialize<S: serde::Serializer>(
        owners: &Arc<[CompilerNodeId]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        owners.as_ref().serialize(serializer)
    }

    /// Admit the owner sequence into one shared allocation.
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<[CompilerNodeId]>, D::Error> {
        Vec::<CompilerNodeId>::deserialize(deserializer).map(Arc::from)
    }
}

impl CheckedBodySpoolLease {
    /// Lend the complete archive digest independently of the backing file or memory.
    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }
}

/// One verified immutable archive of original checked bodies. Frame addresses are owned by the catalog.
pub struct CheckedBodySpool<R> {
    backing: Mutex<R>,
    entries: Vec<(CanonicalSymbolId, PublishedBodyRange)>,
    owners: std::sync::Arc<[CompilerNodeId]>,
}

impl<R: Read + Seek> CheckedBodySpool<R> {
    /// Authenticate the exact spool with the issued lease, lending only bounded chunks while validating its bytes.
    pub fn open(mut backing: R, lease: CheckedBodySpoolLease) -> Result<Self, ExecutableRepresentationError> {
        let length = backing.seek(SeekFrom::End(0)).map_err(read_failure)?;
        let footer_at = length
            .checked_sub(8)
            .ok_or_else(|| malformed("checked body spool has no catalog footer"))?;
        backing.seek(SeekFrom::Start(footer_at)).map_err(read_failure)?;
        let mut footer = [0; 8];
        backing.read_exact(&mut footer).map_err(read_failure)?;
        let catalog_bytes = u64::from_le_bytes(footer);
        let catalog_at = footer_at
            .checked_sub(catalog_bytes)
            .ok_or_else(|| malformed("checked body spool catalog is outside the archive"))?;

        // Hash each frame once. The footer selects the catalog, and both are authenticated by the issued digest.
        backing.rewind().map_err(read_failure)?;
        let mut digest = WireDigest::new(io::sink());
        let frames = io::copy(&mut backing.by_ref().take(catalog_at), &mut digest).map_err(read_failure)?;
        if frames != catalog_at {
            return Err(malformed("checked body spool ends before its catalog"));
        }
        let catalog = read_bytes(&mut backing, catalog_bytes)?;
        digest.write_all(&catalog).map_err(read_failure)?;
        digest.write_all(&footer).map_err(read_failure)?;
        if digest.finish().1 != lease.digest {
            return Err(malformed("checked body spool differs from its request digest"));
        }

        let ranges: BTreeMap<CanonicalSymbolId, (PublishedBodyRange, bool)> =
            crumb_projection::read(Kind::BodyCatalog, catalog)?;
        if ranges.is_empty() || ranges.len() != lease.owners.len() {
            return Err(malformed("checked body spool lease does not cover its catalog"));
        }
        let mut end = 0u64;
        let mut entries = Vec::with_capacity(ranges.len());
        for (identity, (range, projected)) in ranges {
            if projected || range.offset != end || range.length == 0 {
                return Err(malformed("checked body spool has a noncanonical frame range"));
            }
            end = end
                .checked_add(range.length)
                .ok_or_else(|| malformed("checked body spool frame length exceeds its wire address"))?;
            entries.push((identity, range));
        }
        if end != catalog_at {
            return Err(malformed("checked body spool catalog does not cover its frames"));
        }
        Ok(Self {
            backing: Mutex::new(backing),
            entries,
            owners: lease.owners,
        })
    }

    /// Issue the address for one exact checked declaration without reading or decoding the selected frame.
    pub fn select<'a>(
        &'a self,
        declaration: &'a Body,
    ) -> Result<Option<SpooledBody<'a, R>>, ExecutableRepresentationError> {
        self.select_role(declaration, CheckedBodyRole::Callable)
    }

    /// Select a compiler-owned execution role independently of the visible callable sharing its identity.
    pub fn select_role<'a>(
        &'a self,
        declaration: &'a Body,
        role: CheckedBodyRole,
    ) -> Result<Option<SpooledBody<'a, R>>, ExecutableRepresentationError> {
        let identity = declaration
            .canonical
            .as_ref()
            .ok_or_else(|| malformed("checked body spool declaration has no owner"))?;
        let address = role.catalog_identity(identity);
        let Ok(position) = self.entries.binary_search_by(|(owner, _)| owner.cmp(address.as_ref())) else {
            return Ok(None);
        };
        let owner = &self.owners[position];
        if *owner != declaration.direct_call_id {
            return Err(malformed("checked body spool frame differs from its selected owner"));
        }
        Ok(Some(SpooledBody {
            backing: &self.backing,
            range: &self.entries[position].1,
            owner,
            identity,
        }))
    }

    /// Restore the original body for one declaration in the request's roster.
    pub fn body(&self, declaration: &Body) -> Result<Option<Body>, ExecutableRepresentationError> {
        self.select(declaration)?.map(SpooledBody::read).transpose()
    }
}

/// One checked frame's leased address and the declaration authority under which it may be read.
pub struct SpooledBody<'a, R> {
    backing: &'a Mutex<R>,
    range: &'a PublishedBodyRange,
    owner: &'a CompilerNodeId,
    identity: &'a CanonicalSymbolId,
}

impl<R: Read + Seek> SpooledBody<'_, R> {
    /// Lend the selected checked body identity after binding its canonical declaration and direct-call owner.
    pub fn digest(&self) -> &[u8; 32] {
        &self.range.digest
    }

    /// Read and decode just this frame. Its canonical identity and direct-call owner must both match.
    pub fn read(self) -> Result<Body, ExecutableRepresentationError> {
        let body: Body = crumb_projection::read(Kind::CheckedBody, self.encoded()?.bytes)?;
        if body.canonical.as_ref() != Some(self.identity) || body.direct_call_id != *self.owner {
            return Err(malformed("checked body spool frame differs from its selected owner"));
        }
        Ok(body)
    }

    /// Lend the same checked frame encoding to a publisher that needs the original bytes of this leased owner.
    pub fn encoded(&self) -> Result<EncodedBody, ExecutableRepresentationError> {
        let bytes = {
            let mut file = self.backing.lock().map_err(|why| malformed(why.to_string()))?;
            file.seek(SeekFrom::Start(self.range.offset)).map_err(read_failure)?;
            read_bytes(&mut *file, self.range.length)?
        };
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != self.range.digest {
            return Err(malformed("checked body spool frame differs from its selected range"));
        }
        Ok(EncodedBody {
            bytes,
            digest: self.range.digest,
        })
    }
}

/// One checked frame's exact encoding with the digest its reader verified it against, so a second archive addresses
/// it without hashing the same bytes again.
pub struct EncodedBody {
    bytes: Vec<u8>,
    digest: [u8; 32],
}

/// Read exactly one bounded archive section, with a refusal if its backing has fewer bytes.
fn read_bytes(reader: &mut impl Read, length: u64) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let count = usize::try_from(length).map_err(|why| malformed(why.to_string()))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(count)
        .map_err(|why| malformed(why.to_string()))?;
    reader.take(length).read_to_end(&mut bytes).map_err(read_failure)?;
    if bytes.len() != count {
        return Err(malformed("checked body spool ends inside a selected section"));
    }
    Ok(bytes)
}

/// Keep archive I/O failures inside the checked representation's typed refusal.
fn read_failure(error: io::Error) -> ExecutableRepresentationError {
    malformed(format!("cannot read checked body spool: {error}"))
}

/// Write only the checked bodies the caller selected without a published address.
/// The existing implementation archive format supplies one body record at a time and the same catalog footer.
/// An empty selection makes no writes and returns no lease.
pub fn write_checked_body_spool<'a>(
    output: impl Write,
    bodies: impl IntoIterator<Item = &'a Body>,
) -> Result<Option<CheckedBodySpoolLease>, ExecutableRepresentationError> {
    write_checked_body_roles(output, bodies.into_iter().map(|body| (body, CheckedBodyRole::Callable)))
}

/// Stream the selected checked roles in catalog order. Derived addresses are private to the spool catalog.
pub fn write_checked_body_roles<'a>(
    output: impl Write,
    bodies: impl IntoIterator<Item = (&'a Body, CheckedBodyRole)>,
) -> Result<Option<CheckedBodySpoolLease>, ExecutableRepresentationError> {
    let mut selected = BTreeMap::new();
    for (body, role) in bodies {
        let identity = body
            .canonical
            .as_ref()
            .ok_or_else(|| malformed("checked body spool frame has no owner"))?;
        let address = role.catalog_identity(identity);
        if selected.insert(address, body).is_some() {
            return Err(malformed("checked body spool repeats a selected owner and role"));
        }
    }
    if selected.is_empty() {
        return Ok(None);
    }
    let mut archive = BodyArchive::new(WireDigest::new(output));
    let mut catalog = BTreeMap::new();
    let mut owners = Vec::with_capacity(selected.len());
    for (address, body) in &selected {
        catalog.insert(address.as_ref(), (archive.append_body(body)?, false));
        owners.push(body.direct_call_id.clone());
    }
    let output = archive.finish(catalog)?;
    Ok(Some(CheckedBodySpoolLease {
        digest: output.finish().1,
        owners: owners.into(),
    }))
}

/// One deterministic inventory of the defining compilation's checked callable bodies. A callable that the
/// compiler can instantiate has an audited projection. Other entries carry the producer's checked frame as written.
pub(super) struct CheckedBodies<'a> {
    bodies: BTreeMap<&'a CanonicalSymbolId, &'a Body>,
    projected: BTreeMap<CanonicalSymbolId, PublishedBodyRange>,
    archive: BodyArchive<&'a mut dyn Write>,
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
            archive: BodyArchive::new(payload),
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
    pub(super) fn finish(
        mut self,
        archived: impl Fn(&Body) -> Result<Option<EncodedBody>, ExecutableRepresentationError>,
    ) -> Result<(), ExecutableRepresentationError> {
        let bodies = std::mem::take(&mut self.bodies);
        if bodies.is_empty() && self.projected.is_empty() {
            return Ok(());
        }
        let mut catalog = BTreeMap::new();
        for (identity, body) in bodies {
            let (range, projected) = match self.projected.remove(identity) {
                Some(range) => (range, true),
                None => {
                    let range = match archived(body)? {
                        Some(body) => self.archive.append_digested(&body.bytes, body.digest)?,
                        None => self.archive.append_body(body)?,
                    };
                    (range, false)
                }
            };
            catalog.insert(identity, (range, projected));
        }
        self.archive.finish(catalog).map(|_| ())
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
        self.append_digested(bytes, Sha256::digest(bytes).into())
    }

    /// Append one checked record under the digest already established for exactly these bytes.
    fn append_digested(
        &mut self,
        bytes: &[u8],
        digest: [u8; 32],
    ) -> Result<PublishedBodyRange, ExecutableRepresentationError> {
        let length = wire_length(bytes.len())?;
        let range = PublishedBodyRange {
            offset: self.offset,
            length,
            digest,
        };
        let next = self
            .offset
            .checked_add(length)
            .ok_or_else(|| malformed("checked body archive length exceeds its wire address"))?;
        self.writer.write_all(bytes).map_err(archive_io)?;
        self.offset = next;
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
    ExecutableRepresentationError::CheckedArchiveWrite {
        reason: error.to_string(),
    }
}

/// Use the same portable length type on producers of every host pointer width.
fn wire_length(length: usize) -> Result<u64, ExecutableRepresentationError> {
    u64::try_from(length).map_err(|error| malformed(error.to_string()))
}
