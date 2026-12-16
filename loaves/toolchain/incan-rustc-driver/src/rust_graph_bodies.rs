//! References and calls resolved by rustc, retaining unresolved indirect calls as explicit lower-bound evidence.

use incan_codegraph::artifact::GraphArtifactError;
use incan_codegraph::{
    CodegraphCallRecord, CodegraphLanguage, CodegraphProvenance, CodegraphRecord, CodegraphReferenceRecord,
    CodegraphStableDeclarationId,
};
use rustc_hir::{
    self as hir,
    def_id::{DefId, LocalDefId},
    intravisit::{self, Visitor},
};
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use std::ops::ControlFlow;

use crate::rust_graph_records::{id, id_with_identity, identity, module_id, owner_id, path, span};

/// Accept one occurrence at a time and propagate a staging error through rustc's visitor.
type OccurrenceSink<'a> = dyn FnMut(CodegraphRecord) -> Result<(), GraphArtifactError> + 'a;

/// Visit HIR item owners and each checked body once, stopping on the first staging error. Synthetic opaque lifetimes
/// have no HIR node, so only the crate's HIR items supply signature owners.
pub fn references(tcx: TyCtxt<'_>, records: &mut OccurrenceSink<'_>) -> ControlFlow<GraphArtifactError> {
    for owner in tcx.hir_crate_items(()).definitions() {
        if crate::adapter::mixed_incan_definition(tcx, owner) {
            continue;
        }
        let mut visitor = Signature {
            tcx,
            site: Site::new(owner),
            records,
        };
        match tcx.hir_node_by_def_id(owner) {
            hir::Node::Item(item) => visitor.visit_item(item),
            hir::Node::TraitItem(item) => visitor.visit_trait_item(item),
            hir::Node::ImplItem(item) => visitor.visit_impl_item(item),
            _ => ControlFlow::Continue(()),
        }?;
    }
    for owner in tcx.hir_body_owners() {
        if crate::adapter::mixed_incan_definition(tcx, owner) {
            continue;
        }
        let body = tcx.hir_body_owned_by(owner);
        let mut visitor = Body {
            tcx,
            site: Site::new(owner),
            typeck: tcx.typeck(owner),
            records,
        };
        visitor.visit_body(body)?;
    }
    ControlFlow::Continue(())
}

/// Reuse one owner's graph identities for its emitted rows, giving each serialized row its own fields.
struct Site {
    owner: LocalDefId,
    identities: Option<SiteIdentities>,
}

/// Owner identities are local to the visitor and disappear when its HIR owner has been visited.
struct SiteIdentities {
    node: String,
    module: String,
    declaration: String,
}

impl Site {
    /// Delay projection until this owner contributes its first graph row.
    fn new(owner: LocalDefId) -> Self {
        Self {
            owner,
            identities: None,
        }
    }

    /// Borrow the already resolved source-site identities from subsequent rows in this owner.
    fn identities(&mut self, tcx: TyCtxt<'_>) -> &SiteIdentities {
        self.identities.get_or_insert_with(|| {
            let def = self.owner.to_def_id();
            SiteIdentities {
                node: id(tcx, def),
                module: module_id(tcx, def),
                declaration: owner_id(tcx, def),
            }
        })
    }
}

/// A target's path and stable identity serve both the row's payload and its export-local link.
struct Target {
    path: String,
    id: String,
    stable: CodegraphStableDeclarationId,
}

impl Target {
    /// Compute the target projection once before transferring its owned strings into the record.
    fn new(tcx: TyCtxt<'_>, def: DefId) -> Self {
        let path = path(tcx, def);
        let stable = identity(tcx, def);
        let id = id_with_identity(&path, &stable);
        Self { path, id, stable }
    }
}

/// Item signatures and type declarations carry HIR resolution without body-local type tables.
struct Signature<'a, 'sink, 'tcx> {
    tcx: TyCtxt<'tcx>,
    site: Site,
    records: &'a mut OccurrenceSink<'sink>,
}

impl<'tcx> Visitor<'tcx> for Signature<'_, '_, 'tcx> {
    type Result = ControlFlow<GraphArtifactError>;

    /// Record type and trait paths in signatures; nested bodies are visited separately with their type tables.
    fn visit_path(&mut self, node: &hir::Path<'tcx>, hir_id: hir::HirId) -> Self::Result {
        if let Some(target) = node.res.opt_def_id() {
            let target = Target::new(self.tcx, target);
            let site = self.site.identities(self.tcx);
            stage(
                self.records,
                CodegraphRecord::Reference(CodegraphReferenceRecord {
                    id: format!("signature-reference:{}:{}", site.node, hir_id.local_id.as_u32()),
                    language: CodegraphLanguage::Rust,
                    module_id: site.module.clone(),
                    owner_id: Some(site.declaration.clone()),
                    name: target.path,
                    kind: "type".to_owned(),
                    target_id: Some(target.id),
                    canonical_identity: None,
                    canonical_owner: None,
                    stable_identity: Some(target.stable),
                    span: span(self.tcx, node.span),
                    provenance: CodegraphProvenance::RustInspection,
                    degraded: false,
                }),
            )?;
        }
        intravisit::walk_path(self, node)
    }
}

/// One body shares its owner's type tables; no spelling-based resolution or candidate search is performed.
struct Body<'a, 'sink, 'tcx> {
    tcx: TyCtxt<'tcx>,
    site: Site,
    typeck: &'tcx TypeckResults<'tcx>,
    records: &'a mut OccurrenceSink<'sink>,
}

impl<'tcx> Visitor<'tcx> for Body<'_, '_, 'tcx> {
    type Result = ControlFlow<GraphArtifactError>;

    /// Paths carry rustc resolution and method calls use the receiver-sensitive type checking result.
    fn visit_expr(&mut self, expression: &'tcx hir::Expr<'tcx>) -> Self::Result {
        match &expression.kind {
            hir::ExprKind::Path(qpath) => {
                if let Some(target) = self.typeck.qpath_res(qpath, expression.hir_id).opt_def_id() {
                    self.reference(expression, target, "identifier")?;
                }
            }
            hir::ExprKind::Call(callee, arguments) => {
                let target = match self.typeck.expr_ty(callee).kind() {
                    ty::FnDef(def, _) => Some(*def),
                    _ => None,
                };
                self.call(
                    expression,
                    target,
                    if target.is_some() { "function" } else { "indirect" },
                    arguments.len(),
                )?;
            }
            hir::ExprKind::MethodCall(_, receiver, arguments, _) => {
                let target = self.typeck.type_dependent_def_id(expression.hir_id);
                let kind = if matches!(
                    self.typeck.expr_ty(receiver).peel_refs().kind(),
                    ty::Dynamic(..) | ty::Param(_)
                ) {
                    "virtual_method"
                } else {
                    "method"
                };
                self.call(expression, target, kind, arguments.len())?;
                if let Some(target) = target {
                    self.reference(expression, target, kind)?;
                }
            }
            hir::ExprKind::Field(receiver, _) => {
                if let ty::Adt(adt, _) = self.typeck.expr_ty_adjusted(receiver).peel_refs().kind() {
                    if !adt.is_enum() {
                        let field = self.typeck.field_index(expression.hir_id);
                        self.reference(expression, adt.non_enum_variant().fields[field].did, "field")?;
                    }
                }
            }
            _ => {}
        }
        intravisit::walk_expr(self, expression)
    }

    /// Record type paths as well as value paths, using the same body type tables for associated paths.
    fn visit_ty(&mut self, node: &'tcx hir::Ty<'tcx, hir::AmbigArg>) -> Self::Result {
        if let hir::TyKind::Path(qpath) = &node.kind {
            if let Some(target) = self.typeck.qpath_res(qpath, node.hir_id).opt_def_id() {
                let target = Target::new(self.tcx, target);
                let site = self.site.identities(self.tcx);
                stage(
                    self.records,
                    CodegraphRecord::Reference(CodegraphReferenceRecord {
                        id: format!("reference:{}:{}", site.node, node.hir_id.local_id.as_u32()),
                        language: CodegraphLanguage::Rust,
                        module_id: site.module.clone(),
                        owner_id: Some(site.declaration.clone()),
                        name: target.path,
                        kind: "type".to_owned(),
                        target_id: Some(target.id),
                        canonical_identity: None,
                        canonical_owner: None,
                        stable_identity: Some(target.stable),
                        span: span(self.tcx, node.span),
                        provenance: CodegraphProvenance::RustInspection,
                        degraded: false,
                    }),
                )?;
            }
        }
        intravisit::walk_ty(self, node)
    }
}

impl Body<'_, '_, '_> {
    /// Preserve a resolved reference even if its definition is external to this unit's graph.
    fn reference(&mut self, expression: &hir::Expr<'_>, target: DefId, kind: &str) -> ControlFlow<GraphArtifactError> {
        let target = Target::new(self.tcx, target);
        let site = self.site.identities(self.tcx);
        stage(
            self.records,
            CodegraphRecord::Reference(CodegraphReferenceRecord {
                id: format!("reference:{}:{}", site.node, expression.hir_id.local_id.as_u32()),
                language: CodegraphLanguage::Rust,
                module_id: site.module.clone(),
                owner_id: Some(site.declaration.clone()),
                name: target.path,
                kind: kind.to_owned(),
                target_id: Some(target.id),
                canonical_identity: None,
                canonical_owner: None,
                stable_identity: Some(target.stable),
                span: span(self.tcx, expression.span),
                provenance: CodegraphProvenance::RustInspection,
                degraded: false,
            }),
        )
    }

    /// Retain unknown function-pointer targets as `indirect`; a trait target names the requirement, not implementors.
    fn call(
        &mut self,
        expression: &hir::Expr<'_>,
        target: Option<DefId>,
        kind: &str,
        argument_count: usize,
    ) -> ControlFlow<GraphArtifactError> {
        let (callee, target_id, stable_identity) = match target {
            Some(target) => {
                let target = Target::new(self.tcx, target);
                (target.path, Some(target.id), Some(target.stable))
            }
            None => ("<indirect>".to_owned(), None, None),
        };
        let site = self.site.identities(self.tcx);
        stage(
            self.records,
            CodegraphRecord::Call(CodegraphCallRecord {
                id: format!("call:{}:{}", site.node, expression.hir_id.local_id.as_u32()),
                language: CodegraphLanguage::Rust,
                module_id: site.module.clone(),
                owner_id: Some(site.declaration.clone()),
                callee,
                kind: kind.to_owned(),
                argument_count,
                type_argument_count: 0,
                target_id,
                canonical_identity: None,
                canonical_owner: None,
                stable_identity,
                span: span(self.tcx, expression.span),
                provenance: CodegraphProvenance::RustInspection,
                degraded: false,
            }),
        )
    }
}

/// Stop the visitor on a failed append so no later row is observed or staged.
fn stage(sink: &mut OccurrenceSink<'_>, record: CodegraphRecord) -> ControlFlow<GraphArtifactError> {
    match sink(record) {
        Ok(()) => ControlFlow::Continue(()),
        Err(error) => ControlFlow::Break(error),
    }
}
