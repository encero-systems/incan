//! Reuse successful external signature checks across native compiler sessions.

use std::collections::BTreeSet;

use rustc_data_structures::fingerprint::Fingerprint;
use rustc_data_structures::stable_hash::{StableHash, StableHasher};
use rustc_hir::def_id::DefId;
use rustc_middle::ty::{self, GenericArgsRef, Ty, TyCtxt, TypeVisitableExt};
use sha2::{Digest, Sha256};

use super::{PlanError, callees, has_opaque_return_abi};
use crate::plan::ExternalFunction;
use crate::types::native_type;

const MAX_VERIFIED_EXTERNALS: usize = 8192;
const MAX_VERIFIED_BOUNDS: usize = 4096;

/// A bounded set of successful external checks under one exact loaded metadata closure.
#[derive(Default)]
pub(crate) struct VerifiedExternals {
    scope: Option<[u8; 32]>,
    scope_current: bool,
    signatures: BTreeSet<[u8; 16]>,
    bounds: BTreeSet<[u8; 16]>,
}

impl VerifiedExternals {
    /// Begin with no metadata or external verification evidence.
    pub(super) const fn empty() -> Self {
        Self {
            scope: None,
            scope_current: false,
            signatures: BTreeSet::new(),
            bounds: BTreeSet::new(),
        }
    }

    /// Require the new native session to reselect its witness on the first reusable check.
    pub(super) fn begin_session(&mut self) {
        self.scope_current = false;
    }

    /// Retain proofs only while rustc reports the same loaded crate metadata and target.
    fn select(&mut self, tcx: TyCtxt<'_>) {
        if self.scope_current {
            return;
        }
        let scope = metadata_digest(tcx);
        if self.scope != Some(scope) {
            self.signatures.clear();
            self.bounds.clear();
            self.scope = Some(scope);
        }
        self.scope_current = true;
    }

    /// Resolve the current definition and admitted native types. Reuse an exact successful check when its
    /// inputs have no reference to the current compilation's synthesized definitions. Return whether a proof was lent.
    pub(super) fn verify<'tcx>(&mut self, tcx: TyCtxt<'tcx>, external: &ExternalFunction) -> Result<bool, PlanError> {
        let def = callees::planned_external(tcx, external)?;
        let args = callees::external_arguments(tcx, def, external)?;
        // An open signature belongs to the calling frame's parameter environment, not this crate-wide check.
        if args.has_param() {
            return Ok(false);
        }
        let environment = ty::TypingEnv::fully_monomorphized();
        if def.is_local() || !args.iter().all(metadata_argument) {
            return verify_signature(tcx, def, args, external, None, environment).map(|()| false);
        }
        let Ok(expected) = expected_types(tcx, external) else {
            return verify_signature(tcx, def, args, external, None, environment).map(|()| false);
        };
        if !expected.0.iter().chain([&expected.1]).all(|ty| metadata_type(*ty)) {
            return verify_signature(tcx, def, args, external, Some(expected), environment).map(|()| false);
        }
        self.select(tcx);
        let key = signature_key(tcx, def, args, &expected.0, expected.1);
        if self.signatures.contains(&key) {
            return Ok(true);
        }
        verify_signature(tcx, def, args, external, Some(expected), environment)?;
        if self.signatures.len() < MAX_VERIFIED_EXTERNALS {
            self.signatures.insert(key);
        }
        Ok(false)
    }

    /// Validate an external predicate once for the exact loaded metadata and fully metadata-owned arguments.
    /// Local types and constants are always checked in their own session.
    pub(crate) fn verify_bounds<'tcx>(
        &mut self,
        tcx: TyCtxt<'tcx>,
        def: DefId,
        args: GenericArgsRef<'tcx>,
    ) -> Result<(), PlanError> {
        if def.is_local() || !args.iter().all(metadata_argument) {
            return callees::verify_bounds(tcx, def, args);
        }
        self.select(tcx);
        let key = signature_key(tcx, def, args, &[], tcx.types.unit);
        if !self.bounds.contains(&key) {
            callees::verify_bounds(tcx, def, args)?;
            if self.bounds.len() < MAX_VERIFIED_BOUNDS {
                self.bounds.insert(key);
            }
        }
        Ok(())
    }
}

/// Fingerprint rustc's loaded metadata identities in canonical order, independent of session crate numbers.
fn metadata_digest(tcx: TyCtxt<'_>) -> [u8; 32] {
    let mut crates: Vec<_> = tcx
        .crates(())
        .iter()
        .map(|&krate| (tcx.stable_crate_id(krate).as_u64(), tcx.crate_hash(krate).as_u128()))
        .collect();
    crates.sort_unstable();
    let mut digest = Sha256::new();
    digest.update(tcx.sess.target.llvm_target.as_bytes());
    digest.update([0]);
    for (identity, metadata) in crates {
        digest.update(identity.to_le_bytes());
        digest.update(metadata.to_le_bytes());
    }
    digest.finalize().into()
}

/// Admit structural types and types whose complete definition belongs to the loaded metadata closure.
fn metadata_type(ty: Ty<'_>) -> bool {
    ty.walk().all(|argument| {
        if let Some(inner) = argument.as_type() {
            match inner.kind() {
                ty::Adt(adt, _) => !adt.did().is_local(),
                ty::Foreign(id) => !id.is_local(),
                ty::Bool
                | ty::Char
                | ty::Int(_)
                | ty::Uint(_)
                | ty::Float(_)
                | ty::Str
                | ty::Never
                | ty::Tuple(_)
                | ty::Slice(_)
                | ty::Ref(..)
                | ty::RawPtr(..) => true,
                _ => false,
            }
        } else {
            argument.as_region().is_some()
        }
    })
}

/// Generic verification is reusable when every type argument is external and there are no unevaluated constants.
fn metadata_argument(argument: ty::GenericArg<'_>) -> bool {
    argument.as_region().is_some() || argument.as_type().is_some_and(metadata_type)
}

/// Select the stable identity and exact expected native inputs, excluding session-local type identities.
fn signature_key<'tcx>(
    tcx: TyCtxt<'tcx>,
    def: DefId,
    args: GenericArgsRef<'tcx>,
    parameters: &[Ty<'tcx>],
    output: Ty<'tcx>,
) -> [u8; 16] {
    let fingerprint: Fingerprint = tcx.with_stable_hashing_context(|mut context| {
        let mut hasher = StableHasher::new();
        context.while_hashing_spans(false, |context| {
            tcx.def_path_hash(def).stable_hash(context, &mut hasher);
            args.stable_hash(context, &mut hasher);
            parameters.stable_hash(context, &mut hasher);
            output.stable_hash(context, &mut hasher);
        });
        hasher.finish()
    });
    fingerprint.to_le_bytes()
}

/// Resolve the admitted Plan types, retaining the raw result for the opaque return ABI check.
fn expected_types<'tcx>(
    tcx: TyCtxt<'tcx>,
    external: &ExternalFunction,
) -> Result<(Vec<Ty<'tcx>>, Ty<'tcx>), PlanError> {
    let mut parameters = Vec::with_capacity(external.parameters.len());
    for parameter in &external.parameters {
        parameters.push(tcx.erase_and_anonymize_regions(native_type(tcx, parameter)?));
    }
    let output = native_type(tcx, &external.return_type)?;
    Ok((parameters, output))
}

/// Prove a foreign call's bounds and exact native signature in the environment that owns its type arguments.
pub(crate) fn verify_signature<'tcx>(
    tcx: TyCtxt<'tcx>,
    def: DefId,
    args: GenericArgsRef<'tcx>,
    external: &ExternalFunction,
    expected: Option<(Vec<Ty<'tcx>>, Ty<'tcx>)>,
    environment: ty::TypingEnv<'tcx>,
) -> Result<(), PlanError> {
    if external
        .type_arguments
        .iter()
        .any(|ty| matches!(ty, crate::plan::PlanType::BorrowingClosure(_)))
    {
        verify_borrowed_callback(tcx, def, external)?;
    }
    callees::verify_bounds_in(tcx, def, args, environment)?;
    if !args.has_param() {
        callees::verify_return_abi(tcx, def, args, &external.return_type, &external.path)?;
    }
    let signature = tcx
        .fn_sig(def)
        .instantiate(tcx, args)
        .map(|signature| tcx.instantiate_bound_regions_with_erased(signature));
    let raw = signature.skip_normalization();
    // Rust borrow checking consumes the opaque return type even if a factory's concrete layout is known.
    if has_opaque_return_abi(tcx, raw.output()) && raw.output() != native_type(tcx, &external.return_type)? {
        return Err(PlanError::Unsupported {
            function: external.path.clone(),
            reason: "opaque SDK trait return ABI differs from its concrete carrier".into(),
        });
    }
    let signature = tcx
        .try_normalize_erasing_regions(environment, signature)
        .map_err(|error| PlanError::Unsupported {
            function: external.path.clone(),
            reason: format!("external signature has no native projection in the caller's environment: {error:?}"),
        })?;
    let (parameters, output) = match expected {
        Some(types) => types,
        None => expected_types(tcx, external)?,
    };
    if signature.inputs() != parameters
        || signature.output() != tcx.erase_and_anonymize_regions(output)
        || signature.c_variadic()
        || signature.safety().is_unsafe()
    {
        return Err(PlanError::Invalid {
            function: external.path.clone(),
            reason: format!(
                "external metadata differs from the admitted safe scalar signature: native {signature:?}, admitted {parameters:?} -> {output:?}"
            ),
        });
    }
    Ok(())
}

/// Bind a borrowed callback only where the Rust declaration proves it cannot leave the call. A single
/// callable type parameter is passed as the only input and the result is independent owned storage.
/// The generic predicate check below retains outlives restrictions that the native MIR storage erases.
fn verify_borrowed_callback(tcx: TyCtxt<'_>, def: DefId, external: &ExternalFunction) -> Result<(), PlanError> {
    use crate::plan::PlanType;
    use rustc_hir::LangItem;

    let signature = tcx
        .fn_sig(def)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder();
    let takes_callback = matches!(external.parameters.as_slice(), [PlanType::BorrowingClosure(_)])
        && matches!(external.type_arguments.as_slice(), [PlanType::BorrowingClosure(_)])
        && matches!(&signature.inputs()[..], [input] if matches!(input.kind(), ty::Param(_)));
    let result_is_owned = matches!(
        external.return_type,
        PlanType::Unit | PlanType::Int | PlanType::Float | PlanType::Bool | PlanType::String
    );
    let allowed_traits = [
        LangItem::Sized,
        LangItem::MetaSized,
        LangItem::PointeeSized,
        LangItem::Fn,
        LangItem::FnMut,
        LangItem::FnOnce,
    ];
    let declarations = tcx.predicates_of(def);
    let predicates_are_call_scoped = declarations.parent.is_none()
        && declarations
            .predicates
            .iter()
            .all(|(clause, _)| match clause.kind().skip_binder() {
                ty::ClauseKind::Trait(predicate) => allowed_traits
                    .iter()
                    .any(|&item| tcx.is_lang_item(predicate.def_id(), item)),
                ty::ClauseKind::Projection(projection) => tcx.is_lang_item(projection.def_id(), LangItem::FnOnceOutput),
                _ => false,
            });
    if takes_callback && result_is_owned && !signature.safety().is_unsafe() && predicates_are_call_scoped {
        return Ok(());
    }
    Err(PlanError::Unsupported {
        function: external.path.clone(),
        reason: "a borrowed callback requires a single call-scoped Rust callable input and an independent owned result"
            .into(),
    })
}
