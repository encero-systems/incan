//! Consumer-code evidence taken from the producer's admitted declaration projection before addressing bodies.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use super::{
    AdmittedDeclaration, Body, CanonicalSymbolId, ExecutableDeclaration, ExecutableDeclarationFacts,
    ExecutableRepresentationError, malformed,
};

/// Bind all consumer-compiled frames, including inheritance-only members, without retaining another frame.
/// Receiver evidence merges each method's direct dependencies without folding sibling implementations into its digest.
pub(super) fn declaration_facts(
    ordinary: &mut BTreeMap<CanonicalSymbolId, AdmittedDeclaration>,
    receivers: &BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>,
) -> Result<BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>, ExecutableRepresentationError> {
    let mut facts = BTreeMap::<_, ExecutableDeclarationFacts>::new();
    for (identity, entry) in ordinary.iter_mut() {
        let body_digest = declaration_digest(&mut entry.declaration)?;
        let selected = facts
            .entry(identity.clone())
            .or_insert_with(|| ExecutableDeclarationFacts {
                requirements: entry.requirements.clone(),
                body_digest: None,
            });
        if let Some(digest) = body_digest {
            if selected.body_digest.replace(digest).is_some() {
                return Err(malformed("two consumer body projections for one declaration"));
            }
        }
    }
    for (member, fact) in receivers {
        let selected = facts.entry(member.clone()).or_insert_with(|| fact.clone());
        if selected.body_digest.is_some() && selected.body_digest != fact.body_digest {
            return Err(malformed("receiver and callable body meanings differ"));
        }
        selected.body_digest = fact.body_digest;
        selected.requirements.extend(fact.requirements.iter().cloned());
    }
    Ok(facts)
}

/// Hash exactly the executable frames consumers can instantiate. Defaults and layouts of nonportable variants
/// already participate in checking facts. Addressed variants cannot cross this pre-encoding boundary.
pub(super) fn declaration_digest(
    declaration: &mut ExecutableDeclaration,
) -> Result<Option<[u8; 32]>, ExecutableRepresentationError> {
    let mut digest = Sha256::new();
    digest.update(b"incan.consumer-bodies/1\0");
    match declaration {
        ExecutableDeclaration::Body(body) => digest_body(&mut digest, body)?,
        ExecutableDeclaration::NativeBody { body, callables } => {
            digest_body(&mut digest, body)?;
            digest_bindings(&mut digest, body, callables)?;
        }
        ExecutableDeclaration::GenericDecoratedBody {
            body,
            binding,
            callables,
        } => {
            digest_body(&mut digest, body)?;
            digest_body(&mut digest, &mut binding.original_body)?;
            if let Some(initializer) = &mut binding.initializer {
                digest_body(&mut digest, initializer)?;
            }
            digest_bindings(&mut digest, body, callables)?;
        }
        ExecutableDeclaration::InvocationDecoratedBody { body, binding } => {
            digest_body(&mut digest, body)?;
            digest_body(&mut digest, &mut binding.original_body)?;
            if let Some(initializer) = &mut binding.initializer {
                digest_body(&mut digest, initializer)?;
            }
        }
        ExecutableDeclaration::DecoratedBody { body, binding, storage } => {
            digest_body(&mut digest, body)?;
            digest_body(&mut digest, &mut binding.original_body)?;
            if let crate::body_ir::StaticInitializer::Computed(initializer) = &mut storage.initial {
                digest_body(&mut digest, initializer)?;
            }
        }
        ExecutableDeclaration::ClassReceiverBodies(_) => return Ok(None),
        ExecutableDeclaration::CheckedCallable(..) | ExecutableDeclaration::ClassReceiverMembers(_) => {
            return Err(malformed("consumer body evidence requested after body addressing"));
        }
        ExecutableDeclaration::Nominal(_)
        | ExecutableDeclaration::FieldlessEnum(_)
        | ExecutableDeclaration::ValueEnum(_)
        | ExecutableDeclaration::ValueEnumWithLayout(..)
        | ExecutableDeclaration::Enum(_)
        | ExecutableDeclaration::Trait(_)
        | ExecutableDeclaration::NominalWithTraits(..)
        | ExecutableDeclaration::Constant(_)
        | ExecutableDeclaration::TypeAlias(_)
        | ExecutableDeclaration::Static(_)
        | ExecutableDeclaration::CompiledCallableFrame { .. }
        | ExecutableDeclaration::NominalWithCallables { .. }
        | ExecutableDeclaration::EnumWithTraits(..) => return Ok(None),
    }
    Ok(Some(digest.finalize().into()))
}

/// Hash one checked frame without positions or a leading documentation string; the temporary digest is bounded.
fn digest_body(digest: &mut Sha256, body: &mut Body) -> Result<(), ExecutableRepresentationError> {
    let body = crate::semantic_digest::body_semantic_digest(body).map_err(|error| malformed(error.to_string()))?;
    // Every body digest has the same width, so concatenation has an unambiguous frame boundary.
    digest.update(body.as_bytes());
    Ok(())
}

#[cfg(test)]
#[path = "surface_facts_tests.rs"]
mod tests;

/// Bind the exact native selections the producer projected beside this callable, with no source coordinates.
fn digest_bindings(
    digest: &mut Sha256,
    body: &Body,
    bindings: &[crate::body_ir::LoafCallable],
) -> Result<(), ExecutableRepresentationError> {
    for binding in bindings {
        let frame = binding.declaration_frame().unwrap_or(body);
        let context = crate::stable_identity::source_signature::SourceSignatureContext {
            nominals: &frame.named_type_identities,
            binders: &binding.type_parameters,
        };
        let meaning = crate::semantic_digest::scoped_digest(binding, &context, b"incan.consumer-binding/1", false)
            .map_err(|why| malformed(why.to_string()))?;
        digest.update(meaning.as_bytes());
    }
    Ok(())
}
