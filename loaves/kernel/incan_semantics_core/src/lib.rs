//! Shared surface-semantics contracts for the Incan compiler.
//!
//! This crate defines the stable identity types ([`SurfaceFeatureKey`]), payload categories, and handler interfaces
//! ([`SurfaceSemanticsPack`], [`SurfaceSemanticsRegistry`]) that every compiler stage — parser, typechecker, lowering,
//! and emission — uses to route soft-keyword and decorator behavior.
//!
//! ## Why a separate crate?
//!
//! `incan_syntax` (parser/AST) and `incan_semantics_stdlib` (stdlib pack implementations) both need these types, but
//! they must not depend on each other. Extracting the contracts into a dependency-minimal crate lets the parser emit
//! generic `Surface` AST nodes tagged with [`SurfaceFeatureKey`] without knowing *which* stdlib features are enabled,
//! while the stdlib pack crate implements the feature logic without importing the parser.
//!
//! RFC 104 authority decisions and operation receipts are re-exported here, so compiler and runtime consumers exchange
//! one validated canonical contract rather than reconstructing authority or receipt facts at their boundary.
//!
//! ## Extension model
//!
//! To support a new soft keyword or decorator family:
//!
//! 1. Add identity variants to [`SurfaceFeatureKey`] / [`DecoratorFeature`] as needed.
//! 2. Extend the payload-kind enums if the parser needs a new generic shape.
//! 3. Implement [`SurfaceSemanticsPack`] in a pack crate (see `incan_semantics_stdlib`).

use incan_lang::lang::decorators::DecoratorId;
use incan_lang::lang::keywords::KeywordId;
use incan_lang::lang::surface::scoped_dsl::ScopedDslSurfaceId;

/// Canonical numeric identities shared by the checker and native lowering.
pub use incan_lang::lang::types::numerics::NumericTypeId;

pub mod dependencies;

pub mod authority;
pub mod body_ir;
mod body_ir_identity;
pub mod emitted_symbol;
pub mod executable_representation;
mod facts;
pub mod generated_names;
mod hir;
/// Calls from hand-written Rust into Incan-lowered functions, whatever passing form the compiler chose.
pub mod lowered_calls;
pub mod namespace;
/// Source-file position maps shared by checked publication and native compilation.
pub mod native_positions;
pub mod receipts;
pub mod record_identity;
pub mod registry_value_types;
pub mod semantic_digest;
/// Authored source module filenames in language resolution order.
pub mod source_modules;
pub mod stable_identity;
#[cfg(test)]
mod test_rows;
mod types;
pub mod wire_digest;

pub use emitted_symbol::{
    EmittedSymbolDecodeError, INCAN_SYMBOL_PROJECTION_VERSION, INCAN_SYMBOL_RUST_PREFIX,
    decode_checked_declaration_identity, decode_emitted_symbol, decode_incan_identity_from_demangled_symbol,
    encode_checked_declaration_identity, encode_checked_declaration_property, encode_emitted_symbol,
};
pub use facts::{
    AuthorityDecision, AuthorityDenialReason, AuthorityGrantContext, AuthorityMode, AuthorityOutcome,
    AuthorityProvenance, CanonicalStableDeclarationContext, CanonicalSymbolId, CompilerNodeId, CompilerNodeKind,
    ScopeDiscriminant, SemanticFact, SemanticFactKind, SemanticFactStore, SemanticFactValue, SemanticRegistryEntry,
    SemanticRegistrySubjectKind, SemanticRegistryValue, SemanticSourceTarget, SemanticSourceTargetKind,
    SymbolNamespace, SymbolOrigin, canonical_module_identity, module_identity_for_path, package_module_identity,
};
pub use hir::{
    DeclarationVisibility, HirDeclaration, HirDeclarationKind, HirModule, HirSourceSpan, PACKAGE_PATH_ROW,
    SemanticModuleSnapshot,
};
pub use types::{
    AbiV0Ownership, AbiV0Representation, AbiV0ReservedFacts, AbiV0RuntimeRequirement, AbiV0TypeFacts,
    AbiV0TypeIdentity, BORROWING_CALLABLE_STORAGE, IncanCallableParam, IncanCallableParamKind, IncanInputAccess,
    IncanPrimitiveType, IncanType, MUTABLE_CALLABLE_STORAGE, NATIVE_LOCAL_CALLABLE_STORAGE,
    NATIVE_SEND_CALLABLE_STORAGE, NATIVE_SEND_SYNC_CALLABLE_STORAGE, NATIVE_SYNC_CALLABLE_STORAGE,
    OPTIONAL_CALLABLE_INPUT, OWNED_CALLABLE_STORAGE, RuntimeBuiltinType, RuntimeCarrier, TraitTokenIdentity,
    function_type, generic, is_callable_storage, native_array_type, native_callable_auto_traits,
    native_callable_storage, rust_tuple_arity, substitute_type_parameters, write_rust_type_with_nominal_names,
};

/// Stable feature key used by parser handoff and semantics dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SurfaceFeatureKey {
    SoftKeyword(KeywordId),
    Decorator(DecoratorFeature),
    ScopedDslSurface {
        dependency_key: String,
        descriptor_key: String,
    },
}

impl SurfaceFeatureKey {
    /// The key of a scoped DSL surface the language's surface registry names.
    pub fn scoped_dsl(surface: ScopedDslSurfaceId) -> Self {
        Self::ScopedDslSurface {
            dependency_key: surface.dependency_key.to_owned(),
            descriptor_key: surface.descriptor_key.to_owned(),
        }
    }

    /// Whether this key names the registry's scoped DSL surface `surface`.
    pub fn is_scoped_dsl(&self, surface: ScopedDslSurfaceId) -> bool {
        matches!(
            self,
            Self::ScopedDslSurface {
                dependency_key,
                descriptor_key,
            } if dependency_key == surface.dependency_key && descriptor_key == surface.descriptor_key
        )
    }
}

/// Canonical decorator-feature identities used by semantics packs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecoratorFeature {
    RustDerive,
    /// Checked C ABI binding descriptor.
    CBinding,
    TestingMarker,
    Route,
    Derive,
    StaticMethod,
    ClassMethod,
    NoImplicitCoercion,
    Requires,
    Describe,
    ProviderOperation,
    /// Lifecycle metadata for a declaration that moved from public to private visibility.
    MadePrivate,
    StdlibDecoratorFunction,
}

/// Generic parser payload category for surface statements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceStmtPayloadKind {
    KeywordArgs,
}

/// Generic parser payload category for surface expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceExprPayloadKind {
    PrefixUnary,
}

/// Generic parser payload category for declaration modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceModifierKind {
    PrefixMarker,
}

/// Normalized assert condition shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssertShape {
    Condition,
    Eq,
    Ne,
    Not,
}

/// Canonical call target returned by lowering handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceCallTarget {
    pub local_name: &'static str,
    pub canonical_path: Vec<String>,
}

// ============================================================================
// Compiler-stage action descriptors
//
// These enums describe *what* the compiler should do, not *how*. The pack selects the action; the compiler core
// executes it. This keeps feature knowledge in the pack and execution knowledge in the compiler.
// ============================================================================

/// Describes how to lower a surface statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceStmtLoweringAction {
    /// Desugar keyword-args as an assert-pattern call (condition + optional message).
    ///
    /// The registry's [`SurfaceSemanticsPack::assert_call_target`] provides the actual call target; the compiler
    /// decomposes the condition shape and builds an IR call expression.
    AssertCall,
}

/// Describes how to lower a surface expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceExprLoweringAction {
    /// Lower prefix-unary payload as an await expression.
    Await,
    /// Lower an import-activated `race for value:` expression.
    RaceFor,
}

/// Describes how to typecheck a surface statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceStmtTypeCheck {
    /// First keyword arg must be bool-compatible; optional second arg must be str-compatible.
    AssertCheck,
}

/// Describes how to typecheck a surface expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceExprTypeCheck {
    /// Must be in async context; inner expression type is returned.
    AwaitCheck,
    /// Must be in async context; arms await values and produce a common result.
    RaceForCheck,
}

/// Describes how to typecheck a declaration-level surface modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceModifierTypeCheck {
    /// The modifier marks the callable as async and applies async callable validation rules.
    AsyncCallable,
}

/// Semantics-pack contract.
///
/// Packs are intentionally pure and stateless; callers can construct a registry over enabled packs.
///
/// # Compiler-stage coverage
///
/// The trait covers every compiler stage so adding a new soft keyword is purely a pack concern:
///
/// | Stage        | Methods                                                             |
/// | ------------ | ------------------------------------------------------------------- |
/// | Parser       | `statement_payload_*`, `expression_payload_*`, `modifier_payload_*` |
/// | Typechecker  | `typecheck_surface_stmt_action`, `typecheck_surface_expr_action`    |
/// | Lowering     | `lower_surface_stmt_action`, `lower_surface_expr_action`            |
/// | Call targets | `assert_call_target`                                                |
pub trait SurfaceSemanticsPack {
    // ---- Parser routing ----

    /// Return the parser payload kind for a soft-keyword statement, or `None` if not handled.
    fn statement_payload_for_soft_keyword(&self, _keyword: KeywordId) -> Option<SurfaceStmtPayloadKind> {
        None
    }

    /// Return the parser payload kind for a soft-keyword expression, or `None` if not handled.
    fn expression_payload_for_soft_keyword(&self, _keyword: KeywordId) -> Option<SurfaceExprPayloadKind> {
        None
    }

    /// Return the parser payload kind for a soft-keyword declaration modifier, or `None` if not handled.
    fn modifier_payload_for_soft_keyword(&self, _keyword: KeywordId) -> Option<SurfaceModifierKind> {
        None
    }

    /// Map a resolved decorator path to a canonical [`DecoratorFeature`], or `None` if not handled.
    fn decorator_feature_for_path(&self, _resolved_path: &[String]) -> Option<DecoratorFeature> {
        None
    }

    // ---- Typechecker dispatch ----

    /// Return the typecheck action for a surface statement, or `None` if not handled.
    fn typecheck_surface_stmt_action(&self, _key: &SurfaceFeatureKey) -> Option<SurfaceStmtTypeCheck> {
        None
    }

    /// Return the typecheck action for a surface expression, or `None` if not handled.
    fn typecheck_surface_expr_action(&self, _key: &SurfaceFeatureKey) -> Option<SurfaceExprTypeCheck> {
        None
    }

    /// Return the typecheck action for a declaration-level surface modifier, or `None` if not handled.
    fn typecheck_surface_modifier_action(&self, _key: &SurfaceFeatureKey) -> Option<SurfaceModifierTypeCheck> {
        None
    }

    // ---- Lowering dispatch ----

    /// Return the lowering action for a surface statement, or `None` if not handled.
    fn lower_surface_stmt_action(&self, _key: &SurfaceFeatureKey) -> Option<SurfaceStmtLoweringAction> {
        None
    }

    /// Return the lowering action for a surface expression, or `None` if not handled.
    fn lower_surface_expr_action(&self, _key: &SurfaceFeatureKey) -> Option<SurfaceExprLoweringAction> {
        None
    }

    // ---- Call targets ----

    /// Return the canonical call target for an assert-shaped condition, or `None` if not handled.
    fn assert_call_target(&self, _shape: AssertShape) -> Option<SurfaceCallTarget> {
        None
    }
}

/// Registry for enabled semantics packs.
#[derive(Default)]
pub struct SurfaceSemanticsRegistry<'a> {
    packs: Vec<&'a dyn SurfaceSemanticsPack>,
}

impl<'a> SurfaceSemanticsRegistry<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_pack(mut self, pack: &'a dyn SurfaceSemanticsPack) -> Self {
        self.packs.push(pack);
        self
    }

    // ---- Parser routing ----

    pub fn statement_feature_for_soft_keyword(&self, keyword: KeywordId) -> Option<SurfaceFeatureKey> {
        self.packs.iter().find_map(|pack| {
            pack.statement_payload_for_soft_keyword(keyword)
                .map(|_| SurfaceFeatureKey::SoftKeyword(keyword))
        })
    }

    pub fn expression_feature_for_soft_keyword(&self, keyword: KeywordId) -> Option<SurfaceFeatureKey> {
        self.packs.iter().find_map(|pack| {
            pack.expression_payload_for_soft_keyword(keyword)
                .map(|_| SurfaceFeatureKey::SoftKeyword(keyword))
        })
    }

    pub fn modifier_feature_for_soft_keyword(&self, keyword: KeywordId) -> Option<SurfaceFeatureKey> {
        self.packs.iter().find_map(|pack| {
            pack.modifier_payload_for_soft_keyword(keyword)
                .map(|_| SurfaceFeatureKey::SoftKeyword(keyword))
        })
    }

    pub fn decorator_feature_for_path(&self, resolved_path: &[String]) -> Option<SurfaceFeatureKey> {
        self.packs.iter().find_map(|pack| {
            pack.decorator_feature_for_path(resolved_path)
                .map(SurfaceFeatureKey::Decorator)
        })
    }

    // ---- Typechecker dispatch ----

    pub fn typecheck_surface_stmt_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceStmtTypeCheck> {
        self.packs
            .iter()
            .find_map(|pack| pack.typecheck_surface_stmt_action(key))
    }

    pub fn typecheck_surface_expr_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceExprTypeCheck> {
        self.packs
            .iter()
            .find_map(|pack| pack.typecheck_surface_expr_action(key))
    }

    /// Return the declaration-modifier typecheck action selected by the first pack that recognizes `key`.
    pub fn typecheck_surface_modifier_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceModifierTypeCheck> {
        self.packs
            .iter()
            .find_map(|pack| pack.typecheck_surface_modifier_action(key))
    }

    // ---- Lowering dispatch ----

    pub fn lower_surface_stmt_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceStmtLoweringAction> {
        self.packs.iter().find_map(|pack| pack.lower_surface_stmt_action(key))
    }

    pub fn lower_surface_expr_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceExprLoweringAction> {
        self.packs.iter().find_map(|pack| pack.lower_surface_expr_action(key))
    }

    // ---- Call targets ----

    pub fn assert_call_target(&self, shape: AssertShape) -> Option<SurfaceCallTarget> {
        self.packs.iter().find_map(|pack| pack.assert_call_target(shape))
    }
}

/// Map a core decorator id to canonical decorator feature.
pub fn decorator_feature_from_id(id: DecoratorId) -> DecoratorFeature {
    match id {
        DecoratorId::RustDerive => DecoratorFeature::RustDerive,
        DecoratorId::Marker => DecoratorFeature::TestingMarker,
        DecoratorId::CBinding => DecoratorFeature::CBinding,
        DecoratorId::Derive => DecoratorFeature::Derive,
        DecoratorId::StaticMethod => DecoratorFeature::StaticMethod,
        DecoratorId::ClassMethod => DecoratorFeature::ClassMethod,
        DecoratorId::NoImplicitCoercion => DecoratorFeature::NoImplicitCoercion,
        DecoratorId::Requires => DecoratorFeature::Requires,
        DecoratorId::Describe => DecoratorFeature::Describe,
        DecoratorId::ProviderOperation => DecoratorFeature::ProviderOperation,
        DecoratorId::MadePrivate => DecoratorFeature::MadePrivate,
    }
}
