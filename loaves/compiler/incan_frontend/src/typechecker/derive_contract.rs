//! Declaration checks of the derive contract (#1871).
//!
//! A `@derive(...)` on a `model`, `class`, `enum` or newtype passes to the generated program as the matching Rust
//! derive, which holds only when the declaration meets what the derive needs of it. These checks refuse at check time,
//! with `INCAN-T0001`, the declarations whose build used to fail:
//!
//! - a derive whose trait a member type does not implement, as the derive relation answers it: `@derive(Copy)` over a
//!   `str` field, `@derive(Eq)` over a `float` field, `@derive(Default)` over a field that declares no default and
//!   whose type has none; a derive counts together with what it implies, so `@derive(Ord)` needs `Eq` of its members
//!   too;
//! - `@derive(PartialOrd)` on a type that does not provide `PartialEq`;
//! - a derive on a declaration kind it does not apply to: `Validate` off a model, `Default` on an enum;
//! - a comparison dunder or `__str__` whose declaration does not have the signature its operator or builtin calls it
//!   with.
//!
//! A type that defines a dunder is also refused when it derives what provides the same behavior (#1872): `__str__`
//! with `Display`, `__eq__` or `__ne__` with `Eq` or `PartialEq`, and an ordering dunder with `Ord` or `PartialOrd`,
//! each also through a derive that implies it or through `@rust.derive(...)`. A comparison dunder inherited from a
//! class conflicts in the same way. An inherited `__str__` or one supplied by an adopted trait also conflicts with
//! `Display`. The generated program would implement the trait twice, or give the dunder's operator a different
//! meaning from the derived ones.
//!
//! Beside a `Hash` derive, written or through `@rust.derive(...)`, a `__hash__` the type declares, inherits or gets
//! from the default body of a trait it adopts is refused, since a set or dict hashes through the derive and never
//! calls it, and so are an `__eq__` and `__ne__` that compare two values of the type, wherever the type gets them:
//! equal values must hash equally, and the derived hash covers every field while the authored equality need not. An
//! operator-only `__eq__`, which supplies no `Eq`, stays accepted, and so does a trait's default `__ne__`, which
//! follows the type's `__eq__`. A trait default whose own derive is written gives way to the derive.
//!
//! The automatic `Clone` and `Debug` of a model, class or enum are refused separately (`INCAN-T0113`), and a member
//! type the relation cannot decide is never refused.

use std::collections::{HashMap, HashSet};

use super::TypeChecker;
use super::collect::decorators::{decorators_named, positional_derive_names};
use super::derive_requirements::DeriveSupport;
use crate::ast::{Decorator, MethodDecl, Receiver, Span, Spanned};
use crate::diagnostics::CompileError;
use crate::diagnostics::errors::{self, DerivedMember};
use crate::symbols::{ClassInfo, MethodInfo, ResolvedType, TypeBoundInfo, TypeInfo};
use incan_lang::lang::decorators::DecoratorId;
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::keywords::{self, KeywordId};
use incan_lang::lang::magic_methods::{self, ComparisonDunderId, MagicMethodId};
use incan_lang::lang::traits::TraitId;

#[cfg(test)]
mod tests;

/// The declaration kinds a derive is written on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::typechecker) enum DerivedKind {
    /// A `model` declaration.
    Model,
    /// A `class` declaration.
    Class,
    /// An `enum` declaration.
    Enum,
    /// A `newtype` declaration (not a `rusttype`).
    Newtype,
}

impl DerivedKind {
    /// The declaration keyword, as diagnostics name the kind.
    fn keyword(self) -> &'static str {
        keywords::as_str(match self {
            Self::Model => KeywordId::Model,
            Self::Class => KeywordId::Class,
            Self::Enum => KeywordId::Enum,
            Self::Newtype => KeywordId::Newtype,
        })
    }

    /// Whether the kind carries the automatic `Clone` and `Debug` derives whose member requirements `INCAN-T0113`
    /// already refuses.
    fn has_automatic_clone_and_debug(self) -> bool {
        !matches!(self, Self::Newtype)
    }
}

/// One member whose type a derive's trait must hold for: a field, an enum payload or a newtype's underlying type.
struct DerivedDeclarationMember<'a> {
    /// Which member it is, as diagnostics name it.
    member: DerivedMember<'a>,
    /// The member's checked type.
    ty: ResolvedType,
    /// Whether the member declares a default, which `Default` takes instead of the type's own.
    has_default: bool,
    span: Span,
}

/// A builtin derive as written in `@derive(...)`, with its spelling and where it is written.
struct WrittenDerive {
    /// The builtin derive the spelling names, through an import alias too.
    id: DeriveId,
    /// The derive as the source spells it, bare or module-qualified, for diagnostics.
    spelling: String,
    /// Where the derive is written.
    span: Span,
}

/// Return the partial comparison capability for the operator slot named by this dunder.
pub(super) fn comparison_slot_derive(dunder: ComparisonDunderId) -> DeriveId {
    match dunder {
        ComparisonDunderId::Eq | ComparisonDunderId::Ne => DeriveId::PartialEq,
        ComparisonDunderId::Lt | ComparisonDunderId::Le | ComparisonDunderId::Gt | ComparisonDunderId::Ge => {
            DeriveId::PartialOrd
        }
    }
}

/// The method the stdlib `Hash` trait declares. A set or dict hashes a type only through `@derive(Hash)` (or `Hash` in
/// `@rust.derive(...)`), never through this method, so no type meeting a `Hash` bound provides it.
pub(in crate::typechecker) const HASH_DUNDER: &str = "__hash__";

/// Where a type gets a method that is refused beside its `Hash` derive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MethodSource<'a> {
    /// The declaration itself defines it.
    Declared,
    /// A class the type extends defines it.
    Inherited(&'a str),
    /// The default body of a trait the type adopts supplies it.
    TraitDefault(&'a str),
}

/// The `Hash` derive a declaration carries, as written: its spelling and the decorator it is written in.
#[derive(Debug, Clone, Copy)]
struct HashDerive<'a> {
    spelling: &'a str,
    decorator: &'static str,
}

/// One method beside a `Hash` derive: its name, where the type gets it, and whether it supplies the type's equality.
#[derive(Debug, Clone, Copy)]
struct BesideHash<'a> {
    dunder: &'a str,
    source: MethodSource<'a>,
    supplies_equality: bool,
}

/// Refuse a method beside a `Hash` derive that would make hashing disagree with the program as written.
///
/// An authored `__hash__` never runs: a set or dict hashes through the derive. An authored `__eq__` or `__ne__` that
/// supplies the type's equality (`supplies_equality`) can call two values equal that the derive, which hashes every
/// field, hashes differently, so a dict would keep two equal keys apart; equal values must hash equally, and the hash
/// cannot be authored. An operator-only one, such as `__eq__` building a query expression, supplies no equality of
/// the type's values and is left alone. Returns `None` for any other method.
///
/// The hint is what the author of the type can do: a method the type declares is removed (with a `with Hash` adoption
/// that requires it, `adopts_hash`), while one it inherits or gets from a trait stays, so the derive is dropped, or the
/// base or the adoption changed.
fn hash_dunder_beside_hash_derive(
    kind: DerivedKind,
    owner_name: &str,
    method: BesideHash<'_>,
    derive: HashDerive<'_>,
    adopts_hash: bool,
    span: Span,
) -> Option<CompileError> {
    let BesideHash {
        dunder,
        source,
        supplies_equality,
    } = method;
    let owner_kind = kind.keyword();
    let HashDerive { spelling, decorator } = derive;
    let gets = match source {
        MethodSource::Declared => format!("defines {dunder}"),
        MethodSource::Inherited(ancestor) => format!("inherits {dunder} from '{ancestor}'"),
        MethodSource::TraitDefault(trait_name) => {
            format!("gets {dunder} from the default body of trait '{trait_name}'")
        }
    };
    let derives = if decorator == RUST_DERIVE_DECORATOR {
        format!("derives {spelling} through {decorator}")
    } else {
        format!("derives {spelling}")
    };
    let drop_derive = format!("drop {spelling} from {decorator}(...) on '{owner_name}'");
    let kept_elsewhere = match source {
        MethodSource::Declared => None,
        MethodSource::Inherited(ancestor) => Some(format!(
            "{}, or remove {dunder} from '{ancestor}'",
            capitalized(&drop_derive)
        )),
        MethodSource::TraitDefault(trait_name) => Some(format!(
            "{}, or stop adopting '{trait_name}'",
            capitalized(&drop_derive)
        )),
    };
    let (message, hint) = if dunder == HASH_DUNDER {
        let removal = if adopts_hash {
            "Remove the __hash__ method and the 'with Hash' adoption that requires it"
        } else {
            "Remove the __hash__ method"
        };
        (
            format!(
                "{owner_kind} '{owner_name}' {gets} and {derives}: a set or dict hashes through the Hash derive and \
                 never calls {dunder}"
            ),
            kept_elsewhere
                .unwrap_or_else(|| format!("{removal}; the Hash derive hashes every field of '{owner_name}'")),
        )
    } else if supplies_equality
        && magic_methods::comparison_from_str(dunder)
            .is_some_and(|comparison| comparison_slot_derive(comparison) == DeriveId::PartialEq)
    {
        (
            format!(
                "{owner_kind} '{owner_name}' {gets} and {derives}: equal values must hash equally, and the derived \
                 Hash hashes every field, which {dunder} need not compare"
            ),
            kept_elsewhere.unwrap_or_else(|| {
                format!(
                    "Add Eq beside {spelling} in {decorator}(...) and remove the {dunder} method, or {drop_derive} and \
                     do not use '{owner_name}' as a set element or dict key"
                )
            }),
        )
    } else {
        return None;
    };
    Some(
        CompileError::type_error(message, span)
            .with_stable_code("INCAN-T0001")
            .with_hint(hint),
    )
}

/// The decorator a native derive is written in.
const RUST_DERIVE_DECORATOR: &str = "@rust.derive";

/// A derive a declaration carries: its spelling, what it names, where it is written and the decorator it is written in.
#[derive(Debug, Clone, Copy)]
struct DeriveProvider<'a> {
    spelling: &'a str,
    id: DeriveId,
    span: Span,
    decorator: &'static str,
}

/// The derives a declaration carries, written in `@derive(...)` or `@rust.derive(...)`.
struct DeriveProviders<'a>(Vec<DeriveProvider<'a>>);

impl DeriveProviders<'_> {
    /// The first derive that is, or implies, `wanted`.
    fn of(&self, wanted: DeriveId) -> Option<&DeriveProvider<'_>> {
        self.0.iter().find(|provider| {
            std::iter::once(provider.id)
                .chain(derives::implied_derives(provider.id).iter().copied())
                .any(|provided| provided == wanted)
        })
    }
}

/// `text` with its first letter in upper case, to open a hint.
fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// Return the behavior a derive and a custom dunder cannot both supply (#1872).
fn conflicting_derive(dunder: &str) -> Option<DeriveId> {
    if dunder == magic_methods::as_str(MagicMethodId::Str) {
        return Some(DeriveId::Display);
    }
    magic_methods::comparison_from_str(dunder).map(comparison_slot_derive)
}

impl TypeChecker {
    /// Check the derive contract of one declaration: its derives' member requirements, their applicability, and its
    /// dunder signatures (#1871).
    ///
    /// `name` is the declared type, whose checked [`TypeInfo`] supplies the member types (inherited class fields
    /// included) and the methods; the AST supplies where each member and method is written. `member_spans` is keyed by
    /// field or variant name, and a newtype's underlying type by the empty name.
    pub(in crate::typechecker) fn check_derive_contract(
        &mut self,
        kind: DerivedKind,
        name: &str,
        decorators: &[Spanned<Decorator>],
        member_spans: &HashMap<&str, Span>,
        methods: &[Spanned<MethodDecl>],
    ) {
        let Some(info) = self.lookup_type_info(name).cloned() else {
            return;
        };
        let written = self.written_builtin_derives(decorators);
        let fallback_span = written.first().map_or_else(Span::default, |derive| derive.span);
        let members = Self::derived_declaration_members(&info, member_spans, fallback_span);
        let type_params = match &info {
            TypeInfo::Model(model) => model.type_params.clone(),
            TypeInfo::Class(class) => class.type_params.clone(),
            TypeInfo::Enum(en) => en.type_params.clone(),
            TypeInfo::Newtype(newtype) => newtype.type_params.clone(),
            TypeInfo::Builtin | TypeInfo::TypeAlias => return,
        };
        for derive in &written {
            if !self.refuse_inapplicable_derive(kind, name, derive) {
                self.refuse_unmet_member_requirements(kind, name, derive, &members, &type_params);
            }
        }
        self.refuse_partial_order_without_equality(kind, name, &written, &type_params);
        self.refuse_mismatched_dunder_signatures(name, &info, methods, &type_params);
        self.refuse_dunders_beside_their_derives(kind, name, decorators, &written, methods, &info);
    }

    /// Find a comparison method relevant to `derive` whose declared signature only supplies an operator.
    /// The caller decides whether the capability is missing, since another method or derive may supply it.
    pub(super) fn operator_only_comparison(
        &self,
        ty: &ResolvedType,
        derive: DeriveId,
    ) -> Option<(&'static str, &MethodInfo)> {
        let ordering = matches!(derive, DeriveId::Ord | DeriveId::PartialOrd);
        if !ordering && !matches!(derive, DeriveId::Eq | DeriveId::PartialEq) {
            return None;
        }
        let (ResolvedType::Named(owner) | ResolvedType::Generic(owner, _)) = ty else {
            return None;
        };
        let (methods, type_params) = comparison_methods(self.lookup_semantic_type_info(owner)?)?;
        magic_methods::COMPARISON_DUNDERS.iter().find_map(|dunder| {
            if comparison_slot_derive(dunder.id) == DeriveId::PartialOrd && !ordering {
                return None;
            }
            let method = methods.get(dunder.canonical)?;
            (!comparison_supplies_trait(method, owner, type_params)).then_some((dunder.canonical, method))
        })
    }

    /// Explain why the failed trait operation cannot use an operator-only method, retaining the caller's diagnostic.
    pub(super) fn explain_operator_only_comparison(
        &self,
        error: CompileError,
        holder: &ResolvedType,
        derive: DeriveId,
    ) -> CompileError {
        self.add_operator_comparison_context(error, holder, derive, None)
    }

    /// Refuse a built-in operation that compares values of a type known not to implement the comparison, such as
    /// `list.count` over a model without `Eq`. The refusal says what the declaration needs, or why an operator-only
    /// method cannot supply it.
    pub(super) fn refuse_operation_without_comparison(
        &mut self,
        ty: &ResolvedType,
        derive: DeriveId,
        operation: &str,
        span: Span,
    ) {
        let DeriveSupport::Missing(holder) = self.derive_support(ty, derive) else {
            return;
        };
        let error = if self.operator_only_comparison(&holder, derive).is_some() {
            let error = CompileError::type_error(
                format!(
                    "`{operation}` requires `{}` to provide `{}`",
                    self.diagnostic_type(ty),
                    derives::as_str(derive)
                ),
                span,
            );
            self.explain_operator_only_comparison(error, &holder, derive)
        } else {
            errors::operator_not_provided(
                &self.diagnostic_type(ty),
                &self.diagnostic_type(&holder),
                operation,
                derives::as_str(DeriveId::Eq),
                self.is_user_operator_receiver(&holder)
                    .then_some(magic_methods::as_str(MagicMethodId::Eq)),
                span,
            )
        };
        self.errors.push(error);
    }

    /// Add the declared operator signature and the remedy for the source context that needs a comparison trait.
    pub(super) fn add_operator_comparison_context(
        &self,
        error: CompileError,
        holder: &ResolvedType,
        derive: DeriveId,
        hint: Option<&str>,
    ) -> CompileError {
        let Some((dunder, method)) = self.operator_only_comparison(holder, derive) else {
            return error;
        };
        error
            .with_note(format!(
                "`{}` declares `{}`, which cannot supply `{}`",
                self.diagnostic_type(holder),
                self.method_sig_string_named(dunder, method),
                derives::as_str(derive),
            ))
            .with_hint(hint.map(str::to_owned).unwrap_or_else(|| format!(
                "Use a type that provides `{}`, or move the custom operation to a named method and supply `{dunder}(self, other: Self) -> bool`",
                derives::as_str(derive),
            )))
    }

    /// Add comparison signature context when a generic argument fails a standard comparison bound.
    pub(super) fn explain_comparison_bound(
        &self,
        error: CompileError,
        argument: &ResolvedType,
        bound: &str,
    ) -> CompileError {
        let Some(derive @ (DeriveId::Eq | DeriveId::PartialEq | DeriveId::Ord | DeriveId::PartialOrd)) =
            self.builtin_derive_bound(bound)
        else {
            return error;
        };
        match self.derive_support(argument, derive) {
            DeriveSupport::Missing(holder) => self.explain_operator_only_comparison(error, &holder, derive),
            DeriveSupport::Supported | DeriveSupport::Unknown => error,
        }
    }

    /// Refuse each declared or inherited comparison dunder beside a derive that provides the same behavior.
    ///
    /// A written derive counts together with what it implies, so `__eq__` beside `@derive(Ord)` is refused; a builtin
    /// derive spelled in `@rust.derive(...)` counts as written. Beside a `Hash` derive, the methods that would make
    /// hashing disagree with the program are refused first ([`Self::refuse_beside_hash_derive`]).
    fn refuse_dunders_beside_their_derives(
        &mut self,
        kind: DerivedKind,
        name: &str,
        decorators: &[Spanned<Decorator>],
        written: &[WrittenDerive],
        methods: &[Spanned<MethodDecl>],
        info: &TypeInfo,
    ) {
        let rust_derives = self
            .local_derive_facts
            .get(name)
            .map(|facts| facts.rust_builtin_derives.clone())
            .unwrap_or_default();
        if written.is_empty() && rust_derives.is_empty() {
            return;
        }
        let rust_span = decorators_named(decorators, &self.symbols, DecoratorId::RustDerive)
            .next()
            .map_or_else(Span::default, |decorator| decorator.span);
        let providers = DeriveProviders(
            written
                .iter()
                .map(|derive| DeriveProvider {
                    spelling: derive.spelling.as_str(),
                    id: derive.id,
                    span: derive.span,
                    decorator: "@derive",
                })
                .chain(rust_derives.iter().map(|id| DeriveProvider {
                    spelling: derives::as_str(*id),
                    id: *id,
                    span: rust_span,
                    decorator: RUST_DERIVE_DECORATOR,
                }))
                .collect(),
        );
        let declared = methods
            .iter()
            .map(|method| (method.node.name.as_str(), None, Some(method.span)));
        let inherited_names = magic_methods::COMPARISON_DUNDERS
            .iter()
            .map(|dunder| dunder.canonical)
            .chain(std::iter::once(HASH_DUNDER));
        let inherited = inherited_names.filter_map(|dunder| {
            let TypeInfo::Class(class) = info else { return None };
            let method = class.methods.get(dunder)?;
            if method.alias_of.is_some() {
                return None;
            }
            let owner = self.inherited_comparison_owner(class, method)?;
            Some((dunder, Some(owner), None))
        });
        let gotten = declared.chain(inherited).collect::<Vec<_>>();
        let (mut conflicts, refused) = self.refuse_beside_hash_derive(kind, name, info, &providers, &gotten);
        for &(dunder, ancestor, method_span) in &gotten {
            if refused.contains(dunder) {
                continue;
            }
            if let Some(provider) = conflicting_derive(dunder).and_then(|conflicting| providers.of(conflicting)) {
                conflicts.push(errors::dunder_conflicts_with_derive(
                    kind.keyword(),
                    name,
                    dunder,
                    provider.spelling,
                    ancestor,
                    method_span.unwrap_or(provider.span),
                ));
            }
        }
        self.errors.extend(conflicts);
        // A `__str__` inherited from a class the type extends or supplied by a trait it adopts gives the type its
        // display as a declared one does, so it conflicts with a derived `Display` too.
        let str_method = magic_methods::as_str(MagicMethodId::Str);
        if let Some(display) = written.iter().find(|derive| derive.id == DeriveId::Display)
            && !methods.iter().any(|method| method.node.name == str_method)
            && self.nominal_defines_str(name, 0)
        {
            self.errors.push(errors::dunder_conflicts_with_derive(
                kind.keyword(),
                name,
                str_method,
                display.spelling.as_str(),
                None,
                display.span,
            ));
        }
    }

    /// Refuse each method a type declares, inherits (`gotten`) or gets from a trait's default body beside a `Hash`
    /// derive that would make hashing disagree with the program ([`hash_dunder_beside_hash_derive`]); returns the
    /// refusals and the names they cover. A declared or inherited dunder whose own derive is also written is left to
    /// that conflict, which says what to remove.
    fn refuse_beside_hash_derive<'a>(
        &self,
        kind: DerivedKind,
        name: &str,
        info: &TypeInfo,
        providers: &DeriveProviders<'_>,
        gotten: &[(&'a str, Option<&str>, Option<Span>)],
    ) -> (Vec<CompileError>, HashSet<&'a str>) {
        let mut refusals = Vec::new();
        let mut refused = HashSet::new();
        let Some(hash) = providers.of(DeriveId::Hash) else {
            return (refusals, refused);
        };
        let derive = HashDerive {
            spelling: hash.spelling,
            decorator: hash.decorator,
        };
        let adopts_hash = adopted_traits(info)
            .iter()
            .any(|adoption| self.bound_is_builtin_trait(adoption, TraitId::Hash));
        let supplies_equality = |dunder: &str| {
            comparison_methods(info)
                .and_then(|(methods, type_params)| methods.get(dunder).map(|method| (method, type_params)))
                .is_some_and(|(method, type_params)| comparison_supplies_trait(method, name, type_params))
        };
        for &(dunder, ancestor, method_span) in gotten {
            if conflicting_derive(dunder).is_some_and(|conflicting| providers.of(conflicting).is_some()) {
                continue;
            }
            let method = BesideHash {
                dunder,
                source: ancestor.map_or(MethodSource::Declared, MethodSource::Inherited),
                supplies_equality: supplies_equality(dunder),
            };
            let span = method_span.unwrap_or(hash.span);
            if let Some(error) = hash_dunder_beside_hash_derive(kind, name, method, derive, adopts_hash, span) {
                refusals.push(error);
                refused.insert(dunder);
            }
        }
        let gotten_names = gotten.iter().map(|(dunder, _, _)| *dunder).collect::<HashSet<_>>();
        for (trait_name, dunder, method) in self.trait_default_methods(info, &gotten_names) {
            if conflicting_derive(dunder).is_some_and(|conflicting| providers.of(conflicting).is_some()) {
                continue;
            }
            let method = BesideHash {
                dunder,
                source: MethodSource::TraitDefault(&trait_name),
                supplies_equality: comparison_supplies_trait(&method, name, &[]),
            };
            refusals.extend(hash_dunder_beside_hash_derive(
                kind,
                name,
                method,
                derive,
                adopts_hash,
                hash.span,
            ));
        }
        (refusals, refused)
    }

    /// The `__eq__` and `__hash__` a type gets from the default body of a trait it adopts (or a supertrait of one),
    /// named by the adopted trait, other than those it declares or inherits (`gotten`), which take their place. A
    /// default `__ne__` is not among them: it follows whatever `__eq__` the type has, as the standard `Eq` trait's
    /// does, so it decides no equality of its own.
    pub(in crate::typechecker) fn trait_default_methods(
        &self,
        info: &TypeInfo,
        gotten: &HashSet<&str>,
    ) -> Vec<(String, &'static str, MethodInfo)> {
        let mut found = Vec::new();
        for dunder in [magic_methods::comparison_as_str(ComparisonDunderId::Eq), HASH_DUNDER] {
            if gotten.contains(dunder) {
                continue;
            }
            let supplied = adopted_traits(info).iter().find_map(|adoption| {
                std::iter::once(self.bound_name_here(adoption))
                    .chain(
                        self.adoption_supertrait_closure(adoption)
                            .into_iter()
                            .map(|(name, _)| name),
                    )
                    .find_map(|trait_name| {
                        let method = self.lookup_semantic_trait_info(&trait_name)?.methods.get(dunder)?;
                        method
                            .has_body
                            .then(|| (Self::type_bound_source_name(adoption).to_owned(), method.clone()))
                    })
            });
            if let Some((trait_name, method)) = supplied {
                found.push((trait_name, dunder, method));
            }
        }
        found
    }

    /// Name the ancestor whose checked declaration encloses this method. A compiled class can publish its
    /// inherited methods in its own lookup table, but each retains its original declaration identity.
    pub(in crate::typechecker) fn inherited_comparison_owner<'a>(
        &'a self,
        class: &'a ClassInfo,
        method: &MethodInfo,
    ) -> Option<&'a str> {
        let member = method.identity.as_ref()?;
        let mut seen = HashSet::new();
        let mut parent = class.extends.as_deref();
        while let Some(name) = parent.filter(|name| seen.insert(*name)) {
            let owner = self.symbols.module_type_identity(name).or_else(|| {
                self.public_library_type_identities
                    .get(name)
                    .and_then(|identity| identity.canonical.as_ref())
            });
            if let Some(owner) = owner
                && owner.origin == member.origin
                && owner.declaration_span.start <= member.declaration_span.start
                && member.declaration_span.end <= owner.declaration_span.end
            {
                return Some(&owner.declaration_name);
            }
            let TypeInfo::Class(ancestor) = self.lookup_semantic_type_info(name)? else {
                return None;
            };
            parent = ancestor.extends.as_deref();
        }
        None
    }

    /// Return the builtin derives written in the declaration's `@derive(...)` decorators, in order.
    fn written_builtin_derives(&self, decorators: &[Spanned<Decorator>]) -> Vec<WrittenDerive> {
        decorators_named(decorators, &self.symbols, DecoratorId::Derive)
            .flat_map(|decorator| positional_derive_names(&decorator.node.args))
            .filter_map(|(spelling, span)| {
                self.builtin_derive_named(&spelling)
                    .map(|id| WrittenDerive { id, spelling, span })
            })
            .collect()
    }

    /// Return the members a derive's trait must hold for, in declaration order, from the checked type.
    fn derived_declaration_members<'a>(
        info: &'a TypeInfo,
        member_spans: &HashMap<&str, Span>,
        fallback_span: Span,
    ) -> Vec<DerivedDeclarationMember<'a>> {
        let span_of = |name: &str| member_spans.get(name).copied().unwrap_or(fallback_span);
        let fields = |order: &'a [String], fields: &'a HashMap<String, crate::symbols::FieldInfo>| {
            order
                .iter()
                .filter_map(|field| fields.get(field).map(|info| (field, info)))
                .map(|(field, info)| DerivedDeclarationMember {
                    member: DerivedMember::Field(field),
                    ty: info.ty.clone(),
                    has_default: info.has_default,
                    span: span_of(field),
                })
                .collect::<Vec<_>>()
        };
        match info {
            TypeInfo::Model(model) => fields(&model.field_order, &model.fields),
            TypeInfo::Class(class) => fields(&class.field_order, &class.fields),
            TypeInfo::Enum(en) => en
                .variants
                .iter()
                .flat_map(|variant| {
                    en.variant_fields
                        .get(variant)
                        .into_iter()
                        .flatten()
                        .map(move |ty| (variant, ty))
                })
                .map(|(variant, ty)| DerivedDeclarationMember {
                    member: DerivedMember::VariantPayload(variant),
                    ty: ty.clone(),
                    has_default: false,
                    span: span_of(variant),
                })
                .collect(),
            TypeInfo::Newtype(newtype) => vec![DerivedDeclarationMember {
                member: DerivedMember::Underlying,
                ty: newtype.underlying.clone(),
                has_default: false,
                span: span_of(""),
            }],
            TypeInfo::Builtin | TypeInfo::TypeAlias => Vec::new(),
        }
    }

    /// Refuse a derive on a declaration kind it does not apply to; returns whether it was refused.
    ///
    /// `Validate` builds a model's validated constructor, and `Default` on an enum needs a default variant Incan cannot
    /// name.
    fn refuse_inapplicable_derive(&mut self, kind: DerivedKind, name: &str, derive: &WrittenDerive) -> bool {
        let applies_to = match derive.id {
            DeriveId::Validate if kind != DerivedKind::Model => "a model",
            DeriveId::Default if kind == DerivedKind::Enum => "a model, class or newtype",
            _ => return false,
        };
        self.errors.push(errors::derive_not_applicable(
            derive.spelling.as_str(),
            kind.keyword(),
            name,
            applies_to,
            derive.span,
        ));
        true
    }

    /// Refuse each member whose type does not implement what one written derive needs of it, the derive together with
    /// what it implies.
    ///
    /// `Default` needs its trait only of a member that declares no default. The declaration's own type parameters are
    /// taken to implement the derive, which bounds them.
    fn refuse_unmet_member_requirements(
        &mut self,
        kind: DerivedKind,
        name: &str,
        derive: &WrittenDerive,
        members: &[DerivedDeclarationMember<'_>],
        type_params: &[String],
    ) {
        let required = std::iter::once(derive.id)
            .chain(derives::implied_derives(derive.id).iter().copied())
            .filter(|required| {
                !(kind.has_automatic_clone_and_debug() && matches!(required, DeriveId::Clone | DeriveId::Debug))
            })
            .collect::<Vec<_>>();
        for member in members {
            if derive.id == DeriveId::Default && member.has_default {
                continue;
            }
            let mut holder = None;
            let mut failed_requirement = None;
            let mut missing = Vec::new();
            for required in &required {
                if let DeriveSupport::Missing(lacking) =
                    self.derive_support_assuming_type_params(&member.ty, *required, type_params)
                {
                    holder.get_or_insert(lacking);
                    failed_requirement.get_or_insert(*required);
                    missing.push(derives::as_str(*required));
                }
            }
            let (Some(holder), Some(requirement)) = (holder, failed_requirement) else {
                continue;
            };
            let error = errors::derive_member_lacks_derive(
                derive.spelling.as_str(),
                kind.keyword(),
                name,
                member.member,
                &self.diagnostic_type(&member.ty),
                &self.diagnostic_type(&holder),
                &missing,
                member.span,
            );
            let error = if requirement == DeriveId::Default && matches!(member.member, DerivedMember::Field(_)) {
                error.with_hint(
                    "Declare an explicit default on this field, or use a field type that implements Default.",
                )
            } else {
                error
            };
            self.errors
                .push(self.explain_operator_only_comparison(error, &holder, requirement));
        }
    }

    /// Refuse `@derive(PartialOrd)` on a type that provides no `PartialEq`, which the derived order builds on and
    /// lowering does not add for it.
    fn refuse_partial_order_without_equality(
        &mut self,
        kind: DerivedKind,
        name: &str,
        written: &[WrittenDerive],
        type_params: &[String],
    ) {
        let Some(partial_ord) = written.iter().find(|derive| derive.id == DeriveId::PartialOrd) else {
            return;
        };
        let owner = if type_params.is_empty() {
            ResolvedType::Named(name.to_string())
        } else {
            ResolvedType::Generic(
                name.to_string(),
                type_params.iter().cloned().map(ResolvedType::TypeVar).collect(),
            )
        };
        // The owner's own answer decides: a generic owner that provides `PartialEq` answers for its type arguments.
        if !matches!(
            self.derive_support_assuming_type_params(&owner, DeriveId::PartialEq, type_params),
            DeriveSupport::Missing(_)
        ) {
            return;
        }
        let error = errors::derive_requires_derive(
            partial_ord.spelling.as_str(),
            derives::as_str(DeriveId::PartialEq),
            kind.keyword(),
            name,
            partial_ord.span,
        );
        self.errors
            .push(self.explain_operator_only_comparison(error, &owner, DeriveId::PartialEq));
    }

    /// Validate the shape used by operator and display calls. A nominal's standard comparison slots additionally
    /// require the operand to be the declaring type and the result to be `bool`.
    fn refuse_mismatched_dunder_signatures(
        &mut self,
        name: &str,
        info: &TypeInfo,
        methods: &[Spanned<MethodDecl>],
        type_params: &[String],
    ) {
        let (method_infos, method_overloads) = match info {
            TypeInfo::Model(model) => (&model.methods, &model.method_overloads),
            TypeInfo::Class(class) => (&class.methods, &class.method_overloads),
            TypeInfo::Enum(en) => (&en.methods, &en.method_overloads),
            TypeInfo::Newtype(newtype) => (&newtype.methods, &newtype.method_overloads),
            TypeInfo::Builtin | TypeInfo::TypeAlias => return,
        };
        let owner = ResolvedType::Named(name.to_owned());
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for method in methods {
            let dunder = method.node.name.as_str();
            let comparison = magic_methods::comparison_from_str(dunder);
            if comparison.is_none() && dunder != magic_methods::as_str(MagicMethodId::Str) {
                continue;
            }
            let index = seen.entry(dunder).or_default();
            let checked = method_overloads
                .get(dunder)
                .and_then(|overloads| overloads.get(*index))
                .or_else(|| (*index == 0).then(|| method_infos.get(dunder)).flatten());
            *index += 1;
            let Some(checked) = checked else {
                continue;
            };
            let expected = if let Some(comparison) = comparison {
                let derive = comparison_slot_derive(comparison);
                if self.comparison_is_derived(&owner, derive)
                    && !standard_comparison_signature(checked, name, type_params)
                {
                    let error =
                        errors::dunder_signature_mismatch(name, dunder, "(self, other: Self) -> bool", method.span);
                    self.errors.push(error.with_note(format!(
                        "Declared as `{}`",
                        self.method_sig_string_named(dunder, checked),
                    )));
                    continue;
                }
                (checked.receiver != Some(Receiver::Immutable) || checked.params.len() != 1)
                    .then_some("(self, other: Operand) -> Output")
            } else {
                (checked.receiver != Some(Receiver::Immutable)
                    || !checked.params.is_empty()
                    || checked.return_type != ResolvedType::Str)
                    .then_some("(self) -> str")
            };
            if let Some(expected) = expected {
                self.errors
                    .push(errors::dunder_signature_mismatch(name, dunder, expected, method.span));
            }
        }
    }
}

/// The methods and type parameters of a source declaration whose comparison dunders can supply its comparison traits;
/// `None` for a `rusttype`, a builtin or an alias.
pub(in crate::typechecker) fn comparison_methods(info: &TypeInfo) -> Option<(&HashMap<String, MethodInfo>, &[String])> {
    match info {
        TypeInfo::Model(model) => Some((&model.methods, &model.type_params)),
        TypeInfo::Class(class) => Some((&class.methods, &class.type_params)),
        TypeInfo::Enum(en) => Some((&en.methods, &en.type_params)),
        TypeInfo::Newtype(newtype) if !newtype.is_rusttype => Some((&newtype.methods, &newtype.type_params)),
        TypeInfo::Newtype(_) | TypeInfo::Builtin | TypeInfo::TypeAlias => None,
    }
}

/// The traits a source declaration adopts with `with ...`.
pub(in crate::typechecker) fn adopted_traits(info: &TypeInfo) -> &[TypeBoundInfo] {
    match info {
        TypeInfo::Model(model) => &model.trait_adoptions,
        TypeInfo::Class(class) => &class.trait_adoptions,
        TypeInfo::Enum(en) => &en.trait_adoptions,
        TypeInfo::Newtype(newtype) => &newtype.trait_adoptions,
        TypeInfo::Builtin | TypeInfo::TypeAlias => &[],
    }
}

/// Whether an authored comparison dunder of `owner` supplies its trait (`Eq` for `__eq__` and `__ne__`): it compares
/// two values of its declaring type. One that does not supplies only its operator. Whether a type provides `Eq` (which
/// the set-element and dict-key refusal `INCAN-T0114` asks), the explanation of an operator-only method and the
/// refusal of an equality beside a `Hash` derive all ask this.
pub(in crate::typechecker) fn comparison_supplies_trait(
    method: &MethodInfo,
    owner: &str,
    type_params: &[String],
) -> bool {
    standard_comparison_signature(method, method.owner.as_deref().unwrap_or(owner), type_params)
}

/// Whether a checked comparison dunder has the shared receiver, owner operand and boolean result of a standard slot.
fn standard_comparison_signature(checked: &MethodInfo, owner: &str, type_params: &[String]) -> bool {
    checked.receiver == Some(Receiver::Immutable)
        && checked.return_type == ResolvedType::Bool
        && matches!(checked.params.as_slice(), [other] if is_owner_type(&other.ty, owner, type_params))
}

/// Whether `ty` is the declaring type itself: `Self`, or the declared name with its own type parameters in order.
fn is_owner_type(ty: &ResolvedType, owner: &str, type_params: &[String]) -> bool {
    match ty {
        ResolvedType::SelfType => true,
        ResolvedType::Named(name) => name == owner && type_params.is_empty(),
        ResolvedType::Generic(name, args) => {
            name == owner
                && args.len() == type_params.len()
                && args.iter().zip(type_params).all(|(arg, param)| {
                    matches!(arg, ResolvedType::Named(arg_name) | ResolvedType::TypeVar(arg_name) if arg_name == param)
                })
        }
        _ => false,
    }
}
