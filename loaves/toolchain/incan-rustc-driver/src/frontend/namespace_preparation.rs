//! Project the checked declarations and exact dependency demands needed before executable lowering.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use incan_frontend::body_ir::{
    CallRebindings, apply_body_call_rebindings, retained_dependency_call_targets, visit_receiver_argument_calls,
};
use incan_frontend::checker_records::NamespacePlanningSource;
use incan_frontend::typechecker::executable_frames::{
    ExecutableScopeRecords, encode_namespace_plan_roster, has_deferred_declaration,
};
use incan_lowering::{
    BodyReaders, CheckedExecutableIdentity, NamespaceBodyDemand, NamespaceExecutableSource, namespace_nominal_frames,
};
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParamDefault, CallableTarget, Callee, DefaultComputation, Rvalue, Statement,
    StatementKind, constructed_rust_items,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};
use internal_models_native::namespace_layout_records::{
    NamespaceCallSite, NamespacePlanningProjection, NamespacePreparationRecord, NamespaceReceiverCall,
};

/// Preparation records by exact captured source path, independent of the order of the dependency closure.
pub(super) type SelectedNamespaces = BTreeMap<PathBuf, Arc<dyn NamespacePlanningSource>>;

/// Connect one Plan roster to its executable and the request's checked call locator substitutions.
#[derive(Debug)]
pub(super) struct SelectedExecutable {
    pub(super) frames: super::namespace_executable::NamespaceExecutableFrames,
    pub(super) rebindings: Arc<CallRebindings>,
    pub(super) planning: Arc<super::namespace_layout_pages::SelectedPlanning>,
}

impl NamespaceExecutableSource for SelectedExecutable {
    /// Select the body's exact role and canonical owner in the published namespace directory.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        self.frames.includes(frame, role)
    }

    /// Identify the visible callable through the same authority as its independently executable roles.
    fn identity(&self, frame: &Body) -> Result<Option<CheckedExecutableIdentity<'_>>, String> {
        self.identity_for_role(frame, CheckedBodyRole::Callable)
    }

    /// Identify a checked role from the header whose executable reader will authorize its statements.
    fn identity_for_role<'a>(
        &'a self,
        frame: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        Ok(self
            .frames
            .witness(frame, role)?
            .map(CheckedExecutableIdentity::Namespace))
    }

    /// Count the readers of the body's address in the namespace directory.
    fn count_readers(&self, frame: &Body, role: CheckedBodyRole, readers: BodyReaders) -> Result<(), String> {
        self.frames.count_readers(frame, role, readers)
    }

    /// Rejoin the executable statements, panic sites and lexical scope tree to the prepared frame.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let source = self.frames.demand(frame, demand)?;
        let callable = demand.role() == CheckedBodyRole::Callable;
        let mut body = source
            .into_owned()
            .rejoin(frame, callable && has_deferred_declaration(frame));
        apply_body_call_rebindings(&mut body, &self.rebindings, true);
        Ok(body)
    }

    /// Fetch just the callable's declaration-owned computation when the lowered caller omits its argument.
    fn source_default<'a>(
        &'a self,
        frame: &'a Body,
        slot: usize,
    ) -> Result<std::borrow::Cow<'a, DefaultComputation>, String> {
        use std::borrow::Cow;
        if !has_deferred_declaration(frame) {
            return match &frame.params[slot].default {
                CallableParamDefault::Source(default) => Ok(Cow::Borrowed(default)),
                _ => Err("retained frame has no source default".into()),
            };
        }
        self.planning
            .read_default(frame, slot, &self.rebindings)
            .map(Cow::Borrowed)
    }
}
/// Publish preparation facts from the same settled source bodies and scope slots as the executable frame.
pub(super) fn project(
    source: &str,
    module: &mut BodyIrModule,
    scopes: &ExecutableScopeRecords,
    names: Option<&incan_frontend::package_paths::PackagePathNames<'_>>,
) -> Result<NamespacePlanningProjection, String> {
    let mut constructed_rust = BTreeSet::new();
    constructed_rust_items(module, &mut constructed_rust);
    let nominal_frames = namespace_nominal_frames(module);
    let declarations = encode_namespace_plan_roster(source, module, scopes, &nominal_frames, names)
        .map_err(|error| format!("checked namespace declarations for {source}: {error}"))?;
    let preparation = NamespacePreparationRecord {
        calls: call_sites(module),
        constructed_rust,
        receiver_calls: receiver_calls(module),
    };
    let call_targets = retained_dependency_call_targets(module);
    // With names, the companion names each package declaration by its stable path.
    let (identity_texts, nominal_payload) = match names {
        Some(names) => {
            let named = call_targets
                .iter()
                .chain(preparation.calls.iter().map(|call| &call.target))
                .chain(
                    preparation
                        .receiver_calls
                        .iter()
                        .flat_map(|call| [&call.method, &call.target]),
                )
                .map(|identity| (identity.clone(), names.identity_text(identity)))
                .collect();
            let payload = (!nominal_frames.is_empty())
                .then(|| {
                    incan_frontend::typechecker::executable_frames::nominal_planning::encode_nominal_frames(
                        &nominal_frames,
                        Some(names),
                    )
                })
                .transpose()?;
            (named, payload)
        }
        None => Default::default(),
    };
    Ok(NamespacePlanningProjection {
        declarations: declarations.directory,
        declaration_items: declarations.items,
        nominal_frames,
        call_targets,
        preparation,
        identity_texts,
        nominal_payload,
    })
}

/// Capture the checked argument slots inheritance validates against current callee declarations.
fn receiver_calls(module: &BodyIrModule) -> Vec<NamespaceReceiverCall> {
    let mut calls = Vec::new();
    for body in &module.bodies {
        if let Some(method) = &body.canonical {
            visit_receiver_argument_calls(body, |target, slot, span| {
                calls.push(NamespaceReceiverCall {
                    method: method.clone(),
                    target: target.clone(),
                    slot,
                    span,
                });
            });
        }
    }
    calls
}

/// Keep the first calling position and whether a named function call selected each exact dependency.
pub(super) fn call_sites(module: &BodyIrModule) -> Vec<NamespaceCallSite> {
    let mut sites = BTreeMap::new();
    for (body, _) in module.executable_roles() {
        find_checked_call(&body.block.stmts, &mut |callee, span| {
            let (target, named) = match callee {
                Callee::Function(CallableTarget::Named(call)) => (call.canonical.as_ref(), true),
                Callee::Method(call) => (call.canonical.as_ref(), false),
                _ => return None,
            };
            if let Some(target) = target {
                sites
                    .entry(target)
                    .and_modify(|(previous, _)| *previous |= named)
                    .or_insert((named, span));
            }
            None::<()>
        });
    }
    sites
        .into_iter()
        .map(|(target, (named, span))| NamespaceCallSite {
            target: target.clone(),
            named,
            span,
        })
        .collect()
}

/// Resolve the previously captured first calling position for an exact dependency target.
pub(super) fn call_site(sites: &[NamespaceCallSite], target: &CanonicalSymbolId) -> Option<HirSourceSpan> {
    sites
        .binary_search_by(|site| site.target.cmp(target))
        .ok()
        .map(|position| sites[position].span)
}

/// Visit checked call edges in source order. A match ends the walk without materializing the other edges.
pub(super) fn find_checked_call<'a, T>(
    statements: &'a [Statement],
    visit: &mut impl FnMut(&'a Callee, HirSourceSpan) -> Option<T>,
) -> Option<T> {
    statements.iter().find_map(|statement| match &statement.kind {
        StatementKind::Call { callee, .. } => visit(callee, statement.span),
        StatementKind::If {
            then_block, else_block, ..
        } => find_checked_call(&then_block.stmts, visit)
            .or_else(|| find_checked_call(&else_block.as_ref()?.stmts, visit)),
        StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
            find_checked_call(&body.stmts, visit)
        }
        StatementKind::Race { arms, .. } => arms.iter().find_map(|arm| find_checked_call(&arm.body.stmts, visit)),
        StatementKind::Assign {
            rvalue: Rvalue::Match { arms, .. },
            ..
        } => arms.iter().find_map(|arm| {
            find_checked_call(&arm.guard_stmts, visit).or_else(|| find_checked_call(&arm.body_stmts, visit))
        }),
        StatementKind::Assign {
            rvalue: Rvalue::Closure { body, .. },
            ..
        } => find_checked_call(&body.stmts, visit),
        StatementKind::Assign {
            rvalue: Rvalue::Generator { body, .. },
            ..
        } => find_checked_call(&body.stmts, visit),
        _ => None,
    })
}
