//! Rust item, type, alias, signature, trait bound, trait implementation, trait and module descriptions.

use std::cell::RefCell;
use std::rc::Rc;

use rustc_middle::ty::fast_reject::{SimplifiedType, TreatParams, simplify_type};

use super::{
    DefId, DefKind, HashMap, HashSet, RustAssociatedTypeBinding, RustFieldInfo, RustFunctionSig, RustImplementedTrait,
    RustItemKind, RustItemMetadata, RustMacroForm, RustMacroInfo, RustMethodSig, RustModuleChild, RustModuleChildKind,
    RustModuleInfo, RustParam, RustPayloadCarrier, RustTraitAssoc, RustTraitBound, RustTraitInfo, RustTypeInfo,
    RustTypeMetadataCompleteness, RustTypeShape, RustVariantInfo, RustVisibility, Ty, TyCtxt, TypeFoldable, TypeFolder,
    display, macro_forms, printed, resolve, sym, ty, visible_path,
};
use incan_lang::interop::metadata::{
    RustImplPredicateEvidence, RustImplTemplate, RustNativePredicate, RustNativePredicateRequirement, RustSizeEvidence,
};
use rustc_infer::infer::TyCtxtInferExt;
use rustc_middle::traits::ObligationCause;
use rustc_middle::ty::TypeVisitableExt;
use rustc_trait_selection::traits::{ObligationCtxt, query::evaluate_obligation::InferCtxtExt};

thread_local! {
    static IMPL_TEMPLATES: RefCell<ImplTemplates> = RefCell::new(ImplTemplates::default());
}

/// The checked template and the definitions its signature contributes to each reader's reachability walk.
struct ImplTemplate {
    value: RustImplementedTrait,
    dependencies: HashSet<DefId>,
}

/// Session-owned projections, shared native receiver buckets and each owner shape's ordered candidates, released
/// together after extraction.
#[derive(Default)]
struct ImplTemplates {
    templates: HashMap<DefId, ImplTemplate>,
    candidates: HashMap<Option<SimplifiedType>, Rc<[DefId]>>,
    ordered: HashMap<Option<SimplifiedType>, Rc<[DefId]>>,
    reused: usize,
}

/// Scope template reuse to the rustc session and public naming projection that produced it.
pub(super) struct ImplTemplateScope(ImplTemplates);

impl ImplTemplateScope {
    /// Start a fresh memo before any owners or traits request candidate implementations.
    pub(super) fn enter() -> Self {
        Self(IMPL_TEMPLATES.with_borrow_mut(std::mem::take))
    }
}

impl Drop for ImplTemplateScope {
    /// Release the templates with their native identities, restoring any enclosing extraction.
    fn drop(&mut self) {
        let completed = IMPL_TEMPLATES.with(|active| active.replace(std::mem::take(&mut self.0)));
        tracing::debug!(
            target: "incan::invocation",
            projected_templates = completed.templates.len(),
            reused_templates = completed.reused,
            "Rust extraction implementation templates",
        );
    }
}

/// Fold signature constants under their declaring item's environment without normalizing aliases or opaque types.
/// Concrete array lengths must cross the metadata boundary as values; unresolved generic constants stay explicit.
pub(super) struct SignatureConstants<'tcx> {
    tcx: TyCtxt<'tcx>,
    item: DefId,
    environment: Option<ty::TypingEnv<'tcx>>,
}

impl<'tcx> TypeFolder<TyCtxt<'tcx>> for SignatureConstants<'tcx> {
    /// Supply the same native session that owns the signature and its constant expressions.
    fn cx(&self) -> TyCtxt<'tcx> {
        self.tcx
    }

    /// Evaluate a constant when its declaration environment proves it, preserving unsupported generic expressions.
    fn fold_const(&mut self, value: ty::Const<'tcx>) -> ty::Const<'tcx> {
        if matches!(value.kind(), ty::ConstKind::Value(_)) {
            return value;
        }
        let environment = *self
            .environment
            .get_or_insert_with(|| ty::TypingEnv::non_body_analysis(self.tcx, self.item));
        self.tcx
            .try_normalize_erasing_regions(environment, ty::Unnormalized::new_wip(value))
            .unwrap_or(value)
    }
}

/// Render a native input or output with evaluated constants while retaining the written type and borrow structure.
pub(super) fn signature_display<'tcx>(tcx: TyCtxt<'tcx>, item: DefId, value: Ty<'tcx>) -> String {
    let value = value.fold_with(&mut SignatureConstants {
        tcx,
        item,
        environment: None,
    });
    display(tcx, value)
}

/// One item's metadata; the nominal types its signatures name join `named`.
pub(super) fn describe(tcx: TyCtxt<'_>, def: DefId, path: &str, named: &mut HashSet<DefId>) -> RustItemMetadata {
    let kind = match super::crate_discovery::native_item_kind(tcx, def) {
        DefKind::Struct | DefKind::Enum | DefKind::Union => RustItemKind::Type(type_info(tcx, def, named)),
        DefKind::TyAlias => RustItemKind::Type(alias_info(tcx, def, named)),
        DefKind::Fn | DefKind::AssocFn | DefKind::Ctor(_, rustc_hir::def::CtorKind::Fn) => {
            RustItemKind::Function(signature(tcx, def, named))
        }
        DefKind::Const { .. }
        | DefKind::AssocConst { .. }
        | DefKind::Static { .. }
        | DefKind::Ctor(_, rustc_hir::def::CtorKind::Const) => RustItemKind::Constant {
            type_display: display(tcx, tcx.type_of(def).instantiate_identity().skip_normalization()),
        },
        DefKind::Trait => {
            let mut info = trait_info(tcx, def, named);
            if resolve(tcx, path, true).is_some() {
                info.derive_macro = Some(RustMacroInfo::with_forms(vec![RustMacroForm::Derive]));
            }
            RustItemKind::Trait(info)
        }
        DefKind::Macro(kinds) if !macro_forms(kinds).is_empty() => {
            RustItemKind::Macro(RustMacroInfo::with_forms(macro_forms(kinds)))
        }
        DefKind::Mod => RustItemKind::Module(module_info(tcx, def)),
        other => RustItemKind::Unsupported {
            description: format!("{other:?}"),
        },
    };
    let definition = visible_path(tcx, def);
    RustItemMetadata {
        canonical_path: path.to_owned(),
        definition_path: (definition != path).then_some(definition),
        visibility: if matches!(&kind, RustItemKind::Type(_) | RustItemKind::Trait(_))
            && resolve(tcx, path, false) != Some(def)
        {
            RustVisibility::Restricted
        } else {
            RustVisibility::Public
        },
        kind,
    }
}

/// A struct, enum or union: type parameters and defaults, inherent methods with native impl binders and self types,
/// native fields and variants. Private slots retain storage and order but grant no source access. Construction
/// separately requires an exhaustive struct with all fields public. Method binders remain distinct from the owner's
/// parameters.
pub(super) fn type_info(tcx: TyCtxt<'_>, def: DefId, named: &mut HashSet<DefId>) -> RustTypeInfo {
    let mut info = layout_type_info(tcx, def, named);
    info.methods = inherent_methods(tcx, &crate::callees::owner_inherent_impls(tcx, def), named);
    info.implemented_traits = trait_impls(tcx, tcx.type_of(def).instantiate_identity().skip_normalization(), named);
    info
}

/// Retain the binders and layout of an ADT, independently from its callable API.
pub(super) fn layout_type_info(tcx: TyCtxt<'_>, def: DefId, named: &mut HashSet<DefId>) -> RustTypeInfo {
    let (type_params, type_param_defaults) = type_parameters(tcx, def);
    let adt = tcx.adt_def(def);
    let target = tcx.type_of(def).instantiate_identity().skip_normalization();
    let fields = if adt.is_struct() {
        adt.all_fields()
            .map(|field| {
                let ty = tcx.type_of(field.did).instantiate_identity().skip_normalization();
                if field.vis.is_public() {
                    note_named(ty, named);
                }
                RustFieldInfo {
                    name: field.name.to_string(),
                    type_display: display(tcx, ty),
                    type_shape: type_shape(tcx, ty),
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    let variants = if adt.is_enum() {
        adt.variants()
            .iter()
            .map(|variant| {
                let mut fields = Vec::new();
                let mut field_type_displays = Vec::new();
                let mut field_carriers = Vec::new();
                for field in &variant.fields {
                    let ty = tcx.type_of(field.did).instantiate_identity().skip_normalization();
                    note_named(ty, named);
                    field_type_displays.push(display(tcx, ty));
                    let (shape, carrier) = match ty.kind() {
                        ty::Adt(owner, args) if owner.is_box() => {
                            (type_shape(tcx, args.type_at(0)), RustPayloadCarrier::Boxed)
                        }
                        _ => (type_shape(tcx, ty), RustPayloadCarrier::Direct),
                    };
                    fields.push(shape);
                    field_carriers.push(carrier);
                }
                RustVariantInfo {
                    name: variant.name.to_string(),
                    fields,
                    field_type_displays,
                    field_names: if variant.ctor_kind().is_none() {
                        variant.fields.iter().map(|field| field.name.to_string()).collect()
                    } else {
                        Vec::new()
                    },
                    field_carriers,
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    RustTypeInfo {
        metadata_completeness: layout_completeness(adt),
        native_sized: native_size(tcx, target, ty::SizedTraitKind::Sized, named),
        native_meta_sized: native_size(tcx, target, ty::SizedTraitKind::MetaSized, named),
        has_const_params: tcx
            .generics_of(def)
            .own_params
            .iter()
            .any(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Const { .. })),
        has_lifetime_params: has_lifetime_parameters(tcx, def),
        type_params,
        type_param_defaults,
        fields,
        variants,
        ..RustTypeInfo::default()
    }
}

/// Keep private slots as native layout facts while refusing source access and incomplete construction.
pub(super) fn layout_completeness(adt: ty::AdtDef<'_>) -> RustTypeMetadataCompleteness {
    if !adt.is_struct() {
        return RustTypeMetadataCompleteness::CompleteWithoutConstruction;
    }
    let private = adt
        .all_fields()
        .filter(|field| !field.vis.is_public())
        .map(|field| field.name.to_string())
        .collect::<Vec<_>>();
    if !private.is_empty() {
        return RustTypeMetadataCompleteness::CompleteWithPrivateFields(private);
    }
    if adt.non_enum_variant().is_field_list_non_exhaustive() {
        return RustTypeMetadataCompleteness::CompleteWithoutConstruction;
    }
    RustTypeMetadataCompleteness::Complete
}

/// Retain alias binders and candidate implementations on its actual target. An alias introduces no new native
/// owner; the checker expands it for selection while executable storage may keep the public alias identity.
pub(super) fn alias_info(tcx: TyCtxt<'_>, def: DefId, named: &mut HashSet<DefId>) -> RustTypeInfo {
    let target = tcx.type_of(def).instantiate_identity().skip_normalization();
    note_named(target, named);
    let (type_params, type_param_defaults) = type_parameters(tcx, def);
    RustTypeInfo {
        metadata_completeness: match target.kind() {
            ty::Adt(adt, _) => layout_completeness(*adt),
            _ => RustTypeMetadataCompleteness::CompleteWithoutConstruction,
        },
        native_sized: native_size(tcx, target, ty::SizedTraitKind::Sized, named),
        native_meta_sized: native_size(tcx, target, ty::SizedTraitKind::MetaSized, named),
        has_const_params: tcx
            .generics_of(def)
            .own_params
            .iter()
            .any(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Const { .. })),
        has_lifetime_params: has_lifetime_parameters(tcx, def),
        type_params,
        type_param_defaults,
        alias_target: Some(display(tcx, target)),
        methods: inherent_methods(tcx, &crate::callees::type_inherent_impls(tcx, target), named),
        implemented_traits: trait_impls(tcx, target, named),
        ..RustTypeInfo::default()
    }
}

/// Extract the same constituent rustc uses for a nominal layout, including constraints inside private fields.
/// For aliases and opaque types the exact closed obligation can instead be evaluated in this metadata session.
pub(super) fn native_size<'tcx>(
    tcx: TyCtxt<'tcx>,
    target: Ty<'tcx>,
    kind: ty::SizedTraitKind,
    named: &mut HashSet<DefId>,
) -> Option<RustSizeEvidence> {
    let target = if let ty::Adt(adt, arguments) = target.kind() {
        let Some(requirement) = adt.sizedness_constraint(tcx, kind) else {
            return Some(RustSizeEvidence::Known(true));
        };
        requirement.instantiate(tcx, arguments).skip_normalization()
    } else {
        target
    };
    if target.has_param() {
        note_named(target, named);
        return Some(RustSizeEvidence::Requires(display(tcx, target)));
    }
    let reference = ty::TraitRef::new(tcx, kind.require_lang_item(tcx), [target]);
    let (infcx, environment) = tcx
        .infer_ctxt()
        .build_with_typing_env(ty::TypingEnv::fully_monomorphized());
    let obligation = rustc_infer::traits::Obligation::new(tcx, ObligationCause::dummy(), environment, reference);
    if infcx.predicate_must_hold_considering_regions(&obligation) {
        Some(RustSizeEvidence::Known(true))
    } else {
        (!infcx.predicate_may_hold(&obligation)).then_some(RustSizeEvidence::Known(false))
    }
}

/// Retain lifetime presence before the extractor elides their labels from the source type-argument vocabulary.
pub(super) fn has_lifetime_parameters(tcx: TyCtxt<'_>, def: DefId) -> bool {
    tcx.generics_of(def)
        .own_params
        .iter()
        .any(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Lifetime))
}

/// Extract type binders and their declaration-order defaults identically for nominal owners and aliases.
pub(super) fn type_parameters(tcx: TyCtxt<'_>, def: DefId) -> (Vec<String>, Vec<Option<String>>) {
    let generics = tcx.generics_of(def);
    let parameters = generics
        .own_params
        .iter()
        .filter(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Type { .. }))
        .collect::<Vec<_>>();
    let type_param_defaults = parameters
        .iter()
        .map(|parameter| match parameter.kind {
            ty::GenericParamDefKind::Type { has_default: true, .. } => Some(display(
                tcx,
                tcx.type_of(parameter.def_id)
                    .instantiate_identity()
                    .skip_normalization(),
            )),
            _ => None,
        })
        .collect();
    (
        parameters.iter().map(|parameter| parameter.name.to_string()).collect(),
        type_param_defaults,
    )
}

/// Read public methods from metadata-selected impls, preserving impl binders and exact self types for candidate
/// checking.
pub(super) fn inherent_methods(
    tcx: TyCtxt<'_>,
    implementations: &[DefId],
    named: &mut HashSet<DefId>,
) -> Vec<RustMethodSig> {
    implementations
        .iter()
        .flat_map(|implementation| tcx.associated_item_def_ids(*implementation).iter().copied())
        .filter(|item| tcx.def_kind(*item) == DefKind::AssocFn && tcx.visibility(*item).is_public())
        .map(|item| RustMethodSig {
            name: tcx.item_name(item).to_string(),
            signature: signature(tcx, item, named),
            impl_type_params: tcx
                .generics_of(item)
                .parent
                .map(|parent| {
                    tcx.generics_of(parent)
                        .own_params
                        .iter()
                        .filter(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Type { .. }))
                        .map(|parameter| parameter.name.to_string())
                        .collect()
                })
                .unwrap_or_default(),
            impl_self_type: tcx
                .generics_of(item)
                .parent
                .map(|parent| display(tcx, tcx.type_of(parent).instantiate_identity().skip_normalization())),
        })
        .collect()
}

/// Project a metadata-selected field type into the checker's structural carrier without parsing its display.
/// Nominal paths and type parameters stay distinct; references retain the payload's semantic type for matching.
/// Sized primitives keep their native names; only Rust's i64 and f64 use the Incan scalar shapes.
pub(super) fn type_shape<'tcx>(tcx: TyCtxt<'tcx>, field: Ty<'tcx>) -> RustTypeShape {
    match field.kind() {
        ty::Never => RustTypeShape::Never,
        ty::Bool => RustTypeShape::Bool,
        ty::Int(ty::IntTy::I64) => RustTypeShape::Int,
        ty::Float(ty::FloatTy::F64) => RustTypeShape::Float,
        ty::Int(_) | ty::Uint(_) | ty::Float(_) => RustTypeShape::RustPath {
            path: display(tcx, field),
            args: Vec::new(),
        },
        ty::Str => RustTypeShape::Str,
        ty::Param(parameter) => RustTypeShape::TypeParam(parameter.name.to_string()),
        ty::Ref(_, inner, _) => RustTypeShape::Ref(Box::new(type_shape(tcx, *inner))),
        ty::Tuple(elements) if elements.is_empty() => RustTypeShape::Unit,
        ty::Tuple(elements) => RustTypeShape::Tuple(elements.iter().map(|element| type_shape(tcx, element)).collect()),
        ty::Slice(element) if *element == tcx.types.u8 => RustTypeShape::Bytes,
        ty::Adt(owner, _) if Some(owner.did()) == tcx.lang_items().string() => RustTypeShape::Str,
        ty::Adt(owner, arguments) if Some(owner.did()) == tcx.lang_items().option_type() => {
            RustTypeShape::Option(Box::new(type_shape(tcx, arguments.type_at(0))))
        }
        ty::Adt(owner, arguments) if tcx.is_diagnostic_item(sym::Result, owner.did()) => RustTypeShape::Result(
            Box::new(type_shape(tcx, arguments.type_at(0))),
            Box::new(type_shape(tcx, arguments.type_at(1))),
        ),
        ty::Adt(owner, arguments)
            if tcx.is_diagnostic_item(sym::Vec, owner.did()) && arguments.type_at(0) == tcx.types.u8 =>
        {
            RustTypeShape::Bytes
        }
        ty::Adt(owner, arguments) => RustTypeShape::RustPath {
            path: visible_path(tcx, owner.did()),
            args: arguments.types().map(|argument| type_shape(tcx, argument)).collect(),
        },
        _ => RustTypeShape::Unknown,
    }
}

/// Extract the exact signature of a function or tuple-variant constructor. A method retains its written receiver;
/// a constructor inherits the enum's type parameters so ordinary call inference can close its payload and result.
/// Async functions and ordinary functions returning an opaque Future retain their logical Future::Output, with
/// construction and polling checked at their ABI boundary.
pub(super) fn signature(tcx: TyCtxt<'_>, def: DefId, named: &mut HashSet<DefId>) -> RustFunctionSig {
    let signature = tcx
        .fn_sig(def)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder();
    let receiver = tcx.def_kind(def) == DefKind::AssocFn && tcx.associated_item(def).is_method();
    // A function written in Rust keeps its parameter names, so a caller can name its arguments. A constructor has
    // none, and a parameter bound by a pattern or by `_` stays positional.
    let names: &[Option<rustc_span::Ident>] = if matches!(tcx.def_kind(def), DefKind::Fn | DefKind::AssocFn) {
        tcx.fn_arg_idents(def)
    } else {
        &[]
    };
    let params = signature
        .inputs()
        .iter()
        .enumerate()
        .map(|(index, input)| {
            note_named(*input, named);
            let type_display = if receiver && index == 0 {
                receiver_display(tcx, *input)
            } else {
                signature_display(tcx, def, *input)
            };
            let name = if receiver && index == 0 {
                Some("self".to_owned())
            } else {
                names
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|name| name.to_string())
                    .filter(|name| name != "_" && name != "self")
            };
            RustParam { name, type_display }
        })
        .collect();
    // An ordinary function returning an opaque Future has the same await boundary as an async function. Keep its
    // logical output instead of exporting an unnameable `impl Future` display as a nominal Rust type.
    let future_output = tcx.get_impl_future_output_ty(signature.output());
    let is_async =
        !matches!(tcx.def_kind(def), DefKind::Ctor(..)) && (tcx.asyncness(def).is_async() || future_output.is_some());
    let output = future_output.unwrap_or(signature.output());
    note_named(output, named);
    let generics = tcx.generics_of(def);
    let first = if matches!(tcx.def_kind(def), DefKind::Ctor(..)) {
        0
    } else {
        generics.parent_count
    };
    let type_params = (first..generics.count())
        .map(|index| generics.param_at(index, tcx))
        .filter(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Type { .. }))
        .map(|parameter| parameter.name.to_string())
        .collect();
    RustFunctionSig {
        // No receiver contract: a missing fact authorizes no inferred borrowing.
        receiver_contract: None,
        bounds: trait_bounds(tcx, def, named),
        type_params,
        params,
        return_type: signature_display(tcx, def, output),
        is_async,
        is_unsafe: signature.safety().is_unsafe(),
    }
}

/// Preserve trait predicates and projection equalities, retaining their named traits and types for fallback
/// extraction's closure.
pub(super) fn trait_bounds(tcx: TyCtxt<'_>, def: DefId, named: &mut HashSet<DefId>) -> Vec<RustTraitBound> {
    projected_bounds(tcx, def, named, true)
}

/// Project the types needed to bind a callable or an implementation. The implementation's native predicate
/// evidence separately retains region-sensitive equalities for obligation checking.
fn projected_bounds(
    tcx: TyCtxt<'_>,
    def: DefId,
    named: &mut HashSet<DefId>,
    retain_erased: bool,
) -> Vec<RustTraitBound> {
    let predicates = tcx.predicates_of(def).instantiate_identity(tcx).predicates;
    let mut bounds = Vec::new();
    for clause in &predicates {
        if !retain_erased && !representable_predicate(clause.skip_normalization().kind()) {
            continue;
        }
        let Some(predicate) = clause.as_trait_clause() else {
            continue;
        };
        let reference = predicate.skip_binder().trait_ref;
        named.insert(reference.def_id);
        for argument in reference.args.types() {
            note_named(argument, named);
        }
        bounds.push(RustTraitBound {
            self_type: display(tcx, reference.self_ty()),
            path: visible_path(tcx, reference.def_id),
            type_arguments: reference.args.types().skip(1).map(|ty| display(tcx, ty)).collect(),
            associated_type_bindings: Vec::new(),
        });
    }
    for clause in &predicates {
        let Some(projection) = clause.skip_normalization().as_projection_clause() else {
            continue;
        };
        let has_bound_vars = !projection.bound_vars().is_empty();
        let projection = projection.skip_binder();
        let Some(value) = projection.term.as_type() else {
            continue;
        };
        // The trait reference must retain its argument identity. Regions in the value still leave its type
        // structure available to infer binders, such as the referent in an associated type equal to &'a T.
        if !retain_erased
            && (has_bound_vars
                || !projected_type_arguments(projection.projection_term.args)
                || value.walk().any(|arg| arg.as_const().is_some()))
        {
            continue;
        }
        named.insert(projection.trait_def_id(tcx));
        note_named(value, named);
        let Some(name) = tcx.opt_item_name(projection.def_id()) else {
            continue;
        };
        let path = visible_path(tcx, projection.trait_def_id(tcx));
        let self_type = display(tcx, projection.self_ty());
        let arguments = projection
            .projection_term
            .args
            .types()
            .skip(1)
            .map(|ty| display(tcx, ty))
            .collect::<Vec<_>>();
        let binding = RustAssociatedTypeBinding {
            name: name.to_string(),
            value_path: display(tcx, value),
        };
        if let Some(bound) = bounds
            .iter_mut()
            .find(|bound| bound.path == path && bound.self_type == self_type && bound.type_arguments == arguments)
        {
            bound.associated_type_bindings.push(binding);
        } else {
            bounds.push(RustTraitBound {
                self_type,
                path,
                type_arguments: arguments,
                associated_type_bindings: vec![binding],
            });
        }
    }
    bounds
}

/// Retain candidate impl templates once per nominal owner. Predicates remain explicit: a blanket impl is never
/// unconditional trait evidence, and rustc verifies the selected closed trait reference before native emission.
/// Unresolved associated outputs retain their defining trait rather than a speculative owner implementation census.
///
/// rustc's candidates for a borrowed receiver are every impl on any reference, so each is kept only when it can apply
/// to the owner or a borrow of it, with the owner's own parameters left open. An impl for `&Owner`, a blanket impl
/// over `&T` or `T` whose conditions may hold, and an impl for one instantiation of a generic owner stay.
pub(super) fn trait_impls<'tcx>(
    tcx: TyCtxt<'tcx>,
    owner: Ty<'tcx>,
    named: &mut HashSet<DefId>,
) -> Vec<RustImplementedTrait> {
    // An associated output has no nominal Self yet. Its alias target and defining trait census answer the closed
    // consumer query; solving it here enumerates unrelated impls and recursively evaluates open type computations.
    match owner.peel_refs().kind() {
        ty::Alias(_, alias) if let ty::Projection { def_id } = alias.kind => {
            named.insert(tcx.parent(def_id));
            return Vec::new();
        }
        ty::Param(_) => return Vec::new(),
        _ => {}
    }
    let receivers = [
        owner,
        Ty::new_imm_ref(tcx, tcx.lifetimes.re_erased, owner),
        Ty::new_mut_ref(tcx, tcx.lifetimes.re_erased, owner),
    ];
    // The structural comparison rejects most impls on other references before any inference context is built.
    let shapes = ty::fast_reject::DeepRejectCtxt::relate_infer_infer(tcx);
    ordered_candidates(tcx, receivers)
        .iter()
        .copied()
        .filter_map(|implementation| {
            if tcx.impl_polarity(implementation) != ty::ImplPolarity::Positive {
                return None;
            }
            let self_type = tcx.type_of(implementation).instantiate_identity().skip_normalization();
            let applies = receivers.into_iter().any(|receiver| {
                shapes.types_may_unify(receiver, self_type) && concrete_impl_may_apply(tcx, implementation, receiver)
            });
            if !applies {
                return None;
            }
            trait_impl_template(tcx, implementation, named)
        })
        .collect()
}

/// Order an owner's candidates once per owner bucket. A borrow's bucket is the same for every referent, so the owner's
/// own key selects the whole union; every alias and instantiation of one nominal owner shares its ordered list.
fn ordered_candidates<'tcx>(tcx: TyCtxt<'tcx>, receivers: [Ty<'tcx>; 3]) -> Rc<[DefId]> {
    let key = simplify_type(tcx, receivers[0], TreatParams::AsRigid);
    if let Some(ordered) = IMPL_TEMPLATES.with_borrow(|memo| memo.ordered.get(&key).cloned()) {
        return ordered;
    }
    let mut implementations = HashSet::new();
    for receiver in receivers {
        implementations.extend(relevant_implementations(tcx, receiver).iter().copied());
    }
    let mut implementations = implementations.into_iter().collect::<Vec<_>>();
    sort_trait_implementations(tcx, &mut implementations);
    let ordered: Rc<[DefId]> = implementations.into();
    IMPL_TEMPLATES.with_borrow_mut(|memo| memo.ordered.insert(key, Rc::clone(&ordered)));
    ordered
}

/// Discover candidates once per rustc receiver bucket. `for_each_relevant_impl` uses exactly this rigid simplified
/// key; generic arguments remain the responsibility of the subsequent per-owner native applicability check.
/// Shared slices avoid copying the candidate payload for every alias, and the extraction scope releases them.
fn relevant_implementations<'tcx>(tcx: TyCtxt<'tcx>, receiver: Ty<'tcx>) -> Rc<[DefId]> {
    let key = simplify_type(tcx, receiver, TreatParams::AsRigid);
    IMPL_TEMPLATES.with_borrow_mut(|memo| {
        Rc::clone(memo.candidates.entry(key).or_insert_with(|| {
            let mut candidates = Vec::new();
            for trait_id in tcx
                .all_traits_including_private()
                .filter(|id| tcx.visibility(*id).is_public())
            {
                tcx.for_each_relevant_impl(trait_id, receiver, |implementation| candidates.push(implementation));
            }
            candidates.into()
        }))
    })
}

/// Extract one positive implementation for both owner and trait ABIs. Const binders, associated definitions and
/// retained trait predicates keep their native declaration identities. Nominal
/// associated outputs join the same metadata closure as method returns, so their public methods remain inspectable.
pub(super) fn trait_impl_template(
    tcx: TyCtxt<'_>,
    implementation: DefId,
    named: &mut HashSet<DefId>,
) -> Option<RustImplementedTrait> {
    if tcx.impl_polarity(implementation) != ty::ImplPolarity::Positive {
        return None;
    }
    Some(recorded_impl_template(tcx, implementation, named))
}

/// Share the checked template with each owner while preserving the dependencies that owner reads.
pub(super) fn recorded_impl_template(
    tcx: TyCtxt<'_>,
    implementation: DefId,
    named: &mut HashSet<DefId>,
) -> RustImplementedTrait {
    IMPL_TEMPLATES.with_borrow_mut(|memo| {
        let template = match memo.templates.entry(implementation) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                memo.reused += 1;
                entry.into_mut()
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let mut dependencies = HashSet::new();
                let value = describe_impl_template(tcx, implementation, &mut dependencies);
                entry.insert(ImplTemplate { value, dependencies })
            }
        };
        named.extend(template.dependencies.iter().copied());
        template.value.clone()
    })
}

/// Read an explicit impl without interpreting polarity. Auto-trait evidence retains polarity beside this template.
fn describe_impl_template(tcx: TyCtxt<'_>, implementation: DefId, named: &mut HashSet<DefId>) -> RustImplementedTrait {
    let reference = tcx
        .impl_trait_ref(implementation)
        .instantiate_identity()
        .skip_normalization();
    let associated_type_bindings = tcx
        .associated_item_def_ids(implementation)
        .iter()
        .copied()
        .filter(|item| tcx.def_kind(*item) == DefKind::AssocTy)
        .filter_map(|item| {
            let value = tcx.type_of(item).instantiate_identity().skip_normalization();
            note_named(value, named);
            Some(RustAssociatedTypeBinding {
                name: tcx.opt_item_name(item)?.to_string(),
                value_path: display(tcx, value),
            })
        })
        .collect();
    named.insert(reference.def_id);
    let id = tcx.def_path_hash(implementation);
    RustImplTemplate {
        definition: Some(format!(
            "{}::{:016x}{:016x}",
            tcx.crate_name(implementation.krate),
            id.stable_crate_id().as_u64(),
            id.local_hash().as_u64(),
        )),
        path: visible_path(tcx, reference.def_id),
        mutable_reference: matches!(reference.self_ty().kind(), ty::Ref(_, _, ty::Mutability::Mut)),
        self_type: display(tcx, reference.self_ty()),
        type_params: tcx
            .generics_of(implementation)
            .own_params
            .iter()
            .filter(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Type { .. }))
            .map(|parameter| parameter.name.to_string())
            .collect(),
        const_params: tcx
            .generics_of(implementation)
            .own_params
            .iter()
            .filter(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Const { .. }))
            .map(|parameter| parameter.name.to_string())
            .collect(),
        type_arguments: reference.args.types().skip(1).map(|ty| display(tcx, ty)).collect(),
        bounds: projected_bounds(tcx, implementation, named, false),
        predicate_evidence: Some(impl_predicate_evidence(tcx, implementation)),
        associated_type_bindings,
    }
    .into()
}

/// Record static outlives obligations and flag clause forms whose identities the declaration row cannot express.
/// Coverage applies only to the predicates of this template, not to the universe of its possible implementations.
fn impl_predicate_evidence(tcx: TyCtxt<'_>, implementation: DefId) -> RustImplPredicateEvidence {
    let reference = tcx
        .impl_trait_ref(implementation)
        .instantiate_identity()
        .skip_normalization();
    let complete = projected_type_arguments(reference.args) && !reference.self_ty().has_aliases();
    let native_reference =
        (!complete).then(|| printed(tcx, || ty::print::with_no_trimmed_paths!(reference.to_string())));
    let self_regions = if !complete && projected_type_arguments(&reference.args[1..]) {
        self_regions(tcx, reference.self_ty())
    } else {
        None
    };
    let mut static_types = Vec::new();
    let mut native_predicates = Vec::new();
    for (clause, _) in tcx.predicates_of(implementation).predicates.iter().copied() {
        if representable_predicate(clause.kind()) {
            continue;
        }
        if clause.kind().bound_vars().is_empty() {
            if let ty::ClauseKind::TypeOutlives(predicate) = clause.kind().skip_binder()
                && predicate.1 == tcx.lifetimes.re_static
            {
                static_types.push(display(tcx, predicate.0));
                continue;
            }
        }
        native_predicates.push(RustNativePredicate {
            clause: printed(tcx, || ty::print::with_no_trimmed_paths!(clause.to_string())),
            satisfied: closed_native_predicate(tcx, clause),
            requirement: native_predicate_requirement(tcx, clause.kind()),
        });
    }
    RustImplPredicateEvidence {
        static_types,
        native_predicates,
        native_reference,
        complete: complete || self_regions.is_some(),
        self_regions,
    }
}

/// Record exact Self region positions when they are the only arguments the source type projection drops.
fn self_regions<'tcx>(tcx: TyCtxt<'tcx>, subject: Ty<'tcx>) -> Option<Vec<String>> {
    let regions = match subject.kind() {
        ty::Ref(region, referent, _) if exact_projected_type(*referent) => {
            return Some(vec![early_region_name(tcx, *region)?]);
        }
        ty::Adt(_, arguments) if arguments.types().all(exact_projected_type) => arguments
            .iter()
            .filter_map(|arg| arg.as_region())
            .map(|region| early_region_name(tcx, region))
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    (!regions.is_empty()).then_some(regions)
}

/// Keep names only for regions that can be substituted by an impl's Self or are universally static.
fn early_region_name<'tcx>(tcx: TyCtxt<'tcx>, region: ty::Region<'tcx>) -> Option<String> {
    match region.kind() {
        ty::ReEarlyParam(_) | ty::ReStatic => Some(region.get_name(tcx)?.to_string()),
        _ => None,
    }
}

/// Retain the operands of an early-bound outlives clause and region-independent reference ownership bounds.
fn native_predicate_requirement<'tcx>(
    tcx: TyCtxt<'tcx>,
    clause: ty::Binder<'tcx, ty::ClauseKind<'tcx>>,
) -> Option<RustNativePredicateRequirement> {
    match clause.skip_binder() {
        ty::ClauseKind::RegionOutlives(predicate) if clause.bound_vars().is_empty() => {
            Some(RustNativePredicateRequirement::RegionOutlives {
                longer: early_region_name(tcx, predicate.0)?,
                shorter: early_region_name(tcx, predicate.1)?,
            })
        }
        ty::ClauseKind::Trait(predicate)
            if predicate.polarity == ty::PredicatePolarity::Positive
                && predicate.trait_ref.args.len() == 1
                && matches!(
                    tcx.lang_items().from_def_id(predicate.trait_ref.def_id),
                    Some(rustc_hir::LangItem::Copy | rustc_hir::LangItem::Clone)
                ) =>
        {
            let ty::Ref(_, _, mutable) = predicate.trait_ref.self_ty().kind() else {
                return None;
            };
            Some(RustNativePredicateRequirement::ReferenceOwnership {
                mutable: mutable.is_mut(),
            })
        }
        _ => None,
    }
}

/// Decide a closed clause in the native solver even if the impl declares binders unused by the clause.
/// A reflexive or static outlives relation holds for every substitution.
fn closed_native_predicate<'tcx>(tcx: TyCtxt<'tcx>, clause: ty::Clause<'tcx>) -> Option<bool> {
    if let ty::ClauseKind::RegionOutlives(predicate) = clause.kind().skip_binder()
        && (predicate.0 == tcx.lifetimes.re_static || predicate.0 == predicate.1)
    {
        return Some(true);
    }
    if clause.has_param() {
        return None;
    }
    let (infcx, environment) = tcx
        .infer_ctxt()
        .build_with_typing_env(ty::TypingEnv::fully_monomorphized());
    let obligation = rustc_infer::traits::Obligation::new(tcx, ObligationCause::dummy(), environment, clause);
    let evaluation = infcx.evaluate_obligation(&obligation).ok()?;
    if evaluation.must_apply_considering_regions() {
        return Some(true);
    }
    if !evaluation.may_apply() {
        return Some(false);
    }
    if !evaluation.must_apply_modulo_regions() {
        return None;
    }
    // The closed obligation supplies no assumed well-formed types or outlives bounds. Resolve obligations that
    // mention universal regions even when the fast query cannot decide whether those regions satisfy their bounds.
    let fulfillment = ObligationCtxt::new(&infcx);
    fulfillment.register_obligation(obligation);
    if !fulfillment.evaluate_obligations_error_on_ambiguity().is_empty() {
        return None;
    }
    let errors = fulfillment.resolve_regions(rustc_hir::def_id::CRATE_DEF_ID, environment, []);
    Some(errors.is_empty())
}

/// An unbound positive trait reference or type equality whose argument positions survive projection.
fn representable_predicate(clause: ty::Binder<'_, ty::ClauseKind<'_>>) -> bool {
    if !clause.bound_vars().is_empty() {
        return false;
    }
    match clause.skip_binder() {
        ty::ClauseKind::Trait(predicate) => {
            predicate.polarity == ty::PredicatePolarity::Positive && projected_type_arguments(predicate.trait_ref.args)
        }
        ty::ClauseKind::Projection(predicate) => {
            predicate.term.as_type().is_some_and(exact_projected_type)
                && projected_type_arguments(predicate.projection_term.args)
        }
        _ => false,
    }
}

/// Check that a trait reference and its nested types retain every argument when projected to Incan.
fn projected_type_arguments(arguments: &[ty::GenericArg<'_>]) -> bool {
    arguments
        .iter()
        .all(|arg| arg.as_type().is_some_and(exact_projected_type))
}

/// A Rust projection may change the identity of a retained argument after substitution.
/// It stays on the native side until the solver can supply the answer.
fn exact_projected_type(ty: Ty<'_>) -> bool {
    !ty.walk()
        .any(|arg| arg.as_region().is_some() || arg.as_const().is_some())
}

/// Include positive trait templates from both blanket and concrete self-type buckets, independently of any cached
/// implementor. Native predicates still decide each closed instantiation's applicability.
pub(super) fn trait_implementations(
    tcx: TyCtxt<'_>,
    owner: DefId,
    named: &mut HashSet<DefId>,
) -> Vec<RustImplementedTrait> {
    let templates = tcx.trait_impls_of(owner);
    let mut implementations = templates
        .blanket_impls()
        .iter()
        .chain(templates.non_blanket_impls().values().flatten())
        .copied()
        .collect::<Vec<_>>();
    sort_trait_implementations(tcx, &mut implementations);
    implementations
        .into_iter()
        .filter_map(|implementation| trait_impl_template(tcx, implementation, named))
        .collect()
}

/// Order impl facts by their public path and stable native identity. Distinct versions of a crate can expose the same
/// path; its text alone leaves ties in randomized set or map iteration order and produces different ABI cache bytes.
pub(super) fn sort_trait_implementations(tcx: TyCtxt<'_>, implementations: &mut [DefId]) {
    implementations
        .sort_by_cached_key(|implementation| (tcx.def_path_str(*implementation), tcx.def_path_hash(*implementation)));
}

/// Whether `implementation` can apply to `owner` for some instantiation of the owner's own parameters. A slice element
/// remains unconstrained during extraction, so applicable conditional templates survive for the checker to instantiate
/// and rustc to verify. A reference retains its Sized carrier while its slice element remains an inference variable.
pub(super) fn concrete_impl_may_apply<'tcx>(tcx: TyCtxt<'tcx>, implementation: DefId, owner: Ty<'tcx>) -> bool {
    #[cfg(test)]
    super::implementation_tests::note_question(tcx, implementation);
    use rustc_infer::infer::TyCtxtInferExt;
    use rustc_trait_selection::traits::{SelectionContext, TraitQueryMode};
    let (infcx, param_env) = tcx
        .infer_ctxt()
        .with_next_trait_solver(false)
        .build_with_typing_env(ty::TypingEnv::fully_monomorphized());

    // ---- Open owner binders ----
    // The owner's parameters can be any type, constant or lifetime, so each becomes one inference variable.
    let mut types = HashMap::new();
    let mut constants = HashMap::new();
    let owner = owner.fold_with(&mut ty::BottomUpFolder {
        tcx,
        ty_op: |value: Ty<'tcx>| match value.kind() {
            ty::Param(parameter) => *types
                .entry(parameter.index)
                .or_insert_with(|| infcx.next_ty_var(rustc_span::DUMMY_SP)),
            _ => value,
        },
        lt_op: |region: ty::Region<'tcx>| match region.kind() {
            ty::ReEarlyParam(_) => tcx.lifetimes.re_erased,
            _ => region,
        },
        ct_op: |value: ty::Const<'tcx>| match value.kind() {
            ty::ConstKind::Param(parameter) => *constants
                .entry(parameter.index)
                .or_insert_with(|| infcx.next_const_var(rustc_span::DUMMY_SP)),
            _ => value,
        },
    });
    // A slice template's element is not constrained yet. Retain impls that can apply to some element while still
    // rejecting impossible Sized blanket implementations on the unsized slice itself.
    let owner = match owner.kind() {
        ty::Slice(_) => Ty::new_slice(tcx, infcx.next_ty_var(rustc_span::DUMMY_SP)),
        ty::Ref(region, inner, mutable) if matches!(inner.kind(), ty::Slice(_)) => Ty::new_ref(
            tcx,
            *region,
            Ty::new_slice(tcx, infcx.next_ty_var(rustc_span::DUMMY_SP)),
            *mutable,
        ),
        _ => owner,
    };

    // ---- Owner and implementation relationship ----
    let ocx = ObligationCtxt::new(&infcx);
    let arguments = infcx.fresh_args_for_item(rustc_span::DUMMY_SP, implementation);
    let reference = tcx
        .impl_trait_ref(implementation)
        .instantiate(tcx, arguments)
        .skip_normalization();
    let cause = rustc_middle::traits::ObligationCause::dummy();
    if ocx.eq(&cause, param_env, reference.self_ty(), owner).is_err() {
        return false;
    }

    // ---- Conditional native applicability ----
    // Applicability is a may-hold query, not a proof of every existential input. A predicate the owner closes names
    // no inference variable: rustc answers it at its own limit, where an overflow is one rustc reports as well, and
    // its session cache shares the answer and every nested one with each later owner that asks. A predicate that
    // still names an impl binder is an existential search: like rustc's overlap check it is probed eight levels deep,
    // starting near the native limit so the recursion guard returns an overflow without a diagnostic. An overflow
    // there settles nothing and the impl stays a candidate; searching on to the native limit multiplies with every
    // nested impl over a growing receiver. The selected closed consumer still proves the retained predicates.
    const APPLICABILITY_DEPTH: usize = 8;
    let mut selection = SelectionContext::with_query_mode(&infcx, TraitQueryMode::Canonical);
    tcx.predicates_of(implementation)
        .instantiate(tcx, arguments)
        .into_iter()
        .all(|(clause, _)| {
            let clause = infcx.resolve_vars_if_possible(clause.skip_normalization());
            let mut obligation = rustc_infer::traits::Obligation::new(tcx, cause.clone(), param_env, clause);
            if clause.has_non_region_infer() {
                obligation.recursion_depth = tcx.recursion_limit().0.saturating_sub(APPLICABILITY_DEPTH);
                return selection
                    .evaluate_root_obligation(&obligation)
                    .ok()
                    .is_none_or(|result| result.may_apply());
            }
            selection
                .evaluate_root_obligation(&obligation)
                .is_ok_and(|result| result.may_apply())
        })
}

/// A method receiver as written: `&self`, `&mut self`, or `self` (and a typed receiver as its type).
pub(super) fn receiver_display<'tcx>(tcx: TyCtxt<'tcx>, input: Ty<'tcx>) -> String {
    match input.kind() {
        ty::Ref(_, _, ty::Mutability::Not) => "&self".to_owned(),
        ty::Ref(_, _, ty::Mutability::Mut) => "&mut self".to_owned(),
        ty::Adt(..) | ty::Param(_) => "self".to_owned(),
        _ => display(tcx, input),
    }
}

/// Retain the nominal types and dynamic trait principals a signature names for the next extraction step.
pub(super) fn note_named(ty: Ty<'_>, named: &mut HashSet<DefId>) {
    for argument in ty.walk() {
        if let Some(inner) = argument.as_type() {
            match inner.kind() {
                ty::Adt(adt, _) => {
                    named.insert(adt.did());
                }
                ty::Dynamic(predicates, _) => {
                    if let Some(principal) = predicates.principal() {
                        named.insert(principal.skip_binder().def_id);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Retain a trait's bounds and associated signatures as API dependencies. The impl index keeps its candidate
/// templates, but does not make every implementation's unrelated owner a reachable API type.
pub(super) fn trait_info(tcx: TyCtxt<'_>, def: DefId, named: &mut HashSet<DefId>) -> RustTraitInfo {
    let implementations = trait_implementations(tcx, def, &mut HashSet::new());
    trait_info_with_implementations(tcx, def, named, implementations)
}

/// Share trait declaration projection with the mixed header reader, which uses resolved authored impl headers.
pub(super) fn trait_info_with_implementations(
    tcx: TyCtxt<'_>,
    def: DefId,
    named: &mut HashSet<DefId>,
    implementations: Vec<RustImplementedTrait>,
) -> RustTraitInfo {
    let definition = tcx.trait_def(def);
    RustTraitInfo {
        bounds: trait_bounds(tcx, def, named),
        implementations,
        is_auto_trait: Some(tcx.trait_is_auto(def)),
        compiler_provided: definition.has_auto_impl || tcx.trait_is_auto(def),
        implementation_templates_complete: !tcx.trait_is_auto(def)
            && !definition.has_auto_impl
            && tcx
                .generics_of(def)
                .own_params
                .iter()
                .all(|parameter| matches!(parameter.kind, ty::GenericParamDefKind::Type { .. })),
        is_in_prelude: resolve(tcx, "std::prelude::rust_2024", false).is_some_and(|prelude| {
            tcx.module_children(prelude)
                .iter()
                .any(|child| child.res.opt_def_id() == Some(def))
        }),
        type_params: tcx
            .generics_of(def)
            .own_params
            .iter()
            .filter(|parameter| parameter.index != 0 && matches!(parameter.kind, ty::GenericParamDefKind::Type { .. }))
            .map(|parameter| parameter.name.to_string())
            .collect(),
        items: tcx
            .associated_item_def_ids(def)
            .iter()
            .copied()
            .filter_map(|item| {
                let name = tcx.opt_item_name(item)?.to_string();
                match tcx.def_kind(item) {
                    DefKind::AssocFn => Some(RustTraitAssoc::Function {
                        name,
                        signature: signature(tcx, item, named),
                    }),
                    DefKind::AssocTy => Some(RustTraitAssoc::TypeAlias { name }),
                    DefKind::AssocConst { .. } => Some(RustTraitAssoc::Constant {
                        name,
                        type_display: display(tcx, tcx.type_of(item).instantiate_identity().skip_normalization()),
                    }),
                    _ => None,
                }
            })
            .collect(),
        derive_macro: None,
    }
}

/// A module's public children and what each one is.
pub(super) fn module_info(tcx: TyCtxt<'_>, def: DefId) -> RustModuleInfo {
    RustModuleInfo {
        children: super::crate_discovery::module_children(tcx, def)
            .iter()
            .filter(|child| child.vis.is_public())
            .map(|child| RustModuleChild {
                name: child.ident.name.to_string(),
                kind_hint: match child.res.opt_def_id().map(|item| tcx.def_kind(item)) {
                    Some(DefKind::Mod) => RustModuleChildKind::Module,
                    Some(DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::TyAlias) => {
                        RustModuleChildKind::Type
                    }
                    Some(DefKind::Fn) => RustModuleChildKind::Function,
                    Some(DefKind::Const { .. } | DefKind::Static { .. }) => RustModuleChildKind::Constant,
                    Some(DefKind::Trait) => RustModuleChildKind::Trait,
                    _ => RustModuleChildKind::Other,
                },
            })
            .collect(),
    }
}
