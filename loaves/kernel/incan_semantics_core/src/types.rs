//! Backend-neutral semantic type model and unstable ABI v0 hooks.
//!
//! This module is intentionally compiler-facing. It gives HIR, semantic facts, diagnostics, and future backends an
//! Incan-owned type vocabulary without treating native Rust spelling as the source of language semantics.

use std::fmt;

use incan_lang::lang::types::UNION_TYPE_NAME;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_lang::lang::types::numerics::{self, NumericTypeId};

use serde::{Deserialize, Serialize};

use crate::facts::CanonicalSymbolId;

/// Compiler-only generic wrapper that retains a signature in owned, read-only callable storage.
pub const OWNED_CALLABLE_STORAGE: &str = "<owned-callable>";

/// Compiler-only storage for an owned callback whose environment retains a loan.
pub const BORROWING_CALLABLE_STORAGE: &str = "<borrowing-callable>";

/// Native owned callback storage without a Send or Sync promise.
pub const NATIVE_LOCAL_CALLABLE_STORAGE: &str = "<native-local-callable>";
/// Native callback storage requiring Send without promising Sync.
pub const NATIVE_SEND_CALLABLE_STORAGE: &str = "<native-send-callable>";
/// Native callback storage requiring Sync without promising Send.
pub const NATIVE_SYNC_CALLABLE_STORAGE: &str = "<native-sync-callable>";
/// Native callback storage requiring both Send and Sync.
pub const NATIVE_SEND_SYNC_CALLABLE_STORAGE: &str = "<native-send-sync-callable>";

/// Select the exact native callable object contract; absent auto traits keep a local environment.
pub fn native_callable_storage(send: bool, sync: bool) -> &'static str {
    match (send, sync) {
        (false, false) => NATIVE_LOCAL_CALLABLE_STORAGE,
        (true, false) => NATIVE_SEND_CALLABLE_STORAGE,
        (false, true) => NATIVE_SYNC_CALLABLE_STORAGE,
        (true, true) => NATIVE_SEND_SYNC_CALLABLE_STORAGE,
    }
}

/// Read the auto traits of an explicitly native callback object, preserving ordinary callable view storage.
pub fn native_callable_auto_traits(storage: &str) -> Option<(bool, bool)> {
    match storage {
        NATIVE_LOCAL_CALLABLE_STORAGE => Some((false, false)),
        NATIVE_SEND_CALLABLE_STORAGE => Some((true, false)),
        NATIVE_SYNC_CALLABLE_STORAGE => Some((false, true)),
        NATIVE_SEND_SYNC_CALLABLE_STORAGE => Some((true, true)),
        _ => None,
    }
}

/// Recognize compiler-owned callable constructors before any native display parsing.
pub fn is_callable_storage(storage: &str) -> bool {
    matches!(
        storage,
        OWNED_CALLABLE_STORAGE | MUTABLE_CALLABLE_STORAGE | BORROWING_CALLABLE_STORAGE
    ) || native_callable_auto_traits(storage).is_some()
}

/// A checked stored callable whose invocation requires mutable access.
pub const MUTABLE_CALLABLE_STORAGE: &str = "<mutable-callable>";

/// Native presence carries one omittable erased-call input. An authored Option remains an ordinary argument type.
pub const OPTIONAL_CALLABLE_INPUT: &str = "<callable-optional>";

/// Read the arity of a Rust tuple type spelling, or `None` when the shape cannot be established.
///
/// This is the single place the compiler decides whether an interop value is destructurable, shared by the
/// typechecker's statement/loop destructuring and by Body IR lowering so the two can never disagree about what
/// counts as tuple-shaped. `None` means "not proven to be a tuple" — including opaque named paths like
/// `rust::String` — and callers must refuse rather than assume, because a wrong `yes` re-emits the `.0`/`.1`
/// field projection into a fieldless value that #1132 exists to prevent.
///
/// Parentheses alone do not make a tuple. Rust spells a one-element tuple `(String,)`; plain `(String)` is just a
/// parenthesized `String` and has no `.0` field at all. The distinguishing fact is a comma at depth zero, so a
/// spelling with none is reported as unverifiable rather than as a one-element tuple. Commas nested inside a
/// generic (`(String, HashMap<K, V>)`) are not counted, and a trailing comma does not add an element.
///
/// Parsing a type *string* is a deliberate stopgap. The durable fix is structured Rust type-shape metadata, so
/// that interop shape is a fact the compiler is given rather than one it re-derives from spelling.
pub fn rust_tuple_arity(path: &str) -> Option<usize> {
    let path = path.trim();
    let path = path.strip_prefix("rust::").unwrap_or(path);
    let inner = path.strip_prefix('(')?.strip_suffix(')')?;
    if inner.trim().is_empty() {
        // `()` is the unit type: a genuine zero-element tuple.
        return Some(0);
    }

    let mut depth = 0usize;
    let mut separators = 0usize;
    let mut trailing_separator = false;
    for character in inner.chars() {
        match character {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                separators += 1;
                trailing_separator = true;
                continue;
            }
            _ => {}
        }
        if !character.is_whitespace() {
            trailing_separator = false;
        }
    }

    if separators == 0 {
        // `(String)` — a parenthesized type, not a one-element tuple.
        return None;
    }
    // A trailing comma closes the final element rather than opening another: `(String,)` is one element.
    Some(if trailing_separator { separators } else { separators + 1 })
}

/// Backend-neutral Incan type universe used by v0.5 middle-end facts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum IncanType {
    /// Compiler-internal bottom type used for diverging interop expressions.
    Never,
    Primitive(IncanPrimitiveType),
    Named(String),
    Generic {
        base: String,
        args: Vec<IncanType>,
    },
    /// A checked fixed-scale decimal type with compiler-owned precision and scale.
    Decimal {
        precision: u8,
        scale: u8,
    },
    Function {
        params: Vec<IncanCallableParam>,
        return_type: Box<IncanType>,
    },
    TypeToken(Box<IncanType>),
    Tuple(Vec<IncanType>),
    TypeVar(String),
    SelfType,
    Ref(Box<IncanType>),
    RefMut(Box<IncanType>),
    RustInteropPath(String),
    /// A dependency-owned builtin carrier selected only by the Body IR bridge from checked identity proof.
    NativeBuiltin(RuntimeBuiltinType),
    /// Body IR-only refusal for a checked type whose retained provenance cannot authorize executable storage.
    Unsupported(String),
    Infer,
    Unknown,
    /// A native fixed-size array whose element storage and evaluated length were retained by the checker.
    NativeArray {
        element: Box<IncanType>,
        length: u64,
    },
    /// A checked nongeneric native trait object with independently retained auto traits.
    NativeTraitObject {
        path: String,
        send: bool,
        sync: bool,
    },
    /// Exact compiler-managed foreign pointer storage; source code receives it only through a checked bridge.
    NativePointer {
        mutable: bool,
        pointee: Box<IncanType>,
    },
    /// The target's C char category, whose signedness comes from the selected native toolchain.
    NativeCChar,
    /// Canonical checked source trait represented by a type token; it has no standalone runtime storage.
    ///
    /// Appended so every earlier serialized discriminant remains unchanged.
    Trait(TraitTokenIdentity),
}

/// The canonical identity of a source trait retained only inside a type token.
///
/// A token can pass through checking, Body IR and native layout readers. They share its immutable identity and
/// serialize the original canonical value where a type record carries it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TraitTokenIdentity(std::sync::Arc<CanonicalSymbolId>);

impl From<CanonicalSymbolId> for TraitTokenIdentity {
    /// Move the checker-selected identity into the storage shared by its token readers.
    fn from(identity: CanonicalSymbolId) -> Self {
        Self(std::sync::Arc::new(identity))
    }
}

impl std::ops::Deref for TraitTokenIdentity {
    type Target = CanonicalSymbolId;

    /// Borrow the exact checked declaration without recomputing its provenance.
    fn deref(&self) -> &CanonicalSymbolId {
        &self.0
    }
}

impl std::fmt::Debug for TraitTokenIdentity {
    /// Keep diagnostic rendering identical to the canonical identity.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.0.as_ref(), formatter)
    }
}

impl Serialize for TraitTokenIdentity {
    /// Persist the canonical identity in the ordinary type-token variant.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TraitTokenIdentity {
    /// Restore the same canonical identity carried by a checked type token.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        CanonicalSymbolId::deserialize(deserializer).map(Self::from)
    }
}

impl IncanType {
    /// Whether calls through this stored view need exclusive access to its environment.
    pub fn stored_callable_requires_mut(&self) -> bool {
        matches!(self, Self::Generic { base, .. } if base == MUTABLE_CALLABLE_STORAGE)
    }

    /// Read the signature of a stored callable without replacing the type of its place.
    pub fn callable_view_signature(&self) -> &Self {
        if let Self::Generic { base, args } = self
            && is_callable_storage(base)
            && let [signature] = args.as_slice()
        {
            return signature;
        }
        self
    }
}

/// Physical Rust storage of compiler-owned builtin values. These paths identify the existing native ABI, not a
/// source declaration or an authority grant, and remain usable while the Incan runtime itself is being compiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeCarrier {
    /// Exact decimal coefficient and written scale.
    Decimal,
    /// Immutable UTF-8 text with static storage.
    FrozenStr,
    /// Immutable bytes with static storage.
    FrozenBytes,
    /// The builtin validation error's owned message and optional code.
    ValidationError,
}

impl RuntimeCarrier {
    /// Return the canonical Rust definition supplying this builtin's physical storage.
    pub fn path(self) -> &'static str {
        match self {
            Self::Decimal => "incan_std_primitives::num::Decimal128",
            Self::FrozenStr => "incan_std_primitives::frozen::FrozenStr",
            Self::FrozenBytes => "incan_std_primitives::frozen::FrozenBytes",
            Self::ValidationError => "incan_std_primitives::validation::ValidationError",
        }
    }
}

/// Builtin runtime storage admitted by the direct route without impersonating a same-spelled source declaration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RuntimeBuiltinType {
    /// The existing validation runtime error, which owns its message and optional code.
    ValidationError,
}

impl RuntimeBuiltinType {
    /// Return the root binding that checking proves for this builtin runtime storage.
    pub fn binding_name(&self) -> &'static str {
        match self {
            Self::ValidationError => "ValidationError",
        }
    }

    /// Return the Rust path of the runtime storage this builtin is.
    pub fn carrier_path(&self) -> &'static str {
        match self {
            Self::ValidationError => RuntimeCarrier::ValidationError.path(),
        }
    }

    /// Recognize this builtin's own Rust carrier, which a Rust import names by path; it is the builtin itself.
    pub fn from_carrier_path(path: &str) -> Option<Self> {
        let path = path.trim().trim_start_matches("::");
        (path == Self::ValidationError.carrier_path()).then_some(Self::ValidationError)
    }

    /// Recognize the complete root builtin identity; source declarations and aliases with different origins refuse.
    pub fn from_identity(identity: &crate::CanonicalSymbolId) -> Option<Self> {
        (identity.namespace == crate::SymbolNamespace::OrdinaryLexical
            && identity.origin == crate::SymbolOrigin::Builtin
            && identity.kind == crate::SemanticSourceTargetKind::Builtin
            && identity.scope_discriminant.is_none()
            && identity.declaration_span == crate::HirSourceSpan::new(0, 0)
            && identity.declaration_name == Self::ValidationError.binding_name())
        .then_some(Self::ValidationError)
    }
}

/// Construct a parameterized type for Incan callers whose legacy emitter cannot construct Rust struct-style variants.
/// This interop boundary is removable when dev.8 retires legacy emission; it preserves the supplied checked arguments.
pub fn generic(base: String, args: Vec<IncanType>) -> IncanType {
    IncanType::Generic { base, args }
}

/// Construct the checked native array type for the legacy bootstrap, whose emitter cannot construct Rust
/// struct-style variants (#2256). This bridge preserves the supplied element and evaluated count and retires with
/// dev.7.
pub fn native_array_type(element: IncanType, length: u64) -> IncanType {
    IncanType::NativeArray {
        element: Box::new(element),
        length,
    }
}

/// Construct a function type for Incan callers whose legacy emitter cannot construct Rust struct-style variants.
/// This interop boundary is removable when dev.8 retires legacy emission; it preserves the supplied checked parameters
/// and result type.
pub fn function_type(params: Vec<IncanCallableParam>, return_type: IncanType) -> IncanType {
    IncanType::Function {
        params,
        return_type: Box::new(return_type),
    }
}

/// Substitute structural type variables with their checked arguments. Returns the first variable the supplied
/// binders cannot close.
pub fn substitute_type_parameters<'a>(
    ty: &'a IncanType,
    names: &[String],
    arguments: &[IncanType],
) -> Result<IncanType, &'a str> {
    let close = |inner: &'a IncanType| substitute_type_parameters(inner, names, arguments);
    match ty {
        IncanType::TypeVar(name) => names
            .iter()
            .position(|candidate| candidate == name)
            .and_then(|index| arguments.get(index))
            .cloned()
            .ok_or(name.as_str()),
        IncanType::Ref(inner) => Ok(IncanType::Ref(Box::new(close(inner)?))),
        IncanType::RefMut(inner) => Ok(IncanType::RefMut(Box::new(close(inner)?))),
        IncanType::TypeToken(inner) => Ok(IncanType::TypeToken(Box::new(close(inner)?))),
        IncanType::NativeArray { element, length } => Ok(native_array_type(close(element)?, *length)),
        IncanType::Generic { base, args } => {
            Ok(generic(base.clone(), args.iter().map(close).collect::<Result<_, _>>()?))
        }
        IncanType::Tuple(elements) => Ok(IncanType::Tuple(elements.iter().map(close).collect::<Result<_, _>>()?)),
        IncanType::Function { params, return_type } => {
            let mut closed = Vec::with_capacity(params.len());
            for parameter in params {
                let ty = close(&parameter.ty)?;
                let mut parameter = parameter.clone();
                parameter.ty = ty;
                closed.push(parameter);
            }
            Ok(function_type(closed, close(return_type)?))
        }
        _ => Ok(ty.clone()),
    }
}

impl IncanType {
    /// Visit the named leaves and generic heads of a checked storage type without allocating a type roster.
    pub fn visit_nominal_names(&self, visit: &mut impl FnMut(&str)) {
        match self {
            Self::Named(name) => visit(name),
            Self::Generic { base, args } => {
                visit(base);
                for argument in args {
                    argument.visit_nominal_names(visit);
                }
            }
            Self::Tuple(items) => {
                for item in items {
                    item.visit_nominal_names(visit);
                }
            }
            Self::Function { params, return_type } => {
                for parameter in params {
                    parameter.ty.visit_nominal_names(visit);
                }
                return_type.visit_nominal_names(visit);
            }
            Self::TypeToken(inner)
            | Self::Ref(inner)
            | Self::RefMut(inner)
            | Self::NativeArray { element: inner, .. }
            | Self::NativePointer { pointee: inner, .. } => inner.visit_nominal_names(visit),
            _ => {}
        }
    }

    /// Whether this type still contains a written receiver-dependent leaf.
    pub fn contains_self_type(&self) -> bool {
        match self {
            Self::SelfType => true,
            Self::Generic { args, .. } | Self::Tuple(args) => args.iter().any(Self::contains_self_type),
            Self::Function { params, return_type } => {
                return_type.contains_self_type() || params.iter().any(|parameter| parameter.ty.contains_self_type())
            }
            Self::Ref(inner)
            | Self::RefMut(inner)
            | Self::TypeToken(inner)
            | Self::NativeArray { element: inner, .. }
            | Self::NativePointer { pointee: inner, .. } => inner.contains_self_type(),
            _ => false,
        }
    }

    /// Close written `Self` leaves against a checked receiver without changing explicitly named types.
    /// Return whether the type contained a receiver-dependent leaf.
    pub fn bind_self_type(&mut self, receiver: &Self) -> bool {
        match self {
            Self::SelfType => {
                *self = receiver.clone();
                true
            }
            Self::Generic { args, .. } | Self::Tuple(args) => args
                .iter_mut()
                .fold(false, |bound, argument| argument.bind_self_type(receiver) | bound),
            Self::Function { params, return_type } => params
                .iter_mut()
                .fold(return_type.bind_self_type(receiver), |bound, parameter| {
                    parameter.ty.bind_self_type(receiver) | bound
                }),
            Self::Ref(inner)
            | Self::RefMut(inner)
            | Self::TypeToken(inner)
            | Self::NativeArray { element: inner, .. }
            | Self::NativePointer { pointee: inner, .. } => inner.bind_self_type(receiver),
            _ => false,
        }
    }

    /// Return unstable ABI v0 metadata scaffolding for this type.
    ///
    /// The result is intentionally conservative. It records identity, ownership/drop policy, representation category,
    /// and explicit slots for future target/runtime facts without promising a stable public ABI.
    pub fn abi_v0_facts(&self) -> AbiV0TypeFacts {
        AbiV0TypeFacts {
            identity: AbiV0TypeIdentity {
                canonical: self.to_string(),
            },
            ownership: self.abi_v0_ownership(),
            runtime_requirements: Vec::new(),
            representation: self.abi_v0_representation(),
            reserved: AbiV0ReservedFacts::default(),
        }
    }

    /// Infer the conservative ownership category used by ABI v0 facts.
    fn abi_v0_ownership(&self) -> AbiV0Ownership {
        match self {
            Self::Primitive(IncanPrimitiveType::Int | IncanPrimitiveType::Float | IncanPrimitiveType::Numeric(_))
            | Self::Primitive(IncanPrimitiveType::Bool | IncanPrimitiveType::Unit)
            | Self::Decimal { .. }
            | Self::NativePointer { .. }
            | Self::NativeCChar
            | Self::TypeToken(_) => AbiV0Ownership::CopyOrTrivial,
            Self::Ref(_) => AbiV0Ownership::Borrowed,
            Self::RefMut(_) => AbiV0Ownership::MutBorrowed,
            Self::Never | Self::TypeVar(_) | Self::SelfType | Self::Infer | Self::Unknown | Self::Unsupported(_) => {
                AbiV0Ownership::Unknown
            }
            Self::Trait(_) => AbiV0Ownership::Unknown,
            _ => AbiV0Ownership::Owned,
        }
    }

    /// Infer the broad runtime representation category used by ABI v0 facts.
    fn abi_v0_representation(&self) -> AbiV0Representation {
        match self {
            Self::Primitive(_) => AbiV0Representation::BuiltinValue,
            Self::Named(_) => AbiV0Representation::SourceNominal,
            Self::Trait(_) => AbiV0Representation::Unknown,
            Self::Decimal { .. } => AbiV0Representation::BuiltinValue,
            Self::Generic { .. } => AbiV0Representation::GenericInstance,
            Self::Function { .. } => AbiV0Representation::FunctionValue,
            Self::TypeToken(_) => AbiV0Representation::TypeToken,
            Self::Tuple(_) => AbiV0Representation::Tuple,
            Self::TypeVar(_) => AbiV0Representation::TypeParameter,
            Self::SelfType => AbiV0Representation::SelfType,
            Self::Ref(_) | Self::RefMut(_) => AbiV0Representation::Borrow,
            Self::RustInteropPath(_)
            | Self::NativeBuiltin(_)
            | Self::NativeArray { .. }
            | Self::NativeTraitObject { .. }
            | Self::NativePointer { .. }
            | Self::NativeCChar => AbiV0Representation::RustInterop,
            Self::Never | Self::Infer | Self::Unknown | Self::Unsupported(_) => AbiV0Representation::Unknown,
        }
    }

    /// The builtin collection type `id` applied to `args`, spelled with the collection's canonical name.
    pub fn builtin_collection(id: CollectionTypeId, args: Vec<IncanType>) -> IncanType {
        Self::Generic {
            base: collections::as_str(id).to_string(),
            args,
        }
    }

    /// The builtin collection this type instantiates, with its checked type arguments.
    ///
    /// The collection is read through the language's one collection vocabulary, so every accepted spelling of a
    /// builtin (`Result` and `result`) names the same collection. Callers consult this rather than comparing the
    /// written base name.
    pub fn collection(&self) -> Option<(CollectionTypeId, &[IncanType])> {
        match self {
            Self::Generic { base, args } => collections::from_str(base).map(|id| (id, args.as_slice())),
            _ => None,
        }
    }

    /// The type arguments of this type when it instantiates the expected builtin collection.
    pub fn collection_arguments(&self, expected: CollectionTypeId) -> Option<&[IncanType]> {
        self.collection()
            .and_then(|(id, args)| (id == expected).then_some(args))
    }

    /// The member types of an anonymous union (`int | str`), read through the language's one union name.
    pub fn union_members(&self) -> Option<&[IncanType]> {
        match self {
            Self::Generic { base, args } if base == UNION_TYPE_NAME => Some(args.as_slice()),
            _ => None,
        }
    }

    /// Whether this is an anonymous union (`int | str`), for callers that need only the answer.
    pub fn is_union(&self) -> bool {
        self.union_members().is_some()
    }

    /// Whether MIR lowering gives an inferred shared input of this checked type a shared executable form: a named
    /// model, class, enum or native nominal, an instantiated one such as `Bin[int]`, and an instantiated native item
    /// such as `Mutex[int]`, borrow as a nominal reference. Text, collections, tuples, Option and Result use references
    /// to their native carriers.
    ///
    /// The frontend borrows an input of a callable nothing outside its module can name only at these types, because
    /// lowering materializes that input's owned uses through these forms. Every other type keeps its by-value input
    /// there: advancing a generator consumes its state, and open carriers have no settled owned-use materialization.
    pub fn has_shared_executable_form(&self) -> bool {
        match self {
            Self::Named(_) => true,
            Self::Tuple(_) => true,
            Self::Generic { base, .. }
                if base.starts_with(crate::body_ir::NOMINAL_CARRIER_KEY_PREFIX)
                    || crate::body_ir::rust_item_identity(base).is_some() =>
            {
                true
            }
            Self::Primitive(primitive) => matches!(primitive, IncanPrimitiveType::Str | IncanPrimitiveType::Bytes),
            _ => matches!(
                self.collection(),
                Some((
                    CollectionTypeId::List
                        | CollectionTypeId::Dict
                        | CollectionTypeId::Set
                        | CollectionTypeId::Option
                        | CollectionTypeId::Result,
                    _
                ))
            ),
        }
    }

    /// Whether an instance lends a value whose declared type is a plain type parameter that this type closes: a type
    /// with a shared executable form that is not Copy. A Copy scalar is cheaper by value, and callable storage, an
    /// iterator, a reference and a frozen carrier have no shared form of their own.
    ///
    /// The frontend settles a call into a generic callable by this rule, and lowering closes the callable's instance by
    /// it, so both agree on the arguments the call lends.
    pub fn lends_as_type_argument(&self) -> bool {
        self.has_shared_executable_form() && !self.abi_v0_facts().ownership.is_trivially_copy()
    }

    /// Whether a local can be lent a value of this type that something else keeps, such as a loop item or a payload: a
    /// type an instance lends ([`Self::lends_as_type_argument`]) that isn't a Rust item. A Rust item can change behind
    /// a shared reference while the local is still read, so such a local keeps its own copy.
    pub fn lends_in_place(&self) -> bool {
        self.lends_as_type_argument()
            && !matches!(self, Self::Named(path) | Self::Generic { base: path, .. }
                if crate::body_ir::rust_item_identity(path).is_some())
    }

    /// Whether a static literal may be stored in this primitive carrier, alone or as a collection element. Body IR's
    /// static initializers and their validation both read this rule.
    pub fn static_literal_carrier(&self) -> bool {
        matches!(
            self,
            Self::Primitive(
                IncanPrimitiveType::Int
                    | IncanPrimitiveType::Float
                    | IncanPrimitiveType::Bool
                    | IncanPrimitiveType::Str
            )
        )
    }

    /// Whether a static literal may be a hash key or set member of this carrier: floating point lacks the Eq and Hash
    /// that hashed collections require.
    pub fn hashed_static_literal_carrier(&self) -> bool {
        self.static_literal_carrier() && !matches!(self, Self::Primitive(IncanPrimitiveType::Float))
    }
}

impl fmt::Display for IncanType {
    /// Render the retained names and structural native facts, preserving exact array lengths.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_with_names(f, None)
    }
}

impl IncanType {
    /// Borrow the type for presentation with the caller's spelling of retained nominal names.
    pub fn display_with_nominal_names<'a>(&'a self, names: &'a impl Fn(&'a str) -> &'a str) -> impl fmt::Display + 'a {
        fmt::from_fn(move |f| self.fmt_with_names(f, Some(names)))
    }

    /// Apply the chosen nominal spelling through nested types without cloning the checked shape.
    fn fmt_with_names<'a>(
        &'a self,
        f: &mut fmt::Formatter<'_>,
        names: Option<&dyn Fn(&'a str) -> &'a str>,
    ) -> fmt::Result {
        let nested = |ty: &'a Self| fmt::from_fn(move |f| ty.fmt_with_names(f, names));
        let nominal = |name| names.map_or(name, |spell| spell(name));
        match self {
            Self::Never => write!(f, "!"),
            Self::Primitive(primitive) => write!(f, "{primitive}"),
            Self::Named(name) => f.write_str(nominal(name)),
            Self::TypeVar(name) => f.write_str(name),
            Self::Trait(identity) => write!(f, "{}", identity.declaration_name),
            Self::Generic { base, args } => {
                write!(f, "{}[", nominal(base))?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", nested(arg))?;
                }
                write!(f, "]")
            }
            Self::Decimal { precision, scale } => write!(f, "decimal[{precision}, {scale}]"),
            Self::Function { params, return_type } => {
                write!(f, "(")?;
                for (i, param) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    param.fmt_with_names(f, names)?;
                }
                write!(f, ") -> {}", nested(return_type))
            }
            Self::TypeToken(inner) => write!(f, "Type[{}]", nested(inner)),
            Self::NativeArray { element, length } => write!(f, "[{}; {length}]", nested(element)),
            Self::Tuple(items) => {
                write!(f, "(")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", nested(item))?;
                }
                write!(f, ")")
            }
            Self::SelfType => write!(f, "Self"),
            Self::Ref(inner) => write!(f, "&{}", nested(inner)),
            Self::RefMut(inner) => write!(f, "&mut {}", nested(inner)),
            Self::RustInteropPath(path) => {
                f.write_str("rust::")?;
                match names {
                    Some(spell) => write_rust_type_with_nominal_names(f, path, spell),
                    None => f.write_str(path),
                }
            }
            Self::NativeTraitObject { path, send, sync } => write!(
                f,
                "dyn {path}{}{}",
                if *send { " + Send" } else { "" },
                if *sync { " + Sync" } else { "" }
            ),
            Self::NativeBuiltin(builtin) => write!(f, "runtime::{}", builtin.binding_name()),
            Self::NativePointer { mutable, pointee } => write!(
                f,
                "native {} pointer[{}]",
                if *mutable { "mutable" } else { "const" },
                nested(pointee)
            ),
            Self::NativeCChar => write!(f, "c.c_char"),
            Self::Unsupported(description) => write!(f, "unsupported[{description}]"),
            Self::Infer => write!(f, "_"),
            Self::Unknown => write!(f, "?"),
        }
    }
}

/// Display an opaque Rust type with the caller's spelling for whole Incan carrier identifiers.
/// Ordinary Rust identifiers and punctuation stay as written, even when a lexical Incan alias uses the same name.
pub fn write_rust_type_with_nominal_names<'a>(
    f: &mut fmt::Formatter<'_>,
    path: &'a str,
    names: &(impl Fn(&'a str) -> &'a str + ?Sized),
) -> fmt::Result {
    let prefix = crate::body_ir::NOMINAL_CARRIER_KEY_PREFIX;
    if !path.contains(prefix) {
        return f.write_str(path);
    }
    let spell = |name: &'a str| if name.starts_with(prefix) { names(name) } else { name };
    let mut start = 0;
    for (index, ch) in path.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' || !ch.is_ascii() {
            continue;
        }
        if start != index {
            f.write_str(spell(&path[start..index]))?;
        }
        write!(f, "{ch}")?;
        start = index + ch.len_utf8();
    }
    if start != path.len() {
        f.write_str(spell(&path[start..]))?;
    }
    Ok(())
}

/// Primitive and primitive-like Incan types with compiler-owned semantics.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum IncanPrimitiveType {
    Int,
    Float,
    Numeric(NumericTypeId),
    Bool,
    Str,
    Bytes,
    FrozenStr,
    FrozenBytes,
    Unit,
}

impl fmt::Display for IncanPrimitiveType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int => write!(f, "int"),
            Self::Float => write!(f, "float"),
            Self::Numeric(id) => write!(f, "{}", numerics::as_str(*id)),
            Self::Bool => write!(f, "bool"),
            Self::Str => write!(f, "str"),
            Self::Bytes => write!(f, "bytes"),
            Self::FrozenStr => write!(f, "FrozenStr"),
            Self::FrozenBytes => write!(f, "FrozenBytes"),
            Self::Unit => write!(f, "Unit"),
        }
    }
}

/// Source input access, independent of binding mutability and the native collection ABI. Missing named metadata
/// means ordinary inference only; positional executable records require their matching schema version.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum IncanInputAccess {
    /// Preserve the existing unannotated parameter convention and its checked inference.
    #[default]
    Inferred,
    /// Shared access without ownership transfer or permission to write.
    Shared,
    /// Exclusive access; the separate mutable binding flag governs writes.
    Exclusive,
    /// Ownership transfer, or a checked Copy value; never an implicit repair clone.
    Owned,
    /// Shared access inferred from the complete checked body and published for every caller.
    ///
    /// Unlike [`Self::Shared`], this is not an explicit source obligation and therefore requires no explicit-input
    /// body profile. Its distinct wire value preserves the authored difference between plain `T` and `Borrowed[T]`.
    InferredShared,
}

impl IncanInputAccess {
    /// Whether source access remains inferred rather than explicitly annotated.
    pub const fn is_inferred(&self) -> bool {
        matches!(self, Self::Inferred | Self::InferredShared)
    }

    /// Whether the checked callable receives shared access without ownership transfer.
    pub const fn is_shared(&self) -> bool {
        matches!(self, Self::Shared | Self::InferredShared)
    }

    /// Render an explicit contract for diagnostics; this spelling is not used to recognize its identity.
    pub const fn source_form(self) -> Option<&'static str> {
        match self {
            Self::Inferred => None,
            Self::Shared => Some("Borrowed"),
            Self::Exclusive => Some("BorrowedMut"),
            Self::Owned => Some("Owned"),
            Self::InferredShared => None,
        }
    }
}

/// Callable parameter metadata preserved in semantic function types.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct IncanCallableParam {
    pub name: Option<String>,
    pub ty: IncanType,
    pub kind: IncanCallableParamKind,
    pub has_default: bool,
    /// Whether this local partial parameter is defaulted from its closure's construction-time capture.
    ///
    /// A caller may override this parameter by name. Positional invocation instead skips it and fills the remaining
    /// residual parameters in declaration order. Ordinary callable parameters always set this to `false`.
    pub is_partial_preset: bool,
    /// Whether the parameter is declared `mut`: a non-`Copy` argument is then borrowed mutably and the caller sees the
    /// callee's writes (RFC 129).
    ///
    /// It is part of the function type, as the checker's own function compatibility requires matching `mut` markers:
    /// a function with a `mut` parameter and one without pass arguments differently. Metadata written before this
    /// field existed decodes it as `false`.
    #[serde(default)]
    pub is_mut: bool,
    /// A checked native collection parameter consumes its outer value even when its carrier is an inline builtin
    /// collection. This passing fact is separate from the source callable's `mut` marker and preserves nested loans.
    #[serde(default)]
    pub native_owned: bool,
    /// Checked explicit input access; ordinary legacy metadata grants no explicit borrowing or transfer.
    #[serde(default)]
    pub input_access: IncanInputAccess,
}

impl fmt::Display for IncanCallableParam {
    /// Render the retained type name together with the parameter's source shape.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_with_names(f, None)
    }
}

impl IncanCallableParam {
    /// Preserve the source parameter shape while spelling nested types like the enclosing callable.
    fn fmt_with_names<'a>(
        &'a self,
        f: &mut fmt::Formatter<'_>,
        names: Option<&dyn Fn(&'a str) -> &'a str>,
    ) -> fmt::Result {
        if self.is_mut {
            write!(f, "mut ")?;
        }
        match self.kind {
            IncanCallableParamKind::Normal => {}
            IncanCallableParamKind::RestPositional => write!(f, "*")?,
            IncanCallableParamKind::RestKeyword => write!(f, "**")?,
        }
        let ty = fmt::from_fn(|f| self.ty.fmt_with_names(f, names));
        match self.input_access.source_form() {
            Some(mode) => write!(f, "{mode}[{ty}]"),
            None => write!(f, "{ty}"),
        }
    }
}

/// Source-level parameter shape for semantic callable types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum IncanCallableParamKind {
    Normal,
    RestPositional,
    RestKeyword,
}

/// Unstable ABI v0 metadata for one semantic type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbiV0TypeFacts {
    pub identity: AbiV0TypeIdentity,
    pub ownership: AbiV0Ownership,
    pub runtime_requirements: Vec<AbiV0RuntimeRequirement>,
    pub representation: AbiV0Representation,
    pub reserved: AbiV0ReservedFacts,
}

/// ABI v0 type identity. This is not a stable public ABI symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbiV0TypeIdentity {
    pub canonical: String,
}

/// Conservative ownership/drop policy hook for ABI v0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AbiV0Ownership {
    CopyOrTrivial,
    Owned,
    Borrowed,
    MutBorrowed,
    Unknown,
}

impl AbiV0Ownership {
    /// Return whether this category is a trivial bitwise copy.
    ///
    /// Body IR v0 uses this to decide whether a place-read gets an
    /// [`OwnershipFact::Copy`](crate::body_ir::OwnershipFact::Copy) decision outright, or needs a move/clone/borrow
    /// refinement based on last-use analysis. Borrowed/MutBorrowed and Unknown are never trivially copy: a borrow
    /// still needs its own explicit reference decision, and an unknown ownership category must not be silently
    /// treated as copyable.
    pub const fn is_trivially_copy(self) -> bool {
        matches!(self, Self::CopyOrTrivial)
    }
}

/// Runtime service hooks that a type may require.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AbiV0RuntimeRequirement {
    RuntimeHelper(String),
    HostedStd,
    Allocator,
    PanicStrategy,
    /// An async task runtime, required by a body containing `await` or `race for` (#1164).
    ///
    /// A consumer reads the requirement off the body it applies to.
    AsyncRuntime,
}

/// ABI representation category known to the compiler today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AbiV0Representation {
    BuiltinValue,
    SourceNominal,
    GenericInstance,
    FunctionValue,
    TypeToken,
    Tuple,
    TypeParameter,
    SelfType,
    Borrow,
    RustInterop,
    Unknown,
}

/// Reserved ABI v0 slots for target/runtime facts that are not implemented yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbiV0ReservedFacts {
    pub layout: Option<String>,
    pub repr: Option<String>,
    pub alignment: Option<String>,
    pub no_std_availability: Option<String>,
    pub panic_strategy: Option<String>,
    pub allocator: Option<String>,
    pub target_profile: Option<String>,
    pub runtime_layer: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{
        AbiV0Ownership, AbiV0Representation, AbiV0ReservedFacts, IncanCallableParam, IncanCallableParamKind,
        IncanInputAccess, IncanPrimitiveType, IncanType,
    };

    #[test]
    fn semantic_types_render_canonical_incan_spelling() {
        let ty = IncanType::Function {
            params: vec![
                IncanCallableParam {
                    name: Some("item".to_string()),
                    ty: IncanType::Generic {
                        base: "List".to_string(),
                        args: vec![IncanType::Primitive(IncanPrimitiveType::Int)],
                    },
                    kind: IncanCallableParamKind::Normal,
                    has_default: false,
                    is_partial_preset: false,
                    is_mut: false,
                    native_owned: false,
                    input_access: IncanInputAccess::Inferred,
                },
                IncanCallableParam {
                    name: Some("rest".to_string()),
                    ty: IncanType::Primitive(IncanPrimitiveType::Str),
                    kind: IncanCallableParamKind::RestPositional,
                    has_default: false,
                    is_partial_preset: false,
                    is_mut: false,
                    native_owned: false,
                    input_access: IncanInputAccess::Inferred,
                },
            ],
            return_type: Box::new(IncanType::Tuple(vec![
                IncanType::Primitive(IncanPrimitiveType::Bool),
                IncanType::RustInteropPath("std::path::PathBuf".to_string()),
            ])),
        };

        assert_eq!(ty.to_string(), "(List[int], *str) -> (bool, rust::std::path::PathBuf)");
    }

    #[test]
    fn semantic_never_type_is_internal_and_representation_free() {
        let facts = IncanType::Never.abi_v0_facts();

        assert_eq!(facts.identity.canonical, "!");
        assert_eq!(facts.ownership, AbiV0Ownership::Unknown);
        assert_eq!(facts.representation, AbiV0Representation::Unknown);
    }

    #[test]
    fn abi_v0_facts_mark_known_and_reserved_slots() {
        let borrowed = IncanType::Ref(Box::new(IncanType::Primitive(IncanPrimitiveType::Str))).abi_v0_facts();
        let interop = IncanType::RustInteropPath("rubato::Fft".to_string()).abi_v0_facts();

        assert_eq!(borrowed.ownership, AbiV0Ownership::Borrowed);
        assert_eq!(borrowed.representation, AbiV0Representation::Borrow);
        assert_eq!(interop.identity.canonical, "rust::rubato::Fft");
        assert_eq!(interop.representation, AbiV0Representation::RustInterop);
        assert_eq!(interop.reserved, AbiV0ReservedFacts::default());
    }

    /// Text, collections, tuples and nominals, an instantiated one included, are lent as a type argument. A Copy scalar
    /// is not, nor is a type without a shared form: a generator, a reference and an open parameter.
    #[test]
    fn a_type_argument_is_lent_only_in_a_shared_form() {
        let int = || IncanType::Primitive(IncanPrimitiveType::Int);
        let applied = |base: &str| super::generic(base.to_string(), vec![int()]);
        let model = format!("{}model_3_617070_3_42696e", crate::body_ir::NOMINAL_CARRIER_KEY_PREFIX);
        for lent in [
            IncanType::Primitive(IncanPrimitiveType::Str),
            IncanType::Primitive(IncanPrimitiveType::Bytes),
            applied("List"),
            super::generic("Dict".to_string(), vec![int(), int()]),
            applied("Set"),
            applied("Option"),
            IncanType::Tuple(vec![int(), int()]),
            IncanType::Named("Held".to_string()),
            applied(&model),
        ] {
            assert!(
                lent.has_shared_executable_form() && lent.lends_as_type_argument(),
                "{lent}"
            );
        }
        for kept in [
            int(),
            applied("Generator"),
            IncanType::Ref(Box::new(applied("List"))),
            IncanType::TypeVar("T".to_string()),
        ] {
            assert!(!kept.lends_as_type_argument(), "{kept}");
        }
    }
}

#[cfg(test)]
mod rust_tuple_arity_tests {
    use super::rust_tuple_arity;

    #[test]
    fn multi_element_and_nested_generic_spellings_keep_their_arity() {
        assert_eq!(rust_tuple_arity("(A, B)"), Some(2));
        assert_eq!(rust_tuple_arity("(A, B,)"), Some(2));
        assert_eq!(rust_tuple_arity("(String,incan_std_data::json::JsonValue)"), Some(2));
        // A generic's own commas sit at depth one and must not inflate the count.
        assert_eq!(rust_tuple_arity("(String, HashMap<K, V>)"), Some(2));
        assert_eq!(rust_tuple_arity("(HashMap<K, V>, Vec<(A, B)>)"), Some(2));
    }

    /// Rows of (name, the arguments of `rust_tuple_arity`, its expected result).
    const TUPLE_ARITY_CASES: &[(&str, &str, Option<usize>)] = &[
        // Parentheses alone do not make a tuple (#1132).
        //
        // Reading `(String)` as a one-element tuple would let a one-name destructure lower to `.0` on a `String`,
        // recreating the raw-Rust failure through a narrower spelling than the `int` case the issue started from.
        ("a_parenthesized_type_is_not_a_one_element_tuple 1", "(String)", None),
        (
            "a_parenthesized_type_is_not_a_one_element_tuple 2",
            "(std::vec::Vec<u8>)",
            None,
        ),
        ("a_parenthesized_type_is_not_a_one_element_tuple 3", "( String )", None),
        (
            "a_trailing_comma_marks_a_genuine_one_element_tuple 1",
            "(String,)",
            Some(1),
        ),
        (
            "a_trailing_comma_marks_a_genuine_one_element_tuple 2",
            "(String, )",
            Some(1),
        ),
        (
            "unit_is_a_zero_element_tuple_and_opaque_paths_stay_unverifiable 1",
            "()",
            Some(0),
        ),
        (
            "unit_is_a_zero_element_tuple_and_opaque_paths_stay_unverifiable 2",
            "String",
            None,
        ),
        (
            "unit_is_a_zero_element_tuple_and_opaque_paths_stay_unverifiable 3",
            "std::collections::HashMap<K, V>",
            None,
        ),
        (
            "unit_is_a_zero_element_tuple_and_opaque_paths_stay_unverifiable 4",
            "rust::(A, B)",
            Some(2),
        ),
    ];

    #[test]
    fn tuple_arity_cases() {
        let failures: Vec<String> = TUPLE_ARITY_CASES
            .iter()
            .filter_map(|(name, a0, expected)| {
                let result = rust_tuple_arity(*a0);
                (result != *expected).then(|| format!("{name}: got {result:?}, expected {expected:?}"))
            })
            .collect();
        assert!(
            failures.is_empty(),
            "{} row(s) failed:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}
