//! Plan value types and source spans: scalars, sized numerics, list leaves, tuple elements and their projections.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::Arc;

use incan_semantics_core::native_positions::{NativePositionMap, SourceCoordinate};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::record_types::CanonicalSymbolId;
use crate::span_file::SpanFile;

/// Namespace reserved for checked Option and Result layouts scoped to one open callable.
pub const OPEN_CARRIER_PREFIX: &str = "__IncanCarrierOpen_";

/// One tuple element's layout: a scalar, owned or frozen text, an owned collection, or a model or enum carrier.
/// A Copy function pointer, exact scalar, nominal or slice reference, or nested tuple retains its full layout.
///
/// A list keeps its leaf and depth, a dictionary its key/value leaves, and a set its element leaf. An enum carrier (an
/// `Option`, a `Result` or a source enum) keeps its retained declaration index and name, and a nested tuple keeps its
/// own element layout, exactly as the matching [`PlanType`] does. A model retains its declaration identity, and a
/// function pointer retains its exact signature.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TupleElement {
    Int,
    Float,
    Numeric(SizedNumeric),
    Bool,
    Unit,
    String,
    List(ListLeaf, i64),
    Dict(ListLeaf, ListLeaf),
    Set(ListLeaf),
    Model(i64, String),
    Enum(i64, String),
    Tuple(Vec<TupleElement>),
    FunctionPointer(Vec<PlanType>),
    Reference(bool, Vec<PlanType>),
    ModelRef(i64, String),
    ModelMutRef(i64, String),
    SliceRef(Vec<PlanType>),
    SliceMutRef(Vec<PlanType>),
    FrozenStr,
    /// Exact native frozen storage remains Copy inside a tuple, including nested frozen collections.
    StaticText,
    StaticBytes,
    FrozenBytes,
    FrozenCollection(String, Vec<PlanType>),
    /// An owned, uninhabited field retains the checked type even in a tuple no expression can construct.
    Never,
    /// An owned, read-only callable view retains its exact invocation signature as a tuple field.
    Closure(Vec<PlanType>),
    /// An owned callable view invoked through exclusive access to its tuple field.
    ExclusiveClosure(Vec<PlanType>),
    /// An element whose type is bound by the open callable's native signature.
    Parameter(u32, String),
    /// A native nominal applied to the open callable's arguments.
    Applied(String, Vec<PlanType>),
}

/// One rare native type payload that would reserve space in every Plan type if held inline.
///
/// Copies keep the same immutable allocation, and writers serialize the payload in its original shape.
#[derive(PartialEq, Eq)]
pub struct SharedPlanValue<T>(Arc<T>);

/// One retained tuple element layout shared by a zip owner and its checked references.
pub type ZipElement = SharedPlanValue<TupleElement>;

impl<T> Clone for SharedPlanValue<T> {
    /// Share the payload without copying its layout or declaration identity.
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for SharedPlanValue<T> {
    /// Render exactly the original value in Plan diagnostics and native alias names.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.0.as_ref(), formatter)
    }
}

impl<T> From<T> for SharedPlanValue<T> {
    /// Move the selected payload into one allocation reused by its Plan carriers.
    fn from(value: T) -> Self {
        Self(Arc::new(value))
    }
}

impl<T> Deref for SharedPlanValue<T> {
    type Target = T;

    /// Read the checked payload without allocating storage for another carrier.
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> SharedPlanValue<T> {
    /// Reclaim an owned payload when its consumer needs to move it to a different representation.
    pub fn into_value(self) -> T {
        Arc::unwrap_or_clone(self.0)
    }
}

impl<T: Serialize> Serialize for SharedPlanValue<T> {
    /// Persist the original value without including the sharing handle.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for SharedPlanValue<T> {
    /// Restore the same value written by the previous inline representation.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self::from)
    }
}

/// One-based location retaining a shared file handle, so copying a span never copies its path text. The handle
/// serializes as its path, and decoding a plan restores one shared handle per file.
#[derive(Clone, PartialEq, Deserialize)]
pub struct SourceSpan {
    pub file: SpanFile,
    pub line: i64,
    pub column: i64,
}

thread_local! {
    static NATIVE_POSITIONS: RefCell<Option<Arc<BTreeMap<String, NativePositionMap>>>> = const { RefCell::new(None) };
}

/// Serialize the native position projection for a producer digest. Ordinary transported plan records keep their
/// authored positions so the adapter or an inspecting tool can choose its own coordinate presentation.
pub fn with_native_positions<T>(positions: &Arc<BTreeMap<String, NativePositionMap>>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<BTreeMap<String, NativePositionMap>>>);

    impl Drop for Restore {
        /// Restore the caller's encoding, including on an error path.
        fn drop(&mut self) {
            NATIVE_POSITIONS.with(|active| active.replace(self.0.take()));
        }
    }

    let _restore = Restore(NATIVE_POSITIONS.with(|active| active.replace(Some(Arc::clone(positions)))));
    work()
}

/// Project one authored coordinate of `file` as a producer digest's span serialization does. Outside a digest scope,
/// or for a file without a position map, the authored coordinate stands.
pub fn native_coordinate(file: &str, authored: SourceCoordinate) -> SourceCoordinate {
    NATIVE_POSITIONS.with(|active| {
        active
            .borrow()
            .as_ref()
            .and_then(|positions| positions.get(file))
            .map_or(authored, |positions| positions.native(authored))
    })
}

impl Serialize for SourceSpan {
    /// Preserve the transport shape while choosing the coordinates appropriate to this output.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let authored = SourceCoordinate {
            line: self.line,
            column: self.column,
        };
        let point = native_coordinate(self.file.as_str(), authored);
        let mut span = serializer.serialize_struct("SourceSpan", 3)?;
        span.serialize_field("file", &self.file)?;
        span.serialize_field("line", &point.line)?;
        span.serialize_field("column", &point.column)?;
        span.end()
    }
}

/// Scalar, flat tuple, Copy function pointer, and exact retained nominal/carrier leaves; hash keys still require
/// admitted Eq and Hash authority.
///
/// `List`, `Set` and `Dict` are owned collection values held by another collection, such as a dictionary's list values
/// or a list's dictionaries. A list of lists keeps one leaf with a greater depth, so `List` never leads a
/// [`PlanType::List`]. `FrozenStr` and `FrozenBytes` keep dependency-owned Copy wrappers; ordinary strings and bytes
/// own their read data. A variant cannot hold its own type directly, so `List` holds its element leaf as the only item
/// of a list, `Set` holds one element leaf, and `Dict` holds its key and value leaves, in that order, as the two items
/// of one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ListLeaf {
    Int,
    Float,
    Bool,
    Str,
    Tuple(Vec<TupleElement>),
    Model(i64, String),
    Enum(i64, String),
    U8,
    Unit,
    Decimal,
    FrozenStr,
    FrozenBytes,
    /// An immutable collection wrapper stored as one element of an ordinary owned collection.
    FrozenCollection(String, Vec<PlanType>),
    FunctionPointer(Vec<PlanType>),
    /// A zero-sized type token preserves its represented checked carrier when stored in a collection.
    TypeToken(Vec<PlanType>),
    List(Vec<ListLeaf>, i64),
    Dict(Vec<ListLeaf>),
    Set(Vec<ListLeaf>),
    /// Preserve the native pointer-width unsigned carrier in collection storage.
    USize,
    /// Exact-width numeric storage uses the same carrier table as scalar overflow results.
    Numeric(SizedNumeric),
    /// A local collection may hold an exact shared or exclusive reference without copying its referent.
    Reference(Vec<PlanType>),
    /// An uninhabited element type still gives an empty collection an exact layout.
    Never,
    /// An owned, read-only callable view stored as a collection element or dictionary value.
    Closure(Vec<PlanType>),
    /// An owned callable view invoked through exclusive access to its collection element.
    ExclusiveClosure(Vec<PlanType>),
    /// An element whose type is bound by the open callable's native signature.
    Parameter(u32, String),
    /// A native nominal applied to the open callable's arguments.
    Applied(String, Vec<PlanType>),
}

/// Exact sized carrier retained by an overflow pair.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SizedNumeric {
    I8,
    I16,
    I32,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
    ISize,
    USize,
}

/// Scalar and source nominal types plus the owned text, fixed arrays, and shared slices used by formatting.
///
/// `EnumTag` is rustc's native discriminant type and stays body-internal; `TagToInt` explicitly converts it to source
/// int. Sized numeric variants preserve their exact Rust carriers. `CheckedNumeric` stores its named sized carrier; its
/// value projection retains the carrier type. Tuple elements retain their ordered types and own any string elements.
/// Array lengths are exact nonnegative counts. `CheckedInt` and arrays are body temporaries; shared slice variants
/// already include their reference.
///
/// `StringRef` borrows an owned String, `StringMutRef` is the exclusive borrow a `mut str` parameter receives, and
/// `StrRef` is a string literal's shared str view. `ScalarRef` and `ScalarMutRef` borrow one sized scalar, checked
/// tuple, function pointer or shared reference with explicit shared or exclusive intent. `List` stores its leaf element
/// and a positive nesting depth; `ListRef` and `ListMutRef` borrow that same Vec representation. `ModelRef`,
/// `ModelMutRef`, `EnumMutRef` and `TupleMutRef` are the shared and exclusive nominal borrows a receiver, a `mut`
/// parameter or an in-place loop item holds. `FunctionPointer` retains its inputs followed by exactly one return
/// entry; `FunctionItem` keeps that signature and the proven source declaration's name. `Closure` owns a boxed
/// callable object holding its captures by value; `BorrowingClosure` holds shared references to its captures.
/// `CallableArguments` is the body-internal argument tuple of a closure call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlanType {
    Int,
    Float,
    I8,
    I16,
    I32,
    I128,
    ISize,
    USize,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
    Bool,
    Unit,
    CheckedNumeric(SizedNumeric),
    /// A checked diverging result has no value and gives its native call no normal continuation.
    Never,
    /// A source-free executor callback; ordinary source callable values stay outside this carrier.
    UnitFunction,
    EnumTag,
    CheckedInt,
    Tuple(Vec<TupleElement>),
    String,
    TupleRef(Vec<TupleElement>),
    TupleMutRef(Vec<TupleElement>),
    StringRef,
    /// Exactly one primitive, frozen scalar or sized shared reference; the shared borrow owns no storage.
    ScalarRef(Vec<PlanType>),
    ScalarMutRef(Vec<PlanType>),
    StringMutRef,
    Decimal,
    FrozenStr,
    FrozenBytes,
    /// Dependency-owned frozen collection and its exact static element types; dictionaries carry key then value.
    FrozenCollection(String, Vec<PlanType>),
    /// A shared view of the same baked storage; comparisons never consume or clone its elements.
    FrozenCollectionRef(String, Vec<PlanType>),
    /// The existing SDK's zero-sized marker with exactly one checked represented type.
    TypeToken(Vec<PlanType>),
    /// Exact static string storage, including generic arguments, distinct from a borrowed native `StrRef` view.
    StaticText,
    StaticBytes,
    /// Dependency-owned builtin validation storage; the reference borrows its message and optional code.
    ValidationError,
    ValidationErrorRef,
    StrRef,
    StringArray(i64),
    StrArray(i64),
    StringArrayRef(i64),
    StrArrayRef(i64),
    Enum(i64, String),
    EnumRef(i64, String),
    EnumMutRef(i64, String),
    Model(i64, String),
    ModelRef(i64, String),
    ModelMutRef(i64, String),
    StringSlice,
    StrSlice,
    /// A homogeneous list: its admitted leaf element and nesting depth.
    List(ListLeaf, i64),
    ListRef(ListLeaf, i64),
    ListMutRef(ListLeaf, i64),
    /// Concrete `Vec::IntoIter` owns the checked list's items; its mutable view polls without Clone.
    ListIntoIter(ListLeaf, i64),
    ListIntoIterMutRef(ListLeaf, i64),
    Set(ListLeaf),
    SetRef(ListLeaf),
    SetMutRef(ListLeaf),
    Dict(ListLeaf, ListLeaf),
    DictRef(ListLeaf, ListLeaf),
    DictMutRef(ListLeaf, ListLeaf),
    /// A source range value: four Copy scalar fields in declared range field order.
    RangeValue,
    /// Lazy zip over independent owned list snapshots; references retain poll authority.
    ZipIterator(ZipElement, ZipElement),
    ZipIteratorRef(ZipElement, ZipElement),
    ZipIteratorMutRef(ZipElement, ZipElement),
    /// Lazy runtime generators retain the admitted immediate element representation.
    Generator(ListLeaf, i64),
    GeneratorMutRef(ListLeaf, i64),
    GeneratorYield(ListLeaf, i64),
    GeneratorYieldRef(ListLeaf, i64),
    FunctionPointer(Vec<PlanType>),
    FunctionItem(String, Vec<PlanType>),
    Closure(Vec<PlanType>),
    /// A Rust callback environment retains exactly its checked Send and Sync obligations.
    NativeClosure(Vec<PlanType>, bool, bool),
    /// A checked nongeneric Rust trait principal and its retained Send/Sync bounds.
    NativeTraitObject(String, bool, bool),
    /// A one-argument SDK callable shares an immutable primitive-capture environment.
    SharedCallable(Vec<PlanType>),
    /// An owned FnOnce object whose invocation transfers its environment instead of borrowing it.
    ClosureOnce(Vec<PlanType>),
    ClosureRef(Vec<PlanType>),
    /// An owned callable object holding shared references to its borrowed captures; it is neither cloned nor returned.
    BorrowingClosure(Vec<PlanType>),
    BorrowingClosureRef(Vec<PlanType>),
    /// A reusable closure whose owned environment holds an exclusive capture loan.
    ExclusiveClosure(Vec<PlanType>),
    /// The temporary exclusive receiver for one call of an exclusive closure.
    ExclusiveClosureRef(Vec<PlanType>),
    CallableArguments(Vec<PlanType>),
    /// Exactly one output carrier; the owned pinned future executes only when polled.
    Future(Vec<PlanType>),
    /// Rust's unsized str is permitted as a native type argument; source text remains owned String.
    NativeStr,
    /// An unsized native slice has one exact element carrier; references retain their own shared/exclusive intent.
    NativeSlice(Vec<PlanType>),
    SliceRef(Vec<PlanType>),
    SliceMutRef(Vec<PlanType>),
    /// A native array preserves one element carrier and its checker-evaluated fixed length.
    NativeArray(Vec<PlanType>, i64),
    NativeArrayRef(Vec<PlanType>, i64),
    NativeArrayMutRef(Vec<PlanType>, i64),
    /// Exact target C character category, used by verified foreign pointer signatures.
    CChar,
    /// A compiler-managed raw pointer with exactly one pointee carrier; source arithmetic never creates one.
    RawPointer(bool, Vec<PlanType>),
    /// A class field that reaches its own class by value is stored on the heap: exactly one owned referent.
    Boxed(Vec<PlanType>),
    /// Canonical source-trait identity admitted only as a `TypeToken`'s represented type. Its existing position is
    /// retained so older serialized plan discriminants keep their values.
    Trait(SharedPlanValue<CanonicalSymbolId>),
    /// A body-local standard hash iterator lending one value or a key and value from its owner.
    HashedIterator(Vec<PlanType>),
    /// A temporary native FnMut environment owned by a call-only parameter.
    LendingClosure(Vec<PlanType>),
    /// One invocation loans the call-only parameter's callable receiver.
    LendingClosureRef(Vec<PlanType>),
    /// A native type binder, indexed in declaration order, with its source name for the Rust signature.
    Parameter(u32, String),
    /// Application of the defining Loaf's native generic nominal declaration.
    Applied(String, Vec<PlanType>),
    /// A call-scoped FnOnce object transfers owned captures while retaining its captures' shared lifetime.
    /// It cannot escape that lifetime and never acquires the owned ClosureOnce object's static bound.
    BorrowingClosureOnce(Vec<PlanType>),
    /// A native FnOnce box retains its checked Send and Sync obligations while consuming its environment.
    NativeClosureOnce(Vec<PlanType>, bool, bool),
}

impl PlanType {
    /// Determine whether this value must be named inside a Rust generic binder's scope.
    pub fn uses_open_parameter(&self) -> bool {
        match self {
            Self::Parameter(..) => true,
            Self::Enum(_, name) | Self::EnumRef(_, name) | Self::EnumMutRef(_, name) => {
                name.starts_with(OPEN_CARRIER_PREFIX)
            }
            Self::Applied(_, types)
            | Self::ScalarRef(types)
            | Self::ScalarMutRef(types)
            | Self::FrozenCollection(_, types)
            | Self::FrozenCollectionRef(_, types)
            | Self::TypeToken(types)
            | Self::FunctionPointer(types)
            | Self::FunctionItem(_, types)
            | Self::Closure(types)
            | Self::ClosureRef(types)
            | Self::ClosureOnce(types)
            | Self::BorrowingClosureOnce(types)
            | Self::NativeClosure(types, _, _)
            | Self::NativeClosureOnce(types, _, _)
            | Self::SharedCallable(types)
            | Self::BorrowingClosure(types)
            | Self::BorrowingClosureRef(types)
            | Self::ExclusiveClosure(types)
            | Self::ExclusiveClosureRef(types)
            | Self::LendingClosure(types)
            | Self::LendingClosureRef(types)
            | Self::CallableArguments(types)
            | Self::Future(types)
            | Self::NativeSlice(types)
            | Self::SliceRef(types)
            | Self::SliceMutRef(types)
            | Self::NativeArray(types, _)
            | Self::NativeArrayRef(types, _)
            | Self::NativeArrayMutRef(types, _)
            | Self::RawPointer(_, types)
            | Self::Boxed(types)
            | Self::HashedIterator(types) => types.iter().any(Self::uses_open_parameter),
            Self::List(element, _)
            | Self::ListRef(element, _)
            | Self::ListMutRef(element, _)
            | Self::ListIntoIter(element, _)
            | Self::ListIntoIterMutRef(element, _)
            | Self::Set(element)
            | Self::SetRef(element)
            | Self::SetMutRef(element)
            | Self::Generator(element, _)
            | Self::GeneratorMutRef(element, _)
            | Self::GeneratorYield(element, _)
            | Self::GeneratorYieldRef(element, _) => element.uses_open_parameter(),
            Self::Dict(key, value) | Self::DictRef(key, value) | Self::DictMutRef(key, value) => {
                key.uses_open_parameter() || value.uses_open_parameter()
            }
            Self::Tuple(elements) | Self::TupleRef(elements) | Self::TupleMutRef(elements) => {
                elements.iter().any(TupleElement::uses_open_parameter)
            }
            Self::ZipIterator(left, right)
            | Self::ZipIteratorRef(left, right)
            | Self::ZipIteratorMutRef(left, right) => left.uses_open_parameter() || right.uses_open_parameter(),
            _ => false,
        }
    }
}

impl ListLeaf {
    /// Follow open binders through an element without copying its stored nested layout.
    fn uses_open_parameter(&self) -> bool {
        match self {
            Self::Parameter(..) => true,
            Self::Enum(_, name) => name.starts_with(OPEN_CARRIER_PREFIX),
            Self::Applied(_, types)
            | Self::FrozenCollection(_, types)
            | Self::FunctionPointer(types)
            | Self::TypeToken(types)
            | Self::Reference(types)
            | Self::Closure(types)
            | Self::ExclusiveClosure(types) => types.iter().any(PlanType::uses_open_parameter),
            Self::List(elements, _) | Self::Dict(elements) | Self::Set(elements) => {
                elements.iter().any(Self::uses_open_parameter)
            }
            Self::Tuple(elements) => elements.iter().any(TupleElement::uses_open_parameter),
            _ => false,
        }
    }
}

impl TupleElement {
    /// Follow open binders through a tuple's checked component storage.
    fn uses_open_parameter(&self) -> bool {
        match self {
            Self::Parameter(..) => true,
            Self::Enum(_, name) => name.starts_with(OPEN_CARRIER_PREFIX),
            Self::Applied(_, types)
            | Self::FunctionPointer(types)
            | Self::Reference(_, types)
            | Self::SliceRef(types)
            | Self::SliceMutRef(types)
            | Self::FrozenCollection(_, types)
            | Self::Closure(types)
            | Self::ExclusiveClosure(types) => types.iter().any(PlanType::uses_open_parameter),
            Self::Tuple(elements) => elements.iter().any(Self::uses_open_parameter),
            Self::List(element, _) | Self::Set(element) => element.uses_open_parameter(),
            Self::Dict(key, value) => key.uses_open_parameter() || value.uses_open_parameter(),
            _ => false,
        }
    }
}

/// Recover one admitted leaf's exact representation for lowering and adapter consumers.
///
/// A nested collection leaf holds its element leaves as list items; a malformed leaf with a missing item becomes the
/// unit type rather than panicking.
pub fn list_leaf_type(leaf: &ListLeaf) -> PlanType {
    match leaf {
        ListLeaf::Int => PlanType::Int,
        ListLeaf::Parameter(index, name) => PlanType::Parameter(*index, name.clone()),
        ListLeaf::Applied(path, args) => PlanType::Applied(path.clone(), args.clone()),
        ListLeaf::Float => PlanType::Float,
        ListLeaf::Bool => PlanType::Bool,
        ListLeaf::Str => PlanType::String,
        ListLeaf::Tuple(elements) => PlanType::Tuple(elements.clone()),
        ListLeaf::Model(index, name) => PlanType::Model(*index, name.clone()),
        ListLeaf::Enum(index, name) => PlanType::Enum(*index, name.clone()),
        ListLeaf::U8 => PlanType::U8,
        ListLeaf::USize => PlanType::USize,
        ListLeaf::Numeric(kind) => sized_plan_type(kind),
        ListLeaf::Unit => PlanType::Unit,
        ListLeaf::Never => PlanType::Never,
        ListLeaf::Decimal => PlanType::Decimal,
        ListLeaf::FrozenStr => PlanType::FrozenStr,
        ListLeaf::FrozenBytes => PlanType::FrozenBytes,
        ListLeaf::FrozenCollection(name, elements) => PlanType::FrozenCollection(name.clone(), elements.clone()),
        ListLeaf::FunctionPointer(signature) => PlanType::FunctionPointer(signature.clone()),
        ListLeaf::Closure(signature) => PlanType::Closure(signature.clone()),
        ListLeaf::ExclusiveClosure(signature) => PlanType::ExclusiveClosure(signature.clone()),
        ListLeaf::TypeToken(represented) => PlanType::TypeToken(represented.clone()),
        ListLeaf::List(element, depth) => match element.first() {
            Some(first) => PlanType::List(first.clone(), *depth),
            None => PlanType::Unit,
        },
        ListLeaf::Dict(entry) => match (entry.first(), entry.get(1)) {
            (Some(key), Some(value)) => PlanType::Dict(key.clone(), value.clone()),
            _ => PlanType::Unit,
        },
        ListLeaf::Set(element) => match element.first() {
            Some(first) => PlanType::Set(first.clone()),
            None => PlanType::Unit,
        },
        ListLeaf::Reference(element) => match element.first() {
            Some(first) => first.clone(),
            None => PlanType::Unit,
        },
    }
}

/// Recover the exact scalar carrier shared by collection leaves and sized overflow pairs.
pub fn sized_plan_type(kind: &SizedNumeric) -> PlanType {
    match kind {
        SizedNumeric::I8 => PlanType::I8,
        SizedNumeric::I16 => PlanType::I16,
        SizedNumeric::I32 => PlanType::I32,
        SizedNumeric::I128 => PlanType::I128,
        SizedNumeric::U8 => PlanType::U8,
        SizedNumeric::U16 => PlanType::U16,
        SizedNumeric::U32 => PlanType::U32,
        SizedNumeric::U64 => PlanType::U64,
        SizedNumeric::U128 => PlanType::U128,
        SizedNumeric::F32 => PlanType::F32,
        SizedNumeric::F64 => PlanType::F64,
        SizedNumeric::ISize => PlanType::ISize,
        SizedNumeric::USize => PlanType::USize,
    }
}

/// Return `RangeValue`'s native field carriers in declared range field order: start, end, step, then inclusivity.
pub fn range_field_types() -> Vec<PlanType> {
    vec![PlanType::Int, PlanType::Int, PlanType::Int, PlanType::Bool]
}

/// Recover a tuple field's exact local type from the admitted layout.
pub fn tuple_element_type(element: &TupleElement) -> PlanType {
    match element {
        TupleElement::Parameter(index, name) => PlanType::Parameter(*index, name.clone()),
        TupleElement::Applied(path, args) => PlanType::Applied(path.clone(), args.clone()),
        TupleElement::Int => PlanType::Int,
        TupleElement::Float => PlanType::Float,
        TupleElement::Numeric(kind) => sized_plan_type(kind),
        TupleElement::Bool => PlanType::Bool,
        TupleElement::Unit => PlanType::Unit,
        TupleElement::Never => PlanType::Never,
        TupleElement::String => PlanType::String,
        TupleElement::List(leaf, depth) => PlanType::List(leaf.clone(), *depth),
        TupleElement::Dict(key, value) => PlanType::Dict(key.clone(), value.clone()),
        TupleElement::Set(leaf) => PlanType::Set(leaf.clone()),
        TupleElement::Model(owner, name) => PlanType::Model(*owner, name.clone()),
        TupleElement::Enum(owner, name) => PlanType::Enum(*owner, name.clone()),
        TupleElement::Tuple(elements) => PlanType::Tuple(elements.clone()),
        TupleElement::FunctionPointer(signature) => PlanType::FunctionPointer(signature.clone()),
        TupleElement::Closure(signature) => PlanType::Closure(signature.clone()),
        TupleElement::ExclusiveClosure(signature) => PlanType::ExclusiveClosure(signature.clone()),
        TupleElement::Reference(mutable, elements) => reference_type(*mutable, elements),
        TupleElement::ModelRef(index, name) => PlanType::ModelRef(*index, name.clone()),
        TupleElement::ModelMutRef(index, name) => PlanType::ModelMutRef(*index, name.clone()),
        TupleElement::SliceRef(elements) => PlanType::SliceRef(elements.clone()),
        TupleElement::SliceMutRef(elements) => PlanType::SliceMutRef(elements.clone()),
        TupleElement::FrozenStr => PlanType::FrozenStr,
        TupleElement::StaticText => PlanType::StaticText,
        TupleElement::StaticBytes => PlanType::StaticBytes,
        TupleElement::FrozenBytes => PlanType::FrozenBytes,
        TupleElement::FrozenCollection(name, elements) => PlanType::FrozenCollection(name.clone(), elements.clone()),
    }
}

/// The local type of a tuple element that borrows one referent, shared or exclusive.
///
/// A string and an enum have reference types of their own, and a native `str` is the string-view type; any other
/// referent is a scalar reference.
fn reference_type(mutable: bool, referent: &[PlanType]) -> PlanType {
    if let [only] = referent {
        match only {
            PlanType::String if mutable => return PlanType::StringMutRef,
            PlanType::String => return PlanType::StringRef,
            PlanType::Enum(owner, name) if mutable => return PlanType::EnumMutRef(*owner, name.clone()),
            PlanType::Enum(owner, name) => return PlanType::EnumRef(*owner, name.clone()),
            PlanType::List(leaf, depth) if mutable => return PlanType::ListMutRef(leaf.clone(), *depth),
            PlanType::List(leaf, depth) => return PlanType::ListRef(leaf.clone(), *depth),
            PlanType::Set(leaf) if mutable => return PlanType::SetMutRef(leaf.clone()),
            PlanType::Set(leaf) => return PlanType::SetRef(leaf.clone()),
            PlanType::Dict(key, value) if mutable => return PlanType::DictMutRef(key.clone(), value.clone()),
            PlanType::Dict(key, value) => return PlanType::DictRef(key.clone(), value.clone()),
            PlanType::Tuple(elements) if mutable => return PlanType::TupleMutRef(elements.clone()),
            PlanType::Tuple(elements) => return PlanType::TupleRef(elements.clone()),
            PlanType::FrozenCollection(name, elements) if !mutable => {
                return PlanType::FrozenCollectionRef(name.clone(), elements.clone());
            }
            _ => {}
        }
    }
    if mutable {
        return PlanType::ScalarMutRef(referent.to_vec());
    }
    if referent == [PlanType::NativeStr] {
        return PlanType::StrRef;
    }
    PlanType::ScalarRef(referent.to_vec())
}

/// Own the file text behind a shared handle that remains valid after the creating scope returns.
pub fn source_span(file: &str, line: i64, column: i64) -> SourceSpan {
    SourceSpan {
        file: SpanFile::new(file.to_owned()),
        line,
        column,
    }
}

crate::structural_debug!(SourceSpan, "SourceSpan", file, line, column);

/// Whether a callable carrier erases a loan to its environment or receiver at native instantiation.
/// Owned read-only closures have no erased capture loan; stored exclusive and lending carriers retain theirs.
pub fn callable_contains_loan(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::BorrowingClosure(_)
            | PlanType::BorrowingClosureOnce(_)
            | PlanType::BorrowingClosureRef(_)
            | PlanType::ClosureRef(_)
            | PlanType::ExclusiveClosure(_)
            | PlanType::ExclusiveClosureRef(_)
            | PlanType::LendingClosure(_)
            | PlanType::LendingClosureRef(_)
    )
}
