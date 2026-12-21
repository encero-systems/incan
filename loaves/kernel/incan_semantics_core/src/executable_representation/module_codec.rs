//! Whole-module projection, representation versions, and checked trait field bindings.

use std::collections::{HashMap, HashSet};

use crate::body_ir::{TraitAdoption, TraitFieldImplementation};

use super::crumb_projection::{self, Kind};
use super::{
    BTreeSet, BodyIrModule, CanonicalSymbolId, EXECUTABLE_REPRESENTATION_VERSION, ExecutableRepresentationError,
    NominalDeclaration, Serialize, TraitFieldBindings, malformed,
};

/// Encode a checked declaration in a request-private native receipt. Named fields preserve optional Body IR facts.
pub fn encode_native_declaration<T: ?Sized + Serialize>(value: &T) -> Result<Vec<u8>, ExecutableRepresentationError> {
    crumb_projection::write(Kind::NativeDeclarations, value)
}

/// Restore that declaration with the published checked types and their field defaults.
pub fn decode_native_declaration<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, ExecutableRepresentationError> {
    crumb_projection::read(Kind::NativeDeclarations, bytes)
}

/// Encode an entire checked module for internal round-trip diagnostics through the same Crumb codec as Loaf facts.
pub fn encode_module(module: &BodyIrModule) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let fields = trait_fields(&module.nominal_declarations);
    crumb_projection::write(Kind::Module, &(module, fields))
}

/// Restore the checked module and the ownership witnesses for any adopted trait fields.
pub fn decode_module(bytes: &[u8]) -> Result<BodyIrModule, ExecutableRepresentationError> {
    require_supported_version(bytes)?;
    let (mut module, fields): (BodyIrModule, Vec<TraitFieldBindings>) = crumb_projection::read(Kind::Module, bytes)?;
    restore_trait_fields(&mut module.nominal_declarations, fields)?;
    Ok(module)
}

/// Identify the current executable record format without reading the first record's contents.
/// A former positional version number is recovered only to explain the refusal to rebuild that artifact.
pub fn representation_version(bytes: &[u8]) -> Result<u32, ExecutableRepresentationError> {
    if crumb_projection::is_crumb(bytes) {
        return Ok(EXECUTABLE_REPRESENTATION_VERSION);
    }
    let mut version = 0_u32;
    for (index, octet) in bytes.iter().copied().take(5).enumerate() {
        let bits = u32::from(octet & 127);
        if index == 4 && bits > 15 {
            break;
        }
        version |= bits << (7 * index);
        if octet < 128 {
            return Ok(version);
        }
    }
    Err(malformed("invalid executable representation version"))
}

/// Refuse preceding and unknown representations before reading a checked model.
pub fn require_supported_version(bytes: &[u8]) -> Result<(), ExecutableRepresentationError> {
    if crumb_projection::is_crumb(bytes) {
        return Ok(());
    }
    Err(ExecutableRepresentationError::UnsupportedVersion {
        found: representation_version(bytes)?,
        supported: EXECUTABLE_REPRESENTATION_VERSION,
    })
}

/// Only an executable record publication from the current compiler is admitted.
pub fn supports_version(version: u32) -> bool {
    version == EXECUTABLE_REPRESENTATION_VERSION
}

/// Borrow the original witnesses instead of copying a nominal layout into its encoded projection.
#[derive(Serialize)]
pub(super) struct TraitFieldBindingRef<'a> {
    owner: &'a CanonicalSymbolId,
    trait_owner: &'a CanonicalSymbolId,
    fields: &'a [crate::body_ir::TraitFieldImplementation],
}

/// Extract the canonical field witness order from the already checked nominal layouts.
pub(super) fn trait_fields(nominals: &[NominalDeclaration]) -> Vec<TraitFieldBindingRef<'_>> {
    let mut bindings = Vec::new();
    for nominal in nominals {
        for adoption in &nominal.trait_adoptions {
            if !adoption.fields.is_empty() {
                bindings.push(TraitFieldBindingRef {
                    owner: &nominal.canonical,
                    trait_owner: &adoption.trait_identity,
                    fields: &adoption.fields,
                });
            }
        }
    }
    bindings.sort_by(|left, right| {
        left.owner
            .cmp(right.owner)
            .then_with(|| left.trait_owner.cmp(right.trait_owner))
    });
    bindings
}

/// Restore only fully bounded, owner-matched field witnesses from the selected record.
pub(super) fn restore_trait_fields(
    nominals: &mut [NominalDeclaration],
    bindings: Vec<TraitFieldBindings>,
) -> Result<(), ExecutableRepresentationError> {
    if bindings.is_empty() {
        return Ok(());
    }

    // ---- Resolve each requested owner once, keeping the first occurrence in declaration order ----
    let mut owners = HashMap::new();
    {
        let mut missing: HashSet<_> = bindings.iter().map(|binding| &binding.owner).collect();
        for nominal in nominals {
            if missing.remove(&nominal.canonical) {
                owners.insert(
                    &nominal.canonical,
                    TraitFieldOwner {
                        field_identities: &nominal.field_identities,
                        unindexed: Some(&mut nominal.trait_adoptions),
                        adoptions: HashMap::new(),
                    },
                );
                if missing.is_empty() {
                    break;
                }
            }
        }
    }

    // ---- Apply witnesses in wire order, preserving the original refusal precedence ----
    for binding in bindings {
        let owner = owners
            .get_mut(&binding.owner)
            .ok_or_else(|| malformed("required-field witness has no nominal owner"))?;
        owner.restore(binding)?;
    }
    Ok(())
}

/// Borrow one selected owner's field layout and its mutable trait witness slots.
struct TraitFieldOwner<'a> {
    field_identities: &'a [CanonicalSymbolId],
    unindexed: Option<&'a mut [TraitAdoption]>,
    adoptions: HashMap<&'a CanonicalSymbolId, &'a mut Vec<TraitFieldImplementation>>,
}

impl TraitFieldOwner<'_> {
    /// Index this owner's adoptions on first use and move one checked witness into its selected slot.
    fn restore(&mut self, binding: TraitFieldBindings) -> Result<(), ExecutableRepresentationError> {
        validate_field_witnesses(self.field_identities, &binding.fields)?;
        if let Some(adoptions) = self.unindexed.take() {
            for adoption in adoptions {
                self.adoptions
                    .entry(&adoption.trait_identity)
                    .or_insert(&mut adoption.fields);
            }
        }
        let fields = self
            .adoptions
            .get_mut(&binding.trait_owner)
            .ok_or_else(|| malformed("required-field witness has no trait adoption"))?;
        if binding.fields.is_empty() || !fields.is_empty() {
            return Err(malformed("empty or duplicate required-field witness"));
        }
        **fields = binding.fields;
        Ok(())
    }
}

/// Check that each persisted trait requirement selects one distinct field of its checked adopter layout.
pub fn validate_required_trait_fields(
    nominal: &NominalDeclaration,
    fields: &[crate::body_ir::TraitFieldImplementation],
) -> Result<(), ExecutableRepresentationError> {
    validate_field_witnesses(&nominal.field_identities, fields)
}

/// Validate each persisted requirement against the adopter's retained field identities.
fn validate_field_witnesses(
    field_identities: &[CanonicalSymbolId],
    fields: &[TraitFieldImplementation],
) -> Result<(), ExecutableRepresentationError> {
    let mut requirements = BTreeSet::new();
    for field in fields {
        if field.requirement.namespace != crate::SymbolNamespace::Member
            || field.requirement.kind != crate::SemanticSourceTargetKind::Field
            || field.requirement.declaration_name != field.implementation.declaration_name
            || !field_identities.contains(&field.implementation)
            || !requirements.insert(&field.requirement)
        {
            return Err(malformed("required-field witness differs from the checked layout"));
        }
    }
    Ok(())
}
