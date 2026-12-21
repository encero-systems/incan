//! Derive support for checked types: native, collection, surface, declared, nominal and newtype derives.

use super::{
    ClassInfo, CollectionTypeId, DeriveId, DeriveSupport, EnumInfo, HashMap, MagicMethodId, MethodInfo, NewtypeInfo,
    ResolvedType, RustItemKind, Spanned, SurfaceDeriveSupport, SurfaceTypeId, TypeChecker, TypeInfo,
    collection_type_id, derives, is_relation_derive, magic_methods, needs_total_comparison, numerics,
    payload_defaults_equality, surface_types,
};
use crate::typechecker::derive_contract::standard_comparison_signature;
use incan_lang::lang::magic_methods::ComparisonDunderId;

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
            // The baked `'static` string and bytes are `Copy` and ordered; whether they have a `Default` is not
            // recorded.
            ResolvedType::FrozenStr | ResolvedType::FrozenBytes => {
                if derive == DeriveId::Default {
                    DeriveSupport::Unknown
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
            // The frozen collections are baked slices: `Clone`, `Debug`, `PartialEq` and `Eq` follow their contents;
            // none hashes or orders, and the remaining derive support is not recorded.
            ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) => match derive {
                DeriveId::Hash | DeriveId::Ord | DeriveId::PartialOrd => DeriveSupport::Missing(ty.clone()),
                DeriveId::Clone | DeriveId::Debug | DeriveId::PartialEq | DeriveId::Eq => {
                    self.derive_support_assuming(inner, derive, assumed, visiting)
                }
                _ => DeriveSupport::Unknown,
            },
            ResolvedType::FrozenDict(key, value) => match derive {
                DeriveId::Hash | DeriveId::Ord | DeriveId::PartialOrd => DeriveSupport::Missing(ty.clone()),
                DeriveId::Clone | DeriveId::Debug | DeriveId::PartialEq | DeriveId::Eq => {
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
                        DeriveId::Ord | DeriveId::Default => DeriveSupport::Unknown,
                        _ => DeriveSupport::Supported,
                    };
                }
                if let Some(collection) = collection_type_id(name) {
                    return self.collection_derive_support(ty, collection, args, derive, assumed, visiting);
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

    /// Ask the native Clone relation used by explicit expressions. Copy also accepts its recorded unconditional
    /// implementation or a solved fixed-array template. A similarly named method supplies neither trait.
    pub(super) fn native_derive_support(&self, ty: &ResolvedType, derive: DeriveId) -> DeriveSupport {
        let paths = derives::rust_ownership_trait_paths(derive);
        if paths.is_empty() {
            return DeriveSupport::Unknown;
        }
        if derive == DeriveId::Clone {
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
            Self::rust_type_metadata_implements_trait(&metadata, path, definition.as_deref())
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
                DeriveId::Hash | DeriveId::Ord | DeriveId::PartialOrd => DeriveSupport::Missing(ty.clone()),
                DeriveId::Clone | DeriveId::Debug | DeriveId::PartialEq | DeriveId::Eq => follows(self, visiting),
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
            TypeInfo::Model(model) => self
                .automatic_nominal_derive(name, &model.derives, &model.traits, derive, false)
                .map(|derived| derived || Self::dunder_provides(name, &model.type_params, &model.methods, derive)),
            TypeInfo::Class(class) => {
                let opaque_debug = self.class_omits_automatic_debug(name, class);
                self.automatic_nominal_derive(name, &class.derives, &class.traits, derive, opaque_debug)
                    .map(|derived| derived || Self::dunder_provides(name, &class.type_params, &class.methods, derive))
            }
            TypeInfo::Enum(en) => {
                if Self::enum_supports_equality(name, en, derive) {
                    Some(true)
                } else {
                    self.automatic_nominal_derive(name, &en.derives, &en.traits, derive, false)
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
            && self.declared_derive(name, &class.derives, &class.traits, DeriveId::Debug) != Some(true)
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
        &self,
        name: &str,
        derive_names: &[String],
        trait_names: &[String],
        derive: DeriveId,
        opaque_debug: bool,
    ) -> Option<bool> {
        match derive {
            DeriveId::Debug if opaque_debug => None,
            DeriveId::Clone | DeriveId::Debug => Some(true),
            _ => self.declared_derive(name, derive_names, trait_names, derive),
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
                .is_some_and(|method| {
                    standard_comparison_signature(method, method.owner.as_deref().unwrap_or(owner), type_params)
                })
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
        if authored.is_some_and(|method| !standard_comparison_signature(method, owner, &info.type_params)) {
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
        let declared =
            |derives: &[String], traits: &[String]| self.declared_derive(name, derives, traits, derive) == Some(true);
        match info {
            TypeInfo::Model(model) => declared(&model.derives, &model.traits),
            TypeInfo::Class(class) => declared(&class.derives, &class.traits),
            TypeInfo::Enum(en) => {
                declared(&en.derives, &en.traits) || Self::enum_automatic_derives(en).contains(&derive)
            }
            TypeInfo::Newtype(newtype) => {
                !newtype.is_rusttype && self.newtype_declared_derive(newtype, derive) == Some(true)
            }
            TypeInfo::Builtin | TypeInfo::TypeAlias => false,
        }
    }

    /// Whether a declared type provides `derive` through its own derive list, trait adoptions and `@rust.derive`.
    ///
    /// A derive counts together with what it implies (`Ord` implies `Eq`), under its own name or an import alias, and a
    /// trait adoption counts when it names the builtin trait, except `Hash`: a set or dict hashes a type only through
    /// the derive, and the `__hash__` an adopter of `std.derives.comparison.Hash` defines is an ordinary method
    /// (#1822). A type declared in another module, or with a `@rust.derive(...)` the compiler cannot classify,
    /// answers `None` when the derive is absent from what is known.
    pub(super) fn declared_derive(
        &self,
        name: &str,
        derive_names: &[String],
        trait_names: &[String],
        derive: DeriveId,
    ) -> Option<bool> {
        let local = self.local_derive_facts.get(name);
        let native = local
            .into_iter()
            .flat_map(|facts| facts.rust_builtin_derives.iter().copied());
        let complete = local.is_some_and(|facts| !facts.has_unclassified_rust_derive);
        self.derive_from_declaration(derive_names, trait_names, native, complete, derive)
    }

    /// Resolve a newtype's derives using the evidence carried by its declaration across module and Loaf boundaries.
    fn newtype_declared_derive(&self, info: &NewtypeInfo, derive: DeriveId) -> Option<bool> {
        let native = info
            .rust_builtin_derives
            .iter()
            .filter_map(|name| derives::from_str(name));
        self.derive_from_declaration(&info.derives, &info.traits, native, info.derive_list_complete, derive)
    }

    /// Combine the source and native derive lists with trait adoptions and the builtin implication table.
    fn derive_from_declaration(
        &self,
        derive_names: &[String],
        trait_names: &[String],
        native: impl Iterator<Item = DeriveId>,
        complete: bool,
        derive: DeriveId,
    ) -> Option<bool> {
        let provided = derive_names
            .iter()
            .filter_map(|spelling| self.builtin_derive_named(spelling))
            .chain(
                trait_names
                    .iter()
                    .filter_map(|spelling| self.builtin_derive_bound(spelling))
                    .filter(|adopted| *adopted != DeriveId::Hash),
            )
            .chain(native)
            .any(|id| id == derive || derives::implied_derives(id).contains(&derive));
        if provided {
            return Some(true);
        }
        complete.then_some(false)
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
    /// An omitted derive is known to be absent only when the producer classified the entire selection.
    pub(super) fn newtype_derive(
        &self,
        name: &str,
        info: &NewtypeInfo,
        derive: DeriveId,
        visiting: &mut Vec<String>,
    ) -> Option<bool> {
        let declared = self.newtype_declared_derive(info, derive);
        if declared == Some(true) {
            return Some(true);
        }
        match derive {
            DeriveId::Copy if Self::newtype_underlying_is_copy(&info.underlying) => Some(true),
            DeriveId::Clone | DeriveId::Debug => {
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
                pending.extend(info.supertraits.iter().map(|(supertrait, _)| supertrait.clone()));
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

    /// Return the derive names lowering adds to a newtype automatically, in emission order (`Debug`, then `Clone`).
    ///
    /// Recorded for lowering with the newtype's construction facts, so lowering and this relation agree on what a
    /// newtype implements.
    pub(in crate::typechecker) fn newtype_automatic_derive_names(&self, name: &str, info: &NewtypeInfo) -> Vec<String> {
        [DeriveId::Debug, DeriveId::Clone]
            .into_iter()
            .filter(|derive| self.newtype_automatic_derive(name, info, *derive, &mut Vec::new()))
            .map(|derive| derives::as_str(derive).to_string())
            .collect()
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
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use incan_lang::interop::metadata::RustImplPredicateEvidence;
    use incan_lang::interop::{
        RustImplTemplate, RustItemMetadata, RustTraitBound, RustTraitInfo, RustTypeInfo, RustVisibility,
    };

    use super::{DeriveId, DeriveSupport, ResolvedType, RustItemKind, TypeChecker};
    use crate::loaf_index::LoafIndex;
    use crate::rust_abi_cache::{RustAbiCache, encode_rust_abi_cache};

    /// How many types the deepest nested type holds one inside the other.
    const DEPTH: usize = 40;

    /// Checked Rust facts where `demo::Handle` and `others` more types implement Clone, and `demo::Open` doesn't.
    /// `demo::Nested1` and up implement it when the type one level down does, which each of them requires twice.
    fn clone_facts(others: usize) -> Result<Arc<LoafIndex>, Box<dyn std::error::Error>> {
        let clone = "std::clone::Clone";
        let nested = |level: usize| format!("demo::Nested{level}");
        let implementations = (0..others)
            .map(|index| (format!("demo::Other{index}"), None))
            .chain([("demo::Handle".to_owned(), None), (nested(0), None)])
            .chain((1..=DEPTH).map(|level| (nested(level), Some(nested(level - 1)))))
            .map(|(self_type, held)| {
                let bound = held.map(|self_type| RustTraitBound {
                    self_type,
                    path: clone.into(),
                    type_arguments: Vec::new(),
                    associated_type_bindings: Vec::new(),
                });
                RustImplTemplate {
                    definition: None,
                    predicate_evidence: Some(RustImplPredicateEvidence {
                        static_types: Vec::new(),
                        native_predicates: Vec::new(),
                        native_reference: None,
                        self_regions: None,
                        complete: true,
                    }),
                    path: clone.into(),
                    mutable_reference: false,
                    self_type,
                    type_params: Vec::new(),
                    const_params: Vec::new(),
                    type_arguments: Vec::new(),
                    bounds: [bound.clone(), bound].into_iter().flatten().collect(),
                    associated_type_bindings: Vec::new(),
                }
                .into()
            })
            .collect();
        let relation = RustItemKind::Trait(RustTraitInfo {
            implementation_templates_complete: false,
            is_auto_trait: None,
            compiler_provided: false,
            is_in_prelude: true,
            type_params: Vec::new(),
            bounds: Vec::new(),
            items: Vec::new(),
            implementations,
            derive_macro: None,
        });
        let nominals = ["demo::Handle".to_owned(), "demo::Open".to_owned()]
            .into_iter()
            .chain((0..=DEPTH).map(nested))
            .map(|path| (path, RustItemKind::Type(RustTypeInfo::default())));
        let items = nominals
            .chain([(clone.to_owned(), relation)])
            .map(|(path, kind)| {
                let item = RustItemMetadata {
                    canonical_path: path.clone(),
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind,
                };
                (path, item)
            })
            .collect::<BTreeMap<_, _>>();
        let mut loaves = LoafIndex::default();
        loaves.add_rust_abi_cache(Arc::new(RustAbiCache::decode_owned(encode_rust_abi_cache(&items)?)?));
        Ok(Arc::new(loaves))
    }

    /// A proof reads the type's own Clone implementation, however many other types implement Clone. Only a type
    /// without a proof is compared with every implementation, because any of them could be the one it needs. A nested
    /// type's proof settles each type it holds once, or its 40 levels would take 2^40 steps.
    #[test]
    fn a_native_clone_proof_reads_only_the_types_own_implementation() -> Result<(), Box<dyn std::error::Error>> {
        let mut proved = Vec::new();
        for others in [10, 20] {
            let loaves = clone_facts(others)?;
            let ask = |name: &str| {
                let mut checker = TypeChecker::new();
                checker.set_loaves(Arc::clone(&loaves));
                let support = checker.native_derive_support(&ResolvedType::RustPath(name.into()), DeriveId::Clone);
                let mut reads = Vec::new();
                checker.native_queries.rust_record_reads.borrow().project(&mut reads);
                (support, reads)
            };
            let (support, reads) = ask("demo::Handle");
            assert_eq!(support, DeriveSupport::Supported);
            assert!(reads.len() <= 2, "{reads:?}");
            let (support, nested_reads) = ask(&format!("demo::Nested{DEPTH}"));
            assert_eq!(support, DeriveSupport::Supported);
            proved.push((reads, nested_reads));
            let (support, reads) = ask("demo::Open");
            assert_eq!(support, DeriveSupport::Unknown);
            assert!(reads.len() > others, "{reads:?}");
        }
        assert_eq!(proved[0], proved[1]);
        Ok(())
    }
}
