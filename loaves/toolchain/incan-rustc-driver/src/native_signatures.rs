//! Canonical native ABIs and independent const-result equations within one immutable declaration generation.

use std::collections::{BTreeMap, HashMap, hash_map::Entry};
use std::sync::{Arc, Mutex, OnceLock};

use incan_mir_plan_native::SpanFile;

use crate::error::PlanError;
use crate::plan::{ExternalFunction, PlanType, SourceSpan};
use crate::validation::native_signature_key;

type Site = (SpanFile, i64, i64);
type Signatures = Result<HashMap<Vec<u8>, NativeSignature>, PlanError>;

/// A checked argument tuple's shared ABI, or the exact source equations needed to disambiguate its const results.
struct NativeSignature {
    position: usize,
    abi: Vec<u8>,
    distinct: bool,
    contract: Option<incan_mir_plan_native::ExternalLoanContract>,
    sites: HashMap<Site, usize>,
}

/// Demand-built ABI groups owned by one fixed declaration generation. Body readers share each path's result;
/// metadata refinement creates a new validation owner, so no signature fact outlives its immutable inputs.
#[derive(Default)]
pub(crate) struct NativeSignatures {
    paths: Mutex<BTreeMap<String, Arc<OnceLock<Signatures>>>>,
}

impl NativeSignatures {
    /// Resolve one native argument tuple. A unique ABI is canonical across source spans; distinct const-result
    /// ABIs require the exact checked call site. Missing equations never select another site's result.
    pub(crate) fn select(
        &self,
        externals: &[ExternalFunction],
        positions: &[usize],
        path: &str,
        arguments: &[PlanType],
        span: &SourceSpan,
    ) -> Result<Option<usize>, PlanError> {
        let retained = {
            let mut paths = self.paths.lock().map_err(|error| PlanError::Invalid {
                function: path.into(),
                reason: format!("native signature index lock is poisoned: {error}"),
            })?;
            match paths.get(path) {
                Some(retained) => Arc::clone(retained),
                None => Arc::clone(paths.entry(path.into()).or_default()),
            }
        };
        let signatures = retained.get_or_init(|| Self::collect(externals, positions));
        let signatures = signatures.as_ref().map_err(Clone::clone)?;
        let key = native_signature_key(arguments)?;
        Ok(signatures.get(&key).and_then(|signature| {
            if signature.distinct {
                signature
                    .sites
                    .get(&(span.file.clone(), span.line, span.column))
                    .copied()
            } else {
                Some(signature.position)
            }
        }))
    }

    /// Visit each demanded path's immutable rows once. Retain one normalized argument key and first ABI per group;
    /// later equal ABIs are compared and released. Site keys share file handles, and all state drops with validation.
    fn collect(externals: &[ExternalFunction], positions: &[usize]) -> Signatures {
        let mut signatures = HashMap::new();
        for &position in positions {
            let external = &externals[position];
            let key = native_signature_key(&external.type_arguments)?;
            let abi = native_signature_key(external.parameters.iter().chain([&external.return_type]))?;
            let site = (external.span.file.clone(), external.span.line, external.span.column);
            match signatures.entry(key) {
                Entry::Vacant(slot) => {
                    slot.insert(NativeSignature {
                        position,
                        abi,
                        distinct: false,
                        contract: external.callable_loan_contract().cloned(),
                        sites: HashMap::from([(site, position)]),
                    });
                }
                Entry::Occupied(mut slot) => {
                    let retained = slot.get_mut();
                    retained.distinct |=
                        retained.abi != abi || retained.contract.as_ref() != external.callable_loan_contract();
                    retained.sites.entry(site).or_insert(position);
                }
            }
        }
        Ok(signatures)
    }
}
