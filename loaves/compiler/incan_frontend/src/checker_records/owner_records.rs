//! One checked owner's records, projected from its checker's facts, or the fallback that names why they are
//! unavailable.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    CheckedOwnerDependencyRead, CheckedOwnerRecordFallback, CheckedOwnerRecordFields, CheckedOwnerRecordOutput,
    missing_record_reason, stable_dependency_contexts,
};

/// Why a checked owner's records cannot be projected: a record its eligibility selection found has disappeared.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckedRecordError {
    /// The owner's declaration record disappeared after eligibility selection.
    #[error("declaration record disappeared after eligibility selection")]
    DeclarationDisappeared,
    /// The owner's local record disappeared after eligibility selection.
    #[error("local record disappeared after eligibility selection")]
    LocalDisappeared,
    /// The owner's final record disappeared after eligibility selection.
    #[error("final record disappeared after eligibility selection")]
    FinalDisappeared,
    /// The current activation could not authenticate a Rust lookup witness.
    #[error("Rust lookup witness refused: {0}")]
    RustWitness(String),
}

impl From<CheckedRecordError> for String {
    /// Render a record projection failure as the message a String-reporting compiler stage carries.
    fn from(error: CheckedRecordError) -> Self {
        error.to_string()
    }
}

/// Project each selected owner into checked graph records or a reason its records are unavailable.
pub(super) fn checked_callable_record_outputs<'a>(
    program: &crate::ast::Program,
    checker: &crate::typechecker::TypeChecker,
    module_path: &[String],
    owners: impl IntoIterator<Item = (&'a str, crate::ast::Span, bool)>,
) -> Result<Vec<CheckedOwnerRecordOutput>, CheckedRecordError> {
    let facts = checker.type_info().semantic_fact_store(module_path);
    let mut identities_by_name = BTreeMap::<_, BTreeSet<_>>::new();
    for fact in facts.facts_by_kind(incan_semantics_core::SemanticFactKind::DeclarationIdentity) {
        if let incan_semantics_core::SemanticFactValue::CanonicalIdentity(identity) = &fact.value {
            identities_by_name
                .entry(identity.declaration_name.as_str())
                .or_default()
                .insert(identity);
        }
    }
    let context = OwnerRecordContext {
        program,
        checker,
        dependencies: incan_semantics_core::dependencies::CheckedDependencyGraph::from_fact_stores([&facts]),
        stable_contexts: stable_dependency_contexts(&facts),
        identities_by_name,
        projected_model_origins: checker
            .type_info()
            .declarations
            .argument_model_layouts
            .values()
            .filter(|layout| layout.argument_model_signature.is_some())
            .map(|layout| &layout.canonical.origin)
            .collect(),
    };
    owners
        .into_iter()
        .map(|(name, span, method)| context.owner_record_output(name, span, method))
        .collect()
}

/// The checked facts every selected owner's records are projected from.
struct OwnerRecordContext<'f> {
    program: &'f crate::ast::Program,
    checker: &'f crate::typechecker::TypeChecker,
    dependencies: incan_semantics_core::dependencies::CheckedDependencyGraph,
    stable_contexts:
        BTreeMap<incan_semantics_core::CanonicalSymbolId, incan_semantics_core::CanonicalStableDeclarationContext>,
    identities_by_name: BTreeMap<&'f str, BTreeSet<&'f incan_semantics_core::CanonicalSymbolId>>,
    /// Generated layouts and their members share an authenticated origin without an independent source module.
    projected_model_origins: BTreeSet<&'f incan_semantics_core::SymbolOrigin>,
}

impl OwnerRecordContext<'_> {
    /// Project the owner's checked records or explain their absence. Keep the resolved dependency reads for the
    /// namespace when the owner has no stable identity of its own.
    fn owner_record_output(
        &self,
        name: &str,
        span: crate::ast::Span,
        method: bool,
    ) -> Result<CheckedOwnerRecordOutput, CheckedRecordError> {
        let checker = self.checker;
        let Some(binding) = checker.declaration_view().callable(span) else {
            return Ok(self.fallback(name, span, None, "checked owner has no function binding".into()));
        };
        let Some(canonical) = binding.identity.as_ref() else {
            return Ok(self.fallback(
                name,
                span,
                None,
                "checked owner has no canonical declaration identity".into(),
            ));
        };
        let stable = if method {
            crate::typechecker::canonical_nodes::SemanticNodeBindings::declaration(checker, self.program, span)
                .ok()
                .map(|nodes| nodes.owner().clone())
        } else {
            checker
                .type_info()
                .declarations
                .source_identities
                .get(canonical)
                .cloned()
        };
        let identity = stable.map(|identity| identity.render_compact());
        let semantic_owner = self
            .identities_by_name
            .get(canonical.declaration_name.as_str())
            .and_then(|candidates| {
                if method {
                    candidates.get(&canonical).copied()
                } else if candidates.len() == 1 {
                    candidates.iter().next().copied()
                } else {
                    candidates
                        .iter()
                        .copied()
                        .find(|candidate| candidate.declaration_span == canonical.declaration_span)
                }
            });
        if method && semantic_owner.is_none() {
            let reason = "method has no exact checked dependency owner".into();
            return Ok(self.fallback(name, span, identity, reason));
        }
        let dependency_reads = match self.dependency_reads(canonical, semantic_owner, method) {
            Ok(reads) => reads,
            Err(reason) => return Ok(self.fallback(name, span, identity, reason)),
        };
        // The namespace still publishes this body and needs the reads of every declaration it names.
        let Some(identity) = identity else {
            let refusal = ("checked owner has no stable declaration identity".into(), Vec::new());
            return Ok(self.fallback_with_refusals(name, span, None, refusal, dependency_reads));
        };
        if let Some(reason) = missing_record_reason(checker, span) {
            let refusals = checker
                .body_artifact_refusals(span)
                .into_iter()
                .map(str::to_owned)
                .collect();
            let refused = (reason, refusals);
            return Ok(self.fallback_with_refusals(name, span, Some(identity), refused, dependency_reads));
        }
        let Some(declaration_record) = checker.available_declaration_record(span).cloned() else {
            return Err(CheckedRecordError::DeclarationDisappeared);
        };
        let Some(local_record) = checker.available_local_record(span).cloned() else {
            return Err(CheckedRecordError::LocalDisappeared);
        };
        let Some(final_record) = checker.available_final_record(span).cloned() else {
            return Err(CheckedRecordError::FinalDisappeared);
        };
        if checker.restored_body_record(span) {
            checker.record_body_check_outcome(span, "restored");
        } else {
            checker.record_body_check_outcome(span, "fresh");
        }
        let rust_witnesses = checker
            .rust_lookup_witnesses(declaration_record.iter().chain(&final_record))
            .map_err(CheckedRecordError::RustWitness)?;
        Ok(CheckedOwnerRecordOutput::Value(CheckedOwnerRecordFields {
            name: name.to_owned(),
            span,
            identity,
            declaration: declaration_record,
            local: local_record,
            final_value: final_record,
            rust_witnesses,
            dependency_reads,
            method_lookups: checker.checked_method_lookups(span),
        }))
    }

    /// The projectable declarations an owner reads, by their stable identities; the reason to fall back when a
    /// method's dependency, or a package function, has no stable identity.
    fn dependency_reads(
        &self,
        canonical: &incan_semantics_core::CanonicalSymbolId,
        semantic_owner: Option<&incan_semantics_core::CanonicalSymbolId>,
        method: bool,
    ) -> Result<Vec<CheckedOwnerDependencyRead>, String> {
        let mut dependency_reads = Vec::new();
        for dependency in semantic_owner
            .into_iter()
            .flat_map(|owner| self.dependencies.direct_dependencies_from([owner.clone()]))
        {
            if &dependency.target == canonical
                || !projectable_source_dependency(&dependency.target)
                || self.projected_model_origins.contains(&dependency.target.origin)
            {
                continue;
            }
            let (package, module_path) = match &dependency.target.origin {
                incan_semantics_core::SymbolOrigin::Package { library, module_path } => {
                    (Some(library.clone()), module_path)
                }
                incan_semantics_core::SymbolOrigin::Module(module_path) => (None, module_path),
                _ => continue,
            };
            let Some(stable) = self.checker.stable_dependency_identity_with_context(
                &dependency.target,
                self.stable_contexts.get(&dependency.target),
            ) else {
                if method
                    || (dependency.target.kind == incan_semantics_core::SemanticSourceTargetKind::Function
                        && package.is_some())
                {
                    let owner_kind = if method { "method" } else { "checked" };
                    return Err(format!(
                        "{owner_kind} dependency has no stable declaration identity: {}",
                        dependency.target.render_compact()
                    ));
                }
                continue;
            };
            dependency_reads.push(CheckedOwnerDependencyRead {
                package,
                module_path: module_path.clone(),
                declaration_name: dependency.target.declaration_name.clone(),
                declaration_identity: stable.render_compact(),
                reference_subject: dependency.subject.to_string(),
            });
        }
        dependency_reads.sort();
        dependency_reads.dedup();
        Ok(dependency_reads)
    }

    /// Record that the owner falls back to checking from source, and why.
    fn fallback(
        &self,
        name: &str,
        span: crate::ast::Span,
        identity: Option<String>,
        reason: String,
    ) -> CheckedOwnerRecordOutput {
        self.fallback_with_refusals(name, span, identity, (reason, Vec::new()), Vec::new())
    }

    /// A fallback that also names the body artifacts the checker refused, and the declarations its body names when
    /// they were resolved before the owner fell back.
    fn fallback_with_refusals(
        &self,
        name: &str,
        span: crate::ast::Span,
        identity: Option<String>,
        (reason, artifact_refusals): (String, Vec<String>),
        dependency_reads: Vec<CheckedOwnerDependencyRead>,
    ) -> CheckedOwnerRecordOutput {
        self.checker.record_body_check_outcome(span, "fallback");
        CheckedOwnerRecordOutput::Fallback(CheckedOwnerRecordFallback {
            name: name.to_owned(),
            identity,
            reason,
            artifact_refusals,
            dependency_reads,
        })
    }
}

/// Only declarations with independent source projections cross a checked owner's publication boundary.
fn projectable_source_dependency(dependency: &incan_semantics_core::CanonicalSymbolId) -> bool {
    !matches!(
        dependency.kind,
        incan_semantics_core::SemanticSourceTargetKind::Local
            | incan_semantics_core::SemanticSourceTargetKind::Parameter
            | incan_semantics_core::SemanticSourceTargetKind::Receiver
            | incan_semantics_core::SemanticSourceTargetKind::GenericBinder
            | incan_semantics_core::SemanticSourceTargetKind::Module
            | incan_semantics_core::SemanticSourceTargetKind::RustItem
            | incan_semantics_core::SemanticSourceTargetKind::Builtin
            | incan_semantics_core::SemanticSourceTargetKind::Other(_)
    )
}
