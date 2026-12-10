//! Separate HIR owners for Plan inputs that must invalidate independently.

use super::active_plan::MirSource;
use super::{PlanReader, TyCtxt, ast, declarations};
use crate::plan::{ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::wire_digest::WireDigest;
use rustc_hir::OwnerId;
use rustc_hir::def::DefKind;
use rustc_span::{Span, Symbol};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

const INPUT_MODULE: &str = "__incan_native_inputs";

/// An exact external lookup uses the first matching ABI, optionally at one call site for const arguments.
#[derive(Clone, Copy)]
pub(crate) enum ExternalSite<'a> {
    Signature,
    Call(&'a SourceSpan),
}

/// Names and fingerprints of the authenticated inputs to local rustc queries.
#[derive(Default)]
pub(super) struct QueryInputs {
    fingerprints: BTreeMap<String, String>,
    externals: Vec<(String, String)>,
    owners: OnceLock<HashMap<Symbol, OwnerId>>,
}

impl QueryInputs {
    /// Partition body records from signature-only inputs. An authored body tracks its checked record even when
    /// it produces identical MIR. The eager route still binds concrete placement until the checked producer alone
    /// can supply it. An external input names the selected checked ABI,
    /// including the const-argument equation at a call site when one exists.
    pub(super) fn issued(plan: &PlanReader) -> Result<Self, String> {
        let mut inputs = Self::default();
        if !plan.has_record_inputs() {
            return Ok(inputs);
        }
        for (position, owner) in plan.query_owners().enumerate() {
            let injected = plan.injected_body(&owner.name);
            if owner.has_executable(injected) {
                let body = match plan.checked_body_input(position, &owner.name)? {
                    Some(checked) => checked,
                    None => positioned_body_input(plan, position, &owner.name)?,
                };
                inputs.fingerprints.insert(body_name(&owner.name), body);
            }
            if let callback @ (MirSource::GeneratorCallback(_) | MirSource::ClosureCallback(_)) =
                owner.mir_source(injected, true)
            {
                // A callback's source locations affect its emitted MIR even when its evaluator and ABI match.
                let writer = postcard::to_io(&callback, WireDigest::new(std::io::sink()))
                    .map_err(|error| format!("cannot fingerprint native callback {}: {error}", owner.name))?;
                inputs
                    .fingerprints
                    .insert(callback_name(&owner.name), hex::encode(writer.finish().1));
            }
            inputs.fingerprints.insert(
                signature_name(&owner.name),
                digest(&(&owner.generic_loans, owner.retained_result_source))?,
            );
        }
        for external in &plan.externals {
            let signature = external_name(external, None)?;
            let call = external_name(external, Some(&external.span))?;
            let names = [&signature, &call];
            let missing = names.map(|name| !inputs.fingerprints.contains_key(name));
            if missing.contains(&true) {
                // Position selects the occurrence, but only the checked type equation affects the result.
                let fingerprint = digest(&(&external.parameters, &external.return_type))?;
                for (name, missing) in names.into_iter().zip(missing) {
                    if missing {
                        inputs.fingerprints.insert(name.clone(), fingerprint.clone());
                    }
                }
            }
            inputs.externals.push((signature, call));
        }
        Ok(inputs)
    }

    /// Declare private unit type aliases carrying fingerprints. Each is a separate rustc input owner and
    /// contributes neither a callable symbol nor executable code.
    pub(super) fn declaration(&self, generator: &ast::attr::AttrIdGenerator, span: Span) -> Option<Box<ast::Item>> {
        if self.fingerprints.is_empty() {
            return None;
        }
        let contents = self
            .fingerprints
            .iter()
            .map(|(name, fingerprint)| {
                let mut alias = declarations::item(
                    ast::ItemKind::TyAlias(Box::new(ast::TyAlias {
                        defaultness: ast::Defaultness::Implicit,
                        ident: crate::ast_build::ident(name, span),
                        generics: ast::Generics::default(),
                        after_where_clause: ast::WhereClause::default(),
                        bounds: Vec::new(),
                        ty: Some(declarations::ty(&PlanType::Unit, span)),
                    })),
                    span,
                );
                alias.vis.kind = ast::VisibilityKind::Inherited;
                alias.attrs.push(attribute(generator, fingerprint, span));
                alias
            })
            .collect();
        let mut module = declarations::item(
            ast::ItemKind::Mod(
                ast::Safety::Default,
                crate::ast_build::ident(INPUT_MODULE, span),
                ast::ModKind::Loaded(
                    contents,
                    ast::Inline::Yes,
                    ast::ModSpans {
                        inner_span: span,
                        inject_use_span: span,
                    },
                ),
            ),
            span,
        );
        module.vis.kind = ast::VisibilityKind::Inherited;
        Some(module)
    }

    /// Make the current provider depend on exactly the issued input owner. The name index belongs to the active
    /// expansion, while the HIR attribute map supplies the dependency on every read.
    fn track(&self, tcx: TyCtxt<'_>, name: &str) {
        let index = self.owners.get_or_init(|| {
            tcx.dep_graph.with_ignore(|| {
                tcx.hir_crate_items(())
                    .free_items()
                    .filter_map(|item| {
                        let def = item.owner_id.to_def_id();
                        if tcx.def_kind(def) != DefKind::TyAlias {
                            return None;
                        }
                        let parent = tcx.parent(def);
                        (tcx.def_kind(parent) == DefKind::Mod
                            && tcx
                                .opt_parent(parent)
                                .is_some_and(rustc_hir::def_id::DefId::is_crate_root)
                            && tcx.item_name(parent).as_str() == INPUT_MODULE)
                            .then(|| (tcx.item_name(def), item.owner_id))
                    })
                    .collect()
            })
        });
        let Some(owner) = index.get(&Symbol::intern(name)) else {
            tcx.dcx().fatal(format!("missing native query input owner {name}"));
        };
        tcx.hir_attr_map(*owner);
    }

    /// Read the authenticated executable input for an ordinary function or its injected coroutine.
    pub(super) fn track_body(&self, tcx: TyCtxt<'_>, name: &str) {
        if !self.fingerprints.is_empty() {
            self.track(tcx, &body_name(name));
        }
    }

    /// Track just the declared environment and selected evaluator for an injected native callback.
    pub(super) fn track_callback(&self, tcx: TyCtxt<'_>, name: &str) {
        if !self.fingerprints.is_empty() {
            self.track(tcx, &callback_name(name));
        }
    }

    /// Read only the Plan fields that adjust the stock signature.
    pub(super) fn track_signature(&self, tcx: TyCtxt<'_>, name: &str) {
        if !self.fingerprints.is_empty() {
            self.track(tcx, &signature_name(name));
        }
    }

    /// Read the checked external record at the point where MIR selects it. Metadata refinement retains the
    /// admitted record order, so an inferred ABI still names the original checked input.
    pub(super) fn track_external(&self, tcx: TyCtxt<'_>, index: usize, site: ExternalSite<'_>) {
        if let Some((signature, call)) = self.externals.get(index) {
            self.track(
                tcx,
                match site {
                    ExternalSite::Signature => signature,
                    ExternalSite::Call(_) => call,
                },
            );
        }
    }
}

/// Authenticate the current eager producer's product and the exact checked input that selected it when recorded.
fn positioned_body_input(plan: &PlanReader, position: usize, owner: &str) -> Result<String, String> {
    let function = plan
        .preflight_products()
        .get(position)
        .ok_or_else(|| format!("missing positioned native body for {owner}"))?;
    let input = plan
        .function_input(owner)
        .ok_or_else(|| format!("missing native body input for {owner}"))?;
    let placed = hex::encode(
        function
            .positioned_digest()
            .map_err(|error| format!("cannot fingerprint placed native body {owner}: {error}"))?,
    );
    match input.checked_body() {
        Some(checked) => digest(&(checked, &placed)),
        None => Ok(placed),
    }
}

/// The function's executable identity is independent of its signature adjustment.
fn body_name(name: &str) -> String {
    format!("body_{name}")
}

/// Give an injected native callback its own input, independent of the enclosing executable and signature.
fn callback_name(name: &str) -> String {
    format!("callback_{name}")
}

/// Name a slot for Plan-only signature adjustments, distinct from executable input.
fn signature_name(name: &str) -> String {
    format!("signature_{name}")
}

/// Key the owner by the lookup arguments, independently of the selected record's value.
fn external_name(external: &ExternalFunction, span: Option<&SourceSpan>) -> Result<String, String> {
    Ok(format!(
        "external_{}",
        digest(&(&external.path, &external.type_arguments, span))?
    ))
}

/// Fingerprint native query inputs with the same digest format as the Plan's authenticated products.
fn digest<T: serde::Serialize>(value: &T) -> Result<String, String> {
    semantic_digest(value)
        .map(|value| value.trim_start_matches("sha256:").to_owned())
        .map_err(|error| format!("cannot fingerprint native query input: {error}"))
}

/// Carry the value in HIR for rustc to fingerprint independently of the declaration's signature.
pub(super) fn attribute(generator: &ast::attr::AttrIdGenerator, fingerprint: &str, span: Span) -> ast::Attribute {
    crate::native_attributes::doc_attribute(generator, &format!("incan-native-input:{fingerprint}"), span)
}
