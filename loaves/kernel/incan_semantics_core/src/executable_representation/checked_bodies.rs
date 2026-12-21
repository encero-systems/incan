//! Wire addresses for checked callables behind the independently readable declaration surface.

use std::borrow::Cow;
use std::io::Write;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::CompilerNodeId;
use crate::body_ir::{BodyIrModule, StaticInitializer};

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

/// One deterministic inventory of the defining compilation's checked callable bodies. A callable that the
/// compiler can instantiate has an audited projection. Other entries carry the producer's checked frame as written.
pub(super) struct CheckedBodies<'a> {
    bodies: BTreeMap<&'a CanonicalSymbolId, &'a Body>,
    projected: BTreeMap<CanonicalSymbolId, PublishedBodyRange>,
    archive: BodyArchive<'a>,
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

    /// Finish the callable inventory, adding the checked frames without an instantiation projection, and return how
    /// many bodies the archive encoded.
    /// The catalog is a footer so a reader can open an authenticated range without loading the inventory.
    pub(super) fn finish(mut self) -> Result<usize, ExecutableRepresentationError> {
        let bodies = std::mem::take(&mut self.bodies);
        if bodies.is_empty() && self.projected.is_empty() {
            return Ok(0);
        }
        let mut catalog = BTreeMap::new();
        for (identity, body) in bodies {
            let entry = match self.projected.remove(identity) {
                Some(range) => (range, true),
                None => {
                    let encoded = crumb_projection::write(Kind::CheckedBody, body)?;
                    (self.archive.append(&encoded)?, false)
                }
            };
            catalog.insert(identity, entry);
        }
        self.archive.finish(catalog)
    }
}

/// The checked implementation archive's ordered frames and Crumb footer, as they are written.
struct BodyArchive<'a> {
    writer: &'a mut dyn Write,
    offset: u64,
    bodies: usize,
}

impl<'a> BodyArchive<'a> {
    /// Begin an archive at the start of its destination.
    fn new(writer: &'a mut dyn Write) -> Self {
        Self {
            writer,
            offset: 0,
            bodies: 0,
        }
    }

    /// Append one checked record and bind its address to its exact encoding.
    fn append(&mut self, bytes: &[u8]) -> Result<PublishedBodyRange, ExecutableRepresentationError> {
        let length = wire_length(bytes.len())?;
        let range = PublishedBodyRange {
            offset: self.offset,
            length,
            digest: Sha256::digest(bytes).into(),
        };
        let next = self
            .offset
            .checked_add(length)
            .ok_or_else(|| malformed("checked body archive length exceeds its wire address"))?;
        self.writer.write_all(bytes).map_err(archive_io)?;
        self.offset = next;
        self.bodies += 1;
        Ok(range)
    }

    /// Write the trailing catalog, flush the completed archive and return how many bodies it holds.
    fn finish(
        self,
        catalog: BTreeMap<&CanonicalSymbolId, (PublishedBodyRange, bool)>,
    ) -> Result<usize, ExecutableRepresentationError> {
        let catalog = crumb_projection::write(Kind::BodyCatalog, &catalog)?;
        self.writer.write_all(&catalog).map_err(archive_io)?;
        self.writer
            .write_all(&wire_length(catalog.len())?.to_le_bytes())
            .map_err(archive_io)?;
        self.writer.flush().map_err(archive_io)?;
        Ok(self.bodies)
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
