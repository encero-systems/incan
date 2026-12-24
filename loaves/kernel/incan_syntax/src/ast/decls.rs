//! Declaration AST types: models, classes, traits, newtypes, enums, functions, methods, properties, decorators, type
//! parameters, and trait bounds.

use incan_lang::lang::keywords::KeywordId;
use incan_semantics_core::SurfaceFeatureKey;

use super::{Expr, Ident, ImportPath, IntLiteral, PartialArg, Span, Spanned, Statement, Type, Visibility};

// ============================================================================
// Models (data containers with validation)
// ============================================================================

/// A model declaration: a named data container with optional fields, methods, and trait adoption.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ModelDecl {
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    /// Authored rename history of the model declaration.
    pub rename: Option<RenameMetadata>,
    // Traits adopted by this model via `with TraitA, TraitB[T]`.
    pub traits: Vec<Spanned<TraitBound>>,
    /// Docstring at the start of the model body (surface `"""..."""`), when present.
    pub docstring: Option<String>,
    pub fields: Vec<Spanned<FieldDecl>>,
    pub method_aliases: Vec<Spanned<MethodAliasDecl>>,
    pub method_partials: Vec<Spanned<MethodPartialDecl>>,
    pub properties: Vec<Spanned<PropertyDecl>>,
    pub methods: Vec<Spanned<MethodDecl>>,
}

/// Optional compiler-known metadata on a model or class field.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct FieldMetadata {
    pub alias: Option<String>,
    pub description: Option<String>,
    /// Earlier declared names in authored order, with one span per string value.
    pub renamed_from: Vec<Spanned<String>>,
    /// Whether `renamed_from` used the authored list spelling, including a one-item list.
    pub renamed_from_was_list: bool,
    /// Whether the author used a nested block, including a block with names only.
    pub renamed_from_was_block: bool,
    /// Optional descriptive facts from the rename block, without executable behavior or authority.
    pub renamed_from_lifecycle: Option<LifecycleMetadata>,
    /// Source span of the `renamed_from` key when present.
    pub renamed_from_key_span: Option<Span>,
    /// Whether this field participates in a canonical stored hash, when explicitly written.
    pub canonical: Option<Spanned<bool>>,
    /// Source span of the `canonical` key when present.
    pub canonical_key_span: Option<Span>,
    /// Migration facts for a field that used to be public and is now private.
    pub made_private: Option<MadePrivateMetadata>,
    /// Source span of the `made_private` key when present.
    pub made_private_key_span: Option<Span>,
}

/// Shared descriptive lifecycle labels retained with their exact source spans.
///
/// These strings do not select code, confer authority or change declaration identity.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct LifecycleMetadata {
    pub since: Option<Spanned<String>>,
    pub retire_in: Option<Spanned<String>>,
    pub message: Option<Spanned<String>>,
    pub by: Option<Spanned<String>>,
    pub issue: Option<Spanned<String>>,
}

/// Authored rename metadata on a model, enum or enum variant, before name and namespace checking.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RenameMetadata {
    /// Earlier names in authored order.
    pub names: Vec<Spanned<String>>,
    /// Whether the names were written as a list, including a one-item list.
    pub names_were_list: bool,
    /// Whether the rename was written as a nested block.
    pub was_block: bool,
    /// Earlier scoped package, admissible only on a declaration.
    pub package: Option<Spanned<String>>,
    /// Earlier registry ID, admissible only on a declaration.
    pub registry: Option<Spanned<String>>,
    /// Optional descriptive labels from the block.
    pub lifecycle: Option<LifecycleMetadata>,
    /// Span of the rename key for errors on the whole fact.
    pub span: Span,
}

/// Checked-safe lifecycle facts attached to a member that used to be public.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct MadePrivateMetadata {
    pub since: Option<Spanned<String>>,
    pub retire_in: Option<Spanned<String>>,
    pub message: Option<Spanned<String>>,
    pub by: Option<Spanned<String>>,
    pub issue: Option<Spanned<String>>,
    /// Authored checked-reference path. Type checking validates the target; parsing never treats it as dispatch text.
    pub replacement: Option<Spanned<ImportPath>>,
}

/// A field declaration within a model or class.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FieldDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub metadata: FieldMetadata,
    pub ty: Spanned<Type>,
    pub default: Option<Spanned<Expr>>,
}

// ============================================================================
// Capabilities (RFC 104 runtime authority declarations)
// ============================================================================

/// One named scope dimension a capability accepts, such as `tenant: str`.
///
/// A grant may constrain zero or more of a capability's declared dimensions. A grant naming a dimension the
/// capability did not declare is a checked error rather than a silently ignored key, which is why the declared set
/// is retained here rather than inferred at grant time.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CapabilityScopeDim {
    pub name: Ident,
    pub ty: Spanned<Type>,
}

/// A `capability` declaration: a named runtime authority to perform a side-effecting operation (RFC 104).
///
/// This is authority ("may this run?"), which is a different thing from a *feature* ("does Incan have this?") and a
/// *toolchain requirement* ("can this compile here?"). See #1228 for why those three words are kept apart.
///
/// The declaration site is what gives the capability its identity: RFC 104 requires a capability identity to be a
/// checked symbol whose fully-qualified path derives from where it is declared, exactly as any other Incan
/// declaration's does, never a string an author types out.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CapabilityDecl {
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub name: Ident,
    pub docstring: Option<String>,
    /// Required human-readable description of what the capability authorizes.
    pub description: Option<Spanned<Expr>>,
    /// Typed scope dimensions a grant may constrain. Empty when the capability declares no scope.
    pub scope: Vec<Spanned<CapabilityScopeDim>>,
    /// Other capabilities this one's implementation needs, as checked symbol references.
    ///
    /// Documentation for a policy or host to inspect, never an implicit grant: holding this capability never grants
    /// what it `requires`, which must always be granted separately.
    pub requires: Vec<Spanned<Expr>>,
}

// ============================================================================
// Classes (general-purpose types with inheritance and traits)
// ============================================================================

/// A class declaration: a named type with optional inheritance, trait adoption, fields, and methods.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ClassDecl {
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub extends: Option<Ident>,
    /// Full written inheritance clause, for diagnostics about the checked parent edge.
    #[serde(skip)]
    pub extends_span: Option<Span>,
    pub traits: Vec<Spanned<TraitBound>>,
    /// Docstring at the start of the class body (surface `"""..."""`), when present.
    pub docstring: Option<String>,
    pub fields: Vec<Spanned<FieldDecl>>,
    pub method_aliases: Vec<Spanned<MethodAliasDecl>>,
    pub method_partials: Vec<Spanned<MethodPartialDecl>>,
    pub properties: Vec<Spanned<PropertyDecl>>,
    pub methods: Vec<Spanned<MethodDecl>>,
    /// Non-executable vocabulary declarations retained for a semantic decorator.
    ///
    /// Ordinary classes leave this empty. A vocabulary desugarer may attach its own declarative members to the
    /// ordinary class it emits, allowing the decorator contract to validate them without a language-specific AST
    /// variant.
    #[serde(serialize_with = "super::serialize_debug")]
    pub declarative_members: Vec<incan_vocab::VocabDeclaration>,
}

// ============================================================================
// Traits (behavior-only interfaces)
// ============================================================================

/// A trait declaration: a behavior-only interface with abstract and default methods.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TraitDecl {
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    /// Supertraits adopted via `with TraitA, TraitB[T]` (RFC 042).
    pub traits: Vec<Spanned<TraitBound>>,
    /// Docstring at the start of the trait body (surface `"""..."""`), when present.
    pub docstring: Option<String>,
    pub method_aliases: Vec<Spanned<MethodAliasDecl>>,
    pub method_partials: Vec<Spanned<MethodPartialDecl>>,
    pub properties: Vec<Spanned<PropertyDecl>>,
    pub methods: Vec<Spanned<MethodDecl>>,
}

// ============================================================================
// Symbol aliases (declaration-level aliases for existing module symbols)
// ============================================================================

/// A module-level symbol alias declaration: `mean = avg` or `pub average = alias avg`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AliasDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub target: ImportPath,
    pub explicit_marker: bool,
}

/// A module-level partial callable preset declaration: `pub BronzeReader = partial TableReader(layer="bronze")`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PartialDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub target: ImportPath,
    pub args: Vec<PartialArg>,
}

/// A same-type method alias declaration inside a method-bearing type body.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MethodAliasDecl {
    pub name: Ident,
    pub target: Ident,
    pub explicit_marker: bool,
}

/// A same-type method partial declaration inside a method-bearing type body.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MethodPartialDecl {
    pub name: Ident,
    pub target: Ident,
    pub args: Vec<PartialArg>,
}

// ============================================================================
// Type aliases (transparent, documentation-bearing wrappers)
// ============================================================================

/// A type alias declaration: `pub type Query[T] = AxumQuery[T]`.
///
/// Compiles to a Rust `type` alias — no extra struct, no extra wrapping layer. Useful for re-exporting external types
/// under an Incan name while retaining full docstrings and IDE support.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TypeAliasDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub target: Spanned<Type>,
}

// ============================================================================
// Inline Test Modules (RFC 018)
// ============================================================================

/// Reserved inline test-only scope introduced by `module tests:`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TestModuleDecl {
    /// The reserved module name. RFC 018 only permits `tests`.
    pub name: Ident,
    /// Top-level declarations scoped inside the inline test module.
    pub body: Vec<Spanned<super::Declaration>>,
}

// ============================================================================
// Newtypes (zero-cost wrappers with invariants)
// ============================================================================

/// A newtype declaration: a zero-cost wrapper with optional methods and invariants.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct NewtypeDecl {
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    /// `true` when declared as `type X = rusttype Y`, RFC 041.
    pub is_rusttype: bool,
    /// Preserve the source spelling of a constrained scalar declared without the `newtype` keyword.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_constrained_scalar: bool,
    pub underlying: Spanned<Type>,
    /// Traits adopted by this newtype/rusttype via `with TraitA, TraitB[T]`.
    pub traits: Vec<Spanned<TraitBound>>,
    pub docstring: Option<String>,
    /// Alias-style member rebinding entries inside a newtype/rusttype body.
    pub rebindings: Vec<Spanned<RebindingDecl>>,
    pub method_aliases: Vec<Spanned<MethodAliasDecl>>,
    pub method_partials: Vec<Spanned<MethodPartialDecl>>,
    /// Associated type declarations scoped to adopted trait implementations.
    pub associated_types: Vec<Spanned<AssociatedTypeDecl>>,
    /// Optional `interop:` conversion edges (RFC 041).
    pub interop_edges: Vec<Spanned<InteropEdgeDecl>>,
    pub methods: Vec<Spanned<MethodDecl>>,
}

/// A source-level associated type declaration in a type/rusttype body.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AssociatedTypeDecl {
    pub name: Ident,
    pub trait_target: Spanned<TraitBound>,
    pub ty: Spanned<Type>,
}

/// A short or qualified member rebinding declaration in a newtype/rusttype body.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RebindingDecl {
    pub name: Ident,
    pub target: Spanned<Expr>,
}

/// Direction of a `interop:` edge declaration (RFC 041).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum InteropDirection {
    From,
    Into,
}

/// Adapter mode for an interop edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum InteropAdapterKind {
    Via,
    Try,
}

/// A single line in a `interop:` block.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct InteropEdgeDecl {
    pub direction: InteropDirection,
    pub ty: Spanned<Type>,
    pub adapter_kind: InteropAdapterKind,
    pub adapter: Spanned<Expr>,
}

// ============================================================================
// Enums (algebraic data types)
// ============================================================================

/// An enum declaration: an algebraic data type with variants, optional methods, and trait adoption.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct EnumDecl {
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    /// Authored rename history of the enum declaration.
    pub rename: Option<RenameMetadata>,
    /// Backing value type for RFC 032 value enums (`enum Name(str):` / `enum Name(int):`).
    pub value_type: Option<Spanned<ValueEnumType>>,
    /// Traits adopted by this enum via `with TraitA, TraitB[T]`.
    pub traits: Vec<Spanned<TraitBound>>,
    /// Docstring at the start of the enum body (surface `"""..."""`), when present.
    pub docstring: Option<String>,
    /// Variants declared before any enum methods.
    pub variants: Vec<Spanned<VariantDecl>>,
    /// Alias declarations for existing variants.
    pub variant_aliases: Vec<Spanned<EnumVariantAliasDecl>>,
    /// Methods and associated functions declared after the variant list.
    pub methods: Vec<Spanned<MethodDecl>>,
}

/// The allowed backing literal types for a value enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ValueEnumType {
    Str,
    Int,
}

/// A literal assigned to a value enum variant.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum ValueEnumLiteral {
    Str(String),
    Int(IntLiteral),
}

/// A single variant of an enum declaration, with optional tuple fields.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VariantDecl {
    pub name: Ident,
    /// Authored rename history of the variant within its enum.
    pub rename: Option<RenameMetadata>,
    pub fields: Vec<Spanned<Type>>,
    pub value: Option<Spanned<ValueEnumLiteral>>,
}

/// A same-enum variant alias declaration: `WARNING = alias WARN`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct EnumVariantAliasDecl {
    pub name: Ident,
    pub target: Ident,
}

// ============================================================================
// Functions and Methods
// ============================================================================

/// A written borrowed-result source: one parameter or receiver and static field projections.
///
/// Syntax retains source tokens; the checker resolves the binding and fields. This is not an expression and cannot
/// evaluate a call, index or arbitrary lookup when a result is returned.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ResultSource {
    /// Parameter or receiver token at the root of the declared place.
    pub binding: Spanned<Ident>,
    /// Ordered field projections after the root, each retaining its own diagnostic span.
    pub fields: Vec<Spanned<Ident>>,
}

/// A top-level function declaration (`def`).

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FunctionDecl {
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub surface_modifiers: Vec<SurfaceModifier>,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Spanned<Param>>,
    pub return_type: Spanned<Type>,
    /// Optional explicit source relationship for a borrowed result.
    pub result_source: Option<Spanned<ResultSource>>,
    pub body: Vec<Spanned<Statement>>,
}

impl FunctionDecl {
    /// Returns `true` if this function has the given surface modifier.
    pub fn has_surface_modifier(&self, key: &SurfaceFeatureKey) -> bool {
        self.surface_modifiers.iter().any(|m| m.key == *key)
    }

    /// Returns `true` if this function was declared with the `async` modifier.
    pub fn is_async(&self) -> bool {
        self.has_surface_modifier(&SurfaceFeatureKey::SoftKeyword(KeywordId::Async))
    }
}

/// A method declaration within a model, class, or trait.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MethodDecl {
    /// Written visibility: `pub def` is public, and an unmarked method is private to its type (#2570).
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub surface_modifiers: Vec<SurfaceModifier>,
    pub name: Ident,
    /// Method-scoped generic parameters declared after the method name.
    pub type_params: Vec<TypeParam>,
    pub receiver: Option<Receiver>,
    /// Exact source receiver binding; present for classmethod `cls` even though `receiver` remains `None`.
    pub receiver_binding: Option<Spanned<Ident>>,
    pub params: Vec<Spanned<Param>>,
    /// Optional trait implementation target, written before the return arrow: `for Display`.
    pub trait_target: Option<Spanned<TraitBound>>,
    pub return_type: Spanned<Type>,
    /// Optional explicit source relationship, including on abstract methods.
    pub result_source: Option<Spanned<ResultSource>>,
    pub body: Option<Vec<Spanned<Statement>>>, // None for abstract methods (...)
}

impl MethodDecl {
    /// Returns `true` if this method has the given surface modifier.
    pub fn has_surface_modifier(&self, key: &SurfaceFeatureKey) -> bool {
        self.surface_modifiers.iter().any(|m| m.key == *key)
    }

    /// Returns `true` if this method was declared with the `async` modifier.
    pub fn is_async(&self) -> bool {
        self.has_surface_modifier(&SurfaceFeatureKey::SoftKeyword(KeywordId::Async))
    }
}

/// A computed property declaration within a model, class, or trait.
///
/// Properties expose field-like member access while carrying a typed body-bearing declaration for later semantic
/// stages. `body: None` is reserved for abstract trait property requirements, mirroring abstract methods.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PropertyDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub return_type: Spanned<Type>,
    /// Optional explicit source relationship for a borrowed result, as on a method: `from self.field` names the
    /// field the view borrows, and `from self` the receiver when no single field is the source.
    pub result_source: Option<Spanned<ResultSource>>,
    pub body: Option<Vec<Spanned<Statement>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Receiver {
    /// `self` - immutable receiver
    Immutable,
    /// `mut self` - mutable receiver
    Mutable,
}

/// Generic declaration-level surface modifier (e.g., soft keyword prefix before `def`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SurfaceModifier {
    #[serde(serialize_with = "super::serialize_debug")]
    pub key: SurfaceFeatureKey,
}

/// A function or method parameter.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Param {
    pub is_mut: bool,
    pub kind: ParamKind,
    pub name: Ident,
    pub ty: Spanned<Type>,
    pub default: Option<Spanned<Expr>>,
}

/// Surface parameter kind.
///
/// Rest parameters use the annotated element/value type at the source level, but downstream semantic layers bind the
/// local variable as the explicit container type described by RFC 038.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
pub enum ParamKind {
    /// Ordinary fixed-arity parameter: `name: T`.
    Normal,
    /// Positional rest capture: `*name: T`, bound inside the function as `List[T]`.
    RestPositional,
    /// Keyword rest capture: `**name: T`, bound inside the function as `Dict[str, T]`.
    RestKeyword,
    /// A fixed parameter supplied by position, before `/`.
    PositionalOnly,
    /// A fixed parameter supplied by keyword, after `*` or `*args`.
    KeywordOnly,
}

impl ParamKind {
    /// Fixed slots bind one argument and may have an omission contract.
    pub fn is_fixed(self) -> bool {
        matches!(self, Self::Normal | Self::PositionalOnly | Self::KeywordOnly)
    }

    /// Whether this fixed slot is part of the positional argument sequence.
    pub fn accepts_position(self) -> bool {
        matches!(self, Self::Normal | Self::PositionalOnly)
    }

    /// Whether this fixed slot can be addressed by its declaration name.
    pub fn accepts_keyword(self) -> bool {
        matches!(self, Self::Normal | Self::KeywordOnly)
    }

    /// A named-only group uses a bare star unless a preceding positional rest slot already opened it.
    pub fn starts_bare_keyword_group(self, previous: Option<Self>) -> bool {
        self == Self::KeywordOnly && !matches!(previous, Some(Self::KeywordOnly | Self::RestPositional))
    }

    /// Return the written prefix shared by function declarations and function signatures.
    pub fn rest_prefix(self) -> &'static str {
        match self {
            Self::Normal | Self::PositionalOnly | Self::KeywordOnly => "",
            Self::RestPositional => "*",
            Self::RestKeyword => "**",
        }
    }
}

// ============================================================================
// Decorators
// ============================================================================

/// A decorator annotation (`@name(args)`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Decorator {
    pub path: ImportPath,
    pub name: Ident,
    /// Explicit call-site type arguments for decorator factories, as in `@factory[T](...)`.
    pub type_args: Vec<Spanned<Type>>,
    /// Whether the decorator was written with a call suffix, including zero-argument factory calls like `@factory()`.
    pub is_call: bool,
    pub args: Vec<DecoratorArg>,
}

/// A single argument to a decorator.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum DecoratorArg {
    /// Positional argument
    Positional(Spanned<Expr>),
    /// Named argument: `name: Type` or `name = value`
    Named(Ident, DecoratorArgValue),
}

/// The value part of a named decorator argument (either a type or an expression).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum DecoratorArgValue {
    Type(Spanned<Type>),
    Expr(Spanned<Expr>),
}

// ============================================================================
// Type Parameters and Trait Bounds (RFC 023)
// ============================================================================

/// A type parameter declaration with optional trait bounds.
///
/// RFC 023: Supports the `[T with (Eq, Debug)]` syntax.
///
/// ## Examples
/// - `T` — bare type parameter (no bounds)
/// - `T with Clone` — single bound
/// - `T with (Eq, Debug)` — multiple bounds
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TypeParam {
    pub name: Ident,
    pub bounds: Vec<TraitBound>,
    /// Exact declaration-token span used by canonical identity and collision diagnostics.
    pub span: Span,
}

impl TypeParam {
    /// Create a type parameter with no bounds (most common case).
    pub fn bare(name: Ident) -> Self {
        Self {
            name,
            bounds: Vec::new(),
            span: Span::default(),
        }
    }
}

/// A trait bound in a type parameter's `with` clause.
///
/// RFC 023: Maps to Rust trait bounds during emission.
///
/// ## Examples
/// - `Eq` — simple bound
/// - `From[U]` — bound with type arguments
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TraitBound {
    pub name: Ident,
    /// Source extent of the bound name alone, for diagnostics on an unresolved name.
    #[serde(skip)]
    pub name_span: Span,
    pub type_args: Vec<Spanned<Type>>,
}
