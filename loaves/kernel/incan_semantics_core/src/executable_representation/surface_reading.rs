//! Surface index validation and decoding, and the streaming surface reader.

use super::{
    AdmittedLayoutFrame, BTreeMap, Body, CanonicalSymbolId, DeclarationCoverage, ExecutableDeclaration,
    ExecutableRepresentationError, MAX_SURFACE_INDEX_BYTES, PublishedDeclaration, PublishedSource, SurfaceIndex,
    SurfaceReader, linked_layout_codec, malformed, publication, require_supported_version, restore_trait_fields,
};

impl SurfaceIndex {
    /// Validate duplicate-free canonical ownership, contiguous disjoint ranges, and payload bounds before selection.
    pub fn validate(&self, payload_length: u64) -> Result<(), ExecutableRepresentationError> {
        if self
            .implementation
            .keys()
            .any(|identity| self.declarations.contains_key(identity))
        {
            return Err(malformed("public and implementation identities overlap"));
        }
        let mut next_offset = 0;
        let entries: BTreeMap<_, _> = self.declarations.iter().chain(&self.implementation).collect();
        for (identity, coverage) in entries {
            if identity.scope_discriminant.is_some()
                || !matches!(&identity.origin, crate::SymbolOrigin::Package { library, .. } if library == &self.library)
            {
                return Err(malformed("index identity does not belong to the declaring package"));
            }
            if let DeclarationCoverage::TypeContext { owner } = coverage
                && (owner.origin != identity.origin
                    || !(matches!(
                        (&identity.kind, &owner.kind),
                        (
                            crate::SemanticSourceTargetKind::Field,
                            crate::SemanticSourceTargetKind::Model | crate::SemanticSourceTargetKind::Class
                        ) | (
                            crate::SemanticSourceTargetKind::Variant,
                            crate::SemanticSourceTargetKind::Enum
                        ) | (
                            crate::SemanticSourceTargetKind::Method,
                            crate::SemanticSourceTargetKind::Trait
                        )
                    ) || publication::is_generated_value_enum_member(identity, owner)
                        || is_validated_constructor(identity, owner))
                    || !matches!(self.execution_coverage(owner), Ok(DeclarationCoverage::Covered { .. })))
            {
                return Err(malformed(
                    "public member context does not select a covered declaring type",
                ));
            }
            if let DeclarationCoverage::Covered {
                offset,
                length,
                requirements,
            } = coverage
            {
                if *offset != next_offset || *length == 0 {
                    return Err(malformed("fragment ranges overlap, contain gaps, or are empty"));
                }
                next_offset = offset
                    .checked_add(*length)
                    .ok_or_else(|| malformed("fragment range overflow"))?;
                if requirements.windows(2).any(|pair| pair[0] >= pair[1]) {
                    return Err(malformed("requirements are duplicated or unsorted"));
                }
            }
        }
        if next_offset != payload_length {
            return Err(malformed("index does not match payload length"));
        }
        Ok(())
    }

    /// Decode a bounded index. The caller must already have accepted the stable envelope version.
    pub fn decode(bytes: &[u8], payload_length: u64) -> Result<Self, ExecutableRepresentationError> {
        let index: Self = postcard::from_bytes(bytes).map_err(|error| malformed(error.to_string()))?;
        // Re-encoding checks map ordering and duplicates, which serde's BTreeMap decoder otherwise normalizes.
        if postcard::to_allocvec(&index).map_err(|error| malformed(error.to_string()))? != bytes {
            return Err(malformed("noncanonical or duplicate index entries"));
        }
        index.validate(payload_length)?;
        Ok(index)
    }

    /// Inspect explicit coverage before any payload is decoded.
    pub fn coverage(
        &self,
        identity: &CanonicalSymbolId,
    ) -> Result<&DeclarationCoverage, ExecutableRepresentationError> {
        self.declarations
            .get(identity)
            .ok_or_else(|| ExecutableRepresentationError::DeclarationNotCovered {
                declaration: identity.declaration_name.clone(),
            })
    }

    /// Inspect a dependency reached through a selected fragment; callers must separately authorize public roots.
    pub fn execution_coverage(
        &self,
        identity: &CanonicalSymbolId,
    ) -> Result<&DeclarationCoverage, ExecutableRepresentationError> {
        self.declarations
            .get(identity)
            .or_else(|| self.implementation.get(identity))
            .ok_or_else(|| ExecutableRepresentationError::DeclarationNotCovered {
                declaration: identity.declaration_name.clone(),
            })
    }

    /// Decode exactly the selected range and bind its payload identity back to the index and manifest identity.
    pub fn decode_declaration(
        &self,
        identity: &CanonicalSymbolId,
        bytes: &[u8],
    ) -> Result<ExecutableDeclaration, ExecutableRepresentationError> {
        Ok(self.decode_published_declaration(identity, bytes)?.declaration)
    }

    /// Decode exactly the selected range, retaining producer positions for a later instance refusal.
    pub fn decode_published_declaration(
        &self,
        identity: &CanonicalSymbolId,
        bytes: &[u8],
    ) -> Result<PublishedDeclaration, ExecutableRepresentationError> {
        self.decode_fragment(identity, bytes, None)
    }

    /// Decode a selected range and transfer its input buffer to the request only when it carries a layout witness.
    pub fn decode_retaining_layout(
        &self,
        identity: &CanonicalSymbolId,
        bytes: Vec<u8>,
    ) -> Result<(PublishedDeclaration, Option<AdmittedLayoutFrame>), ExecutableRepresentationError> {
        let declaration = self.decode_published_declaration(identity, &bytes)?;
        let frame = declaration
            .declaration
            .linked_layout_witness()
            .cloned()
            .map(|witness| AdmittedLayoutFrame { bytes, witness });
        Ok((declaration, frame))
    }

    /// Decode a retained declaration for the same authenticated range. The immutable frame owns its witness, so
    /// a later resolution borrows its bytes and shares the digest without decoding the trailer again.
    pub fn decode_retained_layout(
        &self,
        identity: &CanonicalSymbolId,
        frame: &AdmittedLayoutFrame,
    ) -> Result<PublishedDeclaration, ExecutableRepresentationError> {
        self.decode_fragment(identity, &frame.bytes, Some(&frame.witness))
    }

    /// Bind the already authenticated bytes to the selected identity and restore its complete declaration.
    fn decode_fragment(
        &self,
        identity: &CanonicalSymbolId,
        bytes: &[u8],
        admitted: Option<&crate::body_ir::LinkedLayoutWitness>,
    ) -> Result<PublishedDeclaration, ExecutableRepresentationError> {
        let DeclarationCoverage::Covered { length, .. } = self.execution_coverage(identity)? else {
            return Err(ExecutableRepresentationError::DeclarationNotCovered {
                declaration: identity.declaration_name.clone(),
            });
        };
        if u64::try_from(bytes.len()).ok() != Some(*length) {
            return Err(malformed("selected fragment length differs from its index"));
        }
        decode_selected_declaration(identity, bytes, admitted)
    }
}

/// Restore the selected wire fragment and validate its producer identity independently of how the range was addressed.
pub(super) fn decode_selected_declaration(
    identity: &CanonicalSymbolId,
    bytes: &[u8],
    admitted: Option<&crate::body_ir::LinkedLayoutWitness>,
) -> Result<PublishedDeclaration, ExecutableRepresentationError> {
    let (mut declaration, remainder): (ExecutableDeclaration, _) =
        postcard::take_from_bytes(bytes).map_err(|error| malformed(error.to_string()))?;
    let (source, remainder) = PublishedSource::read(remainder)?;
    if source.is_some() && declaration.portable_body().is_none() {
        return Err(malformed("source coordinates have no executable body"));
    }
    let remainder = linked_layout_codec::restore(&mut declaration, remainder, admitted)?;
    match declaration.nominal_mut() {
        Some(nominal) => restore_trait_fields(std::slice::from_mut(nominal), remainder)?,
        None if !remainder.is_empty() => return Err(malformed("unexpected declaration trailer")),
        None => {}
    }
    if declaration.identity() != Some(identity) {
        return Err(malformed("fragment identity differs from its index"));
    }
    Ok(PublishedDeclaration { declaration, source })
}

/// Recognize the canonical address shared by a checked Validate constructor and its model.
fn is_validated_constructor(identity: &CanonicalSymbolId, owner: &CanonicalSymbolId) -> bool {
    owner.kind == crate::SemanticSourceTargetKind::Model
        && identity
            == &owner.generated_member(
                incan_lang::lang::conventions::NEW_METHOD,
                crate::SemanticSourceTargetKind::Method,
            )
}

impl<'bytes> SurfaceReader<'bytes> {
    /// Refuse the stable prefix first, then decode only the bounded metadata index.
    pub fn open(bytes: &'bytes [u8]) -> Result<Self, ExecutableRepresentationError> {
        require_supported_version(bytes)?;
        let (_, remainder) = postcard::take_from_bytes::<u32>(bytes).map_err(|error| malformed(error.to_string()))?;
        let length_bytes: [u8; 8] = remainder
            .get(..8)
            .ok_or_else(|| malformed("missing index length"))?
            .try_into()
            .map_err(|_| malformed("invalid index length"))?;
        let declared_index_length = u64::from_le_bytes(length_bytes);
        if declared_index_length > MAX_SURFACE_INDEX_BYTES {
            return Err(malformed("index length exceeds its bounded envelope"));
        }
        let index_length = usize::try_from(declared_index_length).map_err(|_| malformed("index too large"))?;
        let end = 8usize
            .checked_add(index_length)
            .ok_or_else(|| malformed("index length overflow"))?;
        let encoded_index = remainder
            .get(8..end)
            .ok_or_else(|| malformed("index extends beyond representation"))?;
        let payload = remainder.get(end..).ok_or_else(|| malformed("missing payload"))?;
        let index = SurfaceIndex::decode(
            encoded_index,
            u64::try_from(payload.len()).map_err(|_| malformed("payload too large"))?,
        )?;
        Ok(Self { index, payload })
    }

    /// The bounded payload following the checked wire index, used to seal addressable fragments on installation.
    pub fn payload(&self) -> &'bytes [u8] {
        self.payload
    }

    /// Declared package coverage, inspectable without decoding executable payloads.
    pub fn index(&self) -> &SurfaceIndex {
        &self.index
    }

    /// Transfer the verified index when a reader plans to retain independent backing bytes for range selection.
    pub fn into_index(self) -> SurfaceIndex {
        self.index
    }

    /// Canonical identities with covered declaration fragments; uncovered exports remain visible through the index.
    pub fn covered_identities(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.index.declarations.iter().filter_map(|(identity, coverage)| {
            matches!(coverage, DeclarationCoverage::Covered { .. }).then_some(identity)
        })
    }

    /// Whether the index explicitly covers this identity.
    pub fn covers(&self, identity: &CanonicalSymbolId) -> bool {
        matches!(
            self.index.declarations.get(identity),
            Some(DeclarationCoverage::Covered { .. })
        )
    }

    /// Decode one public body. A type fragment is never treated as a callable.
    pub fn declaration(&self, identity: &CanonicalSymbolId) -> Result<Body, ExecutableRepresentationError> {
        match self.fragment(identity)? {
            ExecutableDeclaration::Body(body)
            | ExecutableDeclaration::NativeBody { body, .. }
            | ExecutableDeclaration::DecoratedBody { body, .. }
            | ExecutableDeclaration::GenericDecoratedBody { body, .. }
            | ExecutableDeclaration::InvocationDecoratedBody { body, .. } => Ok(*body),
            _ => Err(malformed(
                "selected declaration is type context, not an executable body",
            )),
        }
    }

    /// Decode only one indexed fragment, preserving unrelated payloads as uninterpreted bytes.
    pub fn fragment(
        &self,
        identity: &CanonicalSymbolId,
    ) -> Result<ExecutableDeclaration, ExecutableRepresentationError> {
        let DeclarationCoverage::Covered { offset, length, .. } = self.index.coverage(identity)? else {
            return Err(ExecutableRepresentationError::DeclarationNotCovered {
                declaration: identity.declaration_name.clone(),
            });
        };
        let start = usize::try_from(*offset).map_err(|_| malformed("fragment offset exceeds host range"))?;
        let length = usize::try_from(*length).map_err(|_| malformed("fragment length exceeds host range"))?;
        let end = start
            .checked_add(length)
            .ok_or_else(|| malformed("fragment range overflow"))?;
        self.index.decode_declaration(
            identity,
            self.payload
                .get(start..end)
                .ok_or_else(|| malformed("fragment outside payload"))?,
        )
    }
}
