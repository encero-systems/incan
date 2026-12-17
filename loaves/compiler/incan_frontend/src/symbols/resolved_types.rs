//! The checked `ResolvedType` vocabulary, its queries, and its source and descriptor display.

use std::collections::BTreeMap;

use super::{
    BuiltinTypeName, CallableParam, CanonicalSymbolId, CollectionTypeId, Hash, NumericTypeId, ParamKind, StringLikeId,
    SurfaceTypeId, TraitId, UNION_TYPE_NAME, builtin_type_name, collections, constructors, conventions, numerics,
    split_module_qualified_nominal_name, stringlike, surface_types, traits,
};
use crate::typechecker::split_canonical_public_library_type_name;
use incan_lang::lang::standard_packages::standard_package_namespace_policy;
use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::write_rust_type_with_nominal_names;

/// Write a nominal type name the way users spell it: a module-qualified union member as `module.Name`.
pub(super) fn write_nominal_name(f: &mut std::fmt::Formatter<'_>, name: &str) -> std::fmt::Result {
    match split_module_qualified_nominal_name(name) {
        Some((module_path, declaration_name)) if !module_path.is_empty() => {
            write!(f, "{}.{declaration_name}", module_path.join("."))
        }
        Some((_, declaration_name)) => write!(f, "{declaration_name}"),
        None => write!(f, "{name}"),
    }
}

/// Write a builtin collection base in the selected presentation style, preserving other nominal names and paths.
pub(super) fn write_type_name(
    f: &mut std::fmt::Formatter<'_>,
    name: &str,
    style: TypeNameStyle<'_>,
) -> std::fmt::Result {
    match collections::from_str(name) {
        Some(id) => f.write_str(style.collection_name(id)),
        None => {
            let name = match style {
                TypeNameStyle::Diagnostic(names) | TypeNameStyle::SourceDiagnostic(names) => names.nominal(name),
                _ => name,
            };
            write_nominal_name(f, name)
        }
    }
}

/// Spell a checked carrier by its declaration's name. Standard packages also encode their export name in provider
/// keys. The standard-package registry identifies those keys even when there is no local declaration entry.
pub(crate) fn diagnostic_nominal_name<'a>(
    name: &'a str,
    identities: &'a BTreeMap<String, CanonicalSymbolId>,
) -> &'a str {
    identities
        .get(name)
        .map(|identity| identity.declaration_name.as_str())
        .or_else(|| {
            let (provider, export) = split_canonical_public_library_type_name(name)?;
            standard_package_namespace_policy(provider)?;
            export.rsplit("::").next()
        })
        .unwrap_or(name)
}

/// How a diagnostic names a nominal type: the checked provider or carrier declaration even inside a composite type.
/// Both diagnostic styles use this rule and differ only in how they spell built-in types.
#[derive(Clone, Copy)]
pub(super) struct DiagnosticNames<'a> {
    identities: &'a BTreeMap<String, CanonicalSymbolId>,
    provider_name: Option<&'a dyn Fn(&str) -> Option<&'a str>>,
    argument_model_owner: Option<&'a dyn Fn(&ResolvedType) -> Option<&'a str>>,
}

impl<'a> DiagnosticNames<'a> {
    /// The name a diagnostic gives the nominal type `name`.
    fn nominal<'n>(self, name: &'n str) -> &'n str
    where
        'a: 'n,
    {
        self.provider_name
            .and_then(|lookup| lookup(name))
            .unwrap_or_else(|| diagnostic_nominal_name(name, self.identities))
    }
}

/// Render canonical Incan source spellings directly from the borrowed semantic shape, without descriptor conversion.
pub(super) fn canonical_incan_type_name(ty: &ResolvedType) -> String {
    DisplayType {
        ty,
        style: TypeNameStyle::Source,
    }
    .to_string()
}

/// The source spelling retained by reflection differs from diagnostic type-descriptor spelling.
#[derive(Clone, Copy)]
pub(super) enum TypeNameStyle<'a> {
    Source,
    Descriptor,
    Diagnostic(DiagnosticNames<'a>),
    /// Source spellings, with nominal types named as in `Diagnostic`: a diagnostic that shows code to write.
    SourceDiagnostic(DiagnosticNames<'a>),
}

impl TypeNameStyle<'_> {
    /// Keep the source collection policy in the presentation boundary; registry identity remains authoritative.
    fn collection_name(self, id: CollectionTypeId) -> &'static str {
        match self {
            Self::Descriptor | Self::Diagnostic(_) => collections::descriptor(id),
            Self::Source | Self::SourceDiagnostic(_) => match id {
                CollectionTypeId::List => "list",
                CollectionTypeId::Dict => "dict",
                CollectionTypeId::Set => "set",
                _ => collections::as_str(id),
            },
        }
    }

    /// Use source scalar names while retaining exact numeric widths and existing diagnostic descriptors.
    fn numeric_name(self, id: NumericTypeId) -> &'static str {
        match (self, id) {
            (Self::Source | Self::SourceDiagnostic(_), NumericTypeId::I64) => "int",
            (Self::Source | Self::SourceDiagnostic(_), NumericTypeId::F64) => "float",
            (Self::Source | Self::SourceDiagnostic(_), _) => numerics::as_str(id),
            (Self::Descriptor | Self::Diagnostic(_), _) => numerics::descriptor(id),
        }
    }

    /// Select the registry's source or descriptor spelling without changing string-like type identity.
    fn string_name(self, id: StringLikeId) -> &'static str {
        match self {
            Self::Source | Self::SourceDiagnostic(_) => stringlike::as_str(id),
            Self::Descriptor | Self::Diagnostic(_) => stringlike::descriptor(id),
        }
    }
}

/// Borrow a resolved type for recursive formatting with one consistent spelling policy.
pub(super) struct DisplayType<'a> {
    ty: &'a ResolvedType,
    style: TypeNameStyle<'a>,
}

impl<'a> DisplayType<'a> {
    /// Preserve the selected style when rendering a child type, avoiding intermediate strings or type clones.
    fn nested(&self, ty: &'a ResolvedType) -> Self {
        Self { ty, style: self.style }
    }
}

/// Return whether a resolved field type contains canonical Rust-path metadata at any nesting depth.
pub(crate) fn resolved_type_contains_rust_path(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::RustPath(_) => true,
        ResolvedType::FrozenList(inner)
        | ResolvedType::FrozenSet(inner)
        | ResolvedType::TypeToken(inner)
        | ResolvedType::Ref(inner)
        | ResolvedType::RefMut(inner) => resolved_type_contains_rust_path(inner),
        ResolvedType::FrozenDict(key, value) => {
            resolved_type_contains_rust_path(key) || resolved_type_contains_rust_path(value)
        }
        ResolvedType::Generic(_, args) | ResolvedType::Tuple(args) => args.iter().any(resolved_type_contains_rust_path),
        ResolvedType::Function(params, result) => {
            params.iter().any(|param| resolved_type_contains_rust_path(&param.ty))
                || resolved_type_contains_rust_path(result)
        }
        _ => false,
    }
}

/// Resolved type (after type checking)
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]
pub enum ResolvedType {
    /// Internal Rust never type (`!`).
    ///
    /// This is not currently source-spellable in Incan. It preserves diverging Rust callable results so the
    /// typechecker can apply bottom-type compatibility without treating `!` as a nominal Rust path.
    Never,
    /// Primitive types
    Int,
    Float,
    /// Exact-width numeric type introduced by RFC 009.
    Numeric(NumericTypeId),
    Bool,
    Str,
    Bytes,
    FrozenStr,
    FrozenBytes,
    FrozenList(Box<ResolvedType>),
    FrozenDict(Box<ResolvedType>, Box<ResolvedType>),
    FrozenSet(Box<ResolvedType>),
    /// Unit type
    Unit,
    /// Named type (class, model, newtype, enum)
    Named(String),
    /// Canonical checked trait identity retained only as the represented type of a [`Self::TypeToken`].
    ///
    /// A trait has no standalone value or storage representation. Keeping its declaration identity here prevents
    /// aliases, facades and compiled-package imports from being re-resolved by their local spelling after checking.
    Trait(incan_semantics_core::TraitTokenIdentity),
    /// Generic type with arguments
    Generic(String, Vec<ResolvedType>),
    /// Function type, including rest-parameter shape when known.
    Function(Vec<CallableParam>, Box<ResolvedType>),
    /// Value-level token for a source type, e.g. `Type[int]`.
    TypeToken(Box<ResolvedType>),
    /// Tuple type
    Tuple(Vec<ResolvedType>),
    /// Type variable (for generics)
    TypeVar(String),
    /// Self type (resolved to the implementing type in traits)
    SelfType,
    /// Internal reference type (borrowed `&T`).
    ///
    /// ## Notes
    /// - This is currently compiler-internal (not a user-spellable surface type).
    /// - It exists to model Rust interop semantics like `HashMap::get` returning `Option<&V>`.
    Ref(Box<ResolvedType>),
    /// Internal mutable reference type (borrowed `&mut T`).
    ///
    /// ## Notes
    /// - This is currently compiler-internal (not a user-spellable surface type).
    /// - It exists to preserve mutable Rust interop signatures through IR lowering.
    RefMut(Box<ResolvedType>),
    /// Rust import with a known canonical path (`crate::...` string), RFC 041.
    ///
    /// Lowers to backend `IrType::Unknown` until dedicated IR typing exists; provenance also lives on
    /// [`SymbolKind::RustItem`].
    RustPath(String),
    /// Call-site `_` placeholder in bracketed type arguments (RFC 054); resolved away before lowering.
    CallSiteInfer,
    /// Unknown/error type
    Unknown,
}

impl ResolvedType {
    /// Form a private specialization binder for a member in a checked bound's argument list.
    pub(crate) fn inferred_member_parameter(owner: &str, bound_slot: usize, member: &str) -> Self {
        Self::TypeVar(format!("$member:{owner}:{bound_slot}:{member}"))
    }

    /// Recover the lexical owner and member spelling of a projected binder for scope lookup and display.
    /// The checked bound already retains the selected trait declaration and ordinary argument values.
    pub(crate) fn inferred_member_path(name: &str) -> Option<(&str, &str)> {
        let (owner, selected) = name.strip_prefix("$member:")?.split_once(':')?;
        let (_, member) = selected.split_once(':')?;
        Some((owner, member))
    }

    /// Form a callable signature with the declared effect and payload, preserving ordinary slot binding.
    pub(crate) fn callable_signature(params: Vec<CallableParam>, output: Self, is_async: bool) -> Self {
        let result = if is_async {
            Self::async_invocation(output)
        } else {
            output
        };
        Self::Function(params, Box::new(result))
    }

    /// Retain the checked future carrier constructed by an async invocation.
    pub(crate) fn async_invocation(output: Self) -> Self {
        Self::Generic(incan_lang::lang::callables::ASYNC_OUTPUT.to_owned(), vec![output])
    }

    /// Read the awaited payload from an async signature's result without treating an awaitable value as an effect.
    pub(crate) fn async_callable_output(&self) -> Option<&Self> {
        match self {
            Self::Generic(base, arguments) if base == incan_lang::lang::callables::ASYNC_OUTPUT => {
                let [output] = arguments.as_slice() else { return None };
                Some(output)
            }
            _ => None,
        }
    }

    /// Return the signature retained for an explicitly annotated callable storage slot.
    pub fn stored_callable_signature(&self) -> Option<&Self> {
        if let Self::Generic(base, arguments) = self
            && matches!(
                base.as_str(),
                incan_semantics_core::OWNED_CALLABLE_STORAGE | incan_semantics_core::MUTABLE_CALLABLE_STORAGE
            )
            && let [signature] = arguments.as_slice()
        {
            return Some(signature);
        }
        None
    }

    /// Whether this stored callable can be invoked only with mutable access.
    pub(crate) fn stored_callable_requires_mut(&self) -> bool {
        matches!(self, Self::Generic(base, _) if base == incan_semantics_core::MUTABLE_CALLABLE_STORAGE)
    }

    /// Borrow a checked type and resolve each private provider key through the caller's checked naming scope.
    pub(crate) fn for_diagnostic<'a>(
        &'a self,
        identities: &'a BTreeMap<String, CanonicalSymbolId>,
        provider_name: Option<&'a dyn Fn(&str) -> Option<&'a str>>,
        argument_model_owner: Option<&'a dyn Fn(&ResolvedType) -> Option<&'a str>>,
    ) -> impl std::fmt::Display + 'a {
        DisplayType {
            ty: self,
            style: TypeNameStyle::Diagnostic(DiagnosticNames {
                identities,
                provider_name,
                argument_model_owner,
            }),
        }
    }

    /// Borrow the checked type for a diagnostic that shows it as the program spells it (`int`, `list[str]`), with
    /// checked carriers named by their declarations.
    pub(crate) fn for_source_diagnostic<'a>(
        &'a self,
        identities: &'a BTreeMap<String, CanonicalSymbolId>,
        provider_name: Option<&'a dyn Fn(&str) -> Option<&'a str>>,
    ) -> impl std::fmt::Display + 'a {
        DisplayType {
            ty: self,
            style: TypeNameStyle::SourceDiagnostic(DiagnosticNames {
                identities,
                provider_name,
                argument_model_owner: None,
            }),
        }
    }

    /// Return the semantic type of one numeric registry id.
    ///
    /// RFC 009 makes `int` an alias of `i64` and `float` an alias of `f64`, and an alias creates no separate type
    /// identity, so the `i64` id is [`ResolvedType::Int`] and the `f64` id is [`ResolvedType::Float`] wherever they
    /// come from: any spelling of the type (`int`, `i64`, `long`, `bigint`; `float`, `f64`, `double`, `fp64`), a
    /// literal suffix, or library metadata. Every other numeric id keeps its exact-width type; the registry's `bool`
    /// entry is [`ResolvedType::Bool`].
    pub fn from_numeric_id(id: NumericTypeId) -> ResolvedType {
        match id {
            NumericTypeId::I64 => ResolvedType::Int,
            NumericTypeId::F64 => ResolvedType::Float,
            NumericTypeId::Bool => ResolvedType::Bool,
            _ => ResolvedType::Numeric(id),
        }
    }

    /// Return the semantic type of one string-like registry id; an f-string is a `str` at the type level.
    pub fn from_string_like_id(id: StringLikeId) -> ResolvedType {
        match id {
            StringLikeId::Str | StringLikeId::FString => ResolvedType::Str,
            StringLikeId::Bytes => ResolvedType::Bytes,
            StringLikeId::FrozenStr => ResolvedType::FrozenStr,
            StringLikeId::FrozenBytes => ResolvedType::FrozenBytes,
        }
    }

    /// Return the builtin type a simple name spells, or `None` for any other name.
    ///
    /// The spellings are `incan_lang`'s (one rule for every registry, so `str`, `Str` and `String` are one type); this
    /// is the only place that maps them to semantic types, and every resolver calls it. A bare collection base stays a
    /// named type in its canonical spelling (`Tuple` as "any tuple").
    pub fn builtin_simple(name: &str) -> Option<ResolvedType> {
        if name == conventions::UNIT_TYPE_NAME || name == conventions::NONE_TYPE_NAME {
            return Some(ResolvedType::Unit);
        }
        Some(match builtin_type_name(name)? {
            BuiltinTypeName::Numeric(id) => ResolvedType::from_numeric_id(id),
            BuiltinTypeName::StringLike(id) => ResolvedType::from_string_like_id(id),
            BuiltinTypeName::Collection(id) => ResolvedType::Named(collections::as_str(id).to_string()),
            BuiltinTypeName::Ownership(mode) => ResolvedType::Named(mode.as_str().to_string()),
        })
    }

    /// Return the builtin type a collection base applied to `args` spells, with the base in its canonical spelling.
    pub fn builtin_generic(id: CollectionTypeId, args: Vec<ResolvedType>) -> ResolvedType {
        let argument = |index: usize| Box::new(args.get(index).cloned().unwrap_or(ResolvedType::Unknown));
        match id {
            CollectionTypeId::FrozenList => ResolvedType::FrozenList(argument(0)),
            CollectionTypeId::FrozenSet => ResolvedType::FrozenSet(argument(0)),
            CollectionTypeId::FrozenDict => ResolvedType::FrozenDict(argument(0), argument(1)),
            _ => ResolvedType::Generic(collections::as_str(id).to_string(), args),
        }
    }

    /// Check if this is a Result type
    pub fn is_result(&self) -> bool {
        matches!(
            self,
            ResolvedType::Generic(name, _) if collections::from_str(name.as_str()) == Some(CollectionTypeId::Result)
        )
    }

    /// Check if this is an Option type
    pub fn is_option(&self) -> bool {
        matches!(
            self,
            ResolvedType::Generic(name, _) if collections::from_str(name.as_str()) == Some(CollectionTypeId::Option)
        )
    }

    /// The element types of a tuple type, spelled `tuple[...]` or as a tuple literal's own type: both checked
    /// encodings denote the same structural slots.
    pub fn tuple_elements(&self) -> Option<&[ResolvedType]> {
        match self {
            ResolvedType::Tuple(elements) => Some(elements),
            ResolvedType::Generic(name, elements)
                if collections::from_str(name.as_str()) == Some(CollectionTypeId::Tuple) =>
            {
                Some(elements)
            }
            _ => None,
        }
    }

    /// Check if this is an anonymous union type.
    pub fn is_union(&self) -> bool {
        matches!(self, ResolvedType::Generic(name, _) if name == UNION_TYPE_NAME)
    }

    /// Get the normalized member list from `Union[...]`.
    pub fn union_members(&self) -> Option<&[ResolvedType]> {
        match self {
            ResolvedType::Generic(name, args) if name == UNION_TYPE_NAME => Some(args.as_slice()),
            _ => None,
        }
    }

    /// Get the Ok type from Result[T, E]
    pub fn result_ok_type(&self) -> Option<&ResolvedType> {
        match self {
            ResolvedType::Generic(name, args)
                if collections::from_str(name.as_str()) == Some(CollectionTypeId::Result) && !args.is_empty() =>
            {
                Some(&args[0])
            }
            _ => None,
        }
    }

    /// Get the Err type from `Result[T, E]`.
    pub fn result_err_type(&self) -> Option<&ResolvedType> {
        match self {
            ResolvedType::Generic(name, args)
                if collections::from_str(name.as_str()) == Some(CollectionTypeId::Result) && args.len() >= 2 =>
            {
                Some(&args[1])
            }
            _ => None,
        }
    }

    /// Get the inner type from `Option[T]`.
    pub fn option_inner_type(&self) -> Option<&ResolvedType> {
        match self {
            ResolvedType::Generic(name, args)
                if collections::from_str(name.as_str()) == Some(CollectionTypeId::Option) && !args.is_empty() =>
            {
                Some(&args[0])
            }
            _ => None,
        }
    }

    /// Get the yielded element type from `Generator[T]`.
    pub fn generator_element_type(&self) -> Option<&ResolvedType> {
        match self {
            ResolvedType::Generic(name, args)
                if collections::from_str(name.as_str()) == Some(CollectionTypeId::Generator) && !args.is_empty() =>
            {
                Some(&args[0])
            }
            _ => None,
        }
    }

    /// Return the canonical owned Incan `Iterator[T]` item type.
    pub fn iterator_item_type(&self) -> Option<&ResolvedType> {
        match self {
            ResolvedType::Generic(name, args)
                if traits::from_qualified_str(name) == Some(TraitId::Iterator) && args.len() == 1 =>
            {
                args.first()
            }
            _ => None,
        }
    }

    /// Return the item type accepted by the direct `zip(left, right)` builtin.
    ///
    /// The backend can currently adapt lists, frozen lists, and canonical source-owned iterators without broadening
    /// this builtin to every value accepted by ordinary `for` iteration. Unknown types remain accepted for diagnostic
    /// recovery; all other unsupported operands are rejected by the builtin call checker.
    pub fn builtin_zip_item_type(&self) -> Option<&ResolvedType> {
        match self {
            ResolvedType::Unknown => Some(self),
            ResolvedType::FrozenList(inner) => Some(inner),
            ResolvedType::Generic(name, args)
                if (name == surface_types::as_str(SurfaceTypeId::Vec)
                    || matches!(
                        collections::from_str(name),
                        Some(CollectionTypeId::List | CollectionTypeId::FrozenList)
                    ))
                    && args.len() == 1 =>
            {
                args.first()
            }
            _ => self.iterator_item_type(),
        }
    }
}

impl std::fmt::Display for ResolvedType {
    /// Format a resolved type using diagnostic type descriptors; reflection selects source spelling separately.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(
            &DisplayType {
                ty: self,
                style: TypeNameStyle::Descriptor,
            },
            f,
        )
    }
}

impl std::fmt::Display for DisplayType<'_> {
    /// Format the borrowed semantic tree recursively, keeping shape and parameter markers independent of spelling.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.ty {
            ResolvedType::Never => write!(f, "!"),
            ResolvedType::Int => f.write_str(self.style.numeric_name(NumericTypeId::I64)),
            ResolvedType::Float => f.write_str(self.style.numeric_name(NumericTypeId::F64)),
            ResolvedType::Numeric(id) => f.write_str(self.style.numeric_name(*id)),
            ResolvedType::Bool => f.write_str(self.style.numeric_name(NumericTypeId::Bool)),
            ResolvedType::Str => f.write_str(self.style.string_name(StringLikeId::Str)),
            ResolvedType::Bytes => f.write_str(self.style.string_name(StringLikeId::Bytes)),
            ResolvedType::FrozenStr => f.write_str(self.style.string_name(StringLikeId::FrozenStr)),
            ResolvedType::FrozenBytes => f.write_str(self.style.string_name(StringLikeId::FrozenBytes)),
            ResolvedType::FrozenList(elem) => {
                write!(
                    f,
                    "{}[{}]",
                    self.style.collection_name(CollectionTypeId::FrozenList),
                    self.nested(elem)
                )
            }
            ResolvedType::FrozenDict(k, v) => {
                write!(
                    f,
                    "{}[{}, {}]",
                    self.style.collection_name(CollectionTypeId::FrozenDict),
                    self.nested(k),
                    self.nested(v)
                )
            }
            ResolvedType::FrozenSet(elem) => {
                write!(
                    f,
                    "{}[{}]",
                    self.style.collection_name(CollectionTypeId::FrozenSet),
                    self.nested(elem)
                )
            }
            ResolvedType::Unit => write!(f, "Unit"),
            ResolvedType::Named(name) => write_type_name(f, name, self.style),
            ResolvedType::Trait(identity) => write_type_name(f, &identity.declaration_name, self.style),
            // A bare None has no selected Option payload. Diagnostic text can name that value without exposing
            // the inference hole; descriptor and source serialization retain their original representation.
            ResolvedType::Generic(name, args)
                if matches!(
                    self.style,
                    TypeNameStyle::Diagnostic(_) | TypeNameStyle::SourceDiagnostic(_)
                ) && collections::from_str(name) == Some(CollectionTypeId::Option)
                    && matches!(args.as_slice(), [ResolvedType::Unknown]) =>
            {
                f.write_str(constructors::as_str(constructors::ConstructorId::None))
            }
            ResolvedType::Generic(name, args) => {
                if let Some(signature) = self.ty.stored_callable_signature() {
                    return write!(f, "{}[{}]", incan_lang::lang::callables::NAME, self.nested(signature));
                }
                if let Some(operation) = crate::typechecker::TypeChecker::retained_callable_type_operation(name) {
                    if name == incan_lang::lang::callables::ARGUMENTS_PROJECTION
                        && let [callable, ResolvedType::Named(_)] = args.as_slice()
                        && let TypeNameStyle::Diagnostic(names) | TypeNameStyle::SourceDiagnostic(names) = self.style
                    {
                        let owner = names.argument_model_owner.and_then(|lookup| lookup(self.ty));
                        return match owner {
                            Some(owner) => write!(f, "{}[{owner}]", operation.declaration()),
                            None => write!(f, "{}[{}]", operation.declaration(), self.nested(callable)),
                        };
                    }
                    f.write_str(operation.declaration())?;
                } else {
                    write_type_name(f, name, self.style)?;
                }
                write!(f, "[")?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", self.nested(arg))?;
                }
                write!(f, "]")
            }
            ResolvedType::Function(params, ret) => {
                let output = ret.async_callable_output();
                if output.is_some() {
                    write!(f, "async ")?;
                }
                write!(f, "(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    match p.kind {
                        ParamKind::Normal | ParamKind::PositionalOnly | ParamKind::KeywordOnly if p.is_mut => {
                            write!(f, "mut {}", self.nested(&p.ty))?
                        }
                        ParamKind::Normal | ParamKind::PositionalOnly | ParamKind::KeywordOnly => {
                            write!(f, "{}", self.nested(&p.ty))?
                        }
                        ParamKind::RestPositional => write!(f, "*{}", self.nested(&p.ty))?,
                        ParamKind::RestKeyword => write!(f, "**{}", self.nested(&p.ty))?,
                    }
                }
                write!(f, ") -> {}", self.nested(output.unwrap_or(ret)))
            }
            ResolvedType::TypeToken(inner) => write!(f, "Type[{}]", self.nested(inner)),
            ResolvedType::Tuple(elems) => {
                write!(f, "(")?;
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", self.nested(e))?;
                }
                write!(f, ")")
            }
            ResolvedType::TypeVar(name)
                if matches!(
                    self.style,
                    TypeNameStyle::Diagnostic(_) | TypeNameStyle::SourceDiagnostic(_)
                ) && let Some((owner, member)) = ResolvedType::inferred_member_path(name) =>
            {
                write!(f, "{owner}.{member}")
            }
            ResolvedType::TypeVar(name) => write!(f, "{}", name),
            ResolvedType::SelfType => write!(f, "Self"),
            // RFC 164: a native `&T` or `&mut T` reads as `Borrowed[T]` or `BorrowedMut[T]`, and every tool shows it
            // in that Incan form; no `&`-spelled type reaches user-facing text.
            ResolvedType::Ref(inner) => write!(f, "{}[{}]", OwnershipMode::Borrowed.as_str(), self.nested(inner)),
            ResolvedType::RefMut(inner) => {
                write!(f, "{}[{}]", OwnershipMode::BorrowedMut.as_str(), self.nested(inner))
            }
            ResolvedType::RustPath(path) => {
                f.write_str("rust::")?;
                match self.style {
                    TypeNameStyle::Diagnostic(names) | TypeNameStyle::SourceDiagnostic(names) => {
                        write_rust_type_with_nominal_names(f, path, &|name| names.nominal(name))
                    }
                    _ => f.write_str(path),
                }
            }
            ResolvedType::CallSiteInfer => write!(f, "_"),
            ResolvedType::Unknown => write!(f, "?"),
        }
    }
}

/// Construct the canonical semantic form for an anonymous union.
///
/// This flattens nested unions, removes duplicates, sorts members by display for deterministic equality, and rewrites
/// `None`/`Unit`-containing unions through `Option[...]` as required by RFC 029.
pub fn union_ty(members: Vec<ResolvedType>) -> ResolvedType {
    let mut flattened = Vec::new();
    let mut contains_none = false;

    for member in members {
        match member {
            ResolvedType::Generic(name, args) if name == UNION_TYPE_NAME => flattened.extend(args),
            ResolvedType::Unit => contains_none = true,
            other => flattened.push(other),
        }
    }

    // Two members can display alike (a module-qualified member displays as the path users write), so equal displays
    // fall back to the full representation to keep the order deterministic.
    flattened.sort_by(|left, right| {
        left.to_string()
            .cmp(&right.to_string())
            .then_with(|| format!("{left:?}").cmp(&format!("{right:?}")))
    });
    flattened.dedup();

    let inner = match flattened.as_slice() {
        [] => ResolvedType::Unit,
        [single] => single.clone(),
        _ => ResolvedType::Generic(UNION_TYPE_NAME.to_string(), flattened),
    };

    if contains_none {
        ResolvedType::Generic(collections::as_str(CollectionTypeId::Option).to_string(), vec![inner])
    } else {
        inner
    }
}
