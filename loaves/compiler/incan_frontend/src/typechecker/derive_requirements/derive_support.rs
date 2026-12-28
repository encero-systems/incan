//! Derive support for checked types: native, collection, surface, declared, nominal and newtype derives.

use super::{
    ClassInfo, CollectionTypeId, DeriveId, DeriveSupport, EnumInfo, HashMap, MagicMethodId, MethodInfo, NewtypeInfo,
    ResolvedType, RustItemKind, Spanned, SurfaceDeriveSupport, SurfaceTypeId, TypeChecker, TypeInfo,
    collection_type_id, derives, is_relation_derive, magic_methods, needs_total_comparison, numerics,
    payload_defaults_equality, surface_types,
};
use crate::ast::Declaration;
use crate::symbols::{SymbolKind, UNION_TYPE_NAME};
use crate::typechecker::derive_contract::comparison_supplies_trait;
use incan_lang::lang::magic_methods::ComparisonDunderId;
use incan_lang::lang::types::ownership::{self, OwnershipMode};

/// Rust's native tuples provide Eq and Hash through twelve elements.
pub(super) const NATIVE_TUPLE_HASH_ARITY: usize = 12;

impl TypeChecker {
    // ========================================================================
    // The relation
    // ========================================================================

    /// Return whether `ty` implements `derive` in the generated program.
    ///
    /// A derive the relation does not answer for ([`is_relation_derive`]) is [`DeriveSupport::Unknown`].
    pub(in crate::typechecker) fn derive_support(&self, ty: &ResolvedType, derive: DeriveId) -> DeriveSupport {
        if !is_relation_derive(derive) {
            return DeriveSupport::Unknown;
        }
        self.derive_support_assuming(ty, derive, &[], &mut Vec::new())
    }

    /// Return the relation's answer for `ty` with a declaration's own type parameters taken to implement `derive`, as
    /// a derive on a generic declaration bounds them.
    pub(in crate::typechecker) fn derive_support_assuming_type_params(
        &self,
        ty: &ResolvedType,
        derive: DeriveId,
        type_params: &[String],
    ) -> DeriveSupport {
        if !is_relation_derive(derive) {
            return DeriveSupport::Unknown;
        }
        self.derive_support_assuming(ty, derive, type_params, &mut Vec::new())
    }

    /// The relation with a set of type-parameter names assumed to implement `derive`, and the newtypes being visited.
    ///
    /// A derive on a generic declaration bounds each type parameter by the derived trait, so the automatic derives of
    /// a generic newtype are decided with its own parameters assumed to implement them. `visiting` stops a newtype
    /// whose underlying type names itself.
    pub(super) fn derive_support_assuming(
        &self,
        ty: &ResolvedType,
        derive: DeriveId,
        assumed: &[String],
        visiting: &mut Vec<String>,
    ) -> DeriveSupport {
        if matches!(derive, DeriveId::PartialEq | DeriveId::PartialOrd)
            && let Some(parameter) = self.generic_placeholder_name(ty)
            && !assumed.iter().any(|name| name == parameter)
        {
            return self.generic_comparison_support(ty, parameter, derive);
        }
        // A borrow needs a retained owner and an anonymous union needs a selected variant. Default supplies neither.
        if derive == DeriveId::Default
            && (matches!(ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_))
                || matches!(ty, ResolvedType::Generic(name, _) if name == UNION_TYPE_NAME
                    || matches!(ownership::from_str(name),
                        Some(OwnershipMode::Borrowed
                            | OwnershipMode::BorrowedMut | OwnershipMode::Reference))))
        {
            return DeriveSupport::Missing(ty.clone());
        }
        // A callable signature supplies invocation, never an implicit callable value.
        if derive == DeriveId::Default
            && (matches!(ty, ResolvedType::Function(_, _)) || ty.stored_callable_signature().is_some())
        {
            return DeriveSupport::Missing(ty.clone());
        }
        // A callable signature grants invocation only; Hash requires an independently declared implementation.
        if derive == DeriveId::Hash
            && (matches!(ty, ResolvedType::Function(_, _)) || ty.stored_callable_signature().is_some())
        {
            return DeriveSupport::Missing(ty.clone());
        }
        match ty {
            ResolvedType::Int | ResolvedType::Bool | ResolvedType::Unit => DeriveSupport::Supported,
            // `String` and `Vec<u8>` own their contents, so they are not `Copy`.
            ResolvedType::Str | ResolvedType::Bytes => {
                if derive == DeriveId::Copy {
                    DeriveSupport::Missing(ty.clone())
                } else {
                    DeriveSupport::Supported
                }
            }
            // Baked string and bytes wrappers are Copy and ordered, but provide no implicit Default.
            ResolvedType::FrozenStr | ResolvedType::FrozenBytes => {
                if derive == DeriveId::Default {
                    DeriveSupport::Missing(ty.clone())
                } else {
                    DeriveSupport::Supported
                }
            }
            ResolvedType::Float => {
                if needs_total_comparison(derive) {
                    DeriveSupport::Missing(ty.clone())
                } else {
                    DeriveSupport::Supported
                }
            }
            ResolvedType::Numeric(id) => {
                if needs_total_comparison(derive) && numerics::is_binary_float(*id) {
                    DeriveSupport::Missing(ty.clone())
                } else {
                    DeriveSupport::Supported
                }
            }
            ResolvedType::Tuple(items) => {
                self.collection_derive_support(ty, CollectionTypeId::Tuple, items, derive, assumed, visiting)
            }
            // Frozen collections copy or clone only their static handles, independently of their contents.
            // Debug and equality inspect the elements; none hashes, orders or supplies an implicit default.
            ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) => match derive {
                DeriveId::Copy | DeriveId::Clone => DeriveSupport::Supported,
                DeriveId::Hash | DeriveId::Ord | DeriveId::PartialOrd | DeriveId::Default => {
                    DeriveSupport::Missing(ty.clone())
                }
                DeriveId::Debug | DeriveId::PartialEq | DeriveId::Eq => {
                    self.derive_support_assuming(inner, derive, assumed, visiting)
                }
                _ => DeriveSupport::Unknown,
            },
            ResolvedType::FrozenDict(key, value) => match derive {
                DeriveId::Copy | DeriveId::Clone => DeriveSupport::Supported,
                DeriveId::Hash | DeriveId::Ord | DeriveId::PartialOrd | DeriveId::Default => {
                    DeriveSupport::Missing(ty.clone())
                }
                DeriveId::Debug | DeriveId::PartialEq | DeriveId::Eq => {
                    let pair = [key.as_ref().clone(), value.as_ref().clone()];
                    self.all_derive_support(&pair, derive, assumed, visiting)
                }
                _ => DeriveSupport::Unknown,
            },
            ResolvedType::TypeVar(name) => {
                if assumed.contains(name) {
                    DeriveSupport::Supported
                } else {
                    DeriveSupport::Unknown
                }
            }
            ResolvedType::Named(name) => {
                if assumed.contains(name) {
                    return DeriveSupport::Supported;
                }
                if self.generic_placeholder_name(ty).is_some() || collection_type_id(name).is_some() {
                    return DeriveSupport::Unknown;
                }
                if let Some(surface_type) = self.surface_type_named(name) {
                    return self.surface_derive_support(ty, surface_type, &[], derive, assumed, visiting);
                }
                self.declared_derive_support(ty, name, &[], derive, assumed, visiting)
            }
            ResolvedType::Generic(name, args) => {
                if numerics::decimal_constructor_from_str(name).is_some() {
                    // Fixed-precision decimals compare by value, including the language's partial ordering.
                    return match derive {
                        DeriveId::Default => DeriveSupport::Missing(ty.clone()),
                        DeriveId::Ord => DeriveSupport::Unknown,
                        _ => DeriveSupport::Supported,
                    };
                }
                if let Some(collection) = collection_type_id(name) {
                    return self.collection_derive_support(ty, collection, args, derive, assumed, visiting);
                }
                // Two values of a union compare and hash as the member they hold, so a union has equality, total
                // equality and a hash only when every member has it. Its carrier derives Eq and Hash only from
                // members it sees whole, so a type parameter or a Rust type gives the union neither.
                if name == UNION_TYPE_NAME && matches!(derive, DeriveId::PartialEq | DeriveId::Eq | DeriveId::Hash) {
                    if derive != DeriveId::PartialEq
                        && let Some(member) = args.iter().find(|member| self.unhashed_union_member(member).is_some())
                    {
                        return DeriveSupport::Missing(member.clone());
                    }
                    return self.all_derive_support(args, derive, assumed, visiting);
                }
                if let Some(surface_type) = self
                    .surface_type_named(name)
                    .or_else(|| surface_types::from_runtime_rust_path(name))
                {
                    return self.surface_derive_support(ty, surface_type, args, derive, assumed, visiting);
                }
                if derive == DeriveId::Clone && self.rust_identity_for_type(ty).is_some() {
                    return self.native_derive_support(ty, derive);
                }
                self.declared_derive_support(ty, name, args, derive, assumed, visiting)
            }
            ResolvedType::RustPath(_) => self.native_derive_support(ty, derive),
            ResolvedType::TypeToken(_) if derive == DeriveId::Default => DeriveSupport::Supported,
            ResolvedType::Never
            | ResolvedType::Unknown
            | ResolvedType::CallSiteInfer
            | ResolvedType::Function(_, _)
            | ResolvedType::Ref(_)
            | ResolvedType::RefMut(_)
            | ResolvedType::TypeToken(_)
            | ResolvedType::Trait(_)
            | ResolvedType::SelfType => DeriveSupport::Unknown,
        }
    }

    /// An active binder supplies a comparison only through its declared or inferred body contract. An opaque native
    /// bound can still supply an unknown implementation, but an empty or fully visible bound set cannot.
    fn generic_comparison_support(&self, ty: &ResolvedType, parameter: &str, derive: DeriveId) -> DeriveSupport {
        use incan_lang::lang::traits::TraitId;
        let required = if derive == DeriveId::PartialEq {
            TraitId::PartialEq
        } else {
            TraitId::PartialOrd
        };
        if self.active_type_param_satisfies_builtin_bound(parameter, required)
            || self.innermost_type_param_bounds(parameter).is_some_and(|bounds| {
                bounds
                    .iter()
                    .filter_map(crate::typechecker::hash_key_inference::inferred_operator)
                    .any(|operator| {
                        crate::typechecker::hash_key_inference::comparison_requirement(operator) == Some(derive)
                    })
            })
        {
            DeriveSupport::Supported
        } else if self.active_type_param_bounds_are_visible(parameter) {
            DeriveSupport::Missing(ty.clone())
        } else {
            DeriveSupport::Unknown
        }
    }

    /// Ask the native Clone relation used by explicit expressions. Copy also accepts its recorded unconditional
    /// implementation or a solved fixed-array template. A similarly named method supplies neither trait.
    pub(super) fn native_derive_support(&self, ty: &ResolvedType, derive: DeriveId) -> DeriveSupport {
        let paths = if derive == DeriveId::Default {
            incan_lang::lang::traits::rust_paths(incan_lang::lang::traits::TraitId::Default)
        } else {
            derives::rust_ownership_trait_paths(derive)
        };
        if paths.is_empty() {
            return DeriveSupport::Unknown;
        }
        if matches!(derive, DeriveId::Clone | DeriveId::Default) {
            // The paths are spellings of one trait. A spelling without a trait record knows only the type's own
            // implementations, and a recorded spelling considers those too, so it answers for both.
            let recorded = |path: &&&str| {
                let record = self.rust_item_metadata_for_path(path);
                record.is_some_and(|record| matches!(record.kind, RustItemKind::Trait(_)))
            };
            let mut spellings = paths.iter().filter(recorded).copied().collect::<Vec<_>>();
            if spellings.is_empty() {
                spellings.extend(paths);
            }
            return match spellings.iter().find_map(|path| self.native_trait_evidence(ty, path)) {
                Some(true) => DeriveSupport::Supported,
                Some(false) => DeriveSupport::Missing(ty.clone()),
                None => DeriveSupport::Unknown,
            };
        }
        if paths
            .iter()
            .any(|path| self.native_array_trait_evidence(ty, path) == Some(true))
        {
            return DeriveSupport::Supported;
        }
        let Some((path, _, _, _)) = self.rust_identity_for_type(ty) else {
            return DeriveSupport::Unknown;
        };
        let Some(metadata) = self.rust_item_metadata_for_complete_type(&path) else {
            return DeriveSupport::Unknown;
        };
        let proven = paths.iter().any(|path| {
            let definition = self.rust_definition_for_path(path);
            self.rust_type_proves_trait(ty, &metadata, path, definition.as_deref())
        });
        if proven {
            DeriveSupport::Supported
        } else {
            DeriveSupport::Unknown
        }
    }

    /// Report whether available native templates include an owned Clone candidate for a Rust carrier or rusttype.
    /// Missing or partial metadata remains unknown. Extraction may omit unsupported implementation shapes, so
    /// absent evidence cannot authorize a copy.
    pub(in crate::typechecker) fn native_field_clone_candidate(&self, ty: &ResolvedType) -> Option<bool> {
        let underlying = self.rusttype_native_target(ty);
        let native = underlying.as_ref().unwrap_or(ty);
        let (path, _, _, _) = self.rust_identity_for_type(native)?;
        let metadata = self.rust_item_metadata_for_complete_type(&path)?;
        let RustItemKind::Type(info) = &metadata.kind else {
            return None;
        };
        if !info.metadata_completeness.has_trait_impls() {
            return None;
        }
        Some(derives::rust_ownership_trait_paths(DeriveId::Clone).iter().any(|path| {
            let definition = self.rust_definition_for_path(path);
            let suffix = Self::rust_trait_path_suffix(path);
            info.implemented_traits.iter().any(|implementation| {
                (implementation.path == *path
                    || Some(implementation.path.as_str()) == definition.as_deref()
                    || Self::rust_trait_path_suffix(&implementation.path) == suffix)
                    && self.rust_impl_self_bindings(implementation, native).is_some()
            })
        }))
    }

    /// Combine the answers for types that must all implement `derive`: the first missing one wins, then any unknown.
    pub(super) fn all_derive_support(
        &self,
        types: &[ResolvedType],
        derive: DeriveId,
        assumed: &[String],
        visiting: &mut Vec<String>,
    ) -> DeriveSupport {
        let mut unknown = false;
        for ty in types {
            match self.derive_support_assuming(ty, derive, assumed, visiting) {
                DeriveSupport::Supported => {}
                DeriveSupport::Missing(holder) => return DeriveSupport::Missing(holder),
                DeriveSupport::Unknown => unknown = true,
            }
        }
        if unknown {
            DeriveSupport::Unknown
        } else {
            DeriveSupport::Supported
        }
    }

    /// Answer for a builtin collection from what its native Rust type implements.
    ///
    /// A `list` is a `Vec`, a `set` a `HashSet` and a `dict` a `HashMap`: none is `Copy`, each has an empty `Default`,
    /// and the hashed ones are neither ordered nor hashable. `Option`, `Result` and tuples follow their type arguments,
    /// except that only `Option` has a `Default`. A generator's erased iterator lacks `Clone`, `Debug`, `Eq` and
    /// `Hash`. The frozen collections are baked slices that record `Clone`, `Debug`, `PartialEq` and `Eq` only.
    pub(super) fn collection_derive_support(
        &self,
        ty: &ResolvedType,
        collection: CollectionTypeId,
        args: &[ResolvedType],
        derive: DeriveId,
        assumed: &[String],
        visiting: &mut Vec<String>,
    ) -> DeriveSupport {
        let follows =
            |checker: &Self, visiting: &mut Vec<String>| checker.all_derive_support(args, derive, assumed, visiting);
        match collection {
            CollectionTypeId::Generator => match derive {
                DeriveId::Clone | DeriveId::Debug | DeriveId::Eq | DeriveId::Hash => DeriveSupport::Missing(ty.clone()),
                _ => DeriveSupport::Unknown,
            },
            CollectionTypeId::List => match derive {
                DeriveId::Copy => DeriveSupport::Missing(ty.clone()),
                DeriveId::Default => DeriveSupport::Supported,
                _ => follows(self, visiting),
            },
            CollectionTypeId::Set | CollectionTypeId::Dict => match derive {
                DeriveId::Copy | DeriveId::Hash | DeriveId::PartialOrd | DeriveId::Ord => {
                    DeriveSupport::Missing(ty.clone())
                }
                DeriveId::Default => DeriveSupport::Supported,
                _ => follows(self, visiting),
            },
            CollectionTypeId::Option => match derive {
                DeriveId::Default => DeriveSupport::Supported,
                _ => follows(self, visiting),
            },
            CollectionTypeId::Result => match derive {
                DeriveId::Default => DeriveSupport::Missing(ty.clone()),
                _ => follows(self, visiting),
            },
            CollectionTypeId::Tuple => {
                if args.len() > NATIVE_TUPLE_HASH_ARITY && matches!(derive, DeriveId::Eq | DeriveId::Hash) {
                    DeriveSupport::Missing(ty.clone())
                } else {
                    follows(self, visiting)
                }
            }
            CollectionTypeId::FrozenList | CollectionTypeId::FrozenSet | CollectionTypeId::FrozenDict => match derive {
                DeriveId::Copy | DeriveId::Clone => DeriveSupport::Supported,
                DeriveId::Hash | DeriveId::Ord | DeriveId::PartialOrd | DeriveId::Default => {
                    DeriveSupport::Missing(ty.clone())
                }
                DeriveId::Debug | DeriveId::PartialEq | DeriveId::Eq => follows(self, visiting),
                _ => DeriveSupport::Unknown,
            },
        }
    }

    /// Answer for a stdlib surface type from the registry.
    pub(super) fn surface_derive_support(
        &self,
        ty: &ResolvedType,
        surface_type: SurfaceTypeId,
        args: &[ResolvedType],
        derive: DeriveId,
        assumed: &[String],
        visiting: &mut Vec<String>,
    ) -> DeriveSupport {
        match surface_types::derive_support(surface_type, derive) {
            SurfaceDeriveSupport::Implements => DeriveSupport::Supported,
            SurfaceDeriveSupport::FollowsTypeArguments => self.all_derive_support(args, derive, assumed, visiting),
            SurfaceDeriveSupport::Missing => DeriveSupport::Missing(ty.clone()),
            SurfaceDeriveSupport::NotRecorded => DeriveSupport::Unknown,
        }
    }

    /// Answer for a declared `model`, `class`, `enum` or newtype, then for its type arguments.
    ///
    /// A derive on a generic declaration bounds every type parameter, so a declaration that implements `derive` does so
    /// for type arguments that implement it too.
    pub(super) fn declared_derive_support(
        &self,
        ty: &ResolvedType,
        name: &str,
        args: &[ResolvedType],
        derive: DeriveId,
        assumed: &[String],
        visiting: &mut Vec<String>,
    ) -> DeriveSupport {
        let Some(info) = self.lookup_semantic_type_info(name) else {
            return DeriveSupport::Unknown;
        };
        let own = match info {
            TypeInfo::Model(model) => {
                Self::automatic_nominal_derive(&model.builtin_derives, model.derive_list_complete, derive, false)
                    .map(|derived| derived || Self::dunder_provides(name, &model.type_params, &model.methods, derive))
            }
            TypeInfo::Class(class) => {
                let opaque_debug = self.class_omits_automatic_debug(name, class);
                Self::automatic_nominal_derive(&class.builtin_derives, class.derive_list_complete, derive, opaque_debug)
                    .map(|derived| derived || Self::dunder_provides(name, &class.type_params, &class.methods, derive))
            }
            TypeInfo::Enum(en) => {
                if Self::enum_supports_equality(name, en, derive) {
                    Some(true)
                } else {
                    Self::automatic_nominal_derive(&en.builtin_derives, en.derive_list_complete, derive, false)
                }
            }
            TypeInfo::Newtype(newtype) if newtype.is_rusttype => {
                return self.rusttype_derive_support(ty, derive, assumed, visiting);
            }
            TypeInfo::Newtype(newtype) => self
                .newtype_derive(name, newtype, derive, visiting)
                .map(|derived| derived || Self::dunder_provides(name, &newtype.type_params, &newtype.methods, derive)),
            TypeInfo::Builtin | TypeInfo::TypeAlias => None,
        };
        match own {
            Some(true) => self.all_derive_support(args, derive, assumed, visiting),
            Some(false) => DeriveSupport::Missing(ty.clone()),
            None if self.operator_only_comparison(ty, derive).is_some() => DeriveSupport::Missing(ty.clone()),
            None => DeriveSupport::Unknown,
        }
    }

    /// A transparent rusttype has the backing type's capabilities. Use the registry for known runtime carriers
    /// and retained native evidence for foreign carriers, including a complete inventory without a Clone candidate.
    fn rusttype_derive_support(
        &self,
        ty: &ResolvedType,
        derive: DeriveId,
        assumed: &[String],
        visiting: &mut Vec<String>,
    ) -> DeriveSupport {
        if let Some((path, _, arguments, _)) = self.rust_identity_for_type(ty)
            && let Some(surface) = surface_types::from_runtime_rust_path(&path)
        {
            return self.surface_derive_support(ty, surface, &arguments, derive, assumed, visiting);
        }
        let support = self.native_derive_support(ty, derive);
        if support == DeriveSupport::Unknown
            && derive == DeriveId::Clone
            && self.native_field_clone_candidate(ty) == Some(false)
        {
            return DeriveSupport::Missing(ty.clone());
        }
        support
    }

    /// Whether a private adapter class with direct Rust state omits automatic Debug. Explicit or implied Debug stays
    /// selected and rustc verifies the native fields' implementations; a private source-only class keeps its derive.
    pub(in crate::typechecker) fn class_omits_automatic_debug(&self, name: &str, class: &ClassInfo) -> bool {
        name.starts_with('_')
            && Self::provided_derive(&class.builtin_derives, class.derive_list_complete, DeriveId::Debug) != Some(true)
            && class
                .fields
                .values()
                .any(|field| crate::symbols::resolved_type_contains_rust_path(&field.ty))
    }

    /// Whether a nominal implements `derive` through the base automatic `Clone` and `Debug` set, or through a declared
    /// or implied derive.
    ///
    /// Enum equality is checked from its payload shapes and its own method before this fallback is queried.
    pub(super) fn automatic_nominal_derive(
        builtin_derives: &[String],
        complete: bool,
        derive: DeriveId,
        opaque_debug: bool,
    ) -> Option<bool> {
        match derive {
            DeriveId::Debug if opaque_debug => None,
            DeriveId::Clone | DeriveId::Debug => Some(true),
            _ => Self::provided_derive(builtin_derives, complete, derive),
        }
    }

    /// Whether the authored equality method can supply the native `PartialEq` slot.
    fn dunder_provides(
        owner: &str,
        type_params: &[String],
        methods: &HashMap<String, MethodInfo>,
        derive: DeriveId,
    ) -> bool {
        derive == DeriveId::PartialEq
            && methods
                .get(magic_methods::comparison_as_str(ComparisonDunderId::Eq))
                .is_some_and(|method| comparison_supplies_trait(method, owner, type_params))
    }

    /// Decide enum equality conformance from the automatic payload shapes and the authored partial equality hook.
    ///
    /// An authored hook fills the equality slot. It does not change whether the payload shape qualifies for total
    /// equality. An authored hook independently gives an enum partial equality, regardless of its payload shape.
    fn enum_supports_equality(owner: &str, info: &EnumInfo, derive: DeriveId) -> bool {
        if !matches!(derive, DeriveId::Eq | DeriveId::PartialEq) {
            return false;
        }
        let authored = info
            .methods
            .get(magic_methods::comparison_as_str(ComparisonDunderId::Eq));
        if authored.is_some_and(|method| !comparison_supplies_trait(method, owner, &info.type_params)) {
            return false;
        }
        (authored.is_some() && derive == DeriveId::PartialEq) || Self::enum_payloads_support_equality(info, derive)
    }

    /// Structural enum equality requires each payload to carry the requested equality capability.
    fn enum_payloads_support_equality(info: &EnumInfo, derive: DeriveId) -> bool {
        info.variant_fields
            .values()
            .flatten()
            .all(|payload| payload_defaults_equality(payload, derive))
    }

    /// Return the structural derives lowering adds to an enum automatically.
    ///
    /// Every enum has `Debug` and `Clone`. Without an authored `__eq__`, payloads that support structural equality add
    /// `PartialEq`, and those that also exclude floating point add `Eq`. A source hook supplies the implementation
    /// itself, so this native list never requests a second, structural implementation for that slot.
    pub(in crate::typechecker) fn enum_automatic_derives(info: &EnumInfo) -> Vec<DeriveId> {
        let mut automatic = vec![DeriveId::Debug, DeriveId::Clone];
        if info.methods.contains_key(magic_methods::as_str(MagicMethodId::Eq)) {
            return automatic;
        }
        automatic.extend(
            [DeriveId::PartialEq, DeriveId::Eq]
                .into_iter()
                .filter(|derive| Self::enum_payloads_support_equality(info, *derive)),
        );
        automatic
    }

    /// Whether a comparison operator on `ty` is backed by a derive rather than a dunder: `derive` (`PartialEq` for
    /// `==` and `!=`, `PartialOrd` for the orderings) declared or implied on the type, spelled in `@rust.derive(...)`,
    /// or through the enum's automatic equality set.
    ///
    /// A dunder defines only its own operator, so the operator check dispatches a type's dunders separately and asks
    /// this only for the derived implementation.
    pub(in crate::typechecker) fn comparison_is_derived(&self, ty: &ResolvedType, derive: DeriveId) -> bool {
        let (ResolvedType::Named(name) | ResolvedType::Generic(name, _)) = ty else {
            return false;
        };
        let Some(info) = self.lookup_semantic_type_info(name) else {
            return false;
        };
        let declared = |builtin_derives: &[String]| Self::provided_derive(builtin_derives, false, derive).is_some();
        match info {
            TypeInfo::Model(model) => declared(&model.builtin_derives),
            TypeInfo::Class(class) => declared(&class.builtin_derives),
            TypeInfo::Enum(en) => declared(&en.builtin_derives) || Self::enum_automatic_derives(en).contains(&derive),
            TypeInfo::Newtype(newtype) => !newtype.is_rusttype && declared(&newtype.builtin_derives),
            TypeInfo::Builtin | TypeInfo::TypeAlias => false,
        }
    }

    /// Whether a declaration provides `derive`, from the builtin derives that its own module resolved.
    ///
    /// A derive counts together with what it implies (`Ord` implies `Eq`). `None` when the derive is absent from an
    /// incomplete list: `@rust.derive(...)` names a derive that the compiler cannot classify.
    fn provided_derive(builtin_derives: &[String], complete: bool, derive: DeriveId) -> Option<bool> {
        let provided = builtin_derives
            .iter()
            .filter_map(|name| derives::from_str(name))
            .any(|id| id == derive || derives::implied_derives(id).contains(&derive));
        (provided || complete).then_some(provided)
    }

    /// Resolve an `@derive(...)` spelling, including an import alias, to the builtin derive it names.
    ///
    /// Lowering takes a builtin derive name as the builtin derive whatever else it could name, so the relation does
    /// too; a trait adoption is resolved strictly instead ([`Self::builtin_derive_bound`]).
    pub(in crate::typechecker) fn builtin_derive_named(&self, spelling: &str) -> Option<DeriveId> {
        derives::from_str(spelling).or_else(|| {
            self.import_binding_path(spelling)
                .and_then(<[String]>::last)
                .and_then(|leaf| derives::from_str(leaf))
        })
    }

    /// Whether a non-`rusttype` newtype implements `derive`: its explicit derives first, then what lowering adds.
    ///
    /// The underlying type decides what lowering adds only until the declaring module has listed it. An omitted derive
    /// is known to be absent only when the producer classified the entire selection.
    pub(super) fn newtype_derive(
        &self,
        name: &str,
        info: &NewtypeInfo,
        derive: DeriveId,
        visiting: &mut Vec<String>,
    ) -> Option<bool> {
        let declared = Self::provided_derive(&info.builtin_derives, info.derive_list_complete, derive);
        if declared == Some(true) {
            return Some(true);
        }
        match derive {
            DeriveId::Copy if Self::newtype_underlying_is_copy(&info.underlying) => Some(true),
            DeriveId::Clone | DeriveId::Debug if !info.automatic_derives_listed => {
                if self.newtype_automatic_derive(name, info, derive, visiting) {
                    return Some(true);
                }
                declared
            }
            _ => declared,
        }
    }

    /// Whether lowering derives `Copy` (and `Clone`) for a newtype automatically: when its underlying type is a
    /// number, `bool`, `None`, a frozen string or bytes, or a tuple, `Option` or `Result` of those.
    ///
    /// This is the checked form of the rule lowering applies to the lowered underlying type (`IrType::is_copy`); a
    /// declared type that derives `Copy` does not count there, so it does not count here either.
    pub(super) fn newtype_underlying_is_copy(underlying: &ResolvedType) -> bool {
        match underlying {
            ResolvedType::Unit
            | ResolvedType::Bool
            | ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Ref(_)
            | ResolvedType::RefMut(_)
            | ResolvedType::TypeToken(_) => true,
            ResolvedType::Tuple(items) => items.iter().all(Self::newtype_underlying_is_copy),
            ResolvedType::Generic(name, args) => {
                if numerics::decimal_constructor_from_str(name).is_some() {
                    return true;
                }
                match collection_type_id(name) {
                    Some(CollectionTypeId::Option | CollectionTypeId::Result | CollectionTypeId::Tuple) => {
                        !args.is_empty() && args.iter().all(Self::newtype_underlying_is_copy)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether lowering gives a newtype `derive` automatically: `Clone` when its underlying type implements it (or is
    /// `Copy`), and `Debug` unless its underlying type is known to lack it.
    ///
    /// The newtype's own type parameters count as implementing the derive, since the derive bounds them.
    pub(super) fn newtype_automatic_derive(
        &self,
        name: &str,
        info: &NewtypeInfo,
        derive: DeriveId,
        visiting: &mut Vec<String>,
    ) -> bool {
        if visiting.iter().any(|visited| visited == name) {
            return false;
        }
        visiting.push(name.to_string());
        let support = self.derive_support_assuming(&info.underlying, derive, &info.type_params, visiting);
        visiting.pop();
        match derive {
            DeriveId::Clone => support == DeriveSupport::Supported || self.is_copy_type(&info.underlying),
            DeriveId::Debug => !matches!(support, DeriveSupport::Missing(_)),
            _ => false,
        }
    }

    /// Select the serde derives a nominal's trait adoptions imply, walking each adopted trait's supertraits.
    ///
    /// Adopting the standard library's JSON `Serialize` or `Deserialize`, directly or through a supertrait, gives the
    /// adopter the matching serde derive, as legacy emission forwards it. The walk keys on each trait's canonical
    /// identity through the current import bindings, never on its basename, and visits each trait name once.
    pub(in crate::typechecker) fn adopted_serde_derives(
        &self,
        adoptions: &[Spanned<crate::ast::TraitBound>],
    ) -> Vec<String> {
        let mut pending = adoptions
            .iter()
            .map(|adoption| adoption.node.name.clone())
            .collect::<std::collections::VecDeque<_>>();
        let mut visited = std::collections::HashSet::new();
        let mut selected = Vec::new();
        while let Some(name) = pending.pop_front() {
            if !visited.insert(name.clone()) {
                continue;
            }
            if let Some(info) = self.lookup_trait_info(&name) {
                pending.extend(
                    info.supertraits
                        .iter()
                        .map(|supertrait| self.bound_name_here(supertrait)),
                );
            }
            let path = self.derive_trait_path(&name);
            let protocol = path.split_last().and_then(|(trait_name, module)| {
                incan_lang::lang::stdlib::stdlib_json_trait_id_for_identity(module, trait_name)
            });
            let derive = match protocol {
                Some(incan_lang::lang::stdlib::StdlibJsonTraitId::Serialize) => "serde::Serialize",
                Some(incan_lang::lang::stdlib::StdlibJsonTraitId::Deserialize) => "serde::Deserialize",
                None => continue,
            };
            if !selected.iter().any(|existing| existing == derive) {
                selected.push(derive.to_owned());
            }
        }
        selected
    }

    /// Append builtin derive implications in legacy normalization order without duplicating checked selections.
    pub(in crate::typechecker) fn append_implied_derives(selected: &mut Vec<String>) {
        for (derive, implied) in derives::DERIVE_IMPLICATIONS {
            if selected.iter().any(|name| name == derives::as_str(*derive)) {
                for implied in *implied {
                    let name = derives::as_str(*implied).to_owned();
                    if !selected.contains(&name) {
                        selected.push(name);
                    }
                }
            }
        }
    }

    /// Append checked Rust derives selected by the local type's `@rust.derive(...)`, without duplicating an automatic
    /// or explicit selection. Builtins use native names; dependency macros retain their inspected exported paths.
    ///
    /// Returns whether the selection now covers that decorator completely: `false` when it also names a derive macro
    /// checking cannot resolve, or when collection recorded no facts for the type. This grants passthrough only;
    /// no expansion-dependent trait implementation is inferred.
    pub(in crate::typechecker) fn append_native_rust_derives(
        &mut self,
        type_name: &str,
        selected: &mut Vec<String>,
    ) -> bool {
        let Some(facts) = self.local_derive_facts.get(type_name) else {
            return false;
        };
        for derive in &facts.rust_builtin_derives {
            let name = derives::as_str(*derive).to_owned();
            if !selected.contains(&name) {
                selected.push(name);
            }
        }
        if let Some(paths) = self.local_rust_derive_paths.get(type_name) {
            for path in paths {
                if Self::builtin_rust_derive_path(path).is_some() {
                    continue;
                }
                let native_macro = self.checked_native_derive_macro(path);
                if native_macro.is_some() {
                    self.type_info.derivations.native_macro_paths.insert(path.clone());
                }
                if (matches!(path.as_str(), "serde::Serialize" | "serde::Deserialize") || native_macro.is_some())
                    && !selected.contains(path)
                {
                    selected.push(path.clone());
                }
            }
        }
        !facts.has_unclassified_rust_derive
    }

    /// Prove which derives lowering adds to each newtype among `declarations`, and list them with the type. Call once
    /// its declarations are collected and before any body is checked.
    ///
    /// Lowering takes them in emission order (`Debug`, then `Clone`). Every other reader of the type, here or in
    /// another module, takes this answer instead of proving the underlying type again.
    pub(in crate::typechecker) fn settle_newtype_derives(&mut self, declarations: &[Spanned<Declaration>]) {
        for declaration in declarations {
            let Declaration::Newtype(newtype) = &declaration.node else {
                continue;
            };
            let Some(id) = self.symbols.lookup(&newtype.name) else {
                continue;
            };
            let info = match self.symbols.get(id) {
                Some(symbol) if symbol.span == declaration.span => match &symbol.kind {
                    SymbolKind::Type(TypeInfo::Newtype(info)) if !info.is_rusttype => info,
                    _ => continue,
                },
                _ => continue,
            };
            let derives = [DeriveId::Debug, DeriveId::Clone]
                .into_iter()
                .filter(|derive| self.newtype_automatic_derive(&newtype.name, info, *derive, &mut Vec::new()))
                .map(|derive| derives::as_str(derive).to_string())
                .collect::<Vec<_>>();
            if let Some(symbol) = self.symbols.get_mut(id)
                && let SymbolKind::Type(TypeInfo::Newtype(info)) = &mut symbol.kind
            {
                for derive in &derives {
                    if !info.builtin_derives.contains(derive) {
                        info.builtin_derives.push(derive.clone());
                    }
                }
                info.automatic_derives_listed = true;
            }
            if let Some(identity) = self.symbols.identity_of(id).cloned() {
                self.type_info
                    .declarations
                    .newtype_automatic_derives
                    .insert(identity, derives);
            }
        }
    }

    /// Return the stdlib surface type a type name refers to, unless a source declaration owns the spelling.
    ///
    /// An imported surface type is found under its local binding, so an aliased import still counts. The canonical
    /// spelling counts only while it names no source declaration: a program's own `type JoinHandle[T] = rusttype ...`
    /// is not the runtime handle.
    pub(super) fn surface_type_named(&self, name: &str) -> Option<SurfaceTypeId> {
        self.active_surface_type_import(name).or_else(|| {
            surface_types::from_str(name)
                .filter(|_| matches!(self.lookup_type_info(name), None | Some(TypeInfo::Builtin)))
        })
    }
}

#[cfg(test)]
pub(in crate::typechecker) mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use incan_lang::interop::metadata::RustImplPredicateEvidence;
    use incan_lang::interop::{
        RustImplTemplate, RustItemMetadata, RustTraitBound, RustTraitInfo, RustTypeInfo, RustVisibility,
    };

    use super::{DeriveId, DeriveSupport, ResolvedType, RustItemKind, TypeChecker};
    use crate::loaf_index::LoafIndex;
    use crate::rust_abi_cache::{NativeFacts, RustAbiCache};

    /// How many types the deepest nested type holds one inside the other.
    const DEPTH: usize = 40;

    /// The trait that the recorded implementations supply.
    const CLONE: &str = "std::clone::Clone";

    /// An implementation of `path` for `self_type`, whose parameters `params` and `consts` declare, on the condition
    /// that each of `bounds` implements the trait named beside it.
    fn implementation(
        path: &str,
        self_type: &str,
        params: &[&str],
        consts: &[&str],
        bounds: &[(&str, &str)],
    ) -> RustImplTemplate {
        let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        RustImplTemplate {
            definition: None,
            predicate_evidence: Some(RustImplPredicateEvidence {
                static_types: Vec::new(),
                native_predicates: Vec::new(),
                native_reference: None,
                self_regions: None,
                complete: true,
            }),
            path: path.into(),
            mutable_reference: false,
            self_type: self_type.into(),
            type_params: owned(params),
            const_params: owned(consts),
            type_arguments: Vec::new(),
            bounds: bounds
                .iter()
                .map(|(self_type, path)| RustTraitBound {
                    self_type: (*self_type).into(),
                    path: (*path).into(),
                    type_arguments: Vec::new(),
                    associated_type_bindings: Vec::new(),
                })
                .collect(),
            associated_type_bindings: Vec::new(),
        }
    }

    /// The record of a trait with these implementations, which may not be all of them.
    fn relation(implementations: Vec<RustImplTemplate>) -> RustItemKind {
        RustItemKind::Trait(RustTraitInfo {
            implementation_templates_complete: false,
            is_auto_trait: None,
            compiler_provided: false,
            is_in_prelude: true,
            type_params: Vec::new(),
            bounds: Vec::new(),
            items: Vec::new(),
            implementations: implementations.into_iter().map(Into::into).collect(),
            derive_macro: None,
        })
    }

    /// Checked Rust facts where `demo::Handle` and `others` more types implement Clone, and `demo::Open` doesn't.
    /// `demo::NestedN` implements it when `demo::NestedN-1` does, a condition stated twice as for a generic field used
    /// twice. The implementations without a name of their own cover `demo::Marked` through the trait it implements,
    /// references, pairs and arrays, and `demo::Renamed` publishes `demo::inner::Original`. Of the primitives, only
    /// `str` implements it.
    pub(in crate::typechecker) fn clone_facts(others: usize) -> Result<Arc<LoafIndex>, Box<dyn std::error::Error>> {
        let nested = |level: usize| format!("demo::Nested{level}");
        let mut clones = (0..others)
            .map(|index| implementation(CLONE, &format!("demo::Other{index}"), &[], &[], &[]))
            .collect::<Vec<_>>();
        clones.push(implementation(CLONE, "demo::Handle", &[], &[], &[]));
        clones.push(implementation(CLONE, "demo::inner::Original", &[], &[], &[]));
        clones.push(implementation(CLONE, &nested(0), &[], &[], &[]));
        clones.extend((1..=DEPTH).map(|level| {
            let held = nested(level - 1);
            implementation(CLONE, &nested(level), &[], &[], &[(&held, CLONE), (&held, CLONE)])
        }));
        clones.push(implementation(CLONE, "T", &["T"], &[], &[("T", "demo::Mark")]));
        clones.push(implementation(CLONE, "&T", &["T"], &[], &[]));
        clones.push(implementation(
            CLONE,
            "(A, B)",
            &["A", "B"],
            &[],
            &[("A", CLONE), ("B", CLONE)],
        ));
        clones.push(implementation(CLONE, "[T; N]", &["T"], &["N"], &[("T", CLONE)]));
        clones.push(implementation(CLONE, "str", &[], &[], &[]));
        let marks = vec![implementation("demo::Mark", "demo::Marked", &[], &[], &[])];
        let nominals = [
            "demo::Handle",
            "demo::Open",
            "demo::Marked",
            "demo::Renamed",
            "demo::inner::Original",
        ]
        .into_iter()
        .map(str::to_owned)
        .chain((0..=DEPTH).map(nested))
        .map(|path| (path, RustItemKind::Type(RustTypeInfo::default())));
        let items = nominals
            .chain([
                (CLONE.to_owned(), relation(clones)),
                ("demo::Mark".to_owned(), relation(marks)),
            ])
            .map(|(path, kind)| {
                let item = RustItemMetadata {
                    canonical_path: path.clone(),
                    definition_path: (path == "demo::Renamed").then(|| "demo::inner::Original".to_owned()),
                    visibility: RustVisibility::Public,
                    kind,
                };
                (path, item)
            })
            .collect::<BTreeMap<_, _>>();
        let mut loaves = LoafIndex::default();
        loaves.add_rust_abi_cache(Arc::new(RustAbiCache::from_facts(
            "fixture",
            &NativeFacts::from(items),
        )?));
        Ok(Arc::new(loaves))
    }

    /// The Clone support of a Rust type, and the names of the records that the answer read.
    fn ask(loaves: &Arc<LoafIndex>, ty: &ResolvedType) -> (DeriveSupport, Vec<Vec<String>>) {
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::clone(loaves));
        let support = checker.native_derive_support(ty, DeriveId::Clone);
        let mut reads = Vec::new();
        checker.native_queries.rust_record_reads.borrow().project(&mut reads);
        (support, reads)
    }

    /// A proof reads a handful of implementations, however many other types implement Clone, and so does the answer
    /// for a type without a proof: an implementation for another named type can't be the one it needs. A nested type's
    /// proof settles each type it holds once, or its 40 levels would take 2^40 steps.
    #[test]
    fn a_native_clone_proof_reads_only_the_types_own_implementation() -> Result<(), Box<dyn std::error::Error>> {
        let mut read = Vec::new();
        for others in [10, 20] {
            let loaves = clone_facts(others)?;
            let ask = |name: &str| ask(&loaves, &ResolvedType::RustPath(name.into()));
            let (support, handle) = ask("demo::Handle");
            assert_eq!(support, DeriveSupport::Supported);
            assert!(handle.len() <= 2, "{handle:?}");
            let (support, nested) = ask(&format!("demo::Nested{DEPTH}"));
            assert_eq!(support, DeriveSupport::Supported);
            let (support, open) = ask("demo::Open");
            assert_eq!(support, DeriveSupport::Unknown);
            assert!(open.len() <= 3, "{open:?}");
            read.push([handle, nested, open]);
        }
        assert_eq!(read[0], read[1]);
        Ok(())
    }

    /// An implementation that doesn't spell the type's own name still proves it: a blanket one, one on a reference, a
    /// tuple or an array, and one of a type that is reached through a re-export under another name. The same shapes
    /// over a type without a Clone implementation stay unproved.
    #[test]
    fn an_implementation_under_another_name_proves_clone() -> Result<(), Box<dyn std::error::Error>> {
        let loaves = clone_facts(3)?;
        let native = |path: &str| ResolvedType::RustPath(path.into());
        let pair = |second: &str| ResolvedType::Tuple(vec![native("demo::Handle"), native(second)]);
        for (closed, open) in [
            (native("demo::Marked"), native("demo::Open")),
            (native("demo::Renamed"), native("demo::Open")),
            (native("[demo::Handle; 2]"), native("[demo::Open; 2]")),
            (pair("demo::Renamed"), pair("demo::Open")),
        ] {
            assert_eq!(ask(&loaves, &closed).0, DeriveSupport::Supported, "{closed:?}");
            assert_eq!(ask(&loaves, &open).0, DeriveSupport::Unknown, "{open:?}");
        }
        // A reference needs nothing of the type that it names.
        let reference = ResolvedType::Ref(Box::new(native("demo::Open")));
        assert_eq!(ask(&loaves, &reference).0, DeriveSupport::Supported);
        Ok(())
    }

    /// A primitive is proved by an implementation that names it, beside those that name a declared type.
    #[test]
    fn a_primitive_is_proved_by_the_implementation_that_names_it() -> Result<(), Box<dyn std::error::Error>> {
        let loaves = clone_facts(3)?;
        let primitive = |name: &str| ask(&loaves, &ResolvedType::RustPath(name.into())).0;
        assert_eq!(primitive("str"), DeriveSupport::Supported);
        assert_eq!(primitive("char"), DeriveSupport::Unknown);
        Ok(())
    }

    /// A union whose member is an imported Rust type has no Eq or Hash, whatever the Rust type implements, and is
    /// refused as a set element naming that member: its carrier cannot derive through a Rust implementation.
    #[test]
    fn a_union_key_refuses_an_imported_rust_member() -> Result<(), Box<dyn std::error::Error>> {
        use crate::diagnostics::errors::HashedCollectionRole;
        use crate::symbols::UNION_TYPE_NAME;
        let mut checker = TypeChecker::new();
        checker.set_loaves(clone_facts(0)?);
        for path in ["demo::Handle", "demo::Open"] {
            let member = ResolvedType::RustPath(path.into());
            let union = ResolvedType::Generic(UNION_TYPE_NAME.into(), vec![ResolvedType::Int, member.clone()]);
            for derive in [DeriveId::Eq, DeriveId::Hash] {
                assert_eq!(
                    checker.derive_support(&union, derive),
                    DeriveSupport::Missing(member.clone()),
                    "{path}"
                );
            }
            checker.refuse_unhashable_collection_member(
                HashedCollectionRole::SetElement,
                &union,
                crate::ast::Span::default(),
            );
        }
        let refusals = checker
            .errors
            .iter()
            .filter(|error| {
                error.message.contains("is an imported Rust type") && error.message.contains("cannot be a set element")
            })
            .count();
        assert_eq!(refusals, 2, "{:?}", checker.errors);
        Ok(())
    }
}
