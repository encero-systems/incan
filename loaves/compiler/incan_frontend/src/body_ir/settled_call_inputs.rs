//! Project the argument ownership settled by the frontend onto actual authored call targets.
use super::{bir, shared_reads};
use incan_semantics_core::{
    CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin, decode_incan_symbol_identity,
    encode_incan_symbol_identity,
    semantic_digest::{DigestError, semantic_digest},
    stable_identity::StableDeclarationId,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// A consumer reads the positional access contract of the declaration selected by the checker.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SettledCallRead {
    pub reader: String,
    pub target: String,
    pub digest: String,
}

/// Why the settled call contracts of an activation cannot be indexed, read or reopened.
#[derive(Debug, thiserror::Error)]
pub enum SettledCallError {
    /// A body's parameter contract does not digest.
    #[error("{0}")]
    Digest(#[from] DigestError),
    /// A reader panicked while holding the table of restored namespaces' call witnesses.
    #[error("settled call witness lock poisoned")]
    WitnessLockPoisoned,
    /// A reader panicked while holding the table of rebuilt modules' per-owner call reads.
    #[error("settled call reader lock poisoned")]
    ReaderLockPoisoned,
    /// A namespace this attempt restored carries no settled call witness.
    #[error("restored namespace has no settled call witness: {namespace}")]
    MissingWitness {
        /// The namespace's project-relative source path.
        namespace: String,
    },
    /// Reopening the changed callers reopened no reader that was not already open.
    #[error("settled call ABI frontier made no progress")]
    NoProgress,
    /// The graph owner refused to reopen the checked peers of a namespace, with its own error.
    #[error(transparent)]
    Reopen(Box<dyn std::error::Error + Send + Sync>),
}

impl From<SettledCallError> for String {
    /// Render a settled call failure as the message a String-reporting compiler stage carries.
    fn from(error: SettledCallError) -> Self {
        error.to_string()
    }
}

/// Exact checked targets, indexed once for an activation. When method names collide, their checked signatures can
/// distinguish them across edits. Targets still ambiguous after signature selection retain their physical identities.
pub struct SettledCallInputs {
    by_owner: HashMap<CanonicalSymbolId, String>,
    contracts: BTreeMap<String, String>,
    ambiguous: BTreeSet<String>,
    storage: super::stored_callable_reads::StoredCallableReads,
}

impl SettledCallInputs {
    /// Index each canonical body of `modules` under its stable locator, with a digest of its parameters' access,
    /// ownership and mutability. Bodies whose locators collide are keyed by their physical identity instead, and a key
    /// left with two different digests is ambiguous.
    pub fn from_modules(modules: &[bir::BodyIrModule]) -> Result<Self, SettledCallError> {
        Self::with_loaf_suppliers(modules, &[], &HashSet::new(), &HashSet::new(), |_| None)
    }

    /// Index the authored unit and the exact Loaf declarations its call overlaps or retained call witnesses read.
    /// The imported declaration frame publishes the same parameters that native argument lowering consumes.
    /// `source_identity` supplies the declaring checker's signature when authored methods share a locator.
    pub fn with_loaf_suppliers<'a>(
        modules: &[bir::BodyIrModule],
        providers: &[bir::BodyIrModule],
        demanded: &HashSet<&CanonicalSymbolId>,
        retained: &HashSet<&str>,
        source_identity: impl Fn(&CanonicalSymbolId) -> Option<&'a StableDeclarationId>,
    ) -> Result<Self, SettledCallError> {
        let authored = modules.iter().flat_map(|module| {
            module
                .bodies
                .iter()
                .filter_map(|body| Some((body.canonical.as_ref()?, body)))
        });
        let needs_providers = !demanded.is_empty() || !retained.is_empty();
        let imported = providers.iter().filter(|_| needs_providers).flat_map(|module| {
            module.loaf_callables.iter().filter_map(|callable| {
                let id = &callable.canonical;
                let body = callable.declaration_frame()?;
                (demanded.contains(id)
                    || retained.contains(contract_key(id).as_str())
                    || retained.contains(encode_incan_symbol_identity(id).as_str()))
                .then_some((id, body))
            })
        });
        let mut entries = BTreeMap::new();
        for (id, body) in authored.chain(imported) {
            let proposed = contract_key(id);
            let parameters = body
                .params
                .iter()
                .map(|p| (p.input_access, p.native_owned, p.mutable))
                .collect::<Vec<_>>();
            let function_inputs = body
                .params
                .iter()
                .enumerate()
                .flat_map(|(outer, parameter)| match &parameter.ty {
                    incan_semantics_core::IncanType::Function { params, .. } => Some((outer, params)),
                    _ => None,
                })
                .flat_map(|(outer, params)| {
                    params.iter().enumerate().filter_map(move |(inner, parameter)| {
                        (parameter.input_access == incan_semantics_core::IncanInputAccess::InferredShared)
                            .then_some((outer, inner))
                    })
                })
                .collect::<Vec<_>>();
            let digest = if function_inputs.is_empty() {
                semantic_digest(&parameters)?
            } else {
                semantic_digest(&(parameters, function_inputs))?
            };
            entries
                .entry(proposed)
                .or_insert_with(BTreeSet::new)
                .insert((id.clone(), digest));
        }
        let mut by_owner = HashMap::new();
        let mut contracts = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        for (name, targets) in entries {
            let multiple = targets.len() > 1;
            let mut signatures = if multiple {
                signed_method_keys(&targets, &source_identity)
            } else {
                Vec::new()
            }
            .into_iter();
            for (id, digest) in targets {
                let key = if multiple {
                    signatures
                        .next()
                        .flatten()
                        .unwrap_or_else(|| encode_incan_symbol_identity(&id))
                } else {
                    name.clone()
                };
                if contracts
                    .insert(key.clone(), digest.clone())
                    .is_some_and(|prior| prior != digest)
                {
                    ambiguous.insert(key.clone());
                }
                by_owner.insert(id, key);
            }
        }
        Ok(Self {
            by_owner,
            contracts,
            ambiguous,
            storage: super::stored_callable_reads::StoredCallableReads::default(),
        })
    }
    /// Index the settled storage modes in the same graph as ordinary argument contracts.
    pub fn retain_stored_callable_contracts(
        &mut self,
        modules: &[bir::BodyIrModule],
        contracts: &crate::typechecker::StoredCallableContracts,
    ) -> Result<(), SettledCallError> {
        self.storage.index(modules, contracts, &self.by_owner)?;
        Ok(())
    }

    /// The checked target and its current parameter contract, independent of any caller's stored witness.
    pub fn supplied_by(&self, owner: &CanonicalSymbolId) -> Option<(&str, &str)> {
        let target = self.by_owner.get(owner)?;
        Some((target, self.contract(target)?))
    }

    /// The parameter contract digest of `target`, or `None` when the target is unknown or ambiguous.
    pub fn contract(&self, target: &str) -> Option<&str> {
        if self.ambiguous.contains(target) {
            return None;
        }
        self.contracts
            .get(target)
            .map(String::as_str)
            .or_else(|| self.storage.contract(target))
    }

    /// Whether `read` still names an unambiguous target whose current contract digest equals the one it recorded.
    pub fn matches(&self, read: &SettledCallRead) -> bool {
        self.contract(&read.target) == Some(read.digest.as_str())
    }

    /// Identify the package origin in a stable declaration rendering or its canonical encoded fallback.
    pub fn is_loaf_target(target: &str) -> bool {
        use incan_lang::lang::keywords::{self, KeywordId};

        if let Some((_, origin)) = target.split_once(':') {
            return origin
                .strip_prefix(keywords::as_str(KeywordId::Pub))
                .is_some_and(|path| path.starts_with("::"));
        }
        matches!(decode_incan_symbol_identity(target), Ok(Some(id)) if matches!(id.origin, SymbolOrigin::Package { .. }))
    }

    /// The settled reads the bodies of `module` make: one per calling body and direct function or method target indexed
    /// here, with that target's contract digest, deduplicated and sorted.
    pub fn reads(&self, module: &mut bir::BodyIrModule) -> Vec<SettledCallRead> {
        self.collect_reads(module, BTreeSet::new())
    }

    /// Retain the same argument reads plus this module's exact stored callable ABI dependencies.
    pub fn reads_with_storage(
        &self,
        module: &mut bir::BodyIrModule,
        info: &crate::typechecker::TypeCheckInfo,
    ) -> Vec<SettledCallRead> {
        self.collect_reads(module, self.storage.reads(module, info))
    }

    /// Walk the bodies' direct checked calls and finish the combined witness list in stable order.
    fn collect_reads(
        &self,
        module: &mut bir::BodyIrModule,
        mut result: BTreeSet<SettledCallRead>,
    ) -> Vec<SettledCallRead> {
        for body in module.bodies.iter_mut().chain(
            module
                .decorated_bindings
                .iter_mut()
                .map(|binding| &mut binding.original_body),
        ) {
            let reader = body.direct_call_id.path();
            shared_reads::walk_calls_mut(&mut Arc::make_mut(&mut body.block).stmts, &mut |statement| {
                let bir::StatementKind::Call { callee, .. } = &statement.kind else {
                    return;
                };
                let owner = match callee {
                    bir::Callee::Function(bir::CallableTarget::Named(target)) => target.canonical.as_ref(),
                    bir::Callee::Method(target) => target.canonical.as_ref(),
                    _ => None,
                };
                if let Some(target) = owner.and_then(|owner| self.by_owner.get(owner)) {
                    if let Some(digest) = self.contracts.get(target) {
                        result.insert(SettledCallRead {
                            reader: reader.to_owned(),
                            target: target.clone(),
                            digest: digest.clone(),
                        });
                    }
                }
            });
        }
        result.into_iter().collect()
    }
}

/// Give each collided method the declaration key its source checker published, when that key names exactly one target.
/// A duplicated signature leaves each matching slot unresolved so the caller still uses its exact physical witness.
fn signed_method_keys<'a>(
    targets: &BTreeSet<(CanonicalSymbolId, String)>,
    source_identity: &impl Fn(&CanonicalSymbolId) -> Option<&'a StableDeclarationId>,
) -> Vec<Option<String>> {
    let mut unique = BTreeMap::<&StableDeclarationId, Option<usize>>::new();
    for (index, (id, _)) in targets.iter().enumerate() {
        if id.kind == SemanticSourceTargetKind::Method
            && let Some(identity) = source_identity(id).filter(|identity| identity.signature.is_some())
        {
            unique
                .entry(identity)
                .and_modify(|ordinal| *ordinal = None)
                .or_insert(Some(index));
        }
    }
    let mut keys = vec![None; targets.len()];
    for (identity, ordinal) in unique {
        if let Some(ordinal) = ordinal {
            keys[ordinal] = Some(identity.render_compact());
        }
    }
    keys
}

/// Keep ordinary declarations independent of edited coordinates, with the established collision fallback.
fn contract_key(id: &CanonicalSymbolId) -> String {
    StableDeclarationId::from_canonical(id, None, None)
        .map(|stable| stable.render_compact())
        .unwrap_or_else(|| encode_incan_symbol_identity(id))
}

/// Before any per-owner read witness has been staged, a partial restore can still keep a body
/// without project callsites. The source checker and its settled semantic fields remain admissible otherwise.
pub fn needs_call_witness(body: &mut bir::Body) -> bool {
    let mut needed = false;
    shared_reads::walk_calls_mut(&mut Arc::make_mut(&mut body.block).stmts, &mut |statement| {
        let bir::StatementKind::Call { callee, .. } = &statement.kind else {
            return;
        };
        let owner = match callee {
            bir::Callee::Function(bir::CallableTarget::Named(t)) => t.canonical.as_ref(),
            bir::Callee::Method(t) => t.canonical.as_ref(),
            _ => None,
        };
        needed |= owner.is_some_and(|id| {
            matches!(
                id.origin,
                incan_semantics_core::SymbolOrigin::Module(_) | incan_semantics_core::SymbolOrigin::Package { .. }
            )
        });
    });
    needed
}
