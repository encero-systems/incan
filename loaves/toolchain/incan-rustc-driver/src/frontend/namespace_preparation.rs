//! Project the checked declarations and exact dependency demands needed before executable lowering.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use incan_driver::session::DeferredNamespace;
use incan_frontend::body_ir::{CallRebindings, apply_body_call_rebindings, visit_receiver_argument_calls};
use incan_frontend::checker_records::NamespacePlanningSource;
use incan_frontend::typechecker::executable_frames::{
    ExecutableScopeRecords, encode_namespace_plan_roster, has_deferred_declaration,
};
use incan_lowering::{NamespaceBodyDemand, NamespaceExecutableSource, namespace_nominal_frames};
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParamDefault, CallableTarget, Callee, DefaultComputation, Rvalue, Statement,
    StatementKind, constructed_rust_items,
};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};
use internal_models_native::namespace_layout_records::{
    NamespaceCallSite, NamespacePlanningProjection, NamespacePreparationRecord, NamespaceReceiverCall,
};

/// Preparation records by exact captured source path, independent of the order of the dependency closure.
pub(super) type SelectedNamespaces = BTreeMap<PathBuf, Arc<dyn NamespacePlanningSource>>;

/// Connect one Plan roster to its executable and the request's checked call locator substitutions.
#[derive(Debug)]
pub(super) struct SelectedExecutable {
    pub(super) namespace: DeferredNamespace,
    pub(super) rebindings: Arc<CallRebindings>,
    pub(super) planning: Arc<super::namespace_layout_pages::SelectedPlanning>,
}

impl NamespaceExecutableSource for SelectedExecutable {
    /// Rejoin the executable statements, panic sites and lexical scope tree to the prepared frame.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let module = self
            .namespace
            .demand(demand.reason(), frame.direct_call_id.path())
            .map_err(|error| error.render_human())?;
        let mut owners = module
            .bodies
            .iter()
            .filter(|body| body.direct_call_id == frame.direct_call_id && body.canonical == frame.canonical);
        let Some(source) = owners.next() else {
            return Err(format!(
                "namespace executable omits its selected frame {}",
                frame.direct_call_id
            ));
        };
        if owners.next().is_some() {
            return Err(format!(
                "namespace executable repeats its selected frame {}",
                frame.direct_call_id
            ));
        }
        let mut body = frame.clone();
        body.block.clone_from(&source.block);
        body.panic_facts.clone_from(&source.panic_facts);
        body.scopes.clone_from(&source.scopes);
        if has_deferred_declaration(frame) {
            for (param, original) in body.params.iter_mut().zip(&source.params) {
                param.default.clone_from(&original.default);
            }
        }
        if !Arc::ptr_eq(&body.named_type_identities, &source.named_type_identities) {
            let extra = std::mem::replace(
                &mut body.named_type_identities,
                Arc::clone(&source.named_type_identities),
            );
            if extra.keys().any(|name| !body.named_type_identities.contains_key(name)) {
                let bindings = Arc::make_mut(&mut body.named_type_identities).make_mut();
                for (name, identity) in extra.iter() {
                    bindings.entry(name.clone()).or_insert_with(|| identity.clone());
                }
            }
        }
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
) -> Result<NamespacePlanningProjection, String> {
    let mut constructed_rust = BTreeSet::new();
    constructed_rust_items(module, &mut constructed_rust);
    let nominal_frames = namespace_nominal_frames(module);
    let declarations = encode_namespace_plan_roster(source, module, scopes, &nominal_frames)
        .map_err(|error| format!("checked namespace declarations for {source}: {error}"))?;
    Ok(NamespacePlanningProjection {
        declarations,
        nominal_frames,
        preparation: NamespacePreparationRecord {
            calls: call_sites(module),
            constructed_rust,
            receiver_calls: receiver_calls(module),
        },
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
    for body in &module.bodies {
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
