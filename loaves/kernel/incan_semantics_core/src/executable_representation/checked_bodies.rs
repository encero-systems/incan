//! Wire addresses for checked callables behind the independently readable declaration surface.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::CompilerNodeId;
use crate::body_ir::{BodyIrModule, IdentityScope, SharedIdentities, StaticInitializer};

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
        let mut scopes = NameScopes::default();
        let mut frames = BTreeMap::new();
        for (identity, body) in bodies {
            let frame = match self.projected.remove(identity) {
                Some(range) => CatalogFrame { range, scope: None },
                None => {
                    let scope = scopes.position(&body.named_type_identities)?;
                    let unscoped = Body {
                        named_type_identities: SharedIdentities::default(),
                        ..body.clone()
                    };
                    let encoded = crumb_projection::write(Kind::CheckedBody, &unscoped)?;
                    let range = self.archive.append(&encoded)?;
                    CatalogFrame {
                        range,
                        scope: Some(scope),
                    }
                }
            };
            frames.insert(Cow::Borrowed(identity), frame);
        }
        self.archive.finish(&BodyCatalog {
            names: scopes.names,
            scopes: scopes.scopes,
            frames,
        })
    }
}

/// A name that a checked scope binds, with the type it names.
type ScopeName<'a> = (Cow<'a, str>, Cow<'a, CanonicalSymbolId>);

/// The archive's footer. The bodies of a module share its checked name scope, so the footer holds each distinct name
/// and each distinct scope once, and a frame refers to its scope by position.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct BodyCatalog<'a> {
    /// Every name that a scope of the archive binds.
    names: Vec<ScopeName<'a>>,
    /// Every scope, as the subset of `names` it binds.
    scopes: Vec<NameSubset>,
    /// Every checked callable.
    pub(super) frames: BTreeMap<Cow<'a, CanonicalSymbolId>, CatalogFrame>,
}

#[cfg(test)]
impl BodyCatalog<'_> {
    /// The bindings of the scope at a position.
    pub(super) fn scope(&self, position: u32) -> Option<BTreeMap<String, CanonicalSymbolId>> {
        let NameSubset(members) = self.scopes.get(usize::try_from(position).ok()?)?;
        let selected = |row: &usize| members.get(row / 8).is_some_and(|byte| byte & (1 << (row % 8)) != 0);
        let names = (0..self.names.len()).filter(selected).map(|row| &self.names[row]);
        Some(
            names
                .map(|(name, identity)| (name.clone().into_owned(), identity.clone().into_owned()))
                .collect(),
        )
    }
}

/// One checked callable's address, and the position of its name scope unless an audited projection carries its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CatalogFrame {
    pub(super) range: PublishedBodyRange,
    pub(super) scope: Option<u32>,
}

/// The catalog names that one scope binds: a bit for each position up to the last one it binds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct NameSubset(Vec<u8>);

impl NameSubset {
    /// Add the name at a position.
    fn insert(&mut self, position: usize) {
        let byte = position / 8;
        if self.0.len() <= byte {
            self.0.resize(byte + 1, 0);
        }
        self.0[byte] |= 1 << (position % 8);
    }
}

impl Serialize for NameSubset {
    /// Write the bits as one binary value.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for NameSubset {
    /// Read the binary value back.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Bits;
        impl serde::de::Visitor<'_> for Bits {
            type Value = NameSubset;

            /// Name the value a refusal expected.
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("the binary subset of a checked name scope")
            }

            /// Keep the bits as written.
            fn visit_bytes<E: serde::de::Error>(self, bits: &[u8]) -> Result<NameSubset, E> {
                Ok(NameSubset(bits.to_vec()))
            }
        }
        deserializer.deserialize_bytes(Bits)
    }
}

/// The name scopes of an archive, placed in the order its frames first refer to them.
#[derive(Default)]
struct NameScopes<'a> {
    names: Vec<ScopeName<'a>>,
    scopes: Vec<NameSubset>,
    placed_names: HashMap<(&'a str, &'a CanonicalSymbolId), usize>,
    placed_scopes: HashMap<NameSubset, u32>,
    /// The scopes that several frames hold by one shared handle, which are read once.
    shared: HashMap<*const IdentityScope, u32>,
}

impl<'a> NameScopes<'a> {
    /// The position of a frame's scope. A scope or name that no earlier frame has is placed.
    fn position(&mut self, scope: &'a SharedIdentities) -> Result<u32, ExecutableRepresentationError> {
        let handle = Arc::as_ptr(scope);
        if let Some(&position) = self.shared.get(&handle) {
            return Ok(position);
        }
        let mut subset = NameSubset::default();
        for (name, identity) in scope.iter() {
            let next = self.names.len();
            let position = *self.placed_names.entry((name, identity)).or_insert(next);
            if position == next {
                self.names.push((Cow::Borrowed(name), Cow::Borrowed(identity)));
            }
            subset.insert(position);
        }
        let position = match self.placed_scopes.get(&subset) {
            Some(&position) => position,
            None => {
                let position =
                    u32::try_from(self.scopes.len()).map_err(|_| malformed("too many checked name scopes"))?;
                self.scopes.push(subset.clone());
                self.placed_scopes.insert(subset, position);
                position
            }
        };
        self.shared.insert(handle, position);
        Ok(position)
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
    fn finish(self, catalog: &BodyCatalog<'_>) -> Result<usize, ExecutableRepresentationError> {
        let catalog = crumb_projection::write(Kind::BodyCatalog, catalog)?;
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
