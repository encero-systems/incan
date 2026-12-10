//! Declare and lower the native callable clone ABI before rustc inventories a mixed crate.

use super::late_closure::{box_new, expression};
use super::late_hir::{OwnerBuilder, closed_carrier};
use crate::ast_build::RUST_CLONE_SYMBOL;
use crate::cloneable_closures::{CLONE_ENVIRONMENT, alias_name, signatures, trait_name};
use crate::plan::{Plan, PlanType};
use rustc_data_structures::tagged_ptr::TaggedRef;
use rustc_hir as hir;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::definitions::PerParentDisambiguatorState;
use rustc_middle::ty::{TyCtxt, Visibility};
use rustc_span::{Ident, Span, Symbol, kw, sym};
use std::collections::HashMap;
use std::sync::Arc;

/// One role for each owner in a group. Its two anonymous impl identities are scoped to the signature's module.
#[derive(Clone, Copy)]
pub(super) enum Role {
    Module,
    Trait,
    Alias,
    EnvironmentImpl,
    BoxImpl,
    TraitMethod,
    EnvironmentMethod,
    BoxMethod,
}

/// The native ABI's exact definitions, including the non-owner type and lifetime parameters.
pub(super) struct Group {
    signature: Vec<PlanType>,
    alias_name: String,
    trait_name: String,
    module: LocalDefId,
    trait_id: LocalDefId,
    alias: LocalDefId,
    environment_impl: LocalDefId,
    box_impl: LocalDefId,
    environment: LocalDefId,
    trait_method: LocalDefId,
    environment_method: LocalDefId,
    box_method: LocalDefId,
    trait_receiver: LocalDefId,
    environment_receiver: LocalDefId,
    box_receiver: LocalDefId,
    clone: DefId,
    clone_method: DefId,
}

/// Exact definition lookup for late HIR and one ordered entry per signature for module and coherence traversal.
#[derive(Default)]
pub(super) struct CloneGroups {
    groups: Vec<Arc<Group>>,
    owners: HashMap<LocalDefId, (usize, Role)>,
    aliases: HashMap<String, LocalDefId>,
}

impl CloneGroups {
    /// Allocate every declaration of each checked signature before exposing any of them to rustc queries.
    pub(super) fn declare(
        tcx: TyCtxt<'_>,
        module: LocalDefId,
        disambiguator: &mut PerParentDisambiguatorState,
        plan: &Plan,
    ) -> Result<Self, String> {
        let signatures = signatures(plan);
        let mut groups = Self::default();
        if signatures.is_empty() {
            return Ok(groups);
        }
        let clone = tcx
            .lang_items()
            .clone_trait()
            .ok_or("rustc has no Clone language item")?;
        let clone_method = crate::callees::clone_method(tcx).map_err(|error| error.to_string())?;
        let span = tcx.def_span(module);
        for signature in signatures {
            let alias = alias_name(&signature);
            if signature.is_empty() || !signature.iter().all(closed_carrier) {
                return Err(format!(
                    "late callable ABI `{alias}` requires a closed native signature"
                ));
            }
            let module = define(tcx, span, module, disambiguator, Some(&alias), DefKind::Mod, true);
            let group = Group::declare(tcx, span, module, signature, alias, clone, clone_method);
            let index = groups.groups.len();
            groups.aliases.insert(group.alias_name.clone(), group.alias);
            groups
                .owners
                .extend(group.owners().map(|(def, role)| (def, (index, role))));
            groups.groups.push(Arc::new(group));
        }
        Ok(groups)
    }

    /// Return the exact generated owner without holding the registry borrow during nested rustc queries.
    pub(super) fn owner(&self, def: LocalDefId) -> Option<(Arc<Group>, Role)> {
        let &(index, role) = self.owners.get(&def)?;
        Some((Arc::clone(&self.groups[index]), role))
    }

    /// Resolve the object alias selected by the checked callable signature.
    pub(super) fn alias(&self, name: &str) -> Option<LocalDefId> {
        self.aliases.get(name).copied()
    }

    /// Iterate only the direct children of the reserved module.
    pub(super) fn items(&self) -> impl Iterator<Item = LocalDefId> + '_ {
        self.groups.iter().map(|group| group.module)
    }

    /// Add both implementations to the local coherence map in declaration order.
    pub(super) fn trait_impls(&self) -> impl Iterator<Item = (DefId, LocalDefId)> + '_ {
        self.groups.iter().flat_map(|group| {
            [
                (group.trait_id.to_def_id(), group.environment_impl),
                (group.clone, group.box_impl),
            ]
        })
    }
}

/// Make generated implementations visible to rustc's trait selection and coherence queries.
pub(super) fn local_trait_impls(tcx: TyCtxt<'_>, trait_id: DefId) -> &[LocalDefId] {
    let stock = (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.local_trait_impls)(tcx, trait_id);
    let late = super::late_hir::clone_trait_impls_for(trait_id);
    if late.is_empty() {
        return stock;
    }
    tcx.arena.alloc_from_iter(stock.iter().copied().chain(late))
}

/// The resolver's all-trait enumeration contains authored impls. Schedule the late traits through rustc's
/// coherence query as soon as its normal type well-formedness check has completed.
pub(super) fn analysis(tcx: TyCtxt<'_>, (): ()) {
    let traits = super::late_hir::clone_traits();
    if !traits.is_empty() && tcx.ensure_result().check_type_wf(()).is_ok() {
        for trait_id in traits {
            let _ = tcx.ensure_result().coherent_trait(trait_id);
        }
    }
    (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.analysis)(tcx, ());
}

impl Group {
    /// Give the four ABI items and their children the same ancestry on every edit with this signature.
    fn declare(
        tcx: TyCtxt<'_>,
        span: Span,
        module: LocalDefId,
        signature: Vec<PlanType>,
        alias_name: String,
        clone: DefId,
        clone_method: DefId,
    ) -> Self {
        let trait_name = trait_name(&signature);
        let mut module_defs = PerParentDisambiguatorState::new(module);
        let trait_id = define(
            tcx,
            span,
            module,
            &mut module_defs,
            Some(&trait_name),
            DefKind::Trait,
            true,
        );
        let alias = define(
            tcx,
            span,
            module,
            &mut module_defs,
            Some(&alias_name),
            DefKind::TyAlias,
            true,
        );
        let implementation = DefKind::Impl { of_trait: true };
        let environment_impl = define(tcx, span, module, &mut module_defs, None, implementation, false);
        let box_impl = define(tcx, span, module, &mut module_defs, None, implementation, false);
        let mut environment_defs = PerParentDisambiguatorState::new(environment_impl);
        let environment = define(
            tcx,
            span,
            environment_impl,
            &mut environment_defs,
            Some("F"),
            DefKind::TyParam,
            false,
        );
        let environment_method = define(
            tcx,
            span,
            environment_impl,
            &mut environment_defs,
            Some(CLONE_ENVIRONMENT),
            DefKind::AssocFn,
            true,
        );
        let trait_method = child(tcx, span, trait_id, CLONE_ENVIRONMENT, DefKind::AssocFn);
        let box_method = child(tcx, span, box_impl, "clone", DefKind::AssocFn);
        let receiver = |method| child(tcx, span, method, "'receiver", DefKind::LifetimeParam);
        Self {
            signature,
            alias_name,
            trait_name,
            module,
            trait_id,
            alias,
            environment_impl,
            box_impl,
            environment,
            trait_method,
            environment_method,
            box_method,
            clone,
            clone_method,
            trait_receiver: receiver(trait_method),
            environment_receiver: receiver(environment_method),
            box_receiver: receiver(box_method),
        }
    }

    /// Index the HIR owners. The generic parameter definitions are lowered with their respective owners.
    fn owners(&self) -> [(LocalDefId, Role); 8] {
        [
            (self.module, Role::Module),
            (self.trait_id, Role::Trait),
            (self.alias, Role::Alias),
            (self.environment_impl, Role::EnvironmentImpl),
            (self.box_impl, Role::BoxImpl),
            (self.trait_method, Role::TraitMethod),
            (self.environment_method, Role::EnvironmentMethod),
            (self.box_method, Role::BoxMethod),
        ]
    }

    /// Produce ordinary hashed HIR for an item or associated slot of the exact native clone group.
    pub(super) fn lower<'tcx>(&self, tcx: TyCtxt<'tcx>, def: LocalDefId, role: Role) -> hir::MaybeOwner<'tcx> {
        let hir = OwnerBuilder::new(tcx, hir::OwnerId { def_id: def }, tcx.def_span(def));
        let owner = GroupOwner { hir, group: self };
        match role {
            Role::Module => owner.module(),
            Role::Trait => owner.trait_owner(),
            Role::Alias => owner.alias(),
            Role::EnvironmentImpl => owner.implementation(false),
            Role::BoxImpl => owner.implementation(true),
            Role::TraitMethod => owner.method(None, self.trait_receiver),
            Role::EnvironmentMethod => owner.method(Some(false), self.environment_receiver),
            Role::BoxMethod => owner.method(Some(true), self.box_receiver),
        }
    }
}

/// Reserve one definition, feeding the visibility rustc would otherwise read from resolution.
fn define(
    tcx: TyCtxt<'_>,
    span: Span,
    parent: LocalDefId,
    disambiguator: &mut PerParentDisambiguatorState,
    name: Option<&str>,
    kind: DefKind,
    public: bool,
) -> LocalDefId {
    let feed = tcx
        .at(span)
        .create_def(parent, name.map(Symbol::intern), kind, None, disambiguator);
    feed.visibility(if public {
        Visibility::Public
    } else {
        Visibility::Restricted(parent.to_def_id())
    });
    feed.def_id()
}

/// Declare the single named child of a method or item.
fn child(tcx: TyCtxt<'_>, span: Span, parent: LocalDefId, name: &str, kind: DefKind) -> LocalDefId {
    define(
        tcx,
        span,
        parent,
        &mut PerParentDisambiguatorState::new(parent),
        Some(name),
        kind,
        kind == DefKind::AssocFn,
    )
}

/// HIR of one member of the clone group, with local node IDs owned by that member.
struct GroupOwner<'group, 'tcx> {
    hir: OwnerBuilder<'tcx>,
    group: &'group Group,
}

impl<'tcx> GroupOwner<'_, 'tcx> {
    /// Keep the anonymous Rust impls in a namespace identified by the exact signature.
    fn module(self) -> hir::MaybeOwner<'tcx> {
        let children = [
            self.group.trait_id,
            self.group.alias,
            self.group.environment_impl,
            self.group.box_impl,
        ];
        let tcx = self.hir.tcx;
        let span = self.hir.span;
        let module = tcx.arena.alloc(hir::Mod {
            spans: hir::ModSpans {
                inner_span: span,
                inject_use_span: span,
            },
            item_ids: tcx.arena.alloc_from_iter(children.map(|def_id| hir::ItemId {
                owner_id: hir::OwnerId { def_id },
            })),
        });
        let name = self.ident(&self.group.alias_name);
        self.item(hir::ItemKind::Mod(name, module), &children)
    }

    /// Emit the object-safe clone slot and the checked Fn supertrait.
    fn trait_owner(mut self) -> hir::MaybeOwner<'tcx> {
        let member = self.group.trait_method;
        let tcx = self.hir.tcx;
        let span = self.hir.span;
        let bound = self.fn_bound(hir::ItemLocalId::ZERO);
        let kind = hir::ItemKind::Trait {
            impl_restriction: tcx.arena.alloc(hir::ImplRestriction {
                kind: hir::RestrictionKind::Unrestricted,
                span,
            }),
            constness: hir::Constness::NotConst,
            is_auto: hir::IsAuto::No,
            safety: hir::Safety::Safe,
            ident: self.ident(&self.group.trait_name),
            generics: hir::Generics::empty(),
            bounds: tcx.arena.alloc_from_iter([bound]),
            items: tcx.arena.alloc_from_iter([hir::TraitItemId {
                owner_id: hir::OwnerId { def_id: member },
            }]),
        };
        self.item(kind, &[member])
    }

    /// Name the dyn trait with its normal owned object lifetime.
    fn alias(mut self) -> hir::MaybeOwner<'tcx> {
        let root = self.hir.reserve(hir::ItemLocalId::ZERO);
        let reference = self.trait_ref(
            root.local_id,
            &self.group.trait_name,
            self.group.trait_id.to_def_id(),
            None,
        );
        let bound = self.poly_trait_ref(reference);
        let lifetime = self.lifetime(
            root.local_id,
            kw::UnderscoreLifetime,
            hir::LifetimeKind::ImplicitObjectLifetimeDefault,
            hir::LifetimeSource::Other,
            hir::LifetimeSyntax::Implicit,
        );
        let tcx = self.hir.tcx;
        let bounds = tcx.arena.alloc_from_iter([bound]);
        let object = self.type_node(
            root,
            hir::TyKind::TraitObject(bounds, TaggedRef::new(lifetime, rustc_ast::TraitObjectSyntax::Dyn)),
        );
        let name = self.ident(&self.group.alias_name);
        self.item(hir::ItemKind::TyAlias(name, hir::Generics::empty(), object), &[])
    }

    /// Emit either the blanket environment implementation or Clone for the boxed object.
    fn implementation(mut self, boxed: bool) -> hir::MaybeOwner<'tcx> {
        let root = hir::ItemLocalId::ZERO;
        let (generics, self_ty, trait_ref, member) = if boxed {
            (
                hir::Generics::empty(),
                self.boxed_type(root),
                self.trait_ref(root, RUST_CLONE_SYMBOL, self.group.clone, None),
                self.group.box_method,
            )
        } else {
            (
                self.environment_generics(),
                self.environment_type(root),
                self.trait_ref(root, &self.group.trait_name, self.group.trait_id.to_def_id(), None),
                self.group.environment_method,
            )
        };
        let tcx = self.hir.tcx;
        let kind = hir::ItemKind::Impl(hir::Impl {
            generics,
            self_ty,
            constness: hir::Constness::NotConst,
            of_trait: Some(tcx.arena.alloc(hir::TraitImplHeader {
                safety: hir::Safety::Safe,
                polarity: hir::ImplPolarity::Positive,
                defaultness: hir::Defaultness::Final,
                defaultness_span: None,
                trait_ref,
            })),
            items: tcx.arena.alloc_from_iter([hir::ImplItemId {
                owner_id: hir::OwnerId { def_id: member },
            }]),
        });
        self.item(kind, &[member])
    }

    /// Lay out the obligation `F: Fn(A, ...) -> R + Clone + 'static` in the blanket implementation.
    fn environment_generics(&mut self) -> &'tcx hir::Generics<'tcx> {
        let tcx = self.hir.tcx;
        let span = self.hir.span;
        let param = self.parameter(
            self.group.environment,
            "F",
            hir::GenericParamKind::Type {
                default: None,
                synthetic: false,
            },
        );
        let hir_id = self.hir.reserve(hir::ItemLocalId::ZERO);
        let callable = self.fn_bound(hir_id.local_id);
        let clone = self.trait_ref(hir_id.local_id, RUST_CLONE_SYMBOL, self.group.clone, None);
        let clone = hir::GenericBound::Trait(self.poly_trait_ref(clone));
        let lifetime = self.lifetime(
            hir_id.local_id,
            kw::StaticLifetime,
            hir::LifetimeKind::Static,
            hir::LifetimeSource::OutlivesBound,
            hir::LifetimeSyntax::ExplicitBound,
        );
        let bounded_ty = self.environment_type(hir_id.local_id);
        let predicates = tcx.arena.alloc_from_iter([hir::WherePredicate {
            hir_id,
            span,
            kind: tcx
                .arena
                .alloc(hir::WherePredicateKind::BoundPredicate(hir::WhereBoundPredicate {
                    origin: hir::PredicateOrigin::GenericParam,
                    bound_generic_params: &[],
                    bounded_ty,
                    bounds: tcx
                        .arena
                        .alloc_from_iter([callable, clone, hir::GenericBound::Outlives(lifetime)]),
                })),
        }]);
        self.hir.nodes[hir_id.local_id].node = hir::Node::WherePredicate(&predicates[0]);
        tcx.arena.alloc(hir::Generics {
            params: param,
            predicates,
            ..*hir::Generics::empty()
        })
    }

    /// Project the standard parenthesized Fn ABI from the same checked signature as the ordinary AST route.
    fn fn_bound(&mut self, parent: hir::ItemLocalId) -> hir::GenericBound<'tcx> {
        let tcx = self.hir.tcx;
        let span = self.hir.span;
        let function = tcx
            .lang_items()
            .fn_trait()
            .unwrap_or_else(|| tcx.dcx().fatal("rustc has no Fn language item"));
        let Some((result, inputs)) = self.group.signature.split_last() else {
            tcx.dcx().fatal("late closure group has no result type");
        };
        let tuple = self.hir.reserve(parent);
        let inputs = tcx
            .arena
            .alloc_from_iter(inputs.iter().map(|input| self.hir.ty(input, tuple.local_id)));
        for input in inputs.iter() {
            self.hir.nodes[input.hir_id.local_id].node = hir::Node::Ty(input);
        }
        let tuple = self.type_node(tuple, hir::TyKind::Tup(inputs));
        let constraint = self.hir.reserve(parent);
        let result = tcx.arena.alloc(self.hir.ty(result, constraint.local_id));
        self.hir.nodes[result.hir_id.local_id].node = hir::Node::Ty(result);
        let constraints = tcx.arena.alloc_from_iter([hir::AssocItemConstraint {
            hir_id: constraint,
            ident: Ident::new(sym::Output, span),
            gen_args: hir::GenericArgs::NONE,
            kind: hir::AssocItemConstraintKind::Equality {
                term: hir::Term::Ty(result),
            },
            span,
        }]);
        self.hir.nodes[constraint.local_id].node = hir::Node::AssocItemConstraint(&constraints[0]);
        let args = self.arguments(tuple, constraints, hir::GenericArgsParentheses::ParenSugar);
        let reference = self.trait_ref(parent, "Fn", function, Some(args));
        hir::GenericBound::Trait(self.poly_trait_ref(reference))
    }

    /// Produce a resolved trait bound with the default positive, non-const contract.
    fn poly_trait_ref(&self, trait_ref: hir::TraitRef<'tcx>) -> hir::PolyTraitRef<'tcx> {
        hir::PolyTraitRef {
            bound_generic_params: &[],
            modifiers: hir::TraitBoundModifiers::NONE,
            trait_ref,
            span: self.hir.span,
        }
    }

    /// Bind one HIR trait reference and its argument path to the exact resolved trait.
    fn trait_ref(
        &mut self,
        parent: hir::ItemLocalId,
        name: &str,
        def: DefId,
        args: Option<&'tcx hir::GenericArgs<'tcx>>,
    ) -> hir::TraitRef<'tcx> {
        let hir_ref_id = self.hir.reserve(parent);
        let path = self
            .hir
            .generic_path(hir_ref_id.local_id, name, Res::Def(DefKind::Trait, def), false, args);
        let reference = hir::TraitRef { path, hir_ref_id };
        let stored = self.hir.tcx.arena.alloc(reference);
        self.hir.nodes[hir_ref_id.local_id].node = hir::Node::TraitRef(stored);
        reference
    }

    /// Publish this member as an ordinary HIR item and retain parenting for associated owners.
    fn item(mut self, kind: hir::ItemKind<'tcx>, children: &[LocalDefId]) -> hir::MaybeOwner<'tcx> {
        let item = self.hir.tcx.arena.alloc(hir::Item {
            kind,
            owner_id: self.hir.owner,
            span: self.hir.span,
            vis_span: self.hir.span.shrink_to_lo(),
            eii: false,
        });
        self.hir.nodes[hir::ItemLocalId::ZERO].node = hir::Node::Item(item);
        let parenting = children.iter().map(|&child| (child, hir::ItemLocalId::ZERO)).collect();
        self.hir.finish_item(parenting, Default::default())
    }

    /// Return the generic environment carrier in the blanket impl by its type parameter identity.
    fn environment_type(&mut self, parent: hir::ItemLocalId) -> &'tcx hir::Ty<'tcx> {
        self.path_type(
            parent,
            "F",
            Res::Def(DefKind::TyParam, self.group.environment.to_def_id()),
        )
    }

    /// Give the ABI method and boxed Clone impl the same fully specified Box<Object> carrier.
    fn boxed_type(&mut self, parent: hir::ItemLocalId) -> &'tcx hir::Ty<'tcx> {
        let tcx = self.hir.tcx;
        let boxed = tcx
            .lang_items()
            .owned_box()
            .unwrap_or_else(|| tcx.dcx().fatal("rustc has no Box language item"));
        let hir_id = self.hir.reserve(parent);
        let alias = self.path_type(
            hir_id.local_id,
            &self.group.alias_name,
            Res::Def(DefKind::TyAlias, self.group.alias.to_def_id()),
        );
        let args = self.arguments(alias, &[], hir::GenericArgsParentheses::No);
        let path = self.hir.generic_path(
            hir_id.local_id,
            "Box",
            Res::Def(DefKind::Struct, boxed),
            false,
            Some(args),
        );
        self.type_node(hir_id, hir::TyKind::Path(hir::QPath::Resolved(None, path)))
    }

    /// Attach one type argument and any associated constraints without asking the source resolver to run again.
    fn arguments(
        &self,
        argument: &'tcx hir::Ty<'tcx>,
        constraints: &'tcx [hir::AssocItemConstraint<'tcx>],
        parenthesized: hir::GenericArgsParentheses,
    ) -> &'tcx hir::GenericArgs<'tcx> {
        let tcx = self.hir.tcx;
        let argument = argument
            .try_as_ambig_ty()
            .unwrap_or_else(|| tcx.dcx().fatal("inferred late callable type argument"));
        tcx.arena.alloc(hir::GenericArgs {
            args: tcx.arena.alloc_from_iter([hir::GenericArg::Type(argument)]),
            constraints,
            parenthesized,
            span_ext: self.hir.span,
        })
    }

    /// Produce a resolved named type under its owner.
    fn path_type(&mut self, parent: hir::ItemLocalId, name: &str, res: Res) -> &'tcx hir::Ty<'tcx> {
        let hir_id = self.hir.reserve(parent);
        let path = self.hir.path(hir_id.local_id, name, res, false);
        self.type_node(hir_id, hir::TyKind::Path(hir::QPath::Resolved(None, path)))
    }

    /// Install a type node into its reserved owner slot.
    fn type_node(&mut self, hir_id: hir::HirId, kind: hir::TyKind<'tcx>) -> &'tcx hir::Ty<'tcx> {
        let ty = self.hir.tcx.arena.alloc(hir::Ty {
            hir_id,
            kind,
            span: self.hir.span,
        });
        self.hir.nodes[hir_id.local_id].node = hir::Node::Ty(ty);
        ty
    }

    /// Create a lifetime node for a generated type or predicate.
    fn lifetime(
        &mut self,
        parent: hir::ItemLocalId,
        name: Symbol,
        kind: hir::LifetimeKind,
        source: hir::LifetimeSource,
        syntax: hir::LifetimeSyntax,
    ) -> &'tcx hir::Lifetime {
        let hir_id = self.hir.reserve(parent);
        let lifetime = self.hir.tcx.arena.alloc(hir::Lifetime {
            hir_id,
            ident: Ident::new(name, self.hir.span),
            kind,
            source,
            syntax,
        });
        self.hir.nodes[hir_id.local_id].node = hir::Node::Lifetime(lifetime);
        lifetime
    }

    /// Bind a generated type or lifetime parameter inside its HIR owner's ordinary node index.
    fn parameter(
        &mut self,
        def_id: LocalDefId,
        name: &str,
        kind: hir::GenericParamKind<'tcx>,
    ) -> &'tcx [hir::GenericParam<'tcx>] {
        let hir_id = self.hir.reserve(hir::ItemLocalId::ZERO);
        let parameter = self.hir.tcx.arena.alloc_from_iter([hir::GenericParam {
            hir_id,
            def_id,
            name: hir::ParamName::Plain(self.ident(name)),
            span: self.hir.span,
            pure_wrt_drop: false,
            kind,
            colon_span: None,
            source: hir::GenericParamSource::Generics,
        }]);
        self.hir.nodes[hir_id.local_id].node = hir::Node::GenericParam(&parameter[0]);
        self.hir.children.insert(def_id, hir::MaybeOwner::NonOwner(hir_id));
        parameter
    }

    /// Give a generated identifier its owner's source span for ordinary rustc diagnostics.
    fn ident(&self, name: &str) -> Ident {
        Ident::from_str_and_span(name, self.hir.span)
    }
}

impl<'tcx> GroupOwner<'_, 'tcx> {
    /// Lower the object-safe receiver and either its required slot or the regular Rust implementation body.
    fn method(mut self, implementation: Option<bool>, receiver: LocalDefId) -> hir::MaybeOwner<'tcx> {
        let group = self.group;
        let tcx = self.hir.tcx;
        let span = self.hir.span;
        let ident = self.ident(if implementation == Some(true) {
            "clone"
        } else {
            CLONE_ENVIRONMENT
        });
        let owner_id = self.hir.owner;
        let (generics, sig) = self.method_signature(receiver, implementation);
        let node = if let Some(boxed) = implementation {
            let params = self.receiver_parameter();
            let binding = params[0].pat.hir_id;
            let value = self.clone_body(binding, boxed);
            let body = tcx.arena.alloc(hir::Body { params, value });
            self.hir.bodies.insert(value.hir_id.local_id, body);
            let trait_item = if boxed {
                group.clone_method
            } else {
                group.trait_method.to_def_id()
            };
            hir::Node::ImplItem(tcx.arena.alloc(hir::ImplItem {
                ident,
                owner_id,
                span,
                generics,
                kind: hir::ImplItemKind::Fn(sig, body.id()),
                impl_kind: hir::ImplItemImplKind::Trait {
                    defaultness: hir::Defaultness::Final,
                    trait_item_def_id: Ok(trait_item),
                },
            }))
        } else {
            let args = tcx.arena.alloc_from_iter([Some(Ident::new(kw::SelfLower, span))]);
            hir::Node::TraitItem(tcx.arena.alloc(hir::TraitItem {
                ident,
                owner_id,
                span,
                generics,
                defaultness: hir::Defaultness::Final,
                kind: hir::TraitItemKind::Fn(sig, hir::TraitFn::Required(args)),
            }))
        };
        self.hir.nodes[hir::ItemLocalId::ZERO].node = node;
        self.hir.finish_item(Default::default(), Default::default())
    }

    /// The generated methods all return Box<Object> and take the independently bound shared receiver.
    fn method_signature(
        &mut self,
        receiver: LocalDefId,
        implementation: Option<bool>,
    ) -> (&'tcx hir::Generics<'tcx>, hir::FnSig<'tcx>) {
        let tcx = self.hir.tcx;
        let span = self.hir.span;
        let root = hir::ItemLocalId::ZERO;
        let params = self.parameter(
            receiver,
            "'receiver",
            hir::GenericParamKind::Lifetime {
                kind: hir::LifetimeParamKind::Explicit,
            },
        );
        let generics = tcx.arena.alloc(hir::Generics {
            params,
            ..*hir::Generics::empty()
        });
        let input = self.hir.reserve(root);
        let lifetime = self.lifetime(
            input.local_id,
            Symbol::intern("'receiver"),
            hir::LifetimeKind::Param(receiver),
            hir::LifetimeSource::Reference,
            hir::LifetimeSyntax::ExplicitBound,
        );
        let res = match implementation {
            Some(boxed) => Res::SelfTyAlias {
                alias_to: if boxed {
                    self.group.box_impl
                } else {
                    self.group.environment_impl
                }
                .to_def_id(),
                is_trait_impl: true,
            },
            None => Res::SelfTyParam {
                trait_: self.group.trait_id.to_def_id(),
            },
        };
        let ty = self.path_type(input.local_id, "Self", res);
        let inputs = tcx.arena.alloc_from_iter([hir::Ty {
            hir_id: input,
            span,
            kind: hir::TyKind::Ref(
                lifetime,
                hir::MutTy {
                    ty,
                    mutbl: hir::Mutability::Not,
                },
            ),
        }]);
        self.hir.nodes[input.local_id].node = hir::Node::Ty(&inputs[0]);
        let output = self.boxed_type(root);
        let decl = tcx.arena.alloc(hir::FnDecl {
            inputs,
            output: hir::FnRetTy::Return(output),
            fn_decl_kind: hir::FnDeclFlags::default().set_implicit_self(hir::ImplicitSelfKind::RefImm),
        });
        let header = hir::FnHeader {
            safety: hir::HeaderSafety::Normal(hir::Safety::Safe),
            constness: hir::Constness::NotConst,
            asyncness: hir::IsAsync::NotAsync,
            abi: rustc_abi::ExternAbi::Rust,
        };
        (generics, hir::FnSig { header, decl, span })
    }

    /// Bind self in one generated method body, using the same node for its local reads.
    fn receiver_parameter(&mut self) -> &'tcx [hir::Param<'tcx>] {
        let tcx = self.hir.tcx;
        let span = self.hir.span;
        let param = self.hir.reserve(hir::ItemLocalId::ZERO);
        let pattern = self.hir.reserve(param.local_id);
        let pat = tcx.arena.alloc(hir::Pat {
            hir_id: pattern,
            span,
            default_binding_modes: true,
            kind: hir::PatKind::Binding(hir::BindingMode::NONE, pattern, Ident::new(kw::SelfLower, span), None),
        });
        let params = tcx.arena.alloc_from_iter([hir::Param {
            hir_id: param,
            pat,
            ty_span: span,
            span,
        }]);
        self.hir.nodes[pattern.local_id].node = hir::Node::Pat(pat);
        self.hir.nodes[param.local_id].node = hir::Node::Param(&params[0]);
        params
    }

    /// The blanket impl boxes a concrete clone. The boxed impl dispatches through the trait slot on its pointee.
    fn clone_body(&mut self, binding: hir::HirId, boxed: bool) -> &'tcx hir::Expr<'tcx> {
        let call = self.hir.reserve(hir::ItemLocalId::ZERO);
        if boxed {
            let argument = self.hir.reserve(call.local_id);
            let outer = self.hir.reserve(argument.local_id);
            let inner = self.hir.reserve(outer.local_id);
            let value = self.read_receiver(inner.local_id, binding);
            let place = expression(&mut self.hir, inner, hir::ExprKind::Unary(hir::UnOp::Deref, value));
            let place = expression(&mut self.hir, outer, hir::ExprKind::Unary(hir::UnOp::Deref, place));
            let borrowed = expression(
                &mut self.hir,
                argument,
                hir::ExprKind::AddrOf(rustc_ast::BorrowKind::Ref, hir::Mutability::Not, place),
            );
            let callee = self.associated_function(
                call.local_id,
                &self.group.trait_name,
                self.group.trait_id.to_def_id(),
                CLONE_ENVIRONMENT,
                self.group.trait_method.to_def_id(),
            );
            return self.call(call, callee, borrowed);
        }
        let boxing = box_new(&mut self.hir, call.local_id);
        let clone = self.hir.reserve(call.local_id);
        let value = self.read_receiver(clone.local_id, binding);
        let callee = self.associated_function(
            clone.local_id,
            RUST_CLONE_SYMBOL,
            self.group.clone,
            "clone",
            self.group.clone_method,
        );
        let cloned = self.call(clone, callee, value);
        self.call(call, boxing, cloned)
    }

    /// Read the shared method receiver with its actual local binding.
    fn read_receiver(&mut self, parent: hir::ItemLocalId, binding: hir::HirId) -> &'tcx hir::Expr<'tcx> {
        let local = self.hir.reserve(parent);
        let path = self.hir.path(local.local_id, "self", Res::Local(binding), true);
        expression(
            &mut self.hir,
            local,
            hir::ExprKind::Path(hir::QPath::Resolved(None, path)),
        )
    }

    /// Build a resolved Trait::method path with ordinary inference of the receiver's type.
    fn associated_function(
        &mut self,
        parent: hir::ItemLocalId,
        trait_name: &str,
        trait_id: DefId,
        name: &str,
        method: DefId,
    ) -> &'tcx hir::Expr<'tcx> {
        let tcx = self.hir.tcx;
        let span = self.hir.span;
        let id = self.hir.reserve(parent);
        let res = Res::Def(DefKind::AssocFn, method);
        let trait_segment = self.hir.reserve(id.local_id);
        let method_segment = self.hir.reserve(id.local_id);
        let segments = tcx.arena.alloc_from_iter([
            hir::PathSegment {
                ident: self.ident(trait_name),
                hir_id: trait_segment,
                res: Res::Def(DefKind::Trait, trait_id),
                args: None,
                infer_args: true,
                delegation_child_segment: false,
            },
            hir::PathSegment {
                ident: self.ident(name),
                hir_id: method_segment,
                res,
                args: None,
                infer_args: true,
                delegation_child_segment: false,
            },
        ]);
        self.hir.nodes[trait_segment.local_id].node = hir::Node::PathSegment(&segments[0]);
        self.hir.nodes[method_segment.local_id].node = hir::Node::PathSegment(&segments[1]);
        let path = tcx.arena.alloc(hir::Path { span, res, segments });
        expression(&mut self.hir, id, hir::ExprKind::Path(hir::QPath::Resolved(None, path)))
    }

    /// Invoke the function with one argument, keeping the argument slice and node table on the same HIR node.
    fn call(
        &mut self,
        id: hir::HirId,
        callee: &'tcx hir::Expr<'tcx>,
        operand: &'tcx hir::Expr<'tcx>,
    ) -> &'tcx hir::Expr<'tcx> {
        let args = self.hir.tcx.arena.alloc_from_iter([*operand]);
        self.hir.nodes[operand.hir_id.local_id].node = hir::Node::Expr(&args[0]);
        expression(&mut self.hir, id, hir::ExprKind::Call(callee, args))
    }
}
