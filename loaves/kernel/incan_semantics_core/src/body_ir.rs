//! Incan Body IR v0 data model.
//!
//! Body IR v0 is the backend-facing, target-agnostic representation of one function/method body. It sits between
//! typechecked source (AST + [`crate::SemanticFactStore`] / declaration-level [`crate::HirModule`]) and the
//! target-specific native lowering in `loaves/compiler/incan_lowering` — it must be consumable by a backend
//! without that backend needing to read private compiler internals.
//!
//! Body IR v0 deliberately models a **normalized** statement/control-flow vocabulary rather than a flattened
//! basic-block CFG: `while`/`for` desugar into a single canonical `Loop` + conditional `Break` shape during
//! lowering, and every place-read carries its own [`OwnershipFact`] plus [`bool`] last-use marker inline, instead of
//! relying on a separate borrow-checker-shaped analysis pass. This keeps the model close to what a v0 slice can
//! compute and verify deterministically, while leaving full CFG flattening, precise per-path drop dataflow, and a
//! committed panic strategy to later, more optimizer-shaped work (explicitly out of scope for #653).
//!
//! Unsupported source constructs lower to an explicit [`StatementKind::Unsupported`] node rather than panicking or
//! being silently dropped, so the model stays total over real programs while being honest about v0's coverage.
//! Generator expressions lower to [`Rvalue::Generator`], preserving their established iterator-adapter timing: the
//! outer source expression is evaluated at construction, while polling, later clause sources, filters, and elements
//! remain inside the owned [`GeneratorBody`]. Expression-position `yield` remains a stub.
//!
//! #1101 adds dict/set aggregates, slices, assignment variants, expression-position `if`/`loop`/`try`, f-strings,
//! general iteration, list/dict comprehensions, closures/partial construction and local invocation, statement
//! `yield`, generator expressions, and `match`. Captures are explicit [`Operand`] reads on
//! [`Rvalue::Closure`]/[`Rvalue::Generator`], and a stored callable is invoked through [`CallableTarget::Local`]
//! rather than being approximated as a named function, so neither fact is an implicit target-backend decision.
//!
//! "Method body" includes `class`/`model`/`trait` methods (#1102). A `self`/`mut self` receiver is an ordinary
//! [`LocalOrigin::Receiver`] local and is always reference-shaped at the emission boundary, so a bare receiver
//! read can never select [`OwnershipFact::Move`].
//!
//! #1158 makes a call site's argument binding explicit. A call's operand vector is in resolved declaration order --
//! declared parameter order for a callable, declared field order for a nominal constructor -- while the statements
//! computing those operands stay in written source order, and [`ArgumentBinding`] records both facts plus the slots
//! a call site left to their declared defaults. One binding type serves direct calls, local callable values, method
//! calls, and construction, so a consumer reads the same fact the same way regardless of the spelling. A default's
//! *value* is deliberately not materialized at the call site: its computation stays owned by the declaration that
//! introduced it, matching the contract [`CallableParam`] already states. Resolved explicit call-site type arguments
//! ride on the callee target rather than the argument list, because they are part of which callable was selected
//! rather than what it was passed.

use std::fmt::Write as _;

use incan_lang::errors::ErrorKind;
/// The compiler-owned builtin identities carried by checked call targets.
pub use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::errors;
use incan_lang::lang::surface::string_methods::StringMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_lang::lang::types::numerics::NumericTypeId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    AbiV0RuntimeRequirement, CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanCallableParamKind, IncanType,
    SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

mod accesses;
mod argument_models;
mod bodies;
mod callable_values;
mod callees;
mod enum_declarations;
mod identity_scopes;
mod locals_and_places;
mod module_declarations;
mod nominal_declarations;
mod operations;
mod patterns_and_formats;
mod returned_callable_captures;
pub use returned_callable_captures::CallableResultDependency;
mod statements;
mod values;

pub use accesses::{OperandAccess, OperandUse, StorageAccess};
pub use argument_models::{
    ArgumentFieldPresence, ArgumentModelBinding, ArgumentModelField, ArgumentModelInheritance, ArgumentModelInput,
    ArgumentModelParameterError, ArgumentModelSignature, ArgumentModelSource, ArgumentModelWrapper,
    ArgumentParameterDocumentation, ArgumentParameterExpansion, ProjectedCallableParameter,
};
use bodies::render_runtime_requirement;
pub use bodies::{
    Body, CheckedInputParameter, CheckedInputProfile, CheckedOwnedInitializer, ExplicitInputBinding, NativeAttribute,
    NativeAttributeArgument, NativeAttributeValue, ReturnedView, TraitDefaultInstantiation,
};
use callable_values::render_flattened_stmts;
pub use callable_values::{
    CallableParam, CallableParamDefault, ClosureBody, DefaultComputation, GeneratorBody, NativeClosureStorage,
    ResultVariant, ResultVariantKind,
};
#[cfg(test)]
use callees::render_symbol_path;
pub use callees::{
    CallableTarget, Callee, CheckedBridgeCall, CheckedBridgeOperation, CheckedForeignCall, ConstructorTarget,
    LoafTraitCall, LocalCallableTarget, MethodTarget, NamedCallableTarget, ProviderActivation, ProviderActivationState,
    ProviderOperationInput, ProviderOperationPlan, RaceArm, ReflectionOperation, TypeMetadataOperation,
    TypeMetadataTarget, callable_slot_owner, is_callable_trait_identity,
};
pub use enum_declarations::{
    CallableRepresentation, ClassMethodImplementation, EnumDeclaration, EnumVariantDeclaration,
    FieldlessEnumDeclaration, FieldlessEnumVariantDeclaration, MethodPartialDefaults, NewtypeDeserialize,
    NewtypeStringConversion, ValueEnumBacking, ValueEnumDeclaration, ValueEnumVariantDeclaration,
    native_enum_declaration, native_enum_variant,
};
pub use identity_scopes::{IdentityBindings, IdentityScope, NominalLookup, SharedIdentities};
pub use locals_and_places::{
    GlobalPlace, GlobalWritePolicy, LocalDecl, LocalId, LocalOrigin, Operand, Place, PlaceElem, PlaceOperand,
    PlaceRoot, ScopeId, ScopeInfo,
};
pub use module_declarations::{
    ConstantDeclaration, DecoratedBinding, DecoratedInitialization, EntrypointEffect, LINKED_STATIC_ACCESSOR_PREFIX,
    LinkedStaticAccessors, LinkedStaticGuardAccessors, LoafCallable, NativeCallableParameter, NativeUnionDeclaration,
    RuntimeCallableBinding, StaticDeclaration, StaticInitializer, StringConversionContract, StringConversionSelection,
    TypeAliasDeclaration, loaf_crate_name, loaf_item_path,
};
use nominal_declarations::is_rust_identifier;
pub use nominal_declarations::{
    ClassInheritance, FieldMetadata, ImplementedTrait, LifecycleMetadata, NOMINAL_CARRIER_KEY_PREFIX, NewtypePredicate,
    NominalDeclaration, PrimitiveTraitAdapter, TraitAdoption, TraitFieldImplementation, TraitImplementation,
    TraitTypeArgument, ValidatedConstructor, constructed_rust_field_items, constructed_rust_items, held_rust_items,
    native_carrier_nominal, native_nominal_item, native_nominal_module, native_opaque_name, native_opaque_nominal,
    nominal_carrier_key, record_held_rust_items, resolve_constructed_rust_fields, rust_item_identity,
};
use operations::render_type_arguments;
pub use operations::{
    AggregateKind, ArgumentBinding, ArgumentElement, BinOp, BoundArgument, DictEntry, EnumVariantTarget, SpreadElement,
    SpreadKind,
};
pub use patterns_and_formats::{
    FormatPart, FormatStyle, MatchArm, NominalPatternTarget, Pattern, PatternBinding, UnOp,
};
pub use statements::{
    AssertionKind, Block, HelperOp, IterProtocol, PanicFact, PanicReason, Statement, StatementKind, TryErrorRouting,
    UnsafeAcknowledgment,
};
use statements::{render_block, render_statement};
pub use values::{
    Constant, FieldlessEnumVariantTarget, IsInstanceRvalue, IsInstanceTarget, NumericNewtypeConstant, OwnershipFact,
    Rvalue, TraitErasure, TypedNumericConstant, ValueEnumVariantTarget,
};

// ============================================================================
// Module / body containers
// ============================================================================

/// Producer-authored specialization and layout digests taken from an authenticated linked declaration fragment.
pub type LinkedLayoutWitness = std::sync::Arc<(String, String)>;

/// One module's lowered function/method bodies and direct-execution declaration facts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BodyIrModule {
    /// Consumer-selected runtime facades authenticated by the installed Loaf manifest. Public ABI spellings select
    /// canonical declarations independently of private same-named dependencies; publication never serializes them.
    #[serde(skip)]
    pub runtime_callable_bindings: Vec<RuntimeCallableBinding>,
    /// Per-package facade lookup scope and the exact external paths already proven to have native linkage.
    #[serde(skip)]
    pub runtime_binding_scopes: Vec<(String, Vec<String>)>,
    /// RFC 036 originals retained separately from the initialized, module-visible callable bindings.
    #[serde(default)]
    pub decorated_bindings: Vec<DecoratedBinding>,
    /// Setup effects of this module's selected entrypoint, evaluated before its source body. Dependency modules do
    /// not lend their effects to a different entry module.
    #[serde(default)]
    pub entrypoint_effects: Vec<EntrypointEffect>,
    /// Canonical mains explicitly selected by the unit for separate process invocations, in selector order. This
    /// invocation-only selection is never published in a Loaf's positional executable representation.
    #[serde(skip)]
    pub program_entrypoints: Vec<CanonicalSymbolId>,
    /// Consumer invocation's source-import union and authenticated linked conversion contract, retained only on its
    /// final entry module. Ordinary source builders and published fragments leave this unselected.
    #[serde(default)]
    pub string_conversion_contract: StringConversionContract,
    /// Checker-evaluated scalar and text constants, addressed by their declaring canonical identity.
    #[serde(default)]
    pub constant_declarations: Vec<ConstantDeclaration>,
    /// Alias-expanded checked types for nongeneric source aliases; aliases introduce no runtime storage.
    #[serde(default)]
    pub type_alias_declarations: Vec<TypeAliasDeclaration>,
    /// Checked source-local nongeneric enum layouts, including canonical payload variants and selected derives.
    #[serde(default)]
    pub enum_declarations: Vec<EnumDeclaration>,
    /// External callables: linked Loaf declarations (DD-0007) and checker-selected Rust instantiations (DD-0006).
    /// Each record names the exact compiled item and signature the native adapter must verify.
    #[serde(default)]
    pub loaf_callables: Vec<LoafCallable>,
    /// Checked source union payload contracts and exact layouts admitted from selected Loaf artifacts.
    ///
    /// A local symbol retains source ownership; a qualified item preserves the selected producer's native owner and
    /// ordered payloads. A consumer must never infer Loaf ownership from a wrapper's hash.
    #[serde(default)]
    pub native_union_declarations: Vec<NativeUnionDeclaration>,
    /// Source-local persistent storage, including RFC 036 replacement callables, with literal or computed
    /// initialization.
    #[serde(default)]
    pub static_declarations: Vec<StaticDeclaration>,
    /// Identity of the owning module, matching [`crate::HirModule::id`].
    pub module_id: CompilerNodeId,
    /// Source-local plain-model and plain-newtype declarations whose construction layout is available to a direct
    /// runtime.
    ///
    /// This is not a general nominal symbol table. It contains only the source-local model declarations lowering
    /// has explicitly retained for direct execution, and each record carries its declaration-span identity and
    /// canonical field order. A consumer must resolve a [`ConstructorTarget::direct_declaration_id`] against this
    /// list rather than recovering a constructor identity from a source spelling, import, alias, or typechecker
    /// lookup. Models outside this deliberately narrow value profile are absent and must refuse.
    pub nominal_declarations: Vec<NominalDeclaration>,
    /// Source-local fieldless normal-enum declarations whose canonical unit variants are available to direct
    /// execution.
    ///
    /// This is not a general algebraic-data-type registry. The direct profile may materialize only an exact retained
    /// unit variant, compare two carriers of the same retained enum identity, and dispatch a pattern carrying the
    /// same exact enum/member identities. Consumers may resolve aliases to this context through a published package;
    /// payload variants, traits, and methods remain outside the profile.
    pub fieldless_enum_declarations: Vec<FieldlessEnumDeclaration>,
    /// Source-local RFC 032 value-enum declarations whose canonical scalar members are available to direct execution.
    ///
    /// This is deliberately separate from [`Self::nominal_declarations`]: a value enum has no model field layout,
    /// and the direct runtime may extract only a retained member's scalar backing through the compiler-provided
    /// zero-argument `.value()` surface. Package aliases retain these canonical contexts. Ordinary enums, payload
    /// variants, behavior-bearing enums, and generic enums remain absent and must refuse.
    pub value_enum_declarations: Vec<ValueEnumDeclaration>,
    /// Canonical source-local trait owners; method identity validation uses their physical declaration spans.
    #[serde(default)]
    pub trait_declarations: Vec<CanonicalSymbolId>,
    /// Checked concrete trait slots and the implementation body selected for each adopter.
    #[serde(default)]
    pub trait_implementations: Vec<TraitImplementation>,
    /// Declared signatures of trait instantiations used as owned storage in this module.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stored_trait_interfaces: Vec<StoredTraitInterface>,
    /// Canonical callables this module publishes: each `pub` function or method, which another module, package or
    /// Rust caller can name. Their parameter passing belongs to the published signature and follows declared rules
    /// only, never the body. Settlement reads it from a freshly lowered module; publication never serializes it.
    #[serde(skip)]
    pub published_callables: Vec<CanonicalSymbolId>,
    /// One [`Body`] per lowered function/method declaration in the module.
    pub bodies: Vec<Body>,
    /// Authenticated receiver templates admitted for subclassing this provider, separate from ordinary executable
    /// bodies because the provider's original receiver still calls its compiled item.
    #[serde(skip)]
    pub inherited_receiver_bodies: Vec<std::sync::Arc<Body>>,
}

/// One storage-capable trait instantiation and the complete checked interface its values dispatch through.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTraitInterface {
    /// The canonical declaration and its checked arguments.
    pub ty: crate::StoredTraitType,
    /// The declared slots in canonical order, independent of concrete adopter methods.
    pub methods: Vec<StoredTraitMethod>,
}

/// One erased receiver's source-level method signature before native layout projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTraitMethod {
    /// The exact checked method selected by source calls.
    pub canonical: CanonicalSymbolId,
    /// Ordered arguments of the trait that declares the slot, including inherited instantiations.
    pub trait_arguments: Vec<IncanType>,
    /// Whether the slot borrows its receiver exclusively.
    pub mutable: bool,
    /// The declared ordinary parameters and their checked passing modes.
    pub inputs: Vec<crate::IncanCallableParam>,
    /// The checked result type before async suspension is represented.
    pub output: IncanType,
    /// Whether the caller receives a future retaining the receiver loan.
    pub is_async: bool,
}

/// A compiled class publishes an inherited member under its own receiver ABI. Its original implementation keeps
/// its source identity and ABI on its declaring class, while an authored override already owns the child's ABI.
/// The generated member carries the original slot as provenance, so inherited overloads keep separate ABI entries.
pub fn class_callable_identity(owner: &CanonicalSymbolId, implementation: &CanonicalSymbolId) -> CanonicalSymbolId {
    if owner.origin == implementation.origin
        && owner.declaration_span.start <= implementation.declaration_span.start
        && implementation.declaration_span.end <= owner.declaration_span.end
    {
        return implementation.clone();
    }
    let mut member = owner.generated_member(implementation.declaration_name.clone(), implementation.kind.clone());
    let mut digest = Sha256::new();
    digest.update(b"incan.class-receiver-abi/1\0");
    digest.update(crate::encode_incan_symbol_identity(implementation));
    if let Some(expansion) = owner.declaration_span.expansion {
        digest.update(b"\0owner-expansion\0");
        digest.update(expansion);
    }
    member.declaration_span = member.declaration_span.with_expansion(Some(digest.finalize().into()));
    member
}

impl BodyIrModule {
    /// A module that only declares, filled by its caller: a Loaf module's resolved declarations, or the Rust items a
    /// program holds (DD-0006). It has no bodies, storage or effects of its own.
    pub fn declarations_only(owner: String) -> Self {
        Self {
            runtime_callable_bindings: Vec::new(),
            runtime_binding_scopes: Vec::new(),
            string_conversion_contract: StringConversionContract::Unselected,
            decorated_bindings: Vec::new(),
            entrypoint_effects: Vec::new(),
            program_entrypoints: Vec::new(),
            constant_declarations: Vec::new(),
            type_alias_declarations: Vec::new(),
            trait_declarations: Vec::new(),
            trait_implementations: Vec::new(),
            stored_trait_interfaces: Vec::new(),
            published_callables: Vec::new(),
            module_id: CompilerNodeId::module(owner),
            loaf_callables: Vec::new(),
            native_union_declarations: Vec::new(),
            enum_declarations: Vec::new(),
            static_declarations: Vec::new(),
            nominal_declarations: Vec::new(),
            fieldless_enum_declarations: Vec::new(),
            value_enum_declarations: Vec::new(),
            bodies: Vec::new(),
            inherited_receiver_bodies: Vec::new(),
        }
    }

    /// Read signatures and defaults from governed bodies and authenticated compiled declaration frames. Compiled
    /// frames contribute declaration facts only; execution and instance scheduling must keep using `bodies`.
    pub fn callable_declaration_frames(&self) -> impl Iterator<Item = &Body> {
        self.bodies.iter().chain(
            self.loaf_callables
                .iter()
                .filter_map(|callable| callable.declaration_frame.as_deref()),
        )
    }

    /// Resolve a canonical callable identity to the body that declares it, when this module owns the declaration.
    ///
    /// This is the consumer seam for [`CanonicalSymbolId`]: a backend asks *which declaration was selected* and gets
    /// the declaration itself or nothing. It never consults the *reference site's* spelling or a native symbol name,
    /// so a consumer cannot dispatch on the text at a call site.
    ///
    /// Matching is on the complete checker-minted canonical identity. The declared name deliberately does not
    /// participate: a class method and a free function in one module can both be named `render`, and a name match
    /// would hand back whichever came first.
    ///
    /// `None` has three distinct causes and is never permission to fall back to [`NamedCallableTarget::name`]: the
    /// identity is owned by another source or published module; its origin has no Body-IR module (a `rust::` crate or
    /// builtin); or this module owns it but it has no lowered body, as for a model or a `const`.
    pub fn body_for_canonical_target(&self, target: &CanonicalSymbolId) -> Option<&Body> {
        if crate::canonical_module_identity(target)? != self.module_id.path() {
            return None;
        }
        let mut bodies = self
            .bodies
            .iter()
            .filter(|body| body.canonical.as_ref() == Some(target));
        let body = bodies.next()?;
        bodies.next().is_none().then_some(body)
    }

    /// Render a deterministic maintainer-facing snapshot of every body in the module.
    pub fn render_snapshot(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(&mut out, "body_ir_module {}", self.module_id);
        for declaration in &self.nominal_declarations {
            let _ = writeln!(
                &mut out,
                "nominal {} id={} fields=[{}] type_params={}",
                declaration.name,
                declaration.direct_declaration_id,
                declaration.fields.join(", "),
                declaration.type_parameter_count
            );
        }
        for declaration in &self.fieldless_enum_declarations {
            let _ = writeln!(
                &mut out,
                "fieldless_enum {} id={} canonical={} variants=[{}]",
                declaration.name,
                declaration.direct_declaration_id,
                declaration.canonical.render_compact(),
                declaration
                    .variants
                    .iter()
                    .map(FieldlessEnumVariantDeclaration::render_snapshot)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        for declaration in &self.value_enum_declarations {
            let _ = writeln!(
                &mut out,
                "value_enum {} id={} canonical={} backing={} variants=[{}]",
                declaration.name,
                declaration.direct_declaration_id,
                declaration.canonical.render_compact(),
                declaration.backing.as_str(),
                declaration
                    .variants
                    .iter()
                    .map(ValueEnumVariantDeclaration::render_snapshot)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        for body in &self.bodies {
            out.push_str(&body.render_snapshot());
        }
        out
    }
}

#[cfg(test)]
mod tests;

/// Point bodies whose identity maps are equal at one shared map. A module's bodies are built from the same
/// module-wide checked bindings, so most of them carry equal maps, and each map can be large; sharing keeps one
/// allocation per distinct map rather than one per body. Contents, and so every encoded body record, are unchanged.
pub fn share_equal_identity_maps(bodies: &mut [Body]) {
    use std::hash::{Hash, Hasher};
    let mut distinct: std::collections::HashMap<u64, Vec<SharedIdentities>> = std::collections::HashMap::new();
    // Bodies built from their module's shared map arrive already shared; recognize those without hashing the map.
    let mut kept = std::collections::HashSet::new();
    for body in bodies {
        if kept.contains(&std::sync::Arc::as_ptr(&body.named_type_identities)) {
            continue;
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        body.named_type_identities.as_ref().hash(&mut hasher);
        let candidates = distinct.entry(hasher.finish()).or_default();
        let equal = candidates.iter().position(|candidate| {
            std::sync::Arc::ptr_eq(candidate, &body.named_type_identities)
                || candidate.as_ref() == body.named_type_identities.as_ref()
        });
        match equal {
            Some(position) => body.named_type_identities = std::sync::Arc::clone(&candidates[position]),
            None => {
                kept.insert(std::sync::Arc::as_ptr(&body.named_type_identities));
                candidates.push(std::sync::Arc::clone(&body.named_type_identities));
            }
        }
    }
}

/// Encode shared Body IR values in the same form as their owned payloads.
mod shared_value {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;
    /// Write the value without including its allocation or sharing information.
    pub fn serialize<T: Serialize, S: Serializer>(value: &Arc<T>, serializer: S) -> Result<S::Ok, S::Error> {
        value.as_ref().serialize(serializer)
    }

    /// Restore the original wire value into one new shared owner.
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<T>, D::Error> {
        T::deserialize(deserializer).map(Arc::new)
    }
}
