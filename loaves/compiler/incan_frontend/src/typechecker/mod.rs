//! Type checker for the Incan programming language.
//!
//! Validates types, mutability, trait conformance, and error-handling semantics for a parsed Incan program. The checker
//! runs in two passes over the AST and populates a [`SymbolTable`] with resolved type information.
//!
//! ## Notes
//!
//! - **Two-pass model**: The first pass ([`TypeChecker::check_program`]) collects all type and function declarations
//!   into the symbol table. The second pass validates bodies, expressions, and cross-references.
//! - **Import handling**: Call [`TypeChecker::import_module`] or use [`TypeChecker::check_with_imports`] to
//!   pre-populate symbols from dependency modules before checking the main module.
//! - **Error accumulation**: Errors are collected (not fatal) so the checker can report as many issues as possible in a
//!   single run.
//!
//! ## What is validated
//!
//! - All referenced types and symbols are known
//! - Type compatibility at assignments, calls, returns
//! - Mutability rules (`mut` vs immutable bindings)
//! - `?` operator only on `Result` types with compatible error types
//! - Trait conformance for `with` clauses and `@derive` decorators
//! - Newtype method signatures
//! - Match exhaustiveness for enums, `Result`, and `Option`
//!
//! ## Examples
//!
//! ```ignore
//! use incan_frontend::{parser, typechecker};
//!
//! let source = r#"
//! def greet(name: str) -> str:
//!     return f"Hello, {name}!"
//! "#;
//!
//! let ast = parser::parse(source)?;
//! let mut checker = typechecker::TypeChecker::new();
//! checker.check_program(&ast)?;
//! ```
//!
//! ## See also
//!
//! - [`symbols`](super::symbols) – symbol table and scope management
//! - [`diagnostics`](super::diagnostics) – error types and pretty printing

mod async_call_uses;
pub(crate) mod body_check;
mod body_ir_classes;
mod borrowed_results;
mod callable_defaults;
pub(crate) mod capturing_callables;
mod check_decl;
mod check_work;
mod partial_uses;
pub mod program_entry;
mod program_entry_literals;
mod stored_callable_contracts;
mod stored_callable_threads;
mod stored_callables;
pub(crate) use body_check::BodyIrBaselineInputs;
#[cfg(test)]
pub(crate) use body_check::CheckedBodyInputError;
pub use check_work::CheckWork;
pub use map_entry_lint::map_entry_sites;
pub(crate) mod canonical_nodes;
mod check_expr;
mod check_stmt;
mod checked_facts;
mod collect;
mod collection_annotations;
mod comprehension_sources;
mod const_eval;
mod construction;
mod control_contexts;
mod declaration_validation;
mod declaration_views;
mod decorated_method_receivers;
mod dependency_interface;
mod dependency_members;
mod dependency_registry;
mod derive_contract;
mod derive_requirements;
mod diagnostic_comparisons;
mod diagnostic_values;
mod generator_inputs;
mod hash_key_inference;
mod helpers;
mod json_member_requirements;
mod lowering_facts;
mod map_entry_lint;
mod member_bindings;
mod member_owners;
mod module_imports;
mod mut_marker;
mod native_call_state;
mod native_newtype_facts;
mod native_storage;
mod native_thread_safety;
mod native_trait_evidence;
mod native_trait_regions;
mod structural_consts;
pub(crate) use native_storage::native_frozen_constructor;
mod namespace_resolution;
pub(crate) use namespace_resolution::ResolvedNamespaceMemberKind;
mod nominal_identities;
mod nominal_names;
pub use nominal_names::NominalNamePool;
mod nominal_scope;
mod nominal_scope_index;
mod nominal_type_param_bounds;
mod open_native_owners;
mod ownership_contracts;
pub(crate) use helpers::is_trivial_body;
pub use ownership_contracts::CallableInputCheck;
pub(crate) use ownership_contracts::lending::{LendingPlaces, LendingSlot};
pub(crate) use ownership_contracts::{CallInputOverlaps, OverlapRepair, settled_call_access};
pub use stored_callable_contracts::{StoredCallableContracts, StoredCallableEvidence};
mod overload_candidate;
mod program_check;
mod public_library_types;
mod rust_metadata;
mod rust_record_reads;
mod rust_signatures;
mod signature_bounds;
mod static_dependencies;
mod static_initializer_effects;
mod symbol_lookup;
mod type_aliases;
mod type_compatibility;
pub use type_compatibility::TypeCompatibility;
mod rest_inputs;
mod type_references;
mod type_resolution;
pub(crate) use ownership_contracts::projection::{
    CheckedInputBody, CheckedInputInvocation, CheckedInputSource, CheckedStaticStorage,
};
pub(crate) use ownership_contracts::{byte_slice_view, carried_view_binding};
mod fall_through;
mod reachability;
use public_library_types::{LibraryTypeRows, PUBLIC_LIBRARY_NAMESPACE, PUBLIC_LIBRARY_TYPE_PREFIX};
pub use public_library_types::{
    PublicLibraryTypeIdentity, canonical_public_library_type_name, split_canonical_public_library_type_name,
};
mod hashed_loop_changes;
mod receiver_change;
mod record_identities;
mod rename_history;
pub use rename_history::declaration_rename_conflicts;
mod reserved_names;
pub(crate) mod signature_reflection;
mod source_signatures;
pub use declaration_views::{CheckEnvironmentView, CheckedBindingView, DeclarationView, VisibilityPoint};
mod trait_bound_relations;
mod transitive_layouts;
pub use transitive_layouts::TransitiveLayout;
mod type_info;
pub(crate) use type_info::CheckedCallTarget;
pub(crate) use type_info::MethodReadDecorator;
pub(crate) use type_info::PresetHold;
pub(crate) use type_info::SelectedCallableBody;
pub(crate) use type_info::{ClassLayoutInfo, RustCheckedCall, rust_field_default_function};
mod undetermined_type_params;
mod union_member_identity;
mod untyped_expressions;
mod vocabulary_helpers;
pub use vocabulary_helpers::VocabularyPackage;
mod web_routes;

pub use const_eval::ConstValue;
pub(crate) use const_eval::{BakedConst, ConstKind};
pub use native_call_state::{
    CAbiRawCallResult, CAbiSpanLocal, OpenRustGenericBinding, OpenRustGenericCall, OpenRustPassiveUse,
    PendingCAbiOutputSlot,
};
pub use type_info::{
    BodyIrIterationHooksInfo, BodyIrPropertyBindingInfo, BodyIrProtocolCallInfo, ClassFieldDefaultInfo,
    semantic_type_from_resolved,
};
pub use type_info::{
    CAbiInteropArtifacts, CAbiOutputSlot, CAbiSpanKind, CBindingBuffer, CBindingDescriptor, CBindingEnum,
    CBindingEnumVariant, CBindingFacade, CBindingFunctionCall, CBindingOutcome, CBindingParameter, CBindingRawCall,
    CBindingRawCallOwner, CBindingResource, CBindingStruct, CBindingStructField, CBindingSymbol, CBindingType,
    COutputMode, CResourceAccess, CapabilityDeclarationInfo, CheckedImportBindings, CheckedSourceBinding,
    ComputedPropertyAccessInfo, DecoratedFunctionBindingInfo, DecoratedMethodBindingInfo, ErrorMessageDisplay,
    FixedUnpackPlan, FunctionBindingInfo, IdentKind, ImportedRegistryDefinitionInfo, MethodDecoratorReceiverRole,
    MethodDecoratorReceiverSlot, PartialProjectionInfo, PartialProjectionPreset, PartialProjectionTargetKind,
    ProtocolIterationInfo, ProviderOperationDeclarationInfo, QualifiedTypeReferenceInfo, RegistryArtifacts,
    RegistryDefinitionInfo, RegistryDescriptionInfo, RegistryDescriptionRegistry, RegistryExplicitEntryInfo,
    ResolvedMethodCall, ResolvedMethodDispatch, ResolvedOperatorCall, ResolvedOperatorKind, RustArgCoercionInfo,
    RustArgCoercionKind, SourceTargetInfo, StandardRegistryTypes, TypeCheckInfo, ValidatedNewtypeCoercionInfo,
    ValidatedNewtypeCoercionMode, ValidatedNewtypeCoercionStep, c_binding_descriptor_identity,
};

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::ast::{
    AssertKind, AssertStmt, AssignmentStmt, CallArg, ComprehensionClause, Condition, ConstDecl, Declaration,
    DecoratorArg, DictComp, DictEntry, EnumVariantAliasDecl, Expr, FStringPart, FieldDecl, GeneratorExpr, IfExpr,
    IfStmt, ImportItem, ImportKind, ImportPath, ListComp, ListEntry, Literal, MatchArm, MatchBody, MethodAliasDecl,
    MethodDecl, MethodPartialDecl, Param, ParamKind, PartialArg, Program, PropertyDecl, RaceForBody, Span, Spanned,
    Statement, StaticDecl, SurfaceExprPayload, TraitBound, TraitDecl, Type, TypeAliasDecl, TypeParam, VariantDecl,
    Visibility,
};
use crate::diagnostics::{CompileError, ErrorKind, errors};
use crate::loaf_index::LoafIndex;
use crate::module::{
    ExportedSymbol, canonicalize_source_module_segments, exported_symbols, logical_source_import_candidates,
};
use crate::nominal_inventory::{InventoryRevision, NominalInventory};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::surface_semantics::SurfaceContext;
use crate::symbols::{
    BindingRegistration, CallableParam, ClassInfo, EnumInfo, FieldInfo, FunctionInfo, FunctionOverloadInfo, MethodInfo,
    ModelInfo, ModuleInfo, NewtypeInfo, PropertyInfo, ResolvedType, RustImportBindingKind, RustItemInfo, StaticInfo,
    Symbol, SymbolId, SymbolKind, SymbolTable, TraitInfo, TypeBoundInfo, TypeInfo, UNION_TYPE_NAME, VariableInfo,
    VariantInfo, register_binding, resolve_type, resolve_type_with_rust_arg_renderer, union_ty,
};
use helpers::{collection_name, collection_type_id, render_resolved_type_as_rust_arg, stringlike_type_id};
use incan_lang::interop::{
    RUST_NEVER_TYPE_DISPLAY, RustFunctionSig, RustItemKind, RustItemMetadata, RustParam, RustPayloadCarrier,
    RustTypeShape, render_rust_type_shape_path, rust_display_is_owned_string, split_top_level_rust_args,
    strip_rust_borrow_lifetimes,
};

use incan_lang::lang::builtins::{self, BuiltinFnId};
use incan_lang::lang::c_abi;
use incan_lang::lang::conventions;
use incan_lang::lang::decorators::{self as core_decorators, DecoratorId};
use incan_lang::lang::derives::{self as builtin_derives, DeriveId};
use incan_lang::lang::errors as runtime_errors;
use incan_lang::lang::standard_packages::StandardPackageNamespacePolicy;
use incan_lang::lang::stdlib;
use incan_lang::lang::surface::functions::SurfaceFnId;
use incan_lang::lang::surface::types as surface_types;
use incan_lang::lang::surface::types::{SurfaceTypeId, SurfaceTypeKind};
use incan_lang::lang::trait_capabilities;
use incan_lang::lang::traits::{self as builtin_traits, TraitId};
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_lang::lang::types::numerics::{self, NumericTypeId};
use incan_lang::lang::types::stringlike::StringLikeId;
use incan_lang::numeric_values::numeric_type_losslessly_widens_to;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

pub use dependency_interface::namespace_auxiliary;
pub use dependency_interface::{
    AdoptedTables, PackagePathNames, PackagePathResolver, PackageRows, ResolvedRows, current_identity, join_read,
    read_identity_text, stored_identity,
};
pub(crate) use dependency_interface::{
    CheckedCellProjection, NamespaceMemberIdentities, callable_projection, contract_projection, install_projection,
    source_span_field_ids,
};
pub use dependency_interface::{
    CheckedNamespaceError, CheckedNamespaceInterface, DependencyInterfacePreparationCache, DependencyInterfaceRelease,
    ModuleDependencyInterface, ModuleDependencyInterfaceSnapshot, NamespaceCell, NamespaceCrumb, executable_body_value,
    executable_frames, executable_module_value, executable_scope_value, restore_executable_body_value,
    restore_executable_module_value, restore_executable_scope_value, to_atom, to_cell,
};

/// Immutable public-export projections for source dependencies, keyed by the same canonical module names as the
/// dependency AST closure.
///
/// The driver builds each value once per parsed module. Each checker retains its exact dependency-key set and lookup
/// order while sharing the read-only export slices used by import visibility checks.
pub type DependencyExportInterfaces = HashMap<String, Arc<[ExportedSymbol]>>;

/// The kind of loop enclosing a `break` or `continue`, which decides whether `break` may yield a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopContextKind {
    /// A statement-form loop (`for`, `while`, or `loop:`) where `break` cannot yield a value.
    Statement,
    /// An expression-form `loop:` whose `break` statements must unify to one result type.
    Expression,
}

/// Semantic state for the innermost loop currently being type-checked.
///
/// Each active loop records whether it is statement- or expression-oriented, any contextual expected type for
/// `break <value>`, and the concrete break result types seen while checking the body.
#[derive(Debug, Clone)]
pub struct LoopContext {
    /// Whether this loop is a statement loop or a value-producing `loop:` expression.
    pub kind: LoopContextKind,
    /// Type that outer context expects this loop expression to produce, when known.
    pub expected_break_ty: Option<ResolvedType>,
    /// Types observed from `break` statements that contribute to the loop result.
    pub break_types: Vec<(ResolvedType, Span)>,
    /// The loop's original-source range and expansion context; exits compare this complete identity.
    pub span: Span,
    /// Canonical graph place borrowed by direct list iteration, retained only to activate that body's graph once an
    /// overlapping replacement is checked.
    pub(in crate::typechecker) borrowed_iteration: Option<ownership_contracts::flow::Place>,
    /// The builtin dict or set a statement loop visits, with what its body does with it.
    pub(in crate::typechecker) hashed_iteration: Option<hashed_loop_changes::HashedIteration>,
}

/// Resolved target for a source-level `type Alias = Target` declaration.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TypeAliasTarget {
    pub type_params: Vec<String>,
    pub target: ResolvedType,
    /// Nominal leaves accepted in the alias's declaring scope. Importing the alias retains these owners even when
    /// the consumer never imports the member types themselves.
    pub nominal_identities: std::collections::BTreeMap<String, CanonicalSymbolId>,
}

/// Source member categories registered through the RFC 120 member-name authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemberBindingKind {
    Field,
    Method,
    Property,
    MethodAlias,
    MethodPartial,
    Variant,
    VariantAlias,
}

/// Receiver surface that owns a source member spelling.
///
/// Type-owned methods have no instance receiver and are selected only through a type expression. Fields, properties,
/// and receiver-bearing methods are selected through an instance. Keeping those surfaces distinct lets a model expose
/// `TimeDelta.days(value)` while retaining `delta.days` as ordinary stored data without weakening collision checks
/// within either surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MemberBindingSurface {
    Type,
    Instance,
}

impl MemberBindingSurface {
    /// Classify one authored method from its checked receiver shape.
    const fn for_method(method: &MethodDecl) -> Self {
        if method.receiver.is_some() {
            Self::Instance
        } else {
            Self::Type
        }
    }

    /// Return whether checked method metadata belongs to this receiver surface.
    const fn accepts_method(self, method: &MethodInfo) -> bool {
        match self {
            Self::Type => method.receiver.is_none(),
            Self::Instance => method.receiver.is_some(),
        }
    }
}

impl MemberBindingKind {
    /// Return the source-facing category label used in duplicate-member diagnostics.
    const fn label(self) -> &'static str {
        match self {
            Self::Field => "field",
            Self::Method => "method",
            Self::Property => "property",
            Self::MethodAlias => "method alias",
            Self::MethodPartial => "method partial",
            Self::Variant => "variant",
            Self::VariantAlias => "variant alias",
        }
    }

    /// Map declaration-owning member categories to their canonical semantic kind.
    const fn declaration_kind(self) -> Option<SemanticSourceTargetKind> {
        match self {
            Self::Field => Some(SemanticSourceTargetKind::Field),
            Self::Method => Some(SemanticSourceTargetKind::Method),
            Self::Property => Some(SemanticSourceTargetKind::Property),
            Self::Variant => Some(SemanticSourceTargetKind::Variant),
            Self::MethodAlias | Self::MethodPartial | Self::VariantAlias => None,
        }
    }
}

/// One imported dependency member as import resolution proved it: the declaration it binds and the name the
/// declaring module binds that declaration under.
///
/// `declared_name` is the written item name for a direct import and the last re-export hop's target name for a facade
/// chain. It differs from `identity.declaration_name` exactly when the declaring module binds one declaration under
/// a second name (`pub scale_alias = alias scale`); a facade's `… import calculate as facade_calculate` is not that,
/// so a consumer of `facade_calculate` resolves to `declared_name == "calculate"` (#1710).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDependencyMember {
    /// Canonical identity of the declaration the import binds.
    pub identity: CanonicalSymbolId,
    /// The name the declaring module binds `identity` under.
    pub declared_name: String,
}

impl ResolvedDependencyMember {
    /// Pair an identity with the name the walk looked it up by in the module that answered.
    fn declared_as(identity: CanonicalSymbolId, declared_name: &str) -> Self {
        Self {
            identity,
            declared_name: declared_name.to_string(),
        }
    }
}

/// One source re-export link retained for canonical declaration lookup and cycle diagnostics.
#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct DependencyMemberReexport {
    /// Module path written by the re-export.
    target_module: ImportPath,
    /// Declaration name written by the re-export.
    target_name: String,
    /// Source owner whose coordinate system contains `declaration_span`.
    declaration_origin: SymbolOrigin,
    /// Span of the source import that creates the link.
    declaration_span: Span,
}

/// One name-link location in a cycle, in traversal order.
#[derive(Debug, Clone)]
pub(super) struct DependencyMemberLinkLocation {
    /// Canonical module/member spelling of the link.
    spelling: String,
    /// Source owner whose coordinate system contains `declaration_span`.
    declaration_origin: SymbolOrigin,
    /// Span of the import statement that creates the link, in that module's source coordinates.
    declaration_span: Span,
}

/// Why following dependency member links could not reach a declaration.
#[derive(Debug, Clone)]
pub(super) enum DependencyMemberResolutionFailure {
    /// Following re-export bindings returned to a link already on the active walk.
    LinkLoop { links: Vec<DependencyMemberLinkLocation> },
}

type RustTypeIdentity = (String, Option<String>, Vec<ResolvedType>, Vec<Option<ResolvedType>>);

/// Declaration context that determines how `yield` expressions are interpreted.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum YieldContext {
    /// `yield` is not valid in the current body.
    #[default]
    Disallowed,
    /// `yield` supplies the fixture's declared injected value before teardown.
    Fixture {
        /// The declared injected value type.
        value_ty: ResolvedType,
        /// Whether preparation found a yield, so teardown has no implicit return value.
        has_yield: bool,
    },
    /// `yield value` produces one item of the active generator's element type.
    Generator { element_ty: ResolvedType },
}

struct TypeCompatibilityDepthGuard<'a> {
    depth: &'a Cell<usize>,
}

impl Drop for TypeCompatibilityDepthGuard<'_> {
    fn drop(&mut self) {
        self.depth.set(self.depth.get().saturating_sub(1));
    }
}

/// The callable whose signature and body annotations the checker is currently resolving.
///
/// Retained only to word the unknown-type-name diagnostic: the suggestion appends the unknown name to the callable's
/// declared type parameters (#1373). It carries no semantic authority and is never exported.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AnnotationOwner {
    /// Source-visible callable name.
    name: String,
    /// Type parameters the callable already declares, in declaration order.
    declared_type_params: Vec<String>,
}

/// A callable's original type templates, retained before imports, receiver arguments, or partial application specialize
/// them. Type-parameter positions never grant a declaration-owned nominal identity to a caller's substitution.
#[derive(Clone, Debug, serde::Serialize)]
struct DeclarationCallableTypes {
    /// Parameter templates in declaration order, including their source binding labels.
    params: Vec<CallableParam>,
    /// Original return template before call-site substitution.
    return_type: ResolvedType,
}

/// Exact mutation witnesses for every input to the nominal scope, without query-time inventory scans.
#[derive(PartialEq, Eq)]
struct NominalScopeInputs {
    /// Active module types and lexical shadows, versioned by their symbol-table owner.
    symbols: InventoryRevision,
    /// Alias targets, including mutations that retain the same lookup binding ID.
    aliases: InventoryRevision,
    /// Public nominal owners, including equal-size canonical replacements.
    public: InventoryRevision,
    /// Immutable declaration scopes and carrier spellings are append-only until the program reset clears this cache.
    declarations: usize,
    /// Number of admitted canonical carrier spellings.
    carriers: usize,
}

/// One current nominal scope, shared with immutable declaration snapshots only when their inputs are identical.
struct CheckingNominalScope {
    /// Private bindings; only successful checking can transfer this still-valid snapshot into published facts.
    identities: Arc<incan_semantics_core::body_ir::IdentityScope>,
    /// Mutation-owned inputs that admitted these identities.
    inputs: NominalScopeInputs,
}

/// Collect and check a program while retaining accepted semantic facts for Body IR and analysis consumers.
#[derive(Default)]
pub struct TypeChecker {
    /// Direct async call uses settle within their declaration before its body result is retained.
    async_call_uses: async_call_uses::AsyncCallUses,
    /// Authored modules belonging to the vocabulary producer's public package.
    vocabulary_package: Option<Arc<vocabulary_helpers::VocabularyPackage>>,
    /// The invocation being checked while a closure's deferred expression has its own declaration.
    deferred_callable: Option<CanonicalSymbolId>,
    /// Manifest package name shared by a unit's checkers only for diagnostic qualification of module declarations.
    diagnostic_package_name: Option<Arc<str>>,
    /// The active source package's declared persistent-record namespace; compiler ownership remains separate.
    record_package_identity: Option<incan_semantics_core::record_identity::RecordPackageIdentity>,
    record_identity_absence: Option<incan_semantics_core::record_identity::RecordIdentityAbsence>,
    /// The project library this unit links, when it is a unit of that library's own package (DD-0007).
    project_library: Option<String>,
    /// The module path of this program's entry, set only while checking that entry in a program unit; it is the
    /// one module that may import its own `main` from the project library's package-internal section.
    program_entry_module: Option<Vec<String>>,
    /// Test-only cold baseline bypasses local table extraction while retaining the original semantic operations.
    #[cfg(test)]
    legacy_body_checking: bool,
    /// Verification-only declaration activations; a statement producer may not run inside any of them.
    #[cfg(test)]
    active_declaration_checks: Vec<Span>,
    /// Per-body complete compatibility snapshots for cold-baseline comparisons, absent from production.
    #[cfg(test)]
    body_local_observations: Vec<(Span, String)>,
    /// Verification-only enclosing writers needed to reconstruct complete snapshots inside nominal declarations.
    #[cfg(test)]
    body_enclosing_observations: Vec<body_check::BodyLocal>,
    /// Actual stage entries for the current activation, reset before collecting one program.
    check_work: CheckWork,
    /// Invocation-owned local outputs waiting for explicit finalization; never an engine cache.
    body_checks: Vec<body_check::BodyCheckInput>,
    /// Identity keys and pending lexical outputs used by selected checker records.
    record_positions: body_check::records::RecordIndexes,
    /// Completed invocation-owned body values exposed to the record adapter.
    checked_bodies: Vec<std::sync::Arc<body_check::CheckedBodyView>>,
    /// Locally settled open-value diagnostics rendered at the legacy final stage.
    body_open_diagnostics: Vec<CompileError>,
    /// Match results with provisional carrier types, checked again after contextual constraints settle.
    open_match_values: HashSet<Span>,
    /// Exact reads that inspect an absent Option's tag or whole representation without extracting its payload.
    /// Final empty-local settlement consults these spans after every determining use has checked.
    uninhabited_option_observations: HashSet<Span>,
    /// Completed declaration/default/initializer outputs, separate from callable statement outputs.
    checked_declarations: Vec<std::sync::Arc<body_check::CheckedBodyView>>,
    /// Declaration-family records emitted at their settlement boundary, before any module product observes them.
    produced_declaration_records: std::collections::BTreeMap<Span, body_check::records::Fields>,
    declaration_record_refusals: std::collections::BTreeMap<Span, canonical_nodes::NodeBindingError>,
    /// Producer-validated declaration records selected for this source revision and retained for publication without
    /// pretending the declaration producer ran in this invocation.
    selected_declaration_records: std::collections::BTreeMap<Span, body_check::records::Fields>,
    /// Local-family records emitted at the direct statement-check boundary, before any settlement or module observer.
    produced_local_records: std::collections::BTreeMap<Span, body_check::records::Fields>,
    callable_scope_layouts: std::collections::BTreeMap<Span, body_check::records::CallableScopeLayout>,
    /// Source positions indexed lazily for the current checked program's record producers and readers.
    callable_source_positions: std::cell::OnceCell<canonical_nodes::CallableOwnerDirectory>,
    local_record_refusals: std::collections::BTreeMap<Span, canonical_nodes::NodeBindingError>,
    /// Producer-validated local records selected for this source revision without counting them as evaluations.
    selected_local_records: std::collections::BTreeMap<Span, Arc<body_check::records::Fields>>,
    /// Codec-validated settled values restored through the ordinary checked-body assembly and retained for graph
    /// publication without pretending the settlement producer ran in this invocation.
    selected_final_records: std::collections::BTreeMap<Span, Arc<body_check::records::Fields>>,
    /// Frames whose physical inputs can be checked only after the complete module has settled.
    pending_graph_frames: Vec<(
        Span,
        [u8; 32],
        incan_semantics_core::body_ir::Body,
        Vec<(u32, u32)>,
        Option<String>,
    )>,
    /// Completed current owner inputs, shared between frame admission and graph publication for this check.
    completed_graph_body_digests: std::collections::BTreeMap<Span, [u8; 32]>,
    /// Final-family records emitted by direct settlement, before any module observer.
    produced_final_records: std::collections::BTreeMap<Span, body_check::records::Fields>,
    /// Explicit capability refusals from direct final producers, retained for test and adapter reporting.
    final_record_refusals: std::collections::BTreeMap<Span, canonical_nodes::NodeBindingError>,
    /// Producer-validated declaration records selected for the current source revision and consumed once by owner.
    callable_declaration_reuse: std::collections::BTreeMap<Span, body_check::records::Fields>,
    /// Scalar-product final values staged until their exact body also passes the physical-scope check.
    callable_final_record_reuse: std::collections::BTreeMap<Span, body_check::records::Fields>,
    /// Graph-admitted local/final pairs keyed by compiler-owned stable declaration identity. This transport remains
    /// separate from scalar callable-body products and is consulted only at the record-scoped body boundary.
    graph_body_records: crate::checker_records::GraphBodyRecords,
    /// Per-owner body-check spans retained until checker-record publication classifies the completed owner.
    body_check_traces: std::collections::BTreeMap<Span, tracing::Span>,
    /// Callable bodies that produced a checked lazy result and therefore need retained-result ownership analysis.
    /// The marker is consumed when that body's flow is finalized; it never becomes a published semantic fact.
    lazy_result_bodies: HashSet<CanonicalSymbolId>,
    /// Callable bodies that replace storage inside a direct borrowed iteration and therefore need graph analysis.
    /// The marker only activates the canonical ownership pass; it does not retain a parallel place or loan model.
    iteration_replacement_bodies: HashSet<CanonicalSymbolId>,
    /// RFC 164: callable bodies that lend a place to an exclusive borrow, or bind a local borrow of a value, outside
    /// the whole-body proof. The marker activates the canonical ownership pass to report loan conflicts only.
    native_borrow_bodies: HashSet<CanonicalSymbolId>,
    /// Local borrows of values outside the whole-body proof, keyed by their binding, for that conflict pass.
    native_local_borrows: std::collections::BTreeMap<CanonicalSymbolId, ownership_contracts::LocalMode>,
    /// Whether the ownership pass being built reports loan conflicts only; only then are native local borrows loans.
    native_borrow_pass: bool,
    /// While a native borrowed result's body is checked, what its returns must be reached from.
    native_result_reach: Option<borrowed_results::NativeResultReach>,
    /// Written annotations the checking pass has examined for a Rust reference spelling, by their root span.
    borrow_spellings_examined: HashSet<Span>,
    /// Callable bodies containing an optional dictionary lookup whose matched payload may borrow its stored entry.
    /// The marker only activates canonical graph construction and is consumed when that body is finalized.
    dictionary_lookup_bodies: HashSet<CanonicalSymbolId>,
    /// Callable bodies that bind a new local to the entry `setdefault` returns. That local is a returned view, as a
    /// local bound to a declared `Reference[T]` result is, so the marker activates the executable ownership proof.
    entry_view_bodies: HashSet<CanonicalSymbolId>,
    /// Callable bodies containing a loop whose non-copyable item may be transferred by the body. The marker only
    /// activates canonical graph construction; the graph decides whether the transfer actually occurs.
    loop_item_bodies: HashSet<CanonicalSymbolId>,
    /// Candidate loop-item transfers retained until the active callable's ownership graph is built.
    loop_item_candidates: std::collections::BTreeMap<Span, ownership_contracts::loop_items::Candidate>,
    /// Appends of a local binding whose type cannot be copied, retained until the end of their body (#3894).
    appended_bindings: std::collections::BTreeMap<Span, ownership_contracts::appended_values::AppendedBinding>,
    /// Active loop-item roots, used only to retain the lexical parent relation of nested candidate loops.
    active_loop_items: std::collections::BTreeMap<CanonicalSymbolId, Span>,
    /// Local declarations whose explicit ownership bodies were refused before callers were checked. The marker
    /// suppresses dependent caller-graph diagnostics without becoming serialized type information.
    refused_ownership_authorities: HashSet<CanonicalSymbolId>,
    /// Field default initializers resolved in each declaring source module.
    constructor_defaults: ownership_contracts::defaults::ConstructorDefaults,
    /// Nested producer diagnostic intervals used only while capturing independently owned outputs.
    diagnostic_owner_ranges: Vec<(std::ops::Range<usize>, std::ops::Range<usize>)>,
    /// Symbol table populated during the first pass.
    pub symbols: SymbolTable,
    /// Accumulated compile errors (non-fatal).
    pub errors: Vec<CompileError>,
    /// Accumulated non-fatal diagnostics (warnings/lints).
    ///
    /// These are produced during typechecking but do not cause `check_*` to fail.
    pub warnings: Vec<CompileError>,
    /// The `mut` bindings of the body being checked, by name, which a Rust or C boundary that needs a mutable argument
    /// admits. Each function and method body starts with an empty set and restores the enclosing one when it ends.
    pub mutable_bindings: HashSet<String>,
    /// Caller-visible `mut` parameters: which callables declare them, which the checked bodies change, and the call
    /// arguments waiting to be decided once the module's bodies are known (#1773, `INCAN-T0117`).
    pub(crate) mutation: ownership_contracts::mutation::MutationFacts,
    /// The method whose body is being checked while its receiver is a plain `self`, so a write through `self`
    /// inside it can be refused with the declaration to change (#1723). `None` outside a method body, and inside a
    /// `mut self` method.
    current_immutable_self_method: Option<String>,
    /// Iterator bindings consumed by terminal RFC 088 methods in the current local checking flow.
    pub consumed_iterator_bindings: HashMap<String, Span>,
    /// Reversible writes into the live checker inputs while a contextual overload candidate is running.
    candidate_edits: Option<overload_candidate::CandidateEdits>,
    /// Earlier body writers whose exact lexical reads may need refinement by a selected native call.
    candidate_inputs: Vec<body_check::BodyLocal>,
    /// Checked source adapter calls which supplied immutable iterator locals during this program's check.
    source_iterator_initializers: HashMap<Span, Span>,
    /// `dict.get(key)` calls whose value type cannot be copied, with that type's name; refused at the end of checking
    /// unless the lookup turned out to be only read (see `check_expr/dict_lookups.rs`).
    pending_uncopyable_dict_lookups: Vec<(usize, Span, String)>,
    /// Locals bound directly to a module static (`live = counts`), which read the static's storage like the static
    /// itself does, with the name of the static each one aliases.
    static_alias_bindings: HashMap<SymbolId, String>,
    /// Declaration spans of the read-only bindings a field or element write may not go through (#1561): a local
    /// declared without `mut`, by `let` or by a first plain assignment, and a parameter not marked `mut`. Loop and
    /// pattern bindings are not recorded; a write through one follows the place it binds.
    read_only_binding_spans: HashSet<crate::ast::Span>,
    /// Declaration spans of the locals assigned a closure, which a refusal of a Callable default names as closures.
    closure_bindings: HashSet<crate::ast::Span>,
    /// How many closure bodies enclose the expression being checked.
    closure_depth: usize,
    /// Spans of the expressions being checked as the receiver of `copy_utf8(max_bytes=...)`, the one position a scoped
    /// C text view may be read in (RFC 116).
    scoped_c_string_view_receivers: HashSet<crate::ast::Span>,
    /// Direct argument expressions of the checked raw call currently being validated.
    c_abi_raw_argument_spans: HashSet<crate::ast::Span>,
    /// Calls that returned a scoped C text view in the statement being checked and are neither bound to a local nor
    /// the receiver of `copy_utf8`; each one left at the end of the statement escapes (RFC 116).
    unbound_scoped_c_string_views: HashSet<crate::ast::Span>,
    /// Locals bound to a scoped C text view, by declaration span, with the closure depth they were bound at: a read
    /// from a deeper closure captures the view (RFC 116).
    scoped_c_string_view_bindings: HashMap<crate::ast::Span, usize>,
    /// Resource bindings transferred to an owning C ABI parameter in the current local checking flow.
    pub transferred_c_resource_bindings: HashMap<String, Span>,
    /// Direct collection comprehensions waiting for the complete body's later-read facts (#1983).
    comprehension_sources: comprehension_sources::ComprehensionSources,
    /// Closures that capture local values, and the parameters and returns of this module that hold them (#1561).
    capturing_callables: capturing_callables::CapturingCallables,
    /// A collection literal being checked against an identified storage boundary.
    stored_collection: Option<stored_callables::StoredCollection>,
    /// A loop binding is a view of the existing collection slot, with the source place's checked reach.
    stored_iteration_slots: HashMap<Span, stored_callables::IterationSlot>,
    /// The standard package the program being checked is, when it is one; its `std.*` roots are its own modules.
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
    /// Checked span constructors waiting for the enclosing direct assignment to name their only legal owner.
    pub unbound_c_abi_span_constructors: HashMap<crate::ast::Span, CAbiSpanKind>,
    /// Opaque checked typed span carriers keyed by their direct source local.
    pub c_abi_span_bindings: HashMap<String, CAbiSpanLocal>,
    /// Checked mutable spans already consumed by their finish bridge in the active local flow.
    pub consumed_c_abi_span_bindings: HashMap<crate::ast::Span, Span>,
    /// Local output handles created by `c.out[...]()` or `c.inout(...)` before a raw symbol binds them.
    pub pending_c_abi_output_slots: HashMap<String, PendingCAbiOutputSlot>,
    /// Constructor facts waiting for their enclosing ordinary assignment to supply a local slot name.
    pub unbound_c_abi_output_slot_constructors: HashMap<crate::ast::Span, PendingCAbiOutputSlot>,
    /// Checked raw-call output relationships waiting for their enclosing ordinary assignment to supply a result name.
    pub unbound_c_abi_raw_call_results: HashMap<crate::ast::Span, CAbiRawCallResult>,
    /// Raw C result bindings whose enum outcome may establish branch-local output validity.
    pub c_abi_raw_call_results: Vec<CAbiRawCallResult>,
    /// Rust associated calls in the current statement whose owner type arguments were left open, keyed by call
    /// span, waiting for the statement to say whether a local receives the value (#1720). When the statement ends,
    /// one left nested somewhere else is refused unless its callee was retained.
    open_rust_generic_calls: HashMap<crate::ast::Span, OpenRustGenericCall>,
    /// Locals bound to open Rust associated calls that no use has fixed yet (#1720, #2481).
    open_rust_generic_bindings: Vec<OpenRustGenericBinding>,
    /// Equally ranked trait callees of a native method call, by call span, kept for that call's refusal when no later
    /// selection step chooses a callee (#2481).
    tied_rust_trait_callees: HashMap<crate::ast::Span, Vec<String>>,
    /// Where each generic declaration of the program being checked declares its type parameters, by the declaration
    /// span its canonical identity carries, so an undetermined-parameter refusal can point at one (#2762).
    type_param_declaration_spans: HashMap<crate::ast::Span, Vec<(String, crate::ast::Span)>>,
    /// The value span and name of the unannotated assignment whose value is being checked, so an undetermined
    /// construction's hint can spell the annotation that fixes it (#2762).
    unannotated_binding_value: Option<(crate::ast::Span, String)>,
    /// The branch value, a match arm or a `break` value, being checked without a destination of its own. A Result or
    /// Option constructor written as that whole value leaves its open side to the other branches.
    branch_value_without_destination: Option<Span>,
    /// The match written as a statement that is being checked: its value is discarded, so its arms do not unify.
    discarded_match: Option<Span>,
    /// The expression written as a statement, or as an arm of a match written as one, that is being checked: its
    /// value is discarded: a bare `None` is unit, and a generic call takes `None` for a type parameter nothing else
    /// fixes.
    discarded_value: Option<Span>,
    /// Expressions that supply a value-returning body's implicit result, including conditional branch tails. They
    /// keep the declared result destination instead of the statement discard context.
    trailing_value_expressions: HashSet<Span>,
    /// Statement-block identities used to scope pending generic-call bindings.
    statement_blocks: StatementBlockState,
    /// Slot identities currently readable in the active control-flow path.
    pub available_c_abi_output_slots: HashSet<String>,
    /// Slot identities already consumed by `take()` in the active checking flow.
    pub consumed_c_abi_output_slots: HashMap<String, Span>,
    /// Current function's error type for `?` operator compatibility.
    pub current_return_error_type: Option<ResolvedType>,
    /// Active declaration-level interpretation for `yield` expressions.
    pub current_yield_context: YieldContext,
    /// Whether the body currently being checked belongs to an `async def` or async method.
    pub in_async_body: bool,
    /// Expression span currently being typechecked as an `await` operand.
    pub await_operand_span: Option<crate::ast::Span>,
    /// Nesting depth for expressions being checked as call arguments.
    pub call_argument_depth: usize,
    /// Nesting depth of explicit `unsafe:` acknowledgment blocks.
    pub unsafe_depth: usize,
    /// Expression spans where type-like identifiers are valid namespace/type owners.
    pub type_receiver_spans: Vec<crate::ast::Span>,
    /// Receiver already checked while selecting a bracketed member. Consumed on the ordinary subscript path.
    prepared_bracket_receiver: Option<(crate::ast::Span, ResolvedType)>,
    /// Expression spans where type-like identifiers are valid value-level `Type[T]` tokens.
    pub type_token_value_spans: Vec<crate::ast::Span>,
    /// Expression spans where a name that denotes a namespace is read as one: the head and base of a qualified access
    /// and a callee. Anywhere else a namespace name is a value use and is refused.
    pub(in crate::typechecker) namespace_position_spans: Vec<crate::ast::Span>,
    /// The target span of the local partial expression being checked, where a generic function may be named as a value
    /// so the partial can instantiate it (RFC 084).
    pub(in crate::typechecker) generic_partial_target_span: Option<crate::ast::Span>,
    /// The path span currently being checked as a user-defined decorator value. A generic function is a value only at
    /// this boundary, where the decorated callable supplies the function's type arguments (RFC 036).
    pub(in crate::typechecker) decorator_callable_span: Option<crate::ast::Span>,
    /// A declaration read for signature reflection, without constructing a callable value.
    signature_query_receiver: Option<crate::ast::Span>,
    /// The generic function a local partial's target named at [`Self::generic_partial_target_span`], taken by the
    /// partial expression check to instantiate it.
    pub(in crate::typechecker) generic_partial_target: Option<check_expr::GenericPartialTarget>,
    /// Stack of active loop contexts, innermost last.
    pub loop_stack: Vec<LoopContext>,
    /// Active trait @requires context for default method bodies.
    pub current_trait_requires: Option<HashMap<String, ResolvedType>>,
    /// Active trait computed-property contract for default member bodies.
    pub current_trait_properties: Option<HashMap<String, PropertyInfo>>,
    /// Active trait name for default method diagnostics.
    pub current_trait_name: Option<String>,
    /// Active nominal owner while checking a method body.
    pub current_method_owner: Option<String>,
    /// Active `@classmethod` owner type exposed to the method body as `cls`.
    pub current_classmethod_self_ty: Option<ResolvedType>,
    /// Named function currently checked as the owner of a direct C raw call.
    pub current_c_abi_raw_call_owner: Option<CBindingRawCallOwner>,
    /// Public function declarations already warned for direct checked C calls in the active program check.
    pub warned_public_c_abi_raw_call_owners: HashSet<(String, crate::ast::Span)>,
    /// In-scope generic type-parameter trait bounds, preserving generic arguments for RFC 025 dispatch.
    pub current_type_param_bound_details: Vec<HashMap<String, Vec<TypeBoundInfo>>>,
    /// Declared trait bounds of the bounded nominals visible to the checked module, keyed by the declaring
    /// module and declaration name: `(type parameter, bounds)` in declaration order (#1280).
    pub(in crate::typechecker) nominal_type_param_bounds: nominal_type_param_bounds::NominalBoundTable,
    /// Bounds supplied by parameter and result annotations, keyed by the current callable's declaration span.
    callable_signature_bounds: HashMap<Span, signature_bounds::SignatureBounds>,
    /// Checked declaration bounds for the current source module, keyed by the written binder span.
    checked_declaration_type_param_bounds: HashMap<Span, Vec<TypeBoundInfo>>,
    /// Deduplicate missing-`@requires` diagnostics within a single trait default method body.
    pub current_trait_missing_requires_emitted: Option<HashSet<String>>,
    /// Collected module-level const declarations (for rich const-eval + cycle detection).
    pub const_decls: HashMap<String, (ConstDecl, Span)>,
    /// The module consts whose declaration spells `FrozenStr` or `FrozenBytes`; a runtime literal keeps their type.
    frozen_spelled_consts: HashSet<String>,
    /// Spans of the module's actively registered static declarations.
    local_static_declarations: HashSet<Span>,
    /// The latest collected free function span by name, used to identify source functions during publication.
    pub local_function_decls: HashMap<String, Span>,
    /// Accepted scalar-body products selected for one exact parsed input by the native producer.
    callable_body_reuse: Option<crate::declaration_interface::ValidatedCallableBodies>,
    /// Names of the declarations the program being checked marks `pub`.
    ///
    /// A public library carries a parameter default that constructs a model or class to its consumers only when they
    /// can construct that type themselves, which needs its declaration to be public.
    current_module_public_declarations: HashSet<String>,
    /// What method-decorator receiver planning (#1790) gathers while bodies are checked.
    receiver_plan_inputs: decorated_method_receivers::ReceiverPlanInputs,
    /// Exact factory call currently collecting partial type arguments for Body IR. Ordinary calls and synthesized
    /// probes never publish into the decorator snapshot; the enclosing value is restored after factory checking.
    body_ir_decorator_factory_span: Option<Span>,
    /// Declared type-parameter order of the decorator callable currently selected as a value.
    ///
    /// The checker fills this from the same symbol or module-member resolution that produced the callable type. The
    /// subsequent decorator application consumes it once to retain ordered native instance arguments.
    decorator_callable_type_params: Vec<String>,
    /// Checked callable result dependency of the named function selected at the active decorator path.
    decorator_callable_result_dependency: incan_semantics_core::body_ir::CallableResultDependency,
    /// Function symbols collected in the current module pass, keyed by source name.
    ///
    /// The checker imports dependency modules into one ambient symbol table. Same-name overload grouping is
    /// module-local; this map avoids global current-scope identity checks.
    pub current_module_function_symbols: HashMap<String, SymbolId>,
    /// Transparent source type aliases, keyed by their local type name.
    pub type_aliases: NominalInventory<TypeAliasTarget>,
    /// Member declarations rejected by the source-ordered shared member registry.
    ///
    /// Collection and semantic checking both consult this set so a later colliding declaration cannot overwrite the
    /// first active member or produce a second, contradictory collision through the lexical symbol table.
    rejected_member_bindings: HashSet<crate::ast::Span>,
    /// Previous targets of the type-alias bindings a temporary dependency activation changed.
    dependency_import_type_alias_transaction: Option<HashMap<String, Option<TypeAliasTarget>>>,
    /// Whether source annotation names should be validated during the semantic check pass.
    validate_source_type_names: bool,
    /// Source annotation diagnostics already emitted in the current program check, keyed by spelling and span:
    /// unbound names, and bare builtin collection annotations (#1717, #1749), which the collection pass and the body
    /// check can both meet.
    unknown_source_type_names_emitted: HashSet<(String, crate::ast::Span)>,
    /// Type names the program under check declares itself, recorded before its declarations are collected.
    ///
    /// A program may take a builtin collection spelling (`Result`, `Tuple`) for its own type; an annotation that
    /// names such a type is an ordinary nominal, and the collection pass can meet the annotation before it meets the
    /// declaration, so the bare-collection refusal consults this set rather than the symbol table alone (#1749).
    source_type_declaration_names: HashSet<String>,
    /// Transparent aliases the current program declares, recorded before source-order collection.
    ///
    /// Callable display provenance needs to recognize a forward-declared alias without changing the semantic
    /// resolver's declaration-order rules.
    source_type_alias_names: HashSet<String>,
    /// The callable whose signature and body annotations are being checked, when one is active.
    ///
    /// An unknown type name inside a callable is most likely a type parameter that was never declared, so the
    /// unknown-symbol diagnostic names this callable and its declared parameters in its suggestion (#1373).
    annotation_owner: Option<AnnotationOwner>,
    /// Whether the active expression is the initializer of a `RegistryEntry[K, T]` module static.
    ///
    /// RFC 113 admits `Registry.entry(...)` only in this declaration context. Keeping the context explicit prevents a
    /// runtime call from masquerading as a complete compiler-checked catalog entry.
    pub checking_registry_entry_static_initializer: bool,
    /// Whether expression checking is retaining the types selected by const evaluation for an initializer.
    checking_const_initializer: bool,
    /// Const evaluation state machine.
    pub const_eval_state: HashMap<String, const_eval::ConstEvalState>,
    /// Cached const evaluation results.
    pub const_eval_cache: HashMap<String, const_eval::ConstEvalResult>,
    /// Reusable typechecker output for downstream stages.
    pub type_info: TypeCheckInfo,
    /// Concrete source types already classified by the current program's complete nominal storage graph.
    ///
    /// The graph is immutable after declaration collection. Caching its transitive view-type result prevents every
    /// callable, field and constructor from recursively rescanning the same cyclic declaration closure.
    view_type_cache: RefCell<ownership_contracts::borrow_layouts::BorrowLayoutCache>,
    /// What the private nominal declarations of this module and its dependencies store.
    private_storage: ownership_contracts::stored_borrows::PrivateStorage,
    /// Answers about value types, kept while one body's ownership graph is built and absent at any other time.
    graph_type_answers: RefCell<Option<ownership_contracts::type_answers::TypeAnswers>>,
    /// Mutation witness for the current nominal module's declaration binding context.
    borrow_layout_source_revision: InventoryRevision,
    /// Current source-order boundary for borrowed declaration/environment readers.
    visibility_point: VisibilityPoint,
    /// Public exports for imported dependency modules, keyed by module name.
    pub dependency_exports: DependencyExportInterfaces,
    /// Exact immutable provider interfaces selected by driver dependency indexes for the next check.
    ///
    /// This staging slot is consumed after the legacy oracle has populated its comparison state. It never widens the
    /// closure and is empty for direct API callers that still exercise legacy dependency collection.
    selected_dependency_interfaces: Vec<Arc<ModuleDependencyInterface>>,
    /// Manifest-derived dependency preparations shared only by the fresh checkers of this build.
    ///
    /// Source interfaces and mutable checker state never enter this cache. A direct API checker owns an independent
    /// empty cache, while graph orchestration explicitly gives its checkers one build-scoped handle.
    dependency_interface_preparation_cache: dependency_interface::DependencyInterfacePreparationCache,
    /// Exact source-module member symbols collected from dependencies, keyed by canonical module name.
    ///
    /// Direct source imports use this map before falling back to ambient symbol lookup so `from module import name as
    /// alias` binds `module.name`, not an unrelated same-name symbol imported earlier from a sibling dependency.
    pub dependency_member_symbols: HashMap<String, Arc<HashMap<String, SymbolKind>>>,
    /// Exact transparent type-alias targets exported by dependency modules.
    ///
    /// Alias expansion is source semantics, so targets are keyed by owner module and are copied into the consumer's
    /// local alias map only when an explicit source import creates that binding.
    pub dependency_member_type_aliases: HashMap<String, Arc<HashMap<String, TypeAliasTarget>>>,
    /// Checked `Registry.define(...)` contracts exported by dependency source modules, keyed by canonical module name.
    ///
    /// This cache is deliberately separate from imported static types. A `Registry[K, T]` type alone is not proof of
    /// a canonical registry definition; only an owned `Registry.define(...)` declaration contributes a fact here.
    pub dependency_registry_definitions: HashMap<String, DependencyRegistryDefinitions>,
    /// Registry structural values of dependency source modules' `pub const` declarations, keyed by canonical identity
    /// and computed in the declaring module's scope. A descriptor naming an imported const records this value, as one
    /// naming a local const records its own; a const that is not structural keeps its refusal.
    pub dependency_registry_consts: HashMap<CanonicalSymbolId, structural_consts::StructuralConstValue>,
    /// The digest of each dependency source module's const declarations, keyed by each `pub const` it declares. A
    /// program checked with its dependency semantics publishes it in its const facts (#3617).
    pub dependency_const_witnesses: HashMap<CanonicalSymbolId, [u8; 32]>,
    /// The key each dependency method's declaring module published for it: the stable identity, signature included,
    /// that module's own check gave the method. A body record names an imported method by this key, so overloads of
    /// one name stay apart and a restored interface reads the same key a fresh check of its provider published.
    pub dependency_member_keys: std::collections::BTreeMap<CanonicalSymbolId, String>,
    /// Immutable callable metadata received from each selected source namespace.
    dependency_source_callables:
        std::collections::BTreeMap<CanonicalSymbolId, Arc<dependency_interface::SourceCallableMetadata>>,
    /// Header projections owned by this request, captured before each provider restores its lexical bindings.
    dependency_source_callable_headers: HashMap<String, dependency_interface::CapturedSourceCallables>,
    /// Failed checked callable projections by canonical package/module owner, reported at their reflection queries.
    dependency_source_callable_refusals: std::collections::BTreeMap<SymbolOrigin, Arc<str>>,
    /// Reverse lookup of the exact member keys dependency interfaces publish.
    dependency_members_by_record_key: std::collections::BTreeMap<String, CanonicalSymbolId>,
    /// Exact source-module partial projection metadata collected from dependencies, keyed by canonical module name.
    ///
    /// Source imports must preserve the callable projection, not only the callable signature, so const evaluation and
    /// lowering see the same partial preset semantics on both sides of an import or facade boundary.
    pub dependency_member_partial_projections: HashMap<String, Arc<HashMap<String, PartialProjectionInfo>>>,
    /// Module-owned direct dependency members captured while that module is being imported.
    ///
    /// Dependency re-export refresh runs after all modules have been imported, when the ambient symbol table may
    /// contain unrelated same-name declarations from sibling modules. Direct members must therefore come from this
    /// per-module snapshot rather than a later global `lookup_symbol(...)`.
    pub dependency_direct_member_symbols: NominalInventory<Arc<HashMap<String, SymbolKind>>>,
    /// Direct dependency-owned type-alias targets before facade re-export projection.
    pub dependency_direct_member_type_aliases: HashMap<String, Arc<HashMap<String, TypeAliasTarget>>>,
    /// Canonical identities retained by direct dependency member bindings, including source aliases.
    ///
    /// A public `alias` binding carries its target declaration's identity, so reconstructing identity from the alias
    /// spelling and span would invent a second declaration. This cache preserves the symbol table's authoritative
    /// answer across the dependency boundary.
    pub dependency_direct_member_identities: HashMap<String, Arc<HashMap<String, CanonicalSymbolId>>>,
    /// Nominal bindings captured in a source declaration's own scope before its signature enters a consumer.
    /// Contextual empty values use these bindings rather than the caller's same-spelled declarations. A declaration
    /// and its members share one immutable snapshot instead of retaining a full map for every member.
    declaration_nominal_scopes: HashMap<CanonicalSymbolId, Arc<nominal_names::DeclarationScope>>,
    /// Carrier contributions of retained declaration scopes, indexed once per immutable scope admission. The owning
    /// scopes are append-only, so this inventory contains one spelling per retained canonical nominal, not
    /// generations.
    retained_nominal_carriers: std::collections::BTreeMap<CanonicalSymbolId, String>,
    /// The current module's nominal scope, brought up to date by each import with the names that changed.
    nominal_scope_index: nominal_scope_index::NominalScopeIndex,
    /// The bindings that the nominal scopes of this checker's unit share.
    nominal_name_pool: nominal_names::NominalNamePool,
    /// Private value-composition snapshot after declaration collection; lexical alias shadows invalidate it.
    checking_nominal_scope: RefCell<Option<CheckingNominalScope>>,
    /// Original callable signatures before receiver or trait arguments replace their declaration-owned binders.
    declaration_callables: HashMap<CanonicalSymbolId, DeclarationCallableTypes>,
    /// Re-export links a dependency module publishes, keyed by module cache key then exported name.
    ///
    /// A facade does not own what it re-exports, so an identity must follow this link to the declaring module instead
    /// of naming the facade. Stored as the written import path plus the original name, resolved with the facade's own
    /// module path as the resolution base.
    pub(crate) dependency_member_reexports: HashMap<String, Arc<HashMap<String, DependencyMemberReexport>>>,
    /// Public-library re-export links omitted by the frozen source-member cache; only private Body IR call checking
    /// follows these links. Direct source declarations and ordinary import resolution remain authoritative.
    body_ir_dependency_pub_reexports: HashMap<String, Arc<HashMap<String, (ImportPath, String)>>>,
    /// True module path segments for a registered dependency, keyed by its flattened cache name.
    ///
    /// The cache name is the underscore-joined spelling that also names the native Rust module, so it is not
    /// injective: the path `pkg.helpers` and a module literally named `pkg_helpers` flatten to one string. An origin
    /// built from whichever candidate matched would therefore reflect the spelling that asked rather than the module
    /// that answered, and two spellings of one module would yield two identities. Registering the real segments
    /// alongside the flat name — the same thing `IrCodegen::add_module_with_path_segments` does for emission — lets an
    /// identity name the module that actually answered.
    pub dependency_module_path_segments: NominalInventory<Vec<String>>,
    /// Which modules of the current check declare each nominal type name, so a union member of a name several of them
    /// declare names its declaration (#1796).
    nominal_declarations: union_member_identity::NominalDeclarationContext,
    /// Module-owned direct partial projection metadata captured while that module is being imported.
    pub dependency_direct_member_partial_projections: HashMap<String, Arc<HashMap<String, PartialProjectionInfo>>>,
    /// RFC 024 derivable-module metadata from imported source modules, keyed by module path.
    pub dependency_derivable_modules: HashMap<String, Vec<String>>,
    /// Checked declaring identities of source-module derive entries, including imported trait aliases.
    pub dependency_derivable_trait_identities: HashMap<String, CanonicalSymbolId>,
    /// RFC 024/user-module trait metadata from imported source modules, keyed by module-qualified trait name.
    pub dependency_module_traits: HashMap<String, TraitInfo>,
    /// RFC 024 trait-level Rust derive metadata from imported source modules, keyed by module-qualified trait name.
    pub dependency_trait_rust_derive_paths: HashMap<String, Vec<String>>,
    /// Exact Rust derive macro paths applied directly to local concrete declarations.
    ///
    /// `@derive(...)` keeps source-trait adoption metadata in [`TypeInfo`]. Direct RFC 043 `@rust.derive(...)`
    /// bypasses that source-language trait surface, but its inspected expansion still has to participate in Rust
    /// generic-bound projection. Keeping the canonical macro paths separately avoids pretending that a passthrough
    /// Rust derive is an Incan trait adoption.
    pub local_rust_derive_paths: HashMap<String, Vec<String>>,
    /// `@rust.derive(...)` facts for every nominal type declared in the module being checked, keyed by type name.
    ///
    /// The derive relation reads it for builtin derives spelled through `@rust.derive`, and an entry's presence marks
    /// the declaration as local, whose derive list is complete.
    pub(in crate::typechecker) local_derive_facts: HashMap<String, derive_requirements::LocalDeriveFacts>,
    /// Hash-key requirements inferred during collection and the bounds exported after checking (#1758).
    hash_key_inference: HashKeyInferenceState,
    /// The compiled Loaves this program imports from: its dependencies and the standard packages (DD-0007).
    pub loaves: Arc<LoafIndex>,
    /// Dependency keys and package names whose artifacts unattended preparation could not safely prepare.
    not_prepared_loaves: HashSet<String>,
    /// Builtin traits' standard declarations by trait name, read once from the standard package owning each.
    pub(in crate::typechecker) standard_traits: HashMap<String, TraitInfo>,
    /// Internal semantic type cache for dependency exports referenced transitively by imported signatures.
    ///
    /// These entries are intentionally **not** source-visible names: they exist so values returned from imported
    /// functions/methods can still participate in method lookup and trait compatibility even when the consumer did not
    /// explicitly import every referenced carrier type.
    pub transitive_pub_types: NominalInventory<Vec<TransitiveLayout<TypeInfo>>>,
    /// Revision-scoped reverse lookups for transitive member identities in checked body records.
    transitive_member_bindings: RefCell<body_check::records::imported_members::TransitiveMemberBindings>,
    /// Append-only layout writes of the provider currently being collected inside a dependency component.
    component_layout_writes: Option<transitive_layouts::LayoutWrites>,
    /// Canonical nominal identities for local aliases and provider-qualified signature spellings from `pub::` imports.
    ///
    /// Identity is deliberately separate from [`ResolvedType`]: source diagnostics retain local spellings while
    /// compatibility can still distinguish identical short names owned by separate dependencies.
    pub public_library_type_identities: LibraryTypeRows,
    /// Internal semantic trait cache for dependency exports referenced transitively by imported signatures.
    ///
    /// This keeps trait/supertrait compatibility available for imported function signatures without making those trait
    /// names ambient in user source.
    pub transitive_pub_traits: NominalInventory<Vec<TransitiveLayout<TraitInfo>>>,
    /// Tracks which `pub::` libraries have already seeded the internal transitive semantic caches for this checker
    /// run.
    pub cached_pub_libraries: NominalInventory<()>,
    /// Physical type routes projected once from checked foreign leaf identities for each imported provider.
    pub foreign_pub_type_remappings: HashMap<String, Arc<HashMap<String, String>>>,
    /// Per imported provider and checked API module: the type names the module's declarations spell whose meaning
    /// the package root's public names do not carry, mapped to the declaration's provider-qualified key.
    ///
    /// A published signature or field names a type as its declaring module spells it, through the module's own
    /// declarations and imports, private ones included. The root's public names cover the spellings that name the same
    /// declaration at the root; these maps cover the rest, such as a type only a submodule publishes or a root name
    /// that names another declaration.
    pub(in crate::typechecker) pub_library_declaration_scopes:
        HashMap<String, HashMap<Vec<String>, HashMap<String, String>>>,
    /// The compiled libraries whose declarations a member lookup needn't register again.
    pub(in crate::typechecker) registered_libraries: collect::declaration_scopes::RegisteredLibraries,
    /// Whether a manual [`Self::import_module`] call prepared dependency-only semantics for the next program check.
    dependency_semantics_pending: bool,
    /// Header-only ownership facts from imported source modules. Replayed into a fresh program check separately
    /// from body proofs; each dependency refresh replaces its own entries and a new import set clears the cache.
    dependency_input_contracts:
        std::collections::BTreeMap<CanonicalSymbolId, crate::ownership_metadata::CheckedOwnershipContract>,
    /// Checked decorator chains of methods owned by the selected editable dependencies.
    dependency_method_read_decorators: HashMap<CanonicalSymbolId, Vec<MethodReadDecorator>>,
    /// Module path for the program being checked (if known).
    pub current_module_path: Option<Vec<String>>,
    /// Source import aliases with declaration origins known from the dependency import graph.
    pub source_import_targets: HashMap<String, SourceTargetInfo>,
    /// Declared Rust crate names from `loaf.toml [rust-dependencies]` (RFC 013).
    ///
    /// Direct Rust imports and derives use this set to reject undeclared crates. Single-file mode may omit it.
    pub declared_crate_names: Option<HashSet<String>>,
    /// Local names bound to `std.testing` marker decorators via imports.
    ///
    /// These names are disallowed in runtime call expressions; markers are decorator-only semantics consumed by the
    /// test runner.
    pub testing_marker_import_bindings: HashSet<String>,
    /// Local names bound to stdlib surface helpers that still need compiler-known call typing.
    ///
    /// The stored symbol id must remain the active lookup binding; later local declarations or user imports with the
    /// same name shadow these helper semantics.
    pub surface_function_import_bindings: HashMap<String, (SurfaceFnId, SymbolId)>,
    /// Local names bound to stdlib surface types that still need compiler-known constructor typing.
    ///
    /// The stored symbol id must remain the active lookup binding; later local declarations or user imports with the
    /// same name shadow these constructor semantics.
    pub surface_type_import_bindings: HashMap<String, (SurfaceTypeId, SymbolId)>,
    /// Type names the program being checked declares at module scope (models, classes, enums, newtypes, traits, type
    /// aliases), recorded before collection so every annotation sees them.
    ///
    /// A module declaration is the program's own type: a stdlib surface type of the same name is reached only by
    /// importing it, so it never shadows the declaration, even from a signature collected before the declaration
    /// itself (#1795).
    pub module_declared_type_names: HashSet<String>,
    /// Fixture function names collected before body checking so dependency metadata is order-independent.
    pub testing_fixture_names: HashSet<String>,
    /// Checked `std.testing` marker contract supplied by the active provider projection.
    ///
    /// This is populated while imports are collected. Keeping it with the checker prevents declaration checking from
    /// reopening provider source after the compiled manifest has become the semantic authority.
    pub testing_marker_semantics: Option<crate::testing_markers::TestingMarkerSemantics>,
    /// The `std.testing` module an import of a function that is no decorator named, whose marker contract is read
    /// when a fixture or test module first needs it rather than at that import.
    pub testing_marker_module: Option<Vec<String>>,
    /// Unified import-driven activation and strategy context for soft-keyword/decorator semantics.
    pub surface_context: SurfaceContext,
    /// RFC 042: transitive supertrait closure for each trait, keyed by trait name.
    ///
    /// Values list every reachable supertrait `(name, type_arguments)` after applying generic substitution along the
    /// chain. Filled at the end of the collection pass (before the second typecheck pass runs).
    pub supertrait_closure: HashMap<String, Vec<(String, Vec<ResolvedType>)>>,
    /// Trait `with` bounds queued during collection and resolved once all declarations are registered (RFC 042).
    ///
    /// Ensures supertrait names are not mistaken for free type parameters when the supertrait is declared later in the
    /// same module.
    pub pending_trait_supertraits: Vec<(SymbolId, Vec<Spanned<TraitBound>>)>,
    /// Recursion guards and native fact caches owned by this checker, never shared across checks.
    native_queries: NativeQueryState,
    /// Checked Rust import rows and successful ABI witnesses for this module's publication boundaries.
    rust_public_path_inventory: RefCell<nominal_scope::RustPublicPathInventory>,
    /// Which type declares each field and enum variant, for the dependencies that a record names.
    member_owners: RefCell<member_owners::MemberOwners>,
}

/// Hash-key requirements retained from collection through checked signature publication.
#[derive(Default)]
struct HashKeyInferenceState {
    /// Type parameters each generic function or method hashes, by declaration identity, for this module and imports.
    type_params: HashMap<CanonicalSymbolId, BTreeSet<String>>,
    /// This module's inferred hashed parameters, written into exported signatures once checking finishes.
    local_requirements: Vec<(hash_key_inference::HashKeyCallable, BTreeSet<String>)>,
    /// Additional bounds by function and type parameter, exported beside the function's declared source bounds.
    function_bounds: HashMap<String, HashMap<String, Vec<TypeBoundInfo>>>,
}

/// Identity of the active statement block and the serial that mints nested blocks.
#[derive(Default)]
struct StatementBlockState {
    /// A pending binding belongs to exactly the block that declared it.
    current: usize,
    /// Monotonically increasing identity source within one checker.
    serial: usize,
    /// Names that a pattern branch declared, retained until its enclosing block ends for unknown-name diagnostics.
    branch_pattern_names: Vec<(String, Span)>,
}

/// Per-checker recursion guards, observed Rust facts and memoized native signature/protocol selections.
#[derive(Default)]
struct NativeQueryState {
    /// Current recursive compatibility-check depth.
    ///
    /// Recursive source aliases and Rust facade identities can route compatibility back through the same structural
    /// surfaces. Bound the depth and retain incomplete proof separately from an ordinary incompatible pair.
    type_compatibility_depth: Cell<usize>,
    /// An evaluation within the current compatibility query stopped at the recursion budget.
    type_compatibility_deferred: Cell<bool>,
    /// How many types deep the current compatibility check is inside another type (a type argument, a tuple element,
    /// a callable parameter or return, a referenced type, or a member of a union value).
    ///
    /// Lossless numeric widening converts one value, so it applies only at depth zero; see
    /// [`TypeChecker::nested_types_compatible`].
    nested_type_compatibility_depth: Cell<usize>,
    /// Successful canonical Rust ABI lookups made by this checker, including inferred receiver and return types.
    rust_metadata_queries: RefCell<BTreeSet<String>>,
    /// Selected Rust lookup slots read by the currently active lexical owner.
    rust_record_reads: RefCell<rust_record_reads::RustRecordReads>,
    /// Native signature types already resolved by this checker, keyed by metadata display and owner path.
    ///
    /// Resolution depends only on the Rust facts and path normalization, which are fixed for a checker's lifetime,
    /// except for a display naming a nominal carrier key: that one resolves through the active module's bindings, so
    /// it is never cached. Without this cache, an owner's type arguments are re-derived from their displays at every
    /// level of generic nesting, which doubles the work per level.
    native_signature_types: RefCell<HashMap<(String, String), rust_record_reads::RustReadMemo<ResolvedType>>>,
    /// Outer region slots retained on immutable locals for obligations checked inside their owning body.
    local_rust_regions: HashMap<CanonicalSymbolId, Vec<String>>,
    /// Completed closed Send and Sync obligations for the selected Rust facts.
    thread_safety: RefCell<native_thread_safety::ThreadSafetyAnswers>,
    /// Native iteration protocol calls already selected by this checker, keyed by owner, trait, method and the
    /// source type parameters in scope. Selection scans every implementation of the protocol trait.
    native_iteration_calls: RefCell<
        HashMap<(String, String, String, String), rust_record_reads::RustReadMemo<Option<type_info::RustCheckedCall>>>,
    >,
    /// Actual complete-type lookup requests observed by this isolated checker in demand regression tests.
    #[cfg(test)]
    rust_complete_type_lookup_requests: Cell<usize>,
}

/// Dependency-owned registry contracts and their canonical source-module identity.
///
/// Dependency map keys are compatibility lookup keys that join path segments with underscores. They cannot safely
/// reconstruct a source identity because a legal segment can itself contain an underscore, so the owner path travels
/// beside the definition rather than being recovered from the cache key.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DependencyRegistryDefinitions {
    /// Exact source module that declares the cached registry statics.
    owner_module_path: Vec<String>,
    /// Definitions keyed by their owner-module static binding.
    definitions: HashMap<String, RegistryDefinitionInfo>,
}

/// Return whether a declaration participates in public module import collection.
pub(crate) fn is_public_decl(decl: &Spanned<Declaration>) -> bool {
    match &decl.node {
        Declaration::Capability(c) => matches!(c.visibility, Visibility::Public),
        Declaration::Const(c) => matches!(c.visibility, Visibility::Public),
        Declaration::Static(s) => matches!(s.visibility, Visibility::Public),
        Declaration::Model(m) => matches!(m.visibility, Visibility::Public),
        Declaration::Class(c) => matches!(c.visibility, Visibility::Public),
        Declaration::Enum(e) => matches!(e.visibility, Visibility::Public),
        Declaration::Alias(a) => matches!(a.visibility, Visibility::Public),
        Declaration::TypeAlias(a) => matches!(a.visibility, Visibility::Public),
        Declaration::Newtype(n) => matches!(n.visibility, Visibility::Public),
        Declaration::Trait(t) => matches!(t.visibility, Visibility::Public),
        Declaration::Function(f) => matches!(f.visibility, Visibility::Public),
        Declaration::Partial(partial) => matches!(partial.visibility, Visibility::Public),
        Declaration::Import(_)
        | Declaration::Docstring(_)
        | Declaration::TestModule(_)
        | Declaration::VocabBlock(_) => false,
    }
}

/// Return the root symbol name declared by a declaration, when it has one.
pub(crate) fn declaration_name(decl: &Spanned<Declaration>) -> Option<&str> {
    match &decl.node {
        Declaration::Capability(c) => Some(c.name.as_str()),
        Declaration::Const(c) => Some(c.name.as_str()),
        Declaration::Static(s) => Some(s.name.as_str()),
        Declaration::Model(m) => Some(m.name.as_str()),
        Declaration::Class(c) => Some(c.name.as_str()),
        Declaration::Enum(e) => Some(e.name.as_str()),
        Declaration::Alias(a) => Some(a.name.as_str()),
        Declaration::TypeAlias(a) => Some(a.name.as_str()),
        Declaration::Newtype(n) => Some(n.name.as_str()),
        Declaration::Trait(t) => Some(t.name.as_str()),
        Declaration::Function(f) => Some(f.name.as_str()),
        Declaration::Partial(partial) => Some(partial.name.as_str()),
        Declaration::Import(_)
        | Declaration::Docstring(_)
        | Declaration::TestModule(_)
        | Declaration::VocabBlock(_) => None,
    }
}

/// The elements of a tuple annotation, written `(A, B)` or `tuple[A, B]`.
pub(in crate::typechecker) fn written_tuple_elements(ty: &Type) -> Option<&[Spanned<Type>]> {
    match ty {
        Type::Tuple(elements) => Some(elements),
        Type::Generic(name, elements)
            if incan_lang::lang::types::collections::from_str(name) == Some(CollectionTypeId::Tuple) =>
        {
            Some(elements)
        }
        _ => None,
    }
}

/// Map an ordinary or exact numeric type to its canonical numeric id for compatibility checks.
pub fn numeric_type_id_for_compat(ty: &ResolvedType) -> Option<NumericTypeId> {
    match ty {
        ResolvedType::Int => Some(NumericTypeId::I64),
        ResolvedType::Float => Some(NumericTypeId::F64),
        ResolvedType::Numeric(id) => Some(*id),
        _ => None,
    }
}

/// Convenience function to type-check an AST
#[tracing::instrument(skip_all, fields(decl_count = program.declarations.len()))]
pub fn check(program: &Program) -> Result<(), Vec<CompileError>> {
    TypeChecker::new().check_program(program)
}

#[cfg(test)]
mod appended_value_tests;
#[cfg(test)]
pub(crate) mod diagnostic_test_support;
#[cfg(test)]
pub(crate) mod diagnostic_types_tests;
#[cfg(test)]
pub(crate) use diagnostic_types_tests::published_prelude::published_prelude;
#[cfg(test)]
mod nominal_scope_tests;
#[cfg(test)]
mod standard_trait_default_tests;
