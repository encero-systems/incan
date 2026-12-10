//! Tracked HIR for compiler-owned definitions created after the local Rust headers have been read.

use rustc_data_structures::stable_hash::{StableHash, StableHasher};
use rustc_data_structures::steal::Steal;
use rustc_hir as hir;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::definitions::PerParentDisambiguatorState;
use rustc_index::IndexVec;
use rustc_middle::ty::TyCtxt;
use rustc_span::{Ident, Span, Symbol};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use super::late_clone_groups::CloneGroups;
use super::late_closure;
use crate::plan::{Function, PlanType};

thread_local! {
    static MIXED: RefCell<Option<Bindings>> = const { RefCell::new(None) };
}

/// Bind exactly the definitions that belong to Incan. Rust-authored declarations that happen to have a plan
/// name never receive a plan query. Generated owners are indexed before rustc collects the crate's HIR items.
pub(super) struct Bindings {
    pub(super) module: LocalDefId,
    pub(super) early: HashMap<String, LocalDefId>,
    generated: HashMap<LocalDefId, Generated>,
    inputs: HashMap<LocalDefId, LocalDefId>,
    clone_groups: CloneGroups,
}

/// A helper gets a MIR body or records the checked implementation input of an earlier declaration.
#[derive(Clone)]
struct Generated {
    name: String,
    function: bool,
    fingerprint: String,
    callback: Option<LocalDefId>,
}

impl Bindings {
    /// Begin with the Incan declarations Rust could name during resolution.
    pub(super) fn new(module: LocalDefId, early: HashMap<String, LocalDefId>) -> Self {
        Self {
            module,
            early,
            generated: HashMap::new(),
            inputs: HashMap::new(),
            clone_groups: CloneGroups::default(),
        }
    }

    /// Every Incan declaration that must be omitted from Rust header extraction and Rust graph publication.
    pub(super) fn early_definitions(&self) -> HashSet<DefId> {
        self.early
            .values()
            .map(|def| def.to_def_id())
            .chain([self.module.to_def_id()])
            .collect()
    }

    /// Admit stable definitions under the reserved module. The function name comes from checked lowering, and
    /// the companion for an early declaration changes its tracked HIR input without changing its signature.
    pub(super) fn complete(mut self, tcx: TyCtxt<'_>, plan: &super::PlanReader) -> Result<(), String> {
        let mut disambiguator = PerParentDisambiguatorState::new(self.module);
        self.clone_groups = CloneGroups::declare(tcx, self.module, &mut disambiguator, plan)?;
        for function in &plan.functions {
            let early = self.early.get(&function.name).copied();
            let name = match early {
                Some(_) => format!("__incan_body_input_{}", function.name),
                None => function.name.clone(),
            };
            if early.is_none() && !late_function_supported(function) {
                return Err(format!(
                    "late Incan definition `{}` has an unsupported native declaration",
                    function.name
                ));
            }
            let span = tcx.def_span(self.module);
            let feed = tcx.at(span).create_def(
                self.module,
                Some(Symbol::intern(&name)),
                DefKind::Fn,
                None,
                &mut disambiguator,
            );
            let def = feed.def_id();
            feed.visibility(rustc_middle::ty::Visibility::Restricted(self.module.to_def_id()));
            let callback = if early.is_none() && super::late_closure::signature(function).is_some() {
                let mut disambiguator = PerParentDisambiguatorState::new(def);
                Some(
                    tcx.at(span)
                        .create_def(def, None, DefKind::Closure, None, &mut disambiguator)
                        .def_id(),
                )
            } else {
                None
            };
            let fingerprint = match plan.function_input(&function.name) {
                Some(input) => input.fingerprint().to_owned(),
                None => incan_semantics_core::semantic_digest::semantic_digest(&**function)
                    .map_err(|error| error.to_string())?,
            };
            self.generated.insert(
                def,
                Generated {
                    name,
                    function: early.is_none(),
                    fingerprint,
                    callback,
                },
            );
            self.inputs.insert(early.unwrap_or(def), def);
        }
        MIXED.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_some() {
                return Err("a mixed rustc session already owns the generated definitions".to_owned());
            }
            *slot = Some(self);
            Ok(())
        })
    }
}

/// Whether private driver definition lookup is scoped to an authored mixed crate.
pub(crate) fn active() -> bool {
    MIXED.with_borrow(Option::is_some)
}

/// Decide whether the given definition is planned in a mixed crate. A non-mixed session uses the normal adapter.
pub(super) fn owns(def: LocalDefId) -> Option<bool> {
    MIXED.with_borrow(|slot| slot.as_ref().map(|bindings| bindings.inputs.contains_key(&def)))
}

/// Rust publications contain authored definitions, excluding projected Incan definitions and private helpers.
pub(crate) fn is_incan(tcx: TyCtxt<'_>, mut def: LocalDefId) -> bool {
    MIXED.with_borrow(|slot| {
        let Some(bindings) = slot else { return false };
        loop {
            if bindings.module == def || bindings.inputs.contains_key(&def) {
                return true;
            }
            let Some(parent) = tcx.opt_local_parent(def) else {
                return false;
            };
            def = parent;
        }
    })
}

/// Let planned-callee lookup resolve an exact mixed-crate owner independently of Rust-owned functions.
pub(crate) fn item(name: &str) -> Option<DefId> {
    MIXED.with_borrow(|slot| {
        let bindings = slot.as_ref()?;
        bindings
            .early
            .get(name)
            .copied()
            .or_else(|| {
                bindings
                    .generated
                    .iter()
                    .find_map(|(def, generated)| (generated.function && generated.name == name).then_some(*def))
            })
            .or_else(|| bindings.clone_groups.alias(name))
            .map(LocalDefId::to_def_id)
    })
}

/// Read the tracked HIR input of a planned function before rustc builds its MIR.
pub(super) fn track_input(tcx: TyCtxt<'_>, def: LocalDefId) {
    let input = MIXED.with_borrow(|slot| {
        let bindings = slot.as_ref()?;
        bindings
            .inputs
            .get(&def)
            .or_else(|| {
                tcx.opt_local_parent(def)
                    .and_then(|parent| bindings.inputs.get(&parent))
            })
            .copied()
    });
    if let Some(input) = input {
        let _ = tcx.hir_attr_map(hir::OwnerId { def_id: input });
    }
}

/// The first set of late helpers use the ordinary planned MIR body and a closed non-generic native signature.
fn late_function_supported(function: &Function) -> bool {
    !function.is_async
        && function.future_callee.is_none()
        && function.attributes.is_empty()
        && function.signature_lifetimes.is_empty()
        && function.generic_loans.is_empty()
        && function.retained_result_source < 0
        && function
            .parameters
            .iter()
            .all(|parameter| closed_carrier(&parameter.ty) || late_closure::capture_reference(&parameter.ty))
        && (closed_carrier(&function.return_type)
            || super::late_closure::signature(function).is_some_and(|signature| signature.iter().all(closed_carrier)))
}

/// Carriers that need no source-owned item or lifetime during the private HIR projection.
pub(super) fn closed_carrier(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::Unit | PlanType::Int | PlanType::Float | PlanType::Bool | PlanType::String
    )
}

/// Whether the checked native signature supplies a late callback's reference inputs or boxed result.
pub(super) fn native_signature(def: LocalDefId, function: &Function) -> bool {
    MIXED.with_borrow(|slot| {
        slot.as_ref()
            .and_then(|bindings| bindings.generated.get(&def))
            .is_some_and(|generated| {
                generated.callback.is_some()
                    || function
                        .parameters
                        .iter()
                        .any(|parameter| late_closure::capture_reference(&parameter.ty))
            })
    })
}

/// Expose the reserved module's complete contents and each helper as ordinary hashed HIR query results.
pub(super) fn lower_to_hir<'tcx>(tcx: TyCtxt<'tcx>, def: LocalDefId) -> hir::MaybeOwner<'tcx> {
    let stock = rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.lower_to_hir;
    let glue = MIXED.with_borrow(|slot| slot.as_ref()?.clone_groups.owner(def));
    if let Some((group, role)) = glue {
        return group.lower(tcx, def, role);
    }
    let generated = MIXED.with_borrow(|slot| slot.as_ref()?.generated.get(&def).cloned());
    if let Some(generated) = generated {
        return function_owner(tcx, def, &generated);
    }
    let children = MIXED.with_borrow(|slot| {
        let bindings = slot.as_ref().filter(|bindings| def == bindings.module)?;
        let mut ids = bindings.generated.keys().copied().collect::<Vec<_>>();
        ids.extend(bindings.clone_groups.items());
        ids.sort_unstable_by_key(|id| id.local_def_index.as_u32());
        Some(ids)
    });
    let original = stock(tcx, def);
    let Some(children) = children else { return original };
    let Some(owner) = original.as_owner() else {
        tcx.dcx().fatal("the reserved Incan module is not a HIR owner");
    };
    let hir::OwnerNode::Item(item) = owner.nodes.node() else {
        tcx.dcx().fatal("the reserved Incan module is not a HIR item");
    };
    let hir::ItemKind::Mod(name, module) = item.kind else {
        tcx.dcx().fatal("the reserved Incan item is not a module");
    };
    let item_ids = tcx.arena.alloc_from_iter(children.iter().map(|&def_id| hir::ItemId {
        owner_id: hir::OwnerId { def_id },
    }));
    let module = tcx.arena.alloc(hir::Mod { item_ids, ..*module });
    let item = tcx.arena.alloc(hir::Item {
        kind: hir::ItemKind::Mod(name, module),
        ..*item
    });
    let mut nodes = owner.nodes.nodes.clone();
    nodes[hir::ItemLocalId::ZERO].node = hir::Node::Item(item);
    finish_owner(
        tcx,
        hir::OwnerInfo {
            nodes: hir::OwnerNodes {
                nodes,
                bodies: Default::default(),
                opt_hash: None,
            },
            parenting: children
                .into_iter()
                .map(|child| (child, hir::ItemLocalId::ZERO))
                .collect(),
            attrs: hir::AttributeMap {
                map: owner.attrs.map.clone(),
                define_opaque: owner.attrs.define_opaque,
                opt_hash: None,
            },
            trait_map: Default::default(),
            children: Default::default(),
            delayed_lints: Steal::new(Default::default()),
            opt_hash: None,
        },
    )
}

/// Build one helper's HIR. An unreachable placeholder body provides normal Rust checking and ownership shape,
/// while the planned function's executable body still comes from the existing MIR provider.
fn function_owner<'tcx>(tcx: TyCtxt<'tcx>, def: LocalDefId, generated: &Generated) -> hir::MaybeOwner<'tcx> {
    let plan = super::active_plan().unwrap_or_else(|error| tcx.dcx().fatal(error.to_string()));
    let function = generated.function.then(|| {
        plan.function(&generated.name).unwrap_or_else(|| {
            tcx.dcx()
                .fatal("the generated Incan function is absent from the checked plan")
        })
    });
    let span = tcx.def_span(def);
    let owner = hir::OwnerId { def_id: def };
    let mut body = OwnerBuilder::new(tcx, owner, span);
    let signature = function.map_or_else(
        || hir::FnDecl::dummy(span),
        |function| {
            let result = if generated.callback.is_some() {
                &PlanType::Unit
            } else {
                &function.return_type
            };
            body.signature(
                function.parameters.iter().map(|parameter| {
                    if late_closure::capture_reference(&parameter.ty) {
                        &PlanType::Unit
                    } else {
                        &parameter.ty
                    }
                }),
                result,
                hir::ItemLocalId::ZERO,
            )
        },
    );
    let params = function.map_or(&[][..], |function| body.parameters(function));
    let entry = if let (Some(callback), Some(function)) = (generated.callback, function) {
        super::late_closure::construct(&mut body, callback, function, params)
    } else {
        body.diverge(hir::ItemLocalId::ZERO)
    };
    body.finish(
        &generated.name,
        &generated.fingerprint,
        tcx.arena.alloc(signature),
        params,
        entry,
    )
}

/// Build the nested HIR of one late function, keeping its parent table and traversal in agreement.
pub(super) struct OwnerBuilder<'tcx> {
    pub(super) tcx: TyCtxt<'tcx>,
    pub(super) owner: hir::OwnerId,
    pub(super) span: Span,
    pub(super) nodes: IndexVec<hir::ItemLocalId, hir::ParentedNode<'tcx>>,
    pub(super) bodies: rustc_data_structures::sorted_map::SortedMap<hir::ItemLocalId, &'tcx hir::Body<'tcx>>,
    pub(super) children: rustc_data_structures::unord::UnordMap<LocalDefId, hir::MaybeOwner<'tcx>>,
}

impl<'tcx> OwnerBuilder<'tcx> {
    /// Start with the root slot reserved for the completed item.
    pub(super) fn new(tcx: TyCtxt<'tcx>, owner: hir::OwnerId, span: Span) -> Self {
        let nodes = IndexVec::from_raw(vec![hir::ParentedNode {
            parent: hir::ItemLocalId::INVALID,
            node: hir::Node::Crate(tcx.hir_root_module()),
        }]);
        Self {
            tcx,
            owner,
            span,
            nodes,
            bodies: Default::default(),
            children: Default::default(),
        }
    }

    /// Reserve a node ID, ready to be filled from the arena-backed HIR node.
    pub(super) fn reserve(&mut self, parent: hir::ItemLocalId) -> hir::HirId {
        let local_id = self.nodes.push(hir::ParentedNode {
            parent,
            node: self.nodes[hir::ItemLocalId::ZERO].node,
        });
        hir::HirId {
            owner: self.owner,
            local_id,
        }
    }

    /// Build the native function declaration using the finalized types and arity.
    pub(super) fn signature<'a>(
        &mut self,
        inputs: impl Iterator<Item = &'a PlanType>,
        result: &PlanType,
        parent: hir::ItemLocalId,
    ) -> hir::FnDecl<'tcx> {
        let inputs = self
            .tcx
            .arena
            .alloc_from_iter(inputs.map(|parameter| self.ty(parameter, parent)));
        for input in inputs.iter() {
            self.nodes[input.hir_id.local_id].node = hir::Node::Ty(input);
        }
        let output = self.tcx.arena.alloc(self.ty(result, parent));
        self.nodes[output.hir_id.local_id].node = hir::Node::Ty(output);
        hir::FnDecl {
            inputs,
            output: hir::FnRetTy::Return(output),
            ..hir::FnDecl::dummy(self.span)
        }
    }

    /// Spell a closed carrier in HIR without asking the crate resolver to process generated source again.
    pub(super) fn ty(&mut self, ty: &PlanType, parent: hir::ItemLocalId) -> hir::Ty<'tcx> {
        let hir_id = self.reserve(parent);
        let span = self.span;
        if *ty == PlanType::Unit {
            return hir::Ty {
                hir_id,
                kind: hir::TyKind::Tup(&[]),
                span,
            };
        }
        let (name, res) = match ty {
            PlanType::Int => ("i64", Res::PrimTy(hir::PrimTy::Int(rustc_ast::IntTy::I64))),
            PlanType::Float => ("f64", Res::PrimTy(hir::PrimTy::Float(rustc_ast::FloatTy::F64))),
            PlanType::Bool => ("bool", Res::PrimTy(hir::PrimTy::Bool)),
            PlanType::String => {
                let id = self
                    .tcx
                    .lang_items()
                    .string()
                    .unwrap_or_else(|| self.tcx.dcx().fatal("rustc has no String language item"));
                ("String", Res::Def(DefKind::Struct, id))
            }
            _ => self.tcx.dcx().fatal("unprojected late Incan type"),
        };
        let path = self.path(hir_id.local_id, name, res, false);
        hir::Ty {
            hir_id,
            kind: hir::TyKind::Path(hir::QPath::Resolved(None, path)),
            span,
        }
    }

    /// Build a path with one exact resolution and retain its segment in the HIR owner.
    pub(super) fn path(
        &mut self,
        parent: hir::ItemLocalId,
        name: &str,
        res: Res,
        infer_args: bool,
    ) -> &'tcx hir::Path<'tcx> {
        self.generic_path(parent, name, res, infer_args, None)
    }

    /// Resolve a path segment with the structural arguments required by a generated signature.
    pub(super) fn generic_path(
        &mut self,
        parent: hir::ItemLocalId,
        name: &str,
        res: Res,
        infer_args: bool,
        args: Option<&'tcx hir::GenericArgs<'tcx>>,
    ) -> &'tcx hir::Path<'tcx> {
        let span = self.span;
        let segment = self.reserve(parent);
        let segments = self.tcx.arena.alloc_from_iter([hir::PathSegment {
            ident: Ident::from_str_and_span(name, span),
            hir_id: segment,
            res,
            args,
            infer_args,
            delegation_child_segment: false,
        }]);
        self.nodes[segment.local_id].node = hir::Node::PathSegment(&segments[0]);
        self.tcx.arena.alloc(hir::Path { span, res, segments })
    }

    /// Give rustc the ordinary parameter binding nodes for the projected declaration.
    fn parameters(&mut self, function: &Function) -> &'tcx [hir::Param<'tcx>] {
        let params = self
            .tcx
            .arena
            .alloc_from_iter(function.parameters.iter().map(|parameter| {
                let hir_id = self.reserve(hir::ItemLocalId::ZERO);
                let pattern = self.reserve(hir_id.local_id);
                let span = self.span;
                let pat = self.tcx.arena.alloc(hir::Pat {
                    hir_id: pattern,
                    span,
                    default_binding_modes: true,
                    kind: hir::PatKind::Binding(
                        hir::BindingMode::NONE,
                        pattern,
                        Ident::from_str_and_span(&parameter.name, span),
                        None,
                    ),
                });
                self.nodes[pattern.local_id].node = hir::Node::Pat(pat);
                hir::Param {
                    hir_id,
                    pat,
                    ty_span: span,
                    span,
                }
            }));
        for parameter in params.iter() {
            self.nodes[parameter.hir_id.local_id].node = hir::Node::Param(parameter);
        }
        params
    }

    /// Construct a placeholder that checks against any result without introducing a runtime dependency.
    pub(super) fn diverge(&mut self, parent: hir::ItemLocalId) -> &'tcx hir::Expr<'tcx> {
        let tcx = self.tcx;
        let span = self.span;
        let expr_id = self.reserve(parent);
        let block_id = self.reserve(expr_id.local_id);
        let block = tcx.arena.alloc(hir::Block {
            stmts: &[],
            expr: None,
            hir_id: block_id,
            rules: hir::BlockCheckMode::DefaultBlock,
            span,
            targeted_by_break: false,
        });
        let expr = tcx.arena.alloc(hir::Expr {
            hir_id: expr_id,
            span,
            kind: hir::ExprKind::Loop(block, None, hir::LoopSource::Loop, span),
        });
        self.nodes[block_id.local_id].node = hir::Node::Block(block);
        self.nodes[expr_id.local_id].node = hir::Node::Expr(expr);
        expr
    }

    /// Publish the owner node, its executable body placeholder, and the complete tracked plan input.
    fn finish(
        mut self,
        name: &str,
        fingerprint: &str,
        decl: &'tcx hir::FnDecl<'tcx>,
        params: &'tcx [hir::Param<'tcx>],
        expr: &'tcx hir::Expr<'tcx>,
    ) -> hir::MaybeOwner<'tcx> {
        let tcx = self.tcx;
        let span = self.span;
        let body = tcx.arena.alloc(hir::Body { params, value: expr });
        self.bodies.insert(expr.hir_id.local_id, body);
        let header = hir::FnHeader {
            safety: hir::HeaderSafety::Normal(hir::Safety::Safe),
            constness: hir::Constness::NotConst,
            asyncness: hir::IsAsync::NotAsync,
            abi: rustc_abi::ExternAbi::Rust,
        };
        let item = tcx.arena.alloc(hir::Item {
            owner_id: self.owner,
            kind: hir::ItemKind::Fn {
                sig: hir::FnSig { header, decl, span },
                ident: Ident::from_str_and_span(name, span),
                generics: hir::Generics::empty(),
                body: body.id(),
                has_body: true,
            },
            span,
            vis_span: span.shrink_to_lo(),
            eii: false,
        });
        self.nodes[hir::ItemLocalId::ZERO].node = hir::Node::Item(item);
        let attrs = tcx
            .arena
            .alloc_from_iter([hir::Attribute::Parsed(hir::attrs::AttributeKind::DocComment {
                style: rustc_ast::AttrStyle::Outer,
                kind: rustc_ast::token::DocFragmentKind::Raw(span),
                span,
                comment: Symbol::intern(fingerprint),
            })]);
        self.finish_item(
            Default::default(),
            [(hir::ItemLocalId::ZERO, &*attrs)].into_iter().collect(),
        )
    }

    /// Publish an owner and its node, child-owner and attribute tables through the ordinary hashing boundary.
    pub(super) fn finish_item(
        self,
        parenting: rustc_hir::def_id::LocalDefIdMap<hir::ItemLocalId>,
        attributes: rustc_data_structures::sorted_map::SortedMap<hir::ItemLocalId, &'tcx [hir::Attribute]>,
    ) -> hir::MaybeOwner<'tcx> {
        finish_owner(
            self.tcx,
            hir::OwnerInfo {
                nodes: hir::OwnerNodes {
                    nodes: self.nodes,
                    bodies: self.bodies,
                    opt_hash: None,
                },
                attrs: hir::AttributeMap {
                    map: attributes,
                    define_opaque: None,
                    opt_hash: None,
                },
                parenting,
                trait_map: Default::default(),
                children: self.children,
                delayed_lints: Steal::new(Default::default()),
                opt_hash: None,
            },
        )
    }
}

/// Return the late coherence inputs for one selected trait.
pub(super) fn clone_trait_impls_for(trait_id: DefId) -> Vec<LocalDefId> {
    MIXED.with_borrow(|slot| {
        slot.as_ref().map_or_else(Vec::new, |bindings| {
            bindings
                .clone_groups
                .trait_impls()
                .filter_map(|(id, implementation)| (id == trait_id).then_some(implementation))
                .collect()
        })
    })
}

/// Schedule each trait whose implementation inventory changed, in first-definition order.
pub(super) fn clone_traits() -> Vec<DefId> {
    MIXED.with_borrow(|slot| {
        let Some(bindings) = slot else { return Vec::new() };
        let mut seen = HashSet::new();
        bindings
            .clone_groups
            .trait_impls()
            .filter_map(|(trait_id, _)| seen.insert(trait_id).then_some(trait_id))
            .collect()
    })
}

/// Record the same stable HIR owner hashes rustc's AST lowerer uses so incremental queries can reuse the owner.
fn finish_owner<'tcx>(tcx: TyCtxt<'tcx>, mut owner: hir::OwnerInfo<'tcx>) -> hir::MaybeOwner<'tcx> {
    let hashes = tcx.hash_owner_nodes(
        owner.nodes.node(),
        &owner.nodes.bodies,
        &owner.attrs.map,
        owner.attrs.define_opaque,
    );
    owner.nodes.opt_hash = hashes.bodies_hash;
    owner.attrs.opt_hash = hashes.attrs_hash;
    if let (Some(bodies), Some(attrs)) = (hashes.bodies_hash, hashes.attrs_hash) {
        owner.opt_hash = Some(tcx.with_stable_hashing_context(|mut context| {
            let mut hasher = StableHasher::new();
            bodies.stable_hash(&mut context, &mut hasher);
            attrs.stable_hash(&mut context, &mut hasher);
            owner.parenting.stable_hash(&mut context, &mut hasher);
            owner.trait_map.stable_hash(&mut context, &mut hasher);
            owner.children.stable_hash(&mut context, &mut hasher);
            hasher.finish()
        }));
    }
    hir::MaybeOwner::Owner(tcx.hir_arena.alloc(owner))
}
