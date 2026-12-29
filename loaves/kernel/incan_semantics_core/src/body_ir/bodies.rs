//! Bodies, native attributes, checked input profiles, and body representation and generator queries.

use super::{
    AbiV0RuntimeRequirement, Block, CallableParam, CallableParamDefault, CallableRepresentation, CanonicalSymbolId,
    CollectionTypeId, CompilerNodeId, Deserialize, HirSourceSpan, ImplementedTrait, IncanType, LocalDecl, LocalId,
    LocalOrigin, PanicFact, Rvalue, ScopeInfo, Serialize, SharedIdentities, Statement, StatementKind,
    TraitTypeArgument, render_block, shared_value,
};
use crate::stable_identity::source_signature::SourceSignatureContext;
use crate::stable_identity::{StableDeclarationContext, StableDeclarationId};
use crate::{IncanCallableParam, SymbolNamespace};
use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::Arc;

/// Body IR v0 for a single function or method.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Body {
    /// Lowering-derived owner bindings for a concrete nominal frame; method binders retain their own scope.
    #[serde(skip)]
    pub nominal_instantiation: Vec<TraitTypeArgument>,
    /// Lowering-derived trait-default scope, kept separate from the method's own binders and never published.
    #[serde(skip)]
    pub trait_default_instantiation: Option<TraitDefaultInstantiation>,
    /// Ordered declaration type parameters, retained for checker-selected native instantiation.
    #[serde(default)]
    pub type_parameters: Vec<String>,
    /// Identity of the owning declaration, matching the [`crate::HirDeclaration::id`] this body was lowered from.
    pub decl_id: CompilerNodeId,
    /// Exact source-local identity used to dispatch a direct named Body-IR call.
    ///
    /// For a top-level function, [`Self::decl_id`] and this identity both use the declaration span and intentionally
    /// coincide. Method HIR does not yet have its own declaration node, so a method body retains the owner/name HIR
    /// compatibility identity in `decl_id` while this field keeps the collision-safe method declaration span. Both
    /// are scoped to this [`BodyIrModule`] and must never stand in for an imported callable identity.
    pub direct_call_id: CompilerNodeId,
    /// Checker-minted canonical identity of this callable declaration, when checking proved one.
    ///
    /// Consumers must fail closed when this is absent or disagrees with the physical declaration. In particular,
    /// [`Self::name`] is diagnostic source spelling and is never sufficient to select an entrypoint or child frame.
    pub canonical: Option<CanonicalSymbolId>,
    /// The trait instantiations this method implements, as the checker paired them; empty for any other callable.
    /// Two methods of one name and signature that implement two instantiations of one trait differ only here.
    #[serde(default)]
    pub implements: Vec<ImplementedTrait>,
    /// Source-level function/method name.
    pub name: String,
    /// Full source span of the declaration this body was lowered from.
    pub span: HirSourceSpan,
    /// Checked source result used to validate direct execution. An instance template can retain a written `Self`.
    pub return_type: IncanType,
    /// Signature representation facts retained from the checker. Older representations have no such proof;
    /// consumers must refuse callable signatures when this is absent rather than assume function-pointer coercion.
    #[serde(default)]
    pub callable_representation: Option<CallableRepresentation>,
    /// Source-owned admission for explicit inputs, independent of callable ABI classification. Missing legacy
    /// metadata does not authorize an explicit mode; consumers validate the owner and complete frame-slot inventory.
    #[serde(default)]
    pub checked_input_profile: Option<CheckedInputProfile>,
    /// Explicit local bindings this body declares, in source order. Each requires the checked profile independently
    /// of the parameter inventory, so a body whose profile is lost still exposes its explicit-input obligation.
    #[serde(default)]
    pub explicit_input_bindings: Vec<ExplicitInputBinding>,
    /// The explicit result depends on one source place. Shared and exclusive access return a view, and owned
    /// access retains the declared parameter loan in an owned result.
    #[serde(default)]
    pub returned_view: Option<ReturnedView>,
    /// Checked nominal bindings used by this body's retained type positions. Publication prunes unused bindings,
    /// rebases source-local identities, and records their public requirements; consumers never resolve the keys.
    ///
    /// Shared, not copied: a cloned body shares the map, and a writer copies it once through `Arc::make_mut`.
    #[serde(with = "shared_value")]
    pub named_type_identities: SharedIdentities,
    /// Every local (parameter, user binding, or compiler-introduced temporary) declared in this body, in
    /// declaration order. Referenced elsewhere by [`LocalId`] index.
    pub locals: Vec<LocalDecl>,
    /// The callable contract for every parameter, in declaration order.
    ///
    /// Unlike `param_locals`, this keeps the direct-consumer binding contract: parameter identity, source span,
    /// resolved type, and whether omission requires a call-time computation, uses a construction-time partial
    /// preset, or must refuse because v0 cannot evaluate the source default. A target must consume this field rather
    /// than reconstructing defaults from AST/HIR/typechecker state.
    pub params: Vec<CallableParam>,
    /// Locals bound to this body's parameters, in parameter order.
    ///
    /// Kept as a compatibility projection for pre-#1172 consumers that only support required arguments. New
    /// consumers must use `params` so omission behavior stays visible and fail-closed.
    pub param_locals: Vec<LocalId>,
    /// Source scope tree for this body, used to map statements/locals back to lexical scopes for diagnostics.
    pub scopes: Vec<ScopeInfo>,
    /// Share the checked statement tree when planning copies a body's headers or specializes its signature.
    /// A pass that rewrites statements takes its own block using `Arc::make_mut`. Both placements encode the same
    /// block.
    #[serde(with = "shared_value")]
    pub block: Arc<Block>,
    /// Runtime/helper requirements this body imposes, deduplicated and kept in first-seen (source-order) sequence
    /// for deterministic snapshots — [`crate::types::AbiV0RuntimeRequirement`] does not derive `Ord`, so lowering
    /// relies on deterministic traversal order rather than sorting. Lets a later target profile decide
    /// hosted-only / alloc-requiring / panic-requiring / potentially freestanding-compatible without inferring
    /// facts from helper-call shapes.
    pub runtime_requirements: Vec<AbiV0RuntimeRequirement>,
    /// Panic-interaction facts recorded for this body, without committing to a stable public panic strategy.
    pub panic_facts: Vec<PanicFact>,
    /// Whether the source declaration was marked `async` (#1164).
    ///
    /// Deliberately a **stored** field, unlike the derived [`Self::is_generator`] next to it. Async-ness is a
    /// declaration-level fact: an `async def` with no `await` in its body is still async, and its caller still gets
    /// an awaitable. Deriving this by scanning for [`StatementKind::Await`] the way `is_generator` scans for
    /// [`StatementKind::Yield`] would therefore be wrong, not merely a different implementation. This is the first
    /// declaration-level fact `Body` carries; see [`Self::is_generator`]'s docs for why that one stayed derived.
    pub is_async: bool,
    /// Positional wire tombstone for the removed RFC 171 Rust-facade delegation slot.
    ///
    /// Postcard encodes struct fields by position. Keeping an always-`None` pair here lets the next compiler
    /// generation read interfaces produced from the same facade-free source by the preceding generation without
    /// retaining an extern-delegation type or behavior. No checker, lowering stage, or consumer may interpret it.
    #[doc(hidden)]
    pub retired_rust_facade_wire: Option<(String, String)>,
    /// Native attribute macros the source declaration applies, in written order (#2256).
    ///
    /// The checker selects each from a decorator that names an exported attribute macro in the providing Loaf's
    /// facts. rustc expands them on the declaration; Body IR retains only the selection and the written arguments,
    /// never a prediction of the expansion.
    ///
    /// Not part of a published body: rustc has expanded the macro when the providing unit compiled, and a consumer
    /// never re-applies it, so the executable representation of a Loaf keeps its layout.
    #[serde(skip)]
    pub native_attributes: Vec<NativeAttribute>,
}

impl Body {
    /// Move the shared statement storage out without reading its statements, keeping the declaration scope.
    pub fn take_statement_block(&mut self) -> Arc<Block> {
        let empty = Block {
            scope: self.block.scope,
            stmts: Vec::new(),
        };
        std::mem::replace(&mut self.block, empty.into())
    }

    /// Copy the callable declaration and its default-argument inputs without reading its executable frame.
    ///
    /// The original still owns the statement block, lexical scope tree, and panic sites. Consumers of the
    /// declaration take execution-shape facts such as generator ownership from that original or its checked record.
    pub fn declaration_view(&self) -> Self {
        Self {
            nominal_instantiation: self.nominal_instantiation.clone(),
            trait_default_instantiation: self.trait_default_instantiation.clone(),
            type_parameters: self.type_parameters.clone(),
            decl_id: self.decl_id.clone(),
            direct_call_id: self.direct_call_id.clone(),
            canonical: self.canonical.clone(),
            implements: self.implements.clone(),
            name: self.name.clone(),
            span: self.span,
            return_type: self.return_type.clone(),
            callable_representation: self.callable_representation.clone(),
            checked_input_profile: self.checked_input_profile.clone(),
            explicit_input_bindings: self.explicit_input_bindings.clone(),
            returned_view: self.returned_view.clone(),
            named_type_identities: std::sync::Arc::clone(&self.named_type_identities),
            locals: self.locals.clone(),
            params: self.params.clone(),
            param_locals: self.param_locals.clone(),
            scopes: Vec::new(),
            block: Block {
                scope: self.block.scope,
                stmts: Vec::new(),
            }
            .into(),
            runtime_requirements: self.runtime_requirements.clone(),
            panic_facts: Vec::new(),
            is_async: self.is_async,
            retired_rust_facade_wire: self.retired_rust_facade_wire.clone(),
            native_attributes: self.native_attributes.clone(),
        }
    }

    /// Compute the native declaration key from checked parameter types and retained owner identity.
    /// The optional ABI owner is the adopting class when an inherited frame is published under that class.
    pub fn stable_callable_identity(&self, abi_owner: Option<&CanonicalSymbolId>) -> Option<StableDeclarationId> {
        let canonical = self.canonical.as_ref()?;
        let owner = if canonical.namespace == SymbolNamespace::Member {
            let owner = abi_owner.or_else(|| self.callable_owner())?;
            let owner = StableDeclarationId::from_canonical(owner, None, None)?;
            Some(StableDeclarationContext {
                owner,
                binding_ordinal: 0,
            })
        } else {
            None
        };
        let signature = self.checked_callable_signature()?;
        StableDeclarationId::from_canonical(canonical, Some(signature), owner)
    }

    /// The common checked source signature used by callable identities and instance requests.
    pub fn checked_callable_signature(&self) -> Option<crate::stable_identity::DeclarationSignature> {
        let parameters: Vec<IncanCallableParam> = self
            .params
            .iter()
            .map(|param| IncanCallableParam {
                name: None,
                ty: if matches!(
                    self.locals.get(param.local.index()).map(|local| &local.origin),
                    Some(LocalOrigin::Receiver { .. })
                ) {
                    IncanType::SelfType
                } else {
                    param.ty.clone()
                },
                kind: param.kind.clone(),
                has_default: !matches!(param.default, CallableParamDefault::Required),
                is_partial_preset: false,
                is_mut: param.mutable,
                native_owned: param.native_owned,
                input_access: param.input_access,
            })
            .collect();
        let binders = self.signature_binders();
        let signature = SourceSignatureContext {
            nominals: self.named_type_identities.as_ref(),
            binders: &binders,
        };
        signature.method(&parameters, &self.return_type, self.is_async, &self.implements)
    }

    /// The type parameters a checked signature binds, the declaring type's before the callable's own. A method of a
    /// generic type lists only its own, and its open receiver names the type's.
    fn signature_binders(&self) -> Cow<'_, [String]> {
        let Some(IncanType::Generic { args, .. }) = self.declaring_receiver_type() else {
            return Cow::Borrowed(&self.type_parameters);
        };
        let owner = args.iter().filter_map(|argument| match argument {
            IncanType::TypeVar(name) => Some(name),
            _ => None,
        });
        Cow::Owned(owner.chain(&self.type_parameters).cloned().collect())
    }

    /// Find a member's exact nominal declaration in the frame's retained checked type environment.
    fn callable_owner(&self) -> Option<&CanonicalSymbolId> {
        let canonical = self.canonical.as_ref()?;
        let receiver_name = self.declaring_receiver_type().and_then(|ty| match ty {
            IncanType::Named(name) | IncanType::Generic { base: name, .. } => Some(name),
            _ => None,
        });
        let enclosing = self.named_type_identities.values().find(|identity| {
            identity.origin == canonical.origin
                && matches!(
                    identity.kind,
                    crate::SemanticSourceTargetKind::Class
                        | crate::SemanticSourceTargetKind::Model
                        | crate::SemanticSourceTargetKind::Enum
                        | crate::SemanticSourceTargetKind::Newtype
                        | crate::SemanticSourceTargetKind::Trait
                )
                && identity.declaration_span.start <= canonical.declaration_span.start
                && identity.declaration_span.end >= canonical.declaration_span.end
        });
        enclosing.or_else(|| self.named_type_identities.get(receiver_name?))
    }

    /// Borrow the declaring nominal receiver that closes an instance signature.
    pub fn declaring_receiver_type(&self) -> Option<&IncanType> {
        declaring_receiver_type(&self.locals)
    }

    /// Close written `Self` for direct execution on the declaring receiver. Inherited copies bind to their own
    /// receivers before reaching this boundary. Trait defaults keep their open receiver until adoption.
    pub fn bind_declaring_receiver_signature(&mut self) {
        let Some(receiver) = declaring_receiver_type(&self.locals) else {
            return;
        };
        for parameter in self.params.iter_mut().skip(1) {
            parameter.ty.bind_self_type(receiver);
        }
        self.return_type.bind_self_type(receiver);
    }
}

/// Read a concrete instance receiver without borrowing the frame's adjustable signature.
fn declaring_receiver_type(locals: &[LocalDecl]) -> Option<&IncanType> {
    locals
        .first()
        .filter(|local| matches!(local.origin, LocalOrigin::Receiver { .. }) && local.ty != IncanType::SelfType)
        .map(|local| &local.ty)
}

/// The checked adoption used to specialize a default body; nominal and method instances subsequently close its types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraitDefaultInstantiation {
    /// The adopter's retained receiver type, including its owner parameters before nominal instantiation.
    pub receiver_type: IncanType,
    /// Trait-scoped bindings, independent of the default method's own type parameters.
    pub arguments: Vec<TraitTypeArgument>,
}

/// One native attribute macro application: `#[path(arguments)]` on a source declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeAttribute {
    /// Canonical Rust path of the exported attribute macro, such as `incan_web_macros::route`.
    pub path: String,
    /// The decorator's arguments in written order.
    pub arguments: Vec<NativeAttributeArgument>,
}

/// One argument of a native attribute application, positional when `name` is `None`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeAttributeArgument {
    /// The keyword the argument was written under.
    pub name: Option<String>,
    /// The argument's value.
    pub value: NativeAttributeValue,
}

/// A literal value an attribute macro receives as a Rust literal, or a list of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NativeAttributeValue {
    /// A string literal.
    Text(String),
    /// An integer literal.
    Int(i64),
    /// A floating-point literal.
    Float(f64),
    /// A boolean literal.
    Bool(bool),
    /// A bracketed list of values.
    List(Vec<NativeAttributeValue>),
}

/// The checked source body admitted by the current direct-input implementation profile. This is not inferred from
/// a borrowed native ABI: only the source ownership checker and its complete Body IR projection can publish it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckedInputProfile {
    /// Source-call result types whose independence must be established for this closed instance. Each retains
    /// its original call anchor. Empty only when the source proof has no unresolved result dependency obligation.
    pub result_requirements: Vec<(HirSourceSpan, IncanType)>,
    /// Semantic profile version, distinct from the surrounding positional executable representation version.
    pub version: u32,
    /// Exact declaration that owns the checked source flow and the resulting native frame.
    pub owner: CanonicalSymbolId,
    /// Complete physical parameter-slot inventory, including ordinary slots next to explicit ones.
    pub parameters: Vec<CheckedInputParameter>,
    /// Canonical whole-owner initializer transfers required by the conditional cleanup profile. Version 1 carries
    /// no entries; a source annotation or an unrelated native Move cannot stand in for this retained authority.
    pub owned_initializers: Vec<CheckedOwnedInitializer>,
}

impl CheckedInputProfile {
    /// Profiles 5 through 8 retain the same frame rules as 1 through 4 and additionally attest to the
    /// independently checked executable callable expressions stored in this declaration.
    pub fn includes_nested_callables(&self) -> bool {
        matches!(self.version, 5..=8)
    }

    /// The frame rules shared by profiles with and without nested callable evidence.
    pub fn frame_version(&self) -> u32 {
        if self.includes_nested_callables() {
            self.version - 4
        } else {
            self.version
        }
    }

    /// Attach the nested callable proof to its containing declaration's existing frame profile.
    pub fn retain_nested_callables(&mut self) {
        self.version = self.frame_version() + 4;
    }
}

/// An explicit Owned initializer that transferred an existing whole owner. The source checker authenticates this
/// relationship before lowering; consumers must match one exact whole assignment and both canonical local slots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckedOwnedInitializer {
    /// Canonical parameter or local whose existing value was transferred, not an alias or a temporary.
    pub source: CanonicalSymbolId,
    /// Canonical Owned local receiving the transferred value.
    pub destination: CanonicalSymbolId,
    /// Full assignment-statement span, retaining expansion identity independently of the initializer expression.
    pub assignment: HirSourceSpan,
}

/// A body's result borrows one slot of `Body::params` (a method's receiver is slot 0) with shared or exclusive
/// access, either as the whole result or inside a checked aggregate. The body requires a checked profile, and so
/// does every caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnedView {
    /// Zero-based index in the owning `Body::params` inventory.
    pub slot: usize,
    /// The result's declared access.
    pub access: crate::IncanInputAccess,
    /// Structural type-component path to the reference stored in the physical result. Empty means the whole result.
    #[serde(default)]
    pub component: Vec<usize>,
    /// The result payload carrying the view: `0` for the `Ok` or `Some` payload, `1` for the `Err` payload; `None` for
    /// a view that is the whole result.
    pub carried: Option<usize>,
}

/// An explicit local binding's checked input access, retained on its body independently of the checked profile.
///
/// A loan names existing storage rather than a frame slot, so the obligation is keyed by the binding's declaration
/// span. The checker identity is session-local; publication erases it as it erases other local identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplicitInputBinding {
    /// Span of the binding's name at its declaration.
    pub declaration: HirSourceSpan,
    /// Checker identity of the binding within its source compilation; absent once published.
    pub identity: Option<CanonicalSymbolId>,
    /// Checked access: `Shared` or `Exclusive` for a loan, `Owned` for an owned initializer.
    pub access: crate::IncanInputAccess,
}

/// One frame slot's checked input request. The slot is explicit so reordered or duplicated metadata refuses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckedInputParameter {
    /// Zero-based index in the owning Body.params inventory.
    pub slot: usize,
    /// Checked input access, independent of mutability and native-owned collection storage.
    pub access: crate::IncanInputAccess,
}

impl Body {
    /// A resolved source callee's explicit inputs require independent caller authority, even when the caller has
    /// no explicit parameters, and a caller's own explicit local bindings require it even when the callee is
    /// ordinary. Consumers must check this relationship after canonical call resolution: a missing persisted caller
    /// profile cannot be detected from its ordinary parameter ABI alone.
    pub fn input_call_profile_gap(&self, callee: &Body) -> Option<&'static str> {
        self.input_call_profile_gap_using(callee, None)
    }

    /// Validate an explicit call when the callee's closed declaration lends its independently known generator shape.
    pub fn input_call_profile_gap_for_frame(&self, callee: &Body, generator: bool) -> Option<&'static str> {
        self.input_call_profile_gap_using(callee, Some(generator))
    }

    /// Validate both sides of the call, using the callee's executable shape only when its profile requires it.
    fn input_call_profile_gap_using(&self, callee: &Body, generator: Option<bool>) -> Option<&'static str> {
        if callee.explicit_result_dependency().is_some()
            || callee
                .params
                .iter()
                .any(|parameter| !parameter.input_access.is_inferred())
        {
            if let Some(gap) = callee.input_profile_gap_using(generator) {
                return Some(gap);
            }
        } else if self.explicit_input_bindings.is_empty() {
            return None;
        }
        if self.checked_input_profile.is_none() {
            Some("explicit source call lacks a checked caller body profile")
        } else {
            self.input_profile_gap()
        }
    }

    /// Store the exact owner bindings used by Incan nominal specialization, independently of method binders.
    pub fn set_nominal_instantiation(&mut self, arguments: Vec<TraitTypeArgument>) {
        self.nominal_instantiation = arguments;
    }

    /// Retain the checked adoption scope when Incan lowering specializes a trait default, without modifying its
    /// statements.
    pub fn set_trait_default_instantiation(&mut self, receiver_type: IncanType, arguments: Vec<TraitTypeArgument>) {
        self.trait_default_instantiation = Some(TraitDefaultInstantiation {
            receiver_type,
            arguments,
        });
    }

    /// Store this already-checked body in the recursive representation used by deferred nominal field defaults.
    ///
    /// This allocation preserves every retained fact unchanged and keeps Rust recursive-storage plumbing out of
    /// the Incan lowering. Consumers must still validate and specialize the body before storing it.
    pub fn into_box(self) -> Box<Self> {
        Box::new(self)
    }

    /// Return the locals in this body whose type is not [`crate::types::AbiV0Ownership::CopyOrTrivial`] and are
    /// therefore drop-relevant if a panic unwinds through this body.
    ///
    /// This is a **conservative over-approximation**: it returns every non-Copy local in the body rather than the
    /// precise set still live at a specific panic site, because computing the precise per-site set needs full
    /// control-flow dataflow that is out of scope for v0 (see the module-level docs). Callers that need a stable
    /// panic strategy must not treat this as a final drop plan; it only exposes that such locals exist.
    ///
    /// [`LocalOrigin::Receiver`] locals are excluded unconditionally, regardless of their type's Copy-ness: `self`/
    /// `mut self` is always a Rust-level reference at the emission boundary, and references have no destructor of
    /// their own to run on unwind — only the value a reference points at might, and that value is owned by the
    /// method's caller, not by this body.
    pub fn locals_requiring_unwind_drop(&self) -> Vec<LocalId> {
        self.locals
            .iter()
            .filter(|local| !matches!(local.origin, LocalOrigin::Receiver { .. }))
            .filter(|local| !local.ty.abi_v0_facts().ownership.is_trivially_copy())
            .map(|local| local.id)
            .collect()
    }

    /// Whether this body is a generator body: it contains at least one statement-position `yield value`
    /// ([`StatementKind::Yield`]) reachable from its top-level block.
    ///
    /// This is a **derived** fact, walked from the already-lowered statement tree, rather than a flag stored
    /// redundantly on `Body`. It does not fold in a return-type check: `Generator[T]` is declaration-level information
    /// a `Body` alone does not carry, so a caller that has the owning declaration in hand can combine the two. In
    /// practice a well-typed program's `yield` only ever appears inside a function whose declared return type is
    /// `Generator[T]` (the typechecker enforces this), so this alone is already a reliable generator signal for a
    /// `Body` in isolation.
    ///
    /// The walk recurses into every statement kind that carries a nested [`Block`] -- [`StatementKind::If`],
    /// [`StatementKind::Loop`], [`StatementKind::UnsafeRegion`], and each [`StatementKind::Race`] arm -- but does not
    /// recurse into a [`Rvalue::Closure`]'s [`ClosureBody`] or a [`Rvalue::Generator`]'s [`GeneratorBody`]. A yield
    /// nested in either value does not make the *enclosing* function body a generator, matching how the existing
    /// backend's own `body_contains_yield` walker never descends into nested closure/function literals.
    pub fn is_generator(&self) -> bool {
        block_contains_yield(&self.block)
    }

    /// Render a deterministic maintainer-facing snapshot of this body.
    pub fn render_snapshot(&self) -> String {
        let mut out = String::new();
        let async_marker = if self.is_async { " async" } else { "" };
        let _ = writeln!(
            &mut out,
            "body{async_marker} {} {} span={}..{} canonical={}",
            self.name,
            self.decl_id,
            self.span.start,
            self.span.end,
            self.canonical
                .as_ref()
                .map_or_else(|| "<unresolved>".to_string(), CanonicalSymbolId::render_compact)
        );
        for local in &self.locals {
            let _ = writeln!(&mut out, "  {}", local.render_snapshot());
        }
        if !self.params.is_empty() {
            let _ = writeln!(&mut out, "  params:");
            for param in &self.params {
                let _ = writeln!(&mut out, "    {}", param.render_snapshot());
            }
        }
        render_block(&mut out, &self.block, 1);
        if !self.runtime_requirements.is_empty() {
            let _ = writeln!(&mut out, "  runtime_requirements:");
            for req in &self.runtime_requirements {
                let _ = writeln!(&mut out, "    {}", render_runtime_requirement(req));
            }
        }
        if !self.panic_facts.is_empty() {
            let _ = writeln!(&mut out, "  panic_facts:");
            for fact in &self.panic_facts {
                let _ = writeln!(&mut out, "    {}", fact.render_snapshot());
            }
        }
        out
    }
}

impl Body {
    /// The description of the first construct Body IR could not represent in this body, or `None` when it
    /// represents all of it.
    ///
    /// A gap is an `unsupported(..)` statement or a parameter default Body IR could not source, found anywhere in the
    /// body: nested `if`/`loop`/`race` blocks, `match` arm guards and bodies, closure and generator bodies, and the
    /// statements of a deferred default computation, including closures' own parameters. This is the fact a consumer
    /// of Body IR needs before it commits to a body, and it does not depend on what any one consumer can execute.
    pub fn first_representation_gap(&self) -> Option<&str> {
        self.first_representation_gap_at().map(|(description, _)| description)
    }

    /// Identify the rejected form without losing its position inside a deferred or nested computation.
    pub fn first_representation_gap_at(&self) -> Option<(&str, HirSourceSpan)> {
        self.first_representation_gap_with(&self.block)
    }

    /// Check the effective declaration and its original statements in diagnostic order.
    /// A closed declaration can borrow the executable checked under the same template without copying it.
    pub fn first_representation_gap_with<'a>(&'a self, executable: &'a Block) -> Option<(&'a str, HirSourceSpan)> {
        self.input_profile_gap()
            .map(|description| (description, self.span))
            .or_else(|| params_default_representation_gap(&self.params))
            .or_else(|| statements_representation_gap(&executable.stmts, self.has_checked_nested_callables()))
    }

    /// Whether this declaration's authenticated body admits independently checked nested callable frames.
    pub fn has_checked_nested_callables(&self) -> bool {
        self.checked_input_profile
            .as_ref()
            .is_some_and(CheckedInputProfile::includes_nested_callables)
    }

    /// Missing or mismatched source authority cannot be replaced by parameter ABI inference. The initial profile
    /// admits synchronous source-function, method and property frames, including retained generic binders and
    /// representable source defaults, with a method's receiver keeping its ordinary borrowed slot; deferred and
    /// native boundaries remain staged.
    pub fn input_profile_gap(&self) -> Option<&'static str> {
        self.input_profile_gap_using(None)
    }

    /// Validate the profile against either an admitted declaration shape or this body's live definition.
    fn input_profile_gap_using(&self, generator: Option<bool>) -> Option<&'static str> {
        let explicit = self
            .params
            .iter()
            .any(|parameter| !parameter.input_access.is_inferred());
        if self
            .callable_result_dependency()
            .retained_slot()
            .is_some_and(|slot| self.params.get(slot).is_none_or(|parameter| parameter.mutable))
        {
            return Some("callable result dependency must name one immutable input");
        }
        let Some(profile) = &self.checked_input_profile else {
            if explicit {
                return Some("explicit input access lacks a checked body profile");
            }
            if self.explicit_result_dependency().is_some() {
                return Some("result dependency lacks a checked body profile");
            }
            return (!self.explicit_input_bindings.is_empty())
                .then_some("explicit local binding lacks a checked body profile");
        };
        // Profile 1 is a straight-line body; profile 2 a body with statement-ifs, whose owned initializers record the
        // whole-owner transfers its branches may perform. Profiles 3 and 4 retain these respective shapes with
        // unresolved result obligations that closed native instantiation must discharge.
        let version = profile.frame_version();
        if !matches!(version, 1..=4) || self.canonical.as_ref() != Some(&profile.owner) {
            return Some("explicit input profile has an unsupported version or different canonical owner");
        }
        if matches!(version, 3 | 4) != !profile.result_requirements.is_empty() {
            return Some("generic result profile has missing or unexpected dependency requirements");
        }
        if let Some(view) = self.explicit_result_dependency() {
            let source = self.params.get(view.slot);
            if view.access == crate::IncanInputAccess::Owned {
                if !view.component.is_empty()
                    || view.carried.is_some()
                    || source.is_none_or(|source| source.input_access.is_inferred())
                {
                    return Some("owned result dependency must retain one explicit parameter slot");
                }
            } else if !matches!(
                view.access,
                crate::IncanInputAccess::Shared | crate::IncanInputAccess::Exclusive
            ) || source.is_none_or(|source| source.input_access == crate::IncanInputAccess::Owned)
            {
                return Some("returned view must borrow an existing parameter slot with shared or exclusive access");
            }
            // A `Result` carries a view in either payload, an `Option` only in its one payload, a tuple in any element.
            if let Some(payload) = view.carried
                && !match (&self.return_type, self.return_type.collection()) {
                    (crate::IncanType::Tuple(elements), _) => payload < elements.len(),
                    (_, Some((CollectionTypeId::Tuple, elements))) => payload < elements.len(),
                    (_, Some((CollectionTypeId::Result, [_, _]))) => payload < 2,
                    (_, Some((CollectionTypeId::Option, [_]))) => payload == 0,
                    _ => false,
                }
            {
                return Some(
                    "carried returned view requires a payload of a Result or Option result or a tuple element",
                );
            }
            if let Some(payload) = view.carried
                && view.component.as_slice() != [payload]
            {
                return Some("carried returned view disagrees with its structural result component");
            }
        }
        if matches!(version, 1 | 3) && !profile.owned_initializers.is_empty() {
            return Some("straight-line input profile cannot authorize conditional initializer cleanup");
        }
        if !matches!(
            profile.owner.kind,
            crate::SemanticSourceTargetKind::Function
                | crate::SemanticSourceTargetKind::Method
                | crate::SemanticSourceTargetKind::Property
        ) || self.is_async
            || generator.unwrap_or_else(|| self.is_generator())
            || !self.native_attributes.is_empty()
        {
            return Some("explicit input profile does not admit this callable boundary");
        }
        if profile.parameters.len() != self.params.len() {
            return Some("explicit input profile does not cover every parameter");
        }
        for (slot, (retained, parameter)) in profile.parameters.iter().zip(&self.params).enumerate() {
            if retained.slot != slot || retained.access != parameter.input_access {
                return Some("explicit input profile disagrees with its parameter slot or access");
            }
            if parameter.kind != crate::IncanCallableParamKind::Normal
                || !matches!(
                    parameter.default,
                    CallableParamDefault::Required | CallableParamDefault::Source(_)
                )
                || (!parameter.input_access.is_inferred() && parameter.native_owned)
            {
                return Some("explicit input profile does not admit packed, deferred or native-owned inputs");
            }
        }
        None
    }
}

/// Refuse unimplemented explicit input access and any gap inside a parameter's deferred default computation.
fn params_representation_gap(params: &[CallableParam]) -> Option<(&str, HirSourceSpan)> {
    if let Some(parameter) = params.iter().find(|param| !param.input_access.is_inferred()) {
        return Some((
            "explicit input access in a nested callable lacks its own checked body profile",
            parameter.span,
        ));
    }
    params_default_representation_gap(params)
}

/// Deferred default computations retain their own representation obligations even in an admitted parent frame.
fn params_default_representation_gap(params: &[CallableParam]) -> Option<(&str, HirSourceSpan)> {
    params.iter().find_map(|param| match &param.default {
        CallableParamDefault::Unsupported { description, span } => Some((description.as_str(), *span)),
        CallableParamDefault::Source(computation) => statements_representation_gap(&computation.stmts, false),
        CallableParamDefault::Required | CallableParamDefault::PartialPreset { .. } => None,
    })
}

/// The first gap in a statement sequence; see [`Body::first_representation_gap`].
fn statements_representation_gap(stmts: &[Statement], checked_nested: bool) -> Option<(&str, HirSourceSpan)> {
    stmts
        .iter()
        .find_map(|statement| statement_representation_gap(statement, checked_nested))
}

/// The first gap in one statement, descending into every nested block and rvalue that holds statements.
fn statement_representation_gap(stmt: &Statement, checked_nested: bool) -> Option<(&str, HirSourceSpan)> {
    match &stmt.kind {
        StatementKind::Unsupported { description } => Some((description.as_str(), stmt.span)),
        StatementKind::Assign { rvalue, .. } => rvalue_representation_gap(rvalue, checked_nested),
        StatementKind::If {
            then_block, else_block, ..
        } => statements_representation_gap(&then_block.stmts, checked_nested).or_else(|| {
            else_block
                .as_ref()
                .and_then(|block| statements_representation_gap(&block.stmts, checked_nested))
        }),
        StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
            statements_representation_gap(&body.stmts, checked_nested)
        }
        StatementKind::Race { arms, .. } => arms
            .iter()
            .find_map(|arm| statements_representation_gap(&arm.body.stmts, checked_nested)),
        // Listed rather than matched by a wildcard: a statement kind that gains a nested block must be walked here.
        StatementKind::Call { .. }
        | StatementKind::Drop { .. }
        | StatementKind::Break { .. }
        | StatementKind::Continue
        | StatementKind::Return { .. }
        | StatementKind::Await { .. }
        | StatementKind::Yield { .. }
        | StatementKind::Assert { .. }
        | StatementKind::Expr { .. }
        | StatementKind::TryPropagate { .. }
        | StatementKind::IterNext { .. } => None,
    }
}

/// The first gap inside an rvalue: closure and generator bodies and `match` arms carry their own statements.
fn rvalue_representation_gap(rvalue: &Rvalue, checked_nested: bool) -> Option<(&str, HirSourceSpan)> {
    match rvalue {
        Rvalue::Closure {
            params,
            captured_operands,
            body,
        } if checked_nested
            || (body.function_item
                && captured_operands.is_empty()
                && body.capture_locals.is_empty()
                && matches!(body.stmts.as_slice(), [Statement {
                kind: StatementKind::Call {
                    callee: super::Callee::Function(super::CallableTarget::Named(target)),
                    ..
                }, ..
            }] if target.canonical.is_some())) =>
        {
            // The declaration owns checked lexical frames. A function item instead resolves to its existing
            // declaration's independently checked frame.
            params_default_representation_gap(params)
                .or_else(|| statements_representation_gap(&body.stmts, checked_nested))
        }
        Rvalue::Closure { params, body, .. } => {
            params_representation_gap(params).or_else(|| statements_representation_gap(&body.stmts, checked_nested))
        }
        Rvalue::Generator { body, .. } => statements_representation_gap(&body.stmts, false),
        Rvalue::Match { arms, .. } => arms.iter().find_map(|arm| {
            statements_representation_gap(&arm.guard_stmts, checked_nested)
                .or_else(|| statements_representation_gap(&arm.body_stmts, checked_nested))
        }),
        // Listed rather than matched by a wildcard, for the same reason as the statement walk.
        Rvalue::Use(_)
        | Rvalue::UnaryOp(..)
        | Rvalue::BinaryOp(..)
        | Rvalue::IsInstance(_)
        | Rvalue::Aggregate(..)
        | Rvalue::Dict(_)
        | Rvalue::ValueEnumVariant(_)
        | Rvalue::FieldlessEnumVariant(_)
        | Rvalue::ResultVariant(_)
        | Rvalue::Format(_) => None,
    }
}

/// Whether any statement in `block`, or in a block nested under one of its `If`/`Loop` statements, is a
/// [`StatementKind::Yield`]. Backs [`Body::is_generator`]; see that method's docs for why this does not recurse
/// into nested closure bodies.
pub(super) fn block_contains_yield(block: &Block) -> bool {
    block.stmts.iter().any(statement_contains_yield)
}

/// Whether `stmt` is itself a [`StatementKind::Yield`], or contains one in a nested `If`/`Loop` block. See
/// [`block_contains_yield`].
pub(super) fn statement_contains_yield(stmt: &Statement) -> bool {
    match &stmt.kind {
        StatementKind::Yield { .. } => true,
        StatementKind::If {
            then_block, else_block, ..
        } => block_contains_yield(then_block) || else_block.as_ref().is_some_and(block_contains_yield),
        StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => block_contains_yield(body),
        // A race arm body is a nested block like any other. A body cannot currently be both async and a generator,
        // so this is unreachable today; walking it anyway keeps the traversal total over the statement vocabulary
        // rather than silently under-reporting if that ever changes.
        StatementKind::Race { arms, .. } => arms.iter().any(|arm| block_contains_yield(&arm.body)),
        _ => false,
    }
}

/// Render one [`AbiV0RuntimeRequirement`] using a stable, deterministic spelling.
///
/// [`AbiV0RuntimeRequirement`] does not derive `Display`, so Body IR renders it locally rather than depending on
/// `{:?}` output remaining stable across unrelated changes to that enum's derive list.
pub(super) fn render_runtime_requirement(req: &AbiV0RuntimeRequirement) -> String {
    match req {
        AbiV0RuntimeRequirement::RuntimeHelper(name) => format!("runtime_helper({name})"),
        AbiV0RuntimeRequirement::HostedStd => "hosted_std".to_string(),
        AbiV0RuntimeRequirement::Allocator => "allocator".to_string(),
        AbiV0RuntimeRequirement::PanicStrategy => "panic_strategy".to_string(),
        AbiV0RuntimeRequirement::AsyncRuntime => "async_runtime".to_string(),
    }
}
