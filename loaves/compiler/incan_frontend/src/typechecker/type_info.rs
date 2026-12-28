//! Lowering-facing typechecker artifact snapshots.
//!
//! This module contains the reusable semantic metadata that later compiler stages consume after typechecking. It keeps
//! the cross-phase snapshot surface separate from the main [`TypeChecker`](super::TypeChecker) orchestration state.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use sha2::{Digest, Sha256};

use crate::ast::{Expr, ParamKind, Span, Spanned, Visibility};
use crate::library_exports::CheckedParamDefault;
use crate::symbols::{
    CallableParam, ClassInfo, FunctionOverloadInfo, ImplementationTypeParamInfo, MethodInfo,
    NewtypePrimitiveConstraint, ResolvedType, TypeBoundInfo,
};
use incan_lang::interop::{CoercionPolicy, RustFunctionSig};
use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::c_abi::{LinkCapabilityId, ScalarTypeId, link_capability_as_str, scalar_type_as_str};
use incan_lang::lang::surface::types::{self as surface_types, SurfaceTypeCategory};
use incan_lang::lang::types::collections::{self as collection_types, CollectionTypeId};
use incan_semantics_core::{
    CanonicalStableDeclarationContext, CanonicalSymbolId, CompilerNodeId, IncanCallableParam, IncanCallableParamKind,
    IncanPrimitiveType, IncanType, SemanticFact, SemanticFactKind, SemanticFactStore, SemanticFactValue,
    SemanticRegistryEntry, SemanticRegistrySubjectKind, SemanticRegistryValue, SemanticSourceTarget,
    SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use super::{ConstValue, const_eval, ownership_contracts};

/// Checked projection of the callee in a source `Call` expression.
pub(crate) enum CheckedCallTarget<'a> {
    /// A declaration or value that continues through ordinary call binding.
    Direct(&'a Spanned<Expr>),
    /// A subscript checked as the callable value. Apparent type arguments are index operands.
    Indexed(&'a Spanned<Expr>),
    /// A dotted declaration that uses the ordinary member-call route.
    Method(&'a Spanned<Expr>, &'a str),
}

impl TypeCheckInfo {
    /// Release facts consumed by this module's Body IR construction. Cross-module settlement reads its loans
    /// and overlapping call targets. Dependency refusals can still point at an exact checked source reference.
    pub fn release_body_ir_facts(&mut self) {
        let facts = std::mem::take(self);
        self.declarations.invalid_exit_status = facts.declarations.invalid_exit_status;
        self.protocols.explicit_input_flow = facts.protocols.explicit_input_flow;
        self.protocols.call_input_overlaps = facts.protocols.call_input_overlaps;
        self.references.resolved_identities = facts.references.resolved_identities;
        self.calls.body_ir_call_result_types = facts.calls.body_ir_call_result_types;
    }

    /// Expose the checked call shape independently of whether the source wrote brackets.
    pub(crate) fn checked_expr_call_target<'a>(&self, expression: &'a Expr) -> Option<CheckedCallTarget<'a>> {
        match expression {
            Expr::Call(callee, _, _) => Some(self.checked_call_target(callee)),
            Expr::MethodCall(receiver, name, _, _) => Some(CheckedCallTarget::Method(receiver, name)),
            _ => None,
        }
    }

    /// Project the written call head using the checker's ordinary subscript fact. Owning-body replay
    /// restores that same fact, so every consumer sees one selected callee and the usual operand order.
    pub(crate) fn checked_call_target<'a>(&self, callee: &'a Spanned<Expr>) -> CheckedCallTarget<'a> {
        let Some((subscript, head)) = callee.bracket_callee() else {
            return CheckedCallTarget::Direct(callee);
        };
        if self.expr_type(subscript.span).is_some() {
            CheckedCallTarget::Indexed(subscript)
        } else if let Expr::Field(receiver, name) = &head.node {
            CheckedCallTarget::Method(receiver, name)
        } else {
            CheckedCallTarget::Direct(head)
        }
    }
}

mod binding_facts;
mod c_abi_facts;
mod call_facts;
mod declaration_artifacts;
mod expression_type_identities;
mod fact_accessors;
mod owned_facts;
mod registry_and_layout_facts;
mod rust_interop_facts;
mod semantic_artifacts;
mod semantic_facts;

pub use binding_facts::{
    BodyIrPropertyBindingInfo, BodyIrReexportCallInfo, ConstructorFieldBinding, DecoratedFunctionBindingInfo,
    DecoratedMethodBindingInfo, FunctionBindingInfo, PartialProjectionInfo, PartialProjectionPreset,
    PartialProjectionTargetKind, QualifiedTypeReferenceInfo, RustArgCoercionInfo, RustArgCoercionKind,
    SourceTargetInfo, ValidatedNewtypeCoercionInfo, ValidatedNewtypeCoercionMode, ValidatedNewtypeCoercionStep,
};
pub use c_abi_facts::{
    CAbiBridgeCall, CAbiInteropArtifacts, CAbiOutputSlot, CAbiSpanKind, CBindingBuffer, CBindingDescriptor,
    CBindingEnum, CBindingEnumAccess, CBindingEnumVariant, CBindingFacade, CBindingFunctionCall, CBindingOutcome,
    CBindingParameter, CBindingRawCall, CBindingRawCallOwner, CBindingResource, CBindingStruct, CBindingStructField,
    CBindingSymbol, CBindingType, COutputMode, CResourceAccess, c_binding_descriptor_identity,
};
pub(crate) use call_facts::MethodLookup;
pub use call_facts::{
    BodyIrIterationHooksInfo, BodyIrProtocolCallInfo, CallArtifacts, ComputedPropertyAccessInfo, ErrorMessageDisplay,
    FixedUnpackPlan, IdentKind, IsInstanceTargetInfo, ProtocolArtifacts, ProtocolIterationInfo, ResolvedMethodCall,
    ResolvedMethodDispatch, ResolvedOperatorCall, ResolvedOperatorKind, RustMethodTraitImportUse, RustTraitImportInfo,
};
pub(crate) use declaration_artifacts::MethodReadDecorator;
pub use declaration_artifacts::{
    BodyIrCheckedTraitAdoption, BodyIrClassInheritance, BodyIrDecoratorApplication, BodyIrDecoratorStaticReceiver,
    BodyIrDerivedMethod, CapabilityDeclarationInfo, CheckedSourceBinding, DeclarationArtifacts,
    MethodDecoratorReceiverRole, MethodDecoratorReceiverSlot, ProviderOperationDeclarationInfo,
};
pub use expression_type_identities::ExpressionTypeIdentities;
pub(in crate::typechecker) use owned_facts::{OwnedFact, OwnedFacts};
pub use registry_and_layout_facts::{
    ClassFieldDefaultInfo, ClassFieldLayoutInfo, ClassLayoutInfo, ImportedRegistryDefinitionInfo,
    NewtypeConstructionInfo, RegistryArtifacts, RegistryDefinitionInfo, RegistryDescriptionInfo,
    RegistryDescriptionRegistry, RegistryExplicitEntryInfo, StandardRegistryTypes,
};
pub(crate) use rust_interop_facts::RustDeclaredConversion;
pub use rust_interop_facts::{
    RustCheckedCall, RustCheckedEnum, RustCheckedFieldValue, RustCheckedLayout, RustCheckedSignature,
    RustInteropArtifacts, RustIterationHooks, rust_field_default_function,
};
pub(crate) use semantic_artifacts::{
    BodyIrEmptyCollectionRequirement, BodyIrLiteralProjection, BodyIrOpenCall, BodyIrOpenLiteralInput, BodyIrOpenValue,
};
pub use semantic_artifacts::{
    BoundMethodValue, ConstArtifacts, DerivationArtifacts, ExpressionArtifacts, PresetHold, ReferenceArtifacts,
    TraitArtifacts,
};
use semantic_facts::callable_param_needs_boundary_snapshot;
pub(in crate::typechecker) use semantic_facts::semantic_callable_param_from_resolved;
pub use semantic_facts::semantic_type_from_resolved;

/// Capture reusable typechecking output for later compiler stages.
///
/// This struct is the bridge that lets backend lowering/codegen consume the typechecker’s view of the program rather
/// than re-deriving types and semantics from the AST. The bridge is intentionally grouped by consumer contract: each
/// field names a semantic artifact family instead of exposing one flat collection of unrelated side channels.
///
/// ## Notes
/// - Expression types are keyed by `span` so downstream code can look them up without holding AST node identities.
/// - Const classification is recorded to support RFC 008 “Rust-native vs Frozen” const emission.
///
/// ## Examples
/// ```ignore
/// use incan_frontend::{lexer, parser, typechecker};
///
/// let tokens = lexer::lex("def foo() -> int: return 1")?;
/// let ast = parser::parse(&tokens)?;
/// let mut tc = typechecker::TypeChecker::new();
/// tc.check_program(&ast)?;
/// let info = tc.type_info();
/// // info.expr_type(...) can now be queried by spans.
/// ```
#[derive(Debug, Default, Clone)]
pub struct TypeCheckInfo {
    /// Optional migration-baseline owners, captured only by an explicitly requested baseline activation. They are not
    /// serialized, are not retained by idle workers, and never authorize a production record read.
    pub(crate) body_ir_baseline_inputs: Option<super::BodyIrBaselineInputs>,
    /// Complete accepted scalar bodies selected before checking, consumed only by the native Body IR bridge.
    /// Inspection never installs products, so semantic graph generation always retains full current source facts.
    pub(crate) reused_callable_bodies: BTreeMap<Span, SelectedCallableBody>,
    /// Physical function scope required by retained scalar lexical identities; absence means no lexical bindings.
    pub(crate) reused_callable_scopes: BTreeMap<Span, Option<usize>>,
    /// Exact parameter ownership retained beside reused scalar bodies for subsequent product publication.
    pub(crate) reused_callable_contexts: Vec<(CanonicalSymbolId, CanonicalSymbolId, u32)>,
    /// Trait hierarchy metadata consumed by trait impl and default-method lowering.
    pub traits: TraitArtifacts,
    /// Derive expansion metadata imported from dependency modules and manifests.
    pub derivations: DerivationArtifacts,
    /// Expression-local resolution facts keyed by source spans.
    pub expressions: ExpressionArtifacts,
    /// Source-reference resolution facts keyed by source spans.
    pub references: ReferenceArtifacts,
    /// Const evaluation facts needed by runtime and emission boundaries.
    pub consts: ConstArtifacts,
    /// Rust interop decisions that must be preserved exactly across lowering.
    pub rust: RustInteropArtifacts,
    /// Declaration-level binding rewrites and visibility facts consumed by lowering.
    pub declarations: DeclarationArtifacts,
    /// Checked typed declaration-registry definitions and descriptions.
    pub registry: RegistryArtifacts,
    /// Call-site semantic decisions selected by the typechecker.
    pub calls: CallArtifacts,
    /// Custom protocol decisions that lower into explicit runtime calls.
    pub protocols: ProtocolArtifacts,
    /// Checked C ABI declaration facts consumed by verification and code generation.
    pub c_abi: CAbiInteropArtifacts,
    /// Source import and alias paths accepted by typechecking, keyed by their active local binding.
    pub import_bindings: CheckedImportBindings,
    /// Active builtin type identities used only by the Body IR bridge; no checker decision or legacy consumer reads
    /// this snapshot.
    pub body_ir_runtime_types: BTreeMap<String, CanonicalSymbolId>,
    /// Atomic accepted-body refinements consumed only by Body IR; no checker or legacy consumer reads this group.
    pub(crate) body_ir_newtypes: super::native_newtype_facts::NativeNewtypeFacts,
    /// Accepted zero-argument iterator sum item types within the direct profile, keyed by the exact checked call span.
    ///
    /// Source newtype trait adoptions and source `sum` members need explicit dispatch and stay outside this snapshot.
    /// Only Body IR reads it; checking decisions and legacy-consumed facts are unchanged.
    pub(crate) body_ir_iterator_sum_items: BTreeMap<crate::ast::Span, ResolvedType>,
    /// The module-wide identity maps Body IR bodies start from, each built once on first use and shared by every body
    /// that adds nothing to it. Only Body IR reads them; a clone starts without them.
    pub(crate) body_ir_identity_bases: BodyIrIdentityBases,
}

/// One checked module's shared Body IR identity maps: the retained bindings ordinary callable bodies start from, and
/// the declared bindings property, partial and default bodies start from. A module's bindings can outweigh its bodies,
/// so every body refers to one map instead of owning a copy.
#[derive(Debug, Default)]
pub(crate) struct BodyIrIdentityBases {
    retained: std::sync::OnceLock<incan_semantics_core::body_ir::SharedIdentities>,
    declared: std::sync::OnceLock<incan_semantics_core::body_ir::SharedIdentities>,
}

impl Clone for BodyIrIdentityBases {
    /// A copy of the facts can be changed, so it builds its own maps rather than sharing ones built from the original.
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl BodyIrIdentityBases {
    /// The retained bindings ordinary callable bodies start from, built by `build` on first use.
    pub(crate) fn retained<T: Into<incan_semantics_core::body_ir::IdentityScope>>(
        &self,
        build: impl FnOnce() -> T,
    ) -> &incan_semantics_core::body_ir::SharedIdentities {
        self.retained.get_or_init(|| std::sync::Arc::new(build().into()))
    }

    /// The declared bindings property, partial and default bodies start from, built by `build` on first use.
    pub(crate) fn declared<T: Into<incan_semantics_core::body_ir::IdentityScope>>(
        &self,
        build: impl FnOnce() -> T,
    ) -> &incan_semantics_core::body_ir::SharedIdentities {
        self.declared.get_or_init(|| std::sync::Arc::new(build().into()))
    }
}

/// Checked source-path facts for active import-derived bindings.
///
/// These paths describe how source resolution accepted a local name. They intentionally do not replace canonical
/// symbol identities: a re-exported binding can retain its facade path here while its identity names the original
/// declaring module.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CheckedImportBindings {
    paths: BTreeMap<String, Vec<String>>,
}

impl CheckedImportBindings {
    /// Return the checked source path for one active local binding.
    pub fn path(&self, local_name: &str) -> Option<&[String]> {
        self.paths.get(local_name).map(Vec::as_slice)
    }

    /// Iterate active local bindings and their checked source paths in deterministic name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.paths.iter().map(|(name, path)| (name.as_str(), path.as_slice()))
    }

    /// Build checked import bindings from compiler-resolved local names and source paths.
    pub fn from_paths(paths: impl IntoIterator<Item = (String, Vec<String>)>) -> Self {
        Self {
            paths: paths.into_iter().collect(),
        }
    }
}

/// The facts method resolution records for one call at the call's span: the method call it selected, the declaration it
/// reaches, the parameters it binds its arguments to and the type arguments it instantiates.
///
/// Taken with [`TypeCheckInfo::take_call_site_facts`] and put back with [`TypeCheckInfo::restore_call_site_facts`], so
/// a call the checker resolves on the program's behalf at a source expression's span, such as a `for` loop's
/// `__iter__` and `__next__` hooks at its iterable's span, leaves the facts of the call written there as they were.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct CallSiteFacts {
    explicit_input_call: Option<super::ownership_contracts::InputCall>,
    call_input_overlaps: Option<super::ownership_contracts::CallInputOverlaps>,
    checked_rust_call: Option<RustCheckedCall>,
    checked_rust_function_value: Option<RustCheckedCall>,
    body_ir_reexport_call: Option<BodyIrReexportCallInfo>,
    body_ir_string_slice_member: Option<CanonicalSymbolId>,
    body_ir_stored_callable_field: Option<CanonicalSymbolId>,
    inferred_constructor_type: Option<ResolvedType>,
    inferred_call_result_type: Option<ResolvedType>,
    method_call: Option<ResolvedMethodCall>,
    identity: Option<CanonicalSymbolId>,
    stable_declaration_context: Option<CanonicalStableDeclarationContext>,
    callable_params: Option<Vec<CallableParam>>,
    monomorph_type_args: Option<Vec<ResolvedType>>,
    membership_operand_checks: Option<Vec<ResolvedType>>,
    body_ir_constructor_type: Option<ResolvedType>,
    body_ir_generic_newtype_constructor: Option<CanonicalSymbolId>,
    body_ir_call_type_arguments: Option<Vec<ResolvedType>>,
    body_ir_call_result_type: Option<ResolvedType>,
    body_ir_factory_owner_type: Option<ResolvedType>,
    body_ir_async_call_target: Option<CanonicalSymbolId>,
    body_ir_self_result_method: Option<CanonicalSymbolId>,
    body_ir_self_method_identity: Option<CanonicalSymbolId>,
    body_ir_self_method_result_type: Option<ResolvedType>,
    body_ir_self_method_params: Option<Vec<CallableParam>>,
    body_ir_inferred_method_identity: Option<CanonicalSymbolId>,
}

/// An admitted source body and the producer's meaning of those exact checked bytes. Both retire together when
/// checking rejects the selected owner; representation passes must preserve selected bodies before lowering.
#[derive(Debug, Clone)]
pub(crate) struct SelectedCallableBody {
    /// The complete accepted source frame; representation passes must preserve it.
    pub(crate) body: incan_semantics_core::body_ir::Body,
    /// The producer's docstring-free checked meaning, absent in older graph frames.
    pub(crate) meaning: Option<String>,
    /// The same owner's final native meaning and exact prepared scope, admitted with its physical inputs.
    pub(crate) native_meaning:
        Option<std::sync::Arc<incan_semantics_core::executable_representation::PreparedNativeMeaning>>,
}
