//! Select provider receiver fragments only for checked inheritance demands.

use super::{
    BTreeMap, BTreeSet, BodyIrModule, CanonicalSymbolId, DeclarationCoverage, ExecutableDeclaration,
    ExecutableRepresentationError, ExecutableResolutionError, File, LoafIndex, PackageArtifact, Read, Seek, SeekFrom,
    Sha256, SymbolOrigin, canonical_module_identity, demand_package, malformed, retain_native_callables,
};
use incan_semantics_core::executable_representation::{SurfaceIndex, SurfaceReader, representation_version};
use sha2::Digest;
use std::collections::btree_map::Entry;

/// The selected provider templates and the declaration roots their checked bodies require.
#[derive(Default)]
pub(super) struct SelectedReceivers {
    pub modules: BTreeMap<String, BodyIrModule>,
    pub dependencies: BTreeSet<(CanonicalSymbolId, bool, bool)>,
    pub decoded_bytes: u64,
    pub verified_bytes: u64,
}

/// Follow the parent identities in the ordinary checked layouts before opening any governed receiver bodies.
/// A private ancestor is reachable through that authenticated Edge, even though no source import can name it.
pub(super) fn receiver_owners(
    modules: &BTreeMap<String, BodyIrModule>,
    roots: &BTreeSet<CanonicalSymbolId>,
) -> Result<BTreeSet<CanonicalSymbolId>, ExecutableResolutionError> {
    let mut owners = BTreeSet::new();
    for root in roots {
        let mut current = root;
        while owners.insert(current.clone()) {
            let layout = canonical_module_identity(current)
                .and_then(|module| modules.get(&module))
                .and_then(|module| {
                    module
                        .nominal_declarations
                        .iter()
                        .find(|layout| &layout.canonical == current)
                });
            let Some(layout) = layout else {
                return Err(ExecutableResolutionError::NotAPackageDeclaration {
                    declaration: current.declaration_name.clone(),
                });
            };
            let Some(inheritance) = &layout.class_inheritance else {
                break;
            };
            current = &inheritance.parent;
        }
    }
    Ok(owners)
}

/// Move authenticated templates into the ordinary modules that establish their source owner and type layout.
pub(super) fn retain_receivers(
    modules: &mut BTreeMap<String, BodyIrModule>,
    providers: BTreeMap<String, BodyIrModule>,
) {
    for (name, provider) in providers {
        if let Some(module) = modules.get_mut(&name) {
            module.inherited_receiver_bodies = provider.inherited_receiver_bodies;
            retain_native_callables(module, provider.loaf_callables);
        }
    }
}

/// Verify each reached provider section once, retaining only its demanded receiver fragments and their own roots.
pub(super) fn load(
    loaves: &LoafIndex,
    catalog: &BTreeMap<String, String>,
    packages: &mut BTreeMap<String, PackageArtifact>,
    inherited: &BTreeSet<CanonicalSymbolId>,
) -> Result<SelectedReceivers, ExecutableResolutionError> {
    let mut selected = SelectedReceivers::default();
    let mut sections = BTreeMap::new();
    for owner in inherited {
        let SymbolOrigin::Package { library, .. } = &owner.origin else {
            return Err(ExecutableResolutionError::NotAPackageDeclaration {
                declaration: owner.declaration_name.clone(),
            });
        };
        let artifact = demand_package(loaves, catalog, packages, library, owner, &BTreeMap::new())?;
        let section = match sections.entry(library.as_str()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let section = ReceiverSection::open(artifact, owner)?;
                selected.verified_bytes += u64::try_from(section.bytes.len())
                    .map_err(|error| artifact.unusable(malformed(error.to_string())))?;
                entry.insert(section)
            }
        };
        let coverage = section
            .index
            .execution_coverage(owner)
            .map_err(|error| artifact.unusable(error))?;
        let DeclarationCoverage::Covered {
            offset,
            length,
            requirements,
        } = coverage
        else {
            return Err(unavailable(artifact, owner));
        };
        let publication = section.fragment(artifact, owner, *offset, *length)?;
        let ExecutableDeclaration::ClassReceiverBodies(mut publication) = publication else {
            return Err(artifact.unusable(malformed("inherited receiver fragment has the wrong kind")));
        };
        let module = canonical_module_identity(owner)
            .ok_or_else(|| artifact.unusable(malformed("class has no declaring module")))?;
        let module = selected
            .modules
            .entry(module.clone())
            .or_insert_with(|| BodyIrModule::declarations_only(module));
        for body in &mut publication.bodies {
            crate::body_ir::retain_published_frame(body);
        }
        module
            .inherited_receiver_bodies
            .extend(publication.bodies.into_iter().map(std::sync::Arc::new));
        retain_native_callables(module, publication.callables);
        selected.decoded_bytes += *length;
        selected.dependencies.extend(requirements.iter().filter(|identity| *identity != owner).map(|identity| {
            let same_package = matches!(&identity.origin, SymbolOrigin::Package { library: required, .. } if required == library);
            (identity.clone(), same_package, false)
        }));
    }
    Ok(selected)
}

/// Immutable admitted bytes and the index used to decode only the classes selected by the check.
struct ReceiverSection {
    bytes: Vec<u8>,
    payload: usize,
    index: SurfaceIndex,
}

impl ReceiverSection {
    /// Authenticate and index the independently bounded receiver section of one selected generation.
    fn open(artifact: &PackageArtifact, owner: &CanonicalSymbolId) -> Result<Self, ExecutableResolutionError> {
        let descriptor = artifact
            .surface
            .descriptor
            .as_ref()
            .ok_or_else(|| unavailable(artifact, owner))?;
        let section = descriptor
            .receiver_section
            .as_ref()
            .ok_or_else(|| unavailable(artifact, owner))?;
        let mut file =
            File::open(&artifact.bodies).map_err(|error| artifact.unreadable(artifact.bodies.clone(), error))?;
        let file_bytes = file
            .metadata()
            .map_err(|error| artifact.unreadable(artifact.bodies.clone(), error))?
            .len();
        let (offset, _) = descriptor
            .declarations(file_bytes)
            .map_err(|error| artifact.unusable(malformed(error)))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| artifact.unreadable(artifact.bodies.clone(), error))?;
        let mut bytes = Vec::new();
        file.take(file_bytes - offset)
            .read_to_end(&mut bytes)
            .map_err(|error| artifact.unreadable(artifact.bodies.clone(), error))?;
        if hex::encode(Sha256::digest(&bytes)) != section.receiver_digest
            || representation_version(&bytes).map_err(|error| artifact.unusable(error))?
                != descriptor.representation_version
        {
            return Err(artifact.unusable(malformed("inherited receiver section differs from its manifest")));
        }
        let reader = SurfaceReader::open(&bytes).map_err(|error| artifact.unusable(error))?;
        let payload = bytes.len() - reader.payload().len();
        let index = reader.into_index();
        if index.library != artifact.surface.name || index.package_version != artifact.surface.version {
            return Err(artifact.unusable(malformed("inherited receiver package differs from its manifest")));
        }
        Ok(Self { bytes, payload, index })
    }

    /// Borrow the selected checked range; the index has proved its bounds and the package has authenticated it.
    fn fragment(
        &self,
        artifact: &PackageArtifact,
        owner: &CanonicalSymbolId,
        offset: u64,
        length: u64,
    ) -> Result<ExecutableDeclaration, ExecutableResolutionError> {
        let range =
            |value: u64| usize::try_from(value).map_err(|error| artifact.unusable(malformed(error.to_string())));
        let start = self.payload + range(offset)?;
        let end = start + range(length)?;
        self.index
            .decode_declaration(owner, &self.bytes[start..end])
            .map_err(|error| artifact.unusable(error))
    }
}

/// Explain a missing provider template without looking at installed or editable source files.
fn unavailable(artifact: &PackageArtifact, owner: &CanonicalSymbolId) -> ExecutableResolutionError {
    artifact.unusable(ExecutableRepresentationError::DeclarationNotCovered {
        declaration: format!("{} inherited receiver", owner.declaration_name),
    })
}
