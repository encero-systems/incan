//! Published Rust trait implementations of checked Incan models in a mixed native crate.

use super::late_clone_groups::define;
use super::late_hir::{OwnerBuilder, closed_carrier};
use crate::plan::ModelDeclaration;
use crate::spans::Sources;
use rustc_hir as hir;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::definitions::PerParentDisambiguatorState;
use rustc_middle::ty::TyCtxt;
use rustc_span::{Ident, Span, Symbol};
use std::collections::HashMap;
use std::sync::Arc;

/// One checked trait bridge. Its namespace keeps each impl's rustc identity independent of other adoptions.
struct Adoption {
    namespace: String,
    module: LocalDefId,
    implementation: LocalDefId,
    model: LocalDefId,
    trait_id: DefId,
    methods: Vec<Method>,
}

/// A native slot owns the Incan method's checked MIR and its independently bound Rust receiver.
struct Method {
    def: LocalDefId,
    slot: DefId,
    name: String,
    function: String,
    lifetime: LocalDefId,
    mutable: bool,
}

/// Local impls and methods indexed before coherence or the crate's HIR inventory is queried.
#[derive(Default)]
pub(super) struct Adoptions {
    groups: Vec<Arc<Adoption>>,
    owners: HashMap<LocalDefId, (usize, Role)>,
    functions: HashMap<String, LocalDefId>,
}

#[derive(Clone, Copy)]
enum Role {
    Module,
    Impl,
    Method(usize),
}

impl Adoptions {
    /// Resolve adopted traits against the authored crate, then reserve their native impls and checked method owners.
    pub(super) fn declare(
        tcx: TyCtxt<'_>,
        root: LocalDefId,
        disambiguator: &mut PerParentDisambiguatorState,
        plan: &super::PlanReader,
        models: &HashMap<String, LocalDefId>,
    ) -> Result<Self, String> {
        let sources = Sources::new(tcx.sess.source_map());
        let mut adoptions = Self::default();
        for (index, model) in plan.models.iter().enumerate() {
            if model.native_trait_adoptions.is_empty() {
                continue;
            }
            let owner = *models
                .get(&model.name)
                .ok_or_else(|| format!("Incan model `{}` has no written native layout", model.name))?;
            let span = sources.span(&model.span).map_err(|error| error.to_string())?;
            let model_index = i64::try_from(index).map_err(|error| error.to_string())?;
            for adoption in &model.native_trait_adoptions {
                let trait_id = crate::rust_facts::resolve_mixed_header(tcx, &adoption.path)
                    .filter(|&def| tcx.def_kind(def) == DefKind::Trait)
                    .ok_or_else(|| format!("Rust trait `{}` has no resolved declaration", adoption.path))?;
                let key = incan_semantics_core::semantic_digest::semantic_digest(&(&model.name, &adoption.path))
                    .map_err(|error| error.to_string())?;
                let key = key
                    .strip_prefix("sha256:")
                    .ok_or("native trait identity has no SHA-256 digest")?;
                let namespace = format!("__incan_adoption_{key}");
                let module = define(tcx, span, root, disambiguator, Some(&namespace), DefKind::Mod, false);
                let mut module_defs = PerParentDisambiguatorState::new(module);
                let implementation = define(
                    tcx,
                    span,
                    module,
                    &mut module_defs,
                    None,
                    DefKind::Impl { of_trait: true },
                    false,
                );
                let mut group = Adoption {
                    namespace,
                    module,
                    implementation,
                    model: owner,
                    trait_id,
                    methods: Vec::new(),
                };
                group.declare_methods(tcx, &sources, model, model_index, &adoption.methods, plan)?;
                adoptions.admit(group)?;
            }
        }
        Ok(adoptions)
    }

    /// Keep a one-to-one binding between Rust trait slots and checked implementation bodies.
    fn admit(&mut self, group: Adoption) -> Result<(), String> {
        let position = self.groups.len();
        self.owners.insert(group.module, (position, Role::Module));
        self.owners.insert(group.implementation, (position, Role::Impl));
        for (index, method) in group.methods.iter().enumerate() {
            if self.functions.insert(method.function.clone(), method.def).is_some() {
                return Err(format!(
                    "Incan body `{}` fills more than one native trait slot",
                    method.function
                ));
            }
            self.owners.insert(method.def, (position, Role::Method(index)));
        }
        self.groups.push(Arc::new(group));
        Ok(())
    }

    /// Find a planned body by its exact checked name, including calls from other Incan frames.
    pub(super) fn function(&self, name: &str) -> Option<LocalDefId> {
        self.functions.get(name).copied()
    }

    /// Recover the checked call target selected when a Rust associated method owns an Incan body.
    pub(super) fn function_name(&self, definition: LocalDefId) -> Option<&str> {
        let &(index, Role::Method(method)) = self.owners.get(&definition)? else {
            return None;
        };
        Some(&self.groups[index].methods[method].function)
    }

    /// Enumerate the groups from the reserved module without scanning the crate.
    pub(super) fn items(&self) -> impl Iterator<Item = LocalDefId> + '_ {
        self.groups.iter().map(|group| group.module)
    }

    /// Lend the implementation inventory to the ordinary rustc coherence query.
    pub(super) fn trait_impls(&self) -> impl Iterator<Item = (DefId, LocalDefId)> + '_ {
        self.groups.iter().map(|group| (group.trait_id, group.implementation))
    }

    /// Keep the query's HIR projection independent of the thread-local bindings borrow.
    pub(super) fn owner(&self, definition: LocalDefId) -> Option<AdoptionOwner> {
        let &(index, role) = self.owners.get(&definition)?;
        Some(AdoptionOwner {
            group: Arc::clone(&self.groups[index]),
            role,
        })
    }
}

/// One late HIR owner selected within a checked model's trait adoption.
pub(super) struct AdoptionOwner {
    group: Arc<Adoption>,
    role: Role,
}

impl AdoptionOwner {
    /// Supply the correct owner node and parenting table to the pinned compiler.
    pub(super) fn lower<'tcx>(&self, tcx: TyCtxt<'tcx>, definition: LocalDefId) -> hir::MaybeOwner<'tcx> {
        let owner = hir::OwnerId { def_id: definition };
        let hir = OwnerBuilder::new(tcx, owner, tcx.def_span(definition));
        match self.role {
            Role::Module => hir.finish_module(&self.group.namespace, &[self.group.implementation]),
            Role::Impl => self.group.lower_impl(hir),
            Role::Method(index) => self.group.methods[index].lower(hir, self.group.implementation),
        }
    }
}

impl Adoption {
    /// Name each concrete implementation slot from the resolved Rust trait and the checked native body.
    fn declare_methods(
        &mut self,
        tcx: TyCtxt<'_>,
        sources: &Sources<'_>,
        model: &ModelDeclaration,
        owner: i64,
        methods: &[crate::plan::NativeTraitMethod],
        plan: &super::PlanReader,
    ) -> Result<(), String> {
        let mut definitions = PerParentDisambiguatorState::new(self.implementation);
        let slots = tcx.associated_item_def_ids(self.trait_id);
        for method in methods {
            let slot = slots
                .iter()
                .copied()
                .find(|&slot| tcx.def_kind(slot) == DefKind::AssocFn && tcx.item_name(slot).as_str() == method.name)
                .ok_or_else(|| format!("Rust trait has no resolved method `{}`", method.name))?;
            let function = plan
                .declarations_for(plan)
                .function(&method.function)
                .ok_or_else(|| format!("Rust trait method `{}` has no checked Incan body", method.name))?;
            let span = sources.span(&function.span).map_err(|error| error.to_string())?;
            let mutable = crate::native_trait_bridges::receiver_access(&function, model, owner)
                .map_err(|error| error.to_string())?;
            if !closed_carrier(&function.return_type)
                || !function
                    .parameters
                    .iter()
                    .skip(1)
                    .all(|parameter| closed_carrier(&parameter.ty))
                || !function.signature_lifetimes.is_empty()
                || !function.generic_loans.is_empty()
                || function.is_async
            {
                return Err(format!(
                    "Rust trait method `{}` requires a closed native signature",
                    method.name
                ));
            }
            let def = define(
                tcx,
                span,
                self.implementation,
                &mut definitions,
                Some(&method.name),
                DefKind::AssocFn,
                true,
            );
            let lifetime = define(
                tcx,
                span,
                def,
                &mut PerParentDisambiguatorState::new(def),
                Some("'receiver"),
                DefKind::LifetimeParam,
                false,
            );
            self.methods.push(Method {
                def,
                slot,
                lifetime,
                mutable,
                name: method.name.clone(),
                function: method.function.clone(),
            });
        }
        Ok(())
    }

    /// Bind the ordinary Rust impl header to the model's written ADT and this exact resolved trait.
    fn lower_impl<'tcx>(&self, mut owner: OwnerBuilder<'tcx>) -> hir::MaybeOwner<'tcx> {
        let tcx = owner.tcx;
        let span = owner.span;
        let root = hir::ItemLocalId::ZERO;
        let children = self.methods.iter().map(|method| method.def).collect::<Vec<_>>();
        let items = tcx
            .arena
            .alloc_from_iter(children.iter().map(|&def_id| hir::ImplItemId {
                owner_id: hir::OwnerId { def_id },
            }));
        let trait_id = self.trait_id;
        let trait_name = tcx.item_name(trait_id);
        let hir_ref_id = owner.reserve(root);
        let path = owner.path(
            hir_ref_id.local_id,
            trait_name.as_str(),
            Res::Def(DefKind::Trait, trait_id),
            false,
        );
        let trait_ref = hir::TraitRef { path, hir_ref_id };
        owner.nodes[hir_ref_id.local_id].node = hir::Node::TraitRef(tcx.arena.alloc(trait_ref));
        let ty = owner.reserve(root);
        let model = self.model.to_def_id();
        let name = tcx.item_name(model);
        let path = owner.path(ty.local_id, name.as_str(), Res::Def(DefKind::Struct, model), false);
        let self_ty = tcx.arena.alloc(hir::Ty {
            hir_id: ty,
            span,
            kind: hir::TyKind::Path(hir::QPath::Resolved(None, path)),
        });
        owner.nodes[ty.local_id].node = hir::Node::Ty(self_ty);
        let implementation = hir::Impl {
            generics: hir::Generics::empty(),
            self_ty,
            items,
            constness: hir::Constness::NotConst,
            of_trait: Some(tcx.arena.alloc(hir::TraitImplHeader {
                safety: hir::Safety::Safe,
                polarity: hir::ImplPolarity::Positive,
                defaultness: hir::Defaultness::Final,
                defaultness_span: None,
                trait_ref,
            })),
        };
        owner.finish_declaration(hir::ItemKind::Impl(implementation), &children)
    }
}

impl Method {
    /// Retain the checked method as rustc's associated item with a placeholder body. Planned MIR replaces its body.
    fn lower<'tcx>(&self, mut owner: OwnerBuilder<'tcx>, implementation: LocalDefId) -> hir::MaybeOwner<'tcx> {
        let tcx = owner.tcx;
        let span = owner.span;
        let root = hir::ItemLocalId::ZERO;
        let plan = super::active_plan().unwrap_or_else(|error| tcx.dcx().fatal(error.to_string()));
        let function = plan
            .declarations_for(&plan)
            .function(&self.function)
            .unwrap_or_else(|| tcx.dcx().fatal("the Rust trait slot has no checked Incan body"));
        let receiver = self.receiver(&mut owner, implementation);
        let generics = receiver_generics(&mut owner, self.lifetime);
        let inputs = tcx.arena.alloc_from_iter(
            std::iter::once(receiver).chain(
                function
                    .parameters
                    .iter()
                    .skip(1)
                    .map(|parameter| owner.ty(&parameter.ty, root)),
            ),
        );
        for input in inputs.iter() {
            owner.nodes[input.hir_id.local_id].node = hir::Node::Ty(input);
        }
        // The native spelling has no editable Rust source range in this Incan method.
        let output = tcx.arena.alloc(hir::Ty {
            span: rustc_span::DUMMY_SP,
            ..owner.ty(&function.return_type, root)
        });
        owner.nodes[output.hir_id.local_id].node = hir::Node::Ty(output);
        let decl = tcx.arena.alloc(hir::FnDecl {
            inputs,
            output: hir::FnRetTy::Return(output),
            fn_decl_kind: hir::FnDeclFlags::default().set_implicit_self(if self.mutable {
                hir::ImplicitSelfKind::RefMut
            } else {
                hir::ImplicitSelfKind::RefImm
            }),
        });
        let signature = hir::FnSig {
            decl,
            header: super::late_hir::safe_fn_header(),
            span,
        };
        let params = owner.parameters(&function, true);
        let value = owner.diverge(root);
        let body = tcx.arena.alloc(hir::Body { params, value });
        owner.bodies.insert(value.hir_id.local_id, body);
        let item = tcx.arena.alloc(hir::ImplItem {
            ident: Ident::from_str_and_span(&self.name, span),
            owner_id: owner.owner,
            generics,
            kind: hir::ImplItemKind::Fn(signature, body.id()),
            impl_kind: hir::ImplItemImplKind::Trait {
                defaultness: hir::Defaultness::Final,
                trait_item_def_id: Ok(self.slot),
            },
            span,
        });
        owner.nodes[root].node = hir::Node::ImplItem(item);
        let fingerprint = plan
            .function_input(function.name)
            .map_or_else(
                || {
                    let (position, _) = plan.query_owner(function.name).ok_or("missing adopted method owner")?;
                    if let Some(input) = plan.checked_body_input(position, function.name)? {
                        return Ok(input);
                    }
                    let positioned = plan
                        .preflight_products()
                        .get(position)
                        .ok_or("missing positioned adopted method")?;
                    incan_semantics_core::semantic_digest::semantic_digest(&**positioned)
                        .map_err(|error| error.to_string())
                },
                |input| Ok(input.fingerprint().to_owned()),
            )
            .unwrap_or_else(|error| tcx.dcx().fatal(error));
        owner.finish_tracked(fingerprint.as_str())
    }

    /// Spell the receiver as a normal Rust borrow of the impl's exact Self.
    fn receiver<'tcx>(&self, owner: &mut OwnerBuilder<'tcx>, implementation: LocalDefId) -> hir::Ty<'tcx> {
        let tcx = owner.tcx;
        let span = owner.span;
        let ty = owner.reserve(hir::ItemLocalId::ZERO);
        let referent = owner.reserve(ty.local_id);
        let lifetime = owner.reserve(ty.local_id);
        let path = owner.path(
            referent.local_id,
            "Self",
            Res::SelfTyAlias {
                alias_to: implementation.to_def_id(),
                is_trait_impl: true,
            },
            false,
        );
        let named = tcx.arena.alloc(hir::Ty {
            hir_id: referent,
            span,
            kind: hir::TyKind::Path(hir::QPath::Resolved(None, path)),
        });
        owner.nodes[referent.local_id].node = hir::Node::Ty(named);
        let region = tcx.arena.alloc(hir::Lifetime {
            hir_id: lifetime,
            ident: Ident::new(Symbol::intern("'receiver"), span),
            kind: hir::LifetimeKind::Param(self.lifetime),
            source: hir::LifetimeSource::Reference,
            syntax: hir::LifetimeSyntax::ExplicitBound,
        });
        owner.nodes[lifetime.local_id].node = hir::Node::Lifetime(region);
        let mutbl = if self.mutable {
            hir::Mutability::Mut
        } else {
            hir::Mutability::Not
        };
        hir::Ty {
            hir_id: ty,
            span,
            kind: hir::TyKind::Ref(region, hir::MutTy { ty: named, mutbl }),
        }
    }
}

/// Bind the receiver lifetime in the Rust method owner.
fn receiver_generics<'tcx>(owner: &mut OwnerBuilder<'tcx>, definition: LocalDefId) -> &'tcx hir::Generics<'tcx> {
    let tcx = owner.tcx;
    let span = owner.span;
    let hir_id = owner.reserve(hir::ItemLocalId::ZERO);
    let params = tcx.arena.alloc_from_iter([hir::GenericParam {
        hir_id,
        def_id: definition,
        name: hir::ParamName::Plain(Ident::new(Symbol::intern("'receiver"), span)),
        span,
        source: hir::GenericParamSource::Generics,
        pure_wrt_drop: false,
        colon_span: None,
        kind: hir::GenericParamKind::Lifetime {
            kind: hir::LifetimeParamKind::Explicit,
        },
    }]);
    owner.nodes[hir_id.local_id].node = hir::Node::GenericParam(&params[0]);
    owner.children.insert(definition, hir::MaybeOwner::NonOwner(hir_id));
    tcx.arena.alloc(hir::Generics {
        params,
        ..*hir::Generics::empty()
    })
}
