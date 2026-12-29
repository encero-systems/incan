//! Native crate, callable, nominal, export, and entry declarations shared by lowering and the plan codec.

use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use incan_semantics_core::wire_digest::WireDigest;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::body::{BasicBlock, Callee, FieldMetadata, Local, Parameter};
use crate::body_uses::{NativeBodyUse, NativeBodyUseIndex};
use crate::record_types::CheckedType;
use crate::types::{PlanType, SourceSpan, TupleElement};

/// Reserved whole-layout lifetime for the runtime's compiler-proven, local erased generator ABI (#2426).
/// This native lifetime never grants a source value permission to escape its retained reader.
pub const STATIC_SIGNATURE_LIFETIME: &str = "'static";

/// The name prefix of a generator expression's lifted step; its environment constructor adds `_new`.
pub const GENERATOR_STEP_PREFIX: &str = "__incan_generator_step_";

/// The runtime boundary that reads a lent list in place through the address of its elements (#2426).
pub const LENT_LIST_PATH: &str = "incan_std_primitives::iter::lent_list";

/// Canonical definitions of the retained-source borrowed-item boundaries. Lowering may call these only after its
/// local-reader ownership proof refuses or copies an item that would outlive the cursor. Public reexports resolve
/// to these same definitions; owned-item helpers intentionally require no unsafe admission.
pub const RETAINED_SOURCE_LOAN_PATHS: &[&str] = &[
    "incan_native_runtime::static_generators::static_list_items",
    "incan_native_runtime::static_generators::static_dict_items",
    "incan_native_runtime::static_generators::static_set_items",
    "incan_native_runtime::static_generators::static_slice_items",
    "incan_native_runtime::static_generators::static_values_items",
    "incan_native_runtime::static_generators::static_enumerate_items",
    "incan_native_runtime::static_generators::static_zip_items",
    "incan_native_runtime::static_generators::static_sorted_items",
];

/// A literal an attribute macro receives as a Rust literal; a list keeps its elements in written order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AttributeValue {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    List(Vec<AttributeValue>),
}

/// One attribute argument; an empty name marks a positional one.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributeArgument {
    pub name: String,
    pub value: AttributeValue,
}

/// One exported attribute macro applied to a declaration: its canonical Rust path and written arguments.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeAttribute {
    pub path: String,
    pub arguments: Vec<AttributeArgument>,
}

/// One source type parameter's occurrence in a concrete signature, preserving its nested native loans.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct GenericLoan {
    pub slot: i64,
    pub path: Vec<i64>,
    pub parameter: i64,
    pub ty: PlanType,
}

/// One native binder and its checked trait predicates in Rust parameter order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenParameter {
    /// Name used in the Rust declaration and its diagnostics.
    pub name: String,
    /// Trait paths from the checked bound's native identity.
    pub bounds: Vec<OpenBound>,
}

/// One checked native trait predicate on a type binder or a source trait's Self.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenBound {
    /// The actual native trait destination, independent of the source name used in the bound.
    pub path: String,
    /// The trait's checked type arguments in declaration order.
    pub arguments: Vec<GenericLayoutType>,
}

impl OpenBound {
    /// Name a trait without explicit type arguments.
    pub fn plain(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            arguments: Vec::new(),
        }
    }
}

/// One inherent method on a producer-owned generic layout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenOwner {
    /// Exact native declaration name in this library.
    pub item: String,
    /// Inherent method name exposed to the Rust host.
    pub method: String,
    /// Number of leading native binders owned by the enclosing impl.
    pub binders: usize,
    /// Receiver presence. Associated functions have no receiver slot.
    pub receiver: bool,
    /// Checked public visibility. Private methods are emitted only when another open item reaches them.
    pub public: bool,
    /// Authored defaults shown on the projected native method, empty when all slots are required.
    #[serde(default)]
    pub default_docs: Vec<String>,
    /// The method that Rust callers call instead of this body, when the body borrows an input that they give away.
    #[serde(default)]
    pub forwarder: Option<OpenForwarder>,
}

/// The public method of a private open body: it takes some inputs by value and lends them to the body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenForwarder {
    /// Inherent method name exposed to the Rust host.
    pub method: String,
    /// Position of each input that the method takes by value and the body borrows.
    pub owned: Vec<usize>,
}

/// A declaration and its body, with locals zero through parameter count reserved.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Function {
    pub name: String,
    pub parameters: Vec<Parameter>,
    pub return_type: PlanType,
    pub locals: Vec<Local>,
    pub blocks: Vec<BasicBlock>,
    pub span: SourceSpan,
    /// A coroutine's constructor is native; its executable body still comes entirely from this plan.
    pub is_async: bool,
    /// Only the explicit boxing constructor retains native MIR for this callee.
    pub future_callee: Option<Callee>,
    /// Attribute macros rustc expands on the declaration; the macro's output replaces it.
    pub attributes: Vec<NativeAttribute>,
    /// Reference preorder for each parameter and the result; equal nonempty names retain one source generic loan.
    /// Empty names keep ordinary elision, including the independent outer borrow of a mutable collection.
    /// A sole [`STATIC_SIGNATURE_LIFETIME`] binds every native loan in that slot to the erased generator ABI.
    pub signature_lifetimes: Vec<Vec<String>>,
    /// Type-parameter provenance retains hidden native lifetime arguments independently of explicit references.
    pub generic_loans: Vec<GenericLoan>,
    /// Parameter slot whose loan is retained inside an owned native result; -1 means no retained result source.
    pub retained_result_source: i64,
    /// Present only on the defining Loaf's open native items.
    pub open_parameters: Vec<OpenParameter>,
    /// The enclosing generic nominal, when this frame is an inherent method.
    pub open_owner: Option<OpenOwner>,
}

impl Serialize for Function {
    /// Write the existing ordered function wire record.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Function::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Function {
    /// Share this function's paths within its decode, reusing an enclosing Plan scope when present.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::span_file::with_decoded_span_files(|| Function::deserialize(deserializer))
    }
}

impl Function {
    /// A synchronous function with no attributes, lifetimes, loans or retained result source.
    pub fn new(
        name: String,
        parameters: Vec<Parameter>,
        return_type: PlanType,
        locals: Vec<Local>,
        blocks: Vec<BasicBlock>,
        span: SourceSpan,
    ) -> Self {
        Self {
            name,
            parameters,
            return_type,
            locals,
            blocks,
            span,
            is_async: false,
            future_callee: None,
            attributes: Vec::new(),
            signature_lifetimes: Vec::new(),
            generic_loans: Vec::new(),
            retained_result_source: -1,
            open_parameters: Vec::new(),
            open_owner: None,
        }
    }
}

/// An ordered Plan slot that can retain a finalized function from a previous request.
// E2-finalized-plan-slot-interop: the authored PlacedRecord result cannot lend a finalized native Function.
#[derive(Clone)]
pub struct FunctionSlot {
    function: Arc<PositionedFunction>,
    placement_independent: bool,
}

/// One shared native function allocation with a fingerprint of its exact positioned wire bytes.
#[derive(Clone)]
pub struct PositionedFunction {
    body: Function,
    digest: OnceLock<Result<[u8; 32], String>>,
    uses: OnceLock<NativeBodyUseIndex>,
}

impl Deref for PositionedFunction {
    type Target = Function;

    /// Lend the immutable positioned function to its native body consumer.
    fn deref(&self) -> &Function {
        &self.body
    }
}

impl PositionedFunction {
    /// Lend the effects indexed during placement. A wire product builds its process-local index on first use.
    pub fn native_uses(&self) -> impl Iterator<Item = NativeBodyUse<'_>> {
        self.uses
            .get_or_init(|| NativeBodyUseIndex::for_body(&self.body))
            .uses(&self.body)
    }
}

impl FunctionSlot {
    /// Share the immutable function with a downstream reader that has no use for its mutable placement slot.
    pub fn share_body(&self) -> Arc<PositionedFunction> {
        Arc::clone(&self.function)
    }

    /// Authenticate this placement once while all requests share this immutable function allocation.
    pub fn positioned_digest(&self) -> Result<&[u8; 32], &str> {
        self.function
            .digest
            .get_or_init(|| {
                postcard::to_io(&self.function.body, WireDigest::new(std::io::sink()))
                    .map(|writer| writer.finish().1)
                    .map_err(|error| error.to_string())
            })
            .as_ref()
            .map_err(String::as_str)
    }

    /// Lend only the declaration effects indexed under this exact placement. An independently restored wire
    /// product establishes the same process-local index once, because it carries no in-memory placement facts.
    pub fn native_uses(&self) -> impl Iterator<Item = NativeBodyUse<'_>> {
        self.function.native_uses()
    }

    /// Attach the declaration index computed while folding this immutable native product.
    pub(crate) fn attach_native_uses(&self, uses: NativeBodyUseIndex) {
        let _ = self.function.uses.set(uses);
    }

    /// Mark a checked function whose product has no enum positions to change during the carrier fold.
    pub(crate) fn keep_placement(&mut self) {
        self.placement_independent = true;
    }

    /// Whether the checked product can keep its current body during the carrier fold.
    pub fn keeps_placement(&self) -> bool {
        self.placement_independent
    }

    /// Give back executable storage while keeping the signature and source span available to later queries.
    pub fn release_executable(&mut self) {
        if let Some(positioned) = Arc::get_mut(&mut self.function) {
            positioned.body.locals = Vec::new();
            positioned.body.blocks = Vec::new();
            positioned.digest = OnceLock::new();
            positioned.uses = OnceLock::new();
            return;
        }
        let source = &self.function.body;
        *self = Self::from(Function {
            name: source.name.clone(),
            parameters: source.parameters.clone(),
            return_type: source.return_type.clone(),
            locals: Vec::new(),
            blocks: Vec::new(),
            span: source.span.clone(),
            is_async: source.is_async,
            future_callee: source.future_callee.clone(),
            attributes: source.attributes.clone(),
            signature_lifetimes: source.signature_lifetimes.clone(),
            generic_loans: source.generic_loans.clone(),
            retained_result_source: source.retained_result_source,
            open_parameters: source.open_parameters.clone(),
            open_owner: source.open_owner.clone(),
        });
    }

    /// Change this request's function without changing a previously retained value.
    pub fn make_mut(&mut self) -> &mut Function {
        self.placement_independent = false;
        let function = Arc::make_mut(&mut self.function);
        drop(function.digest.take());
        drop(function.uses.take());
        &mut function.body
    }
}

impl From<Function> for FunctionSlot {
    fn from(function: Function) -> Self {
        Self {
            function: Arc::new(PositionedFunction {
                body: function,
                digest: OnceLock::new(),
                uses: OnceLock::new(),
            }),
            placement_independent: false,
        }
    }
}

impl Deref for FunctionSlot {
    type Target = Function;

    fn deref(&self) -> &Function {
        &self.function.body
    }
}

impl PartialEq for FunctionSlot {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.function, &other.function) || self.function.body == other.function.body
    }
}

impl fmt::Debug for FunctionSlot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.function.body.fmt(formatter)
    }
}

impl Serialize for FunctionSlot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.function.body.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FunctionSlot {
    /// Decode the same function bytes as an ordinary slot with no in-process placement evidence.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Function::deserialize(deserializer).map(Self::from)
    }
}

/// A native crate with scalar functions, plain nominal layouts and normal enums; external functions are admitted by
/// canonical path.
///
/// External declarations give validation a signature and explicit type arguments before rustc runs. The adapter
/// verifies those signatures against the loaded dependency metadata.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(remote = "Self")]
pub struct Plan {
    pub enums: Vec<EnumDeclaration>,
    pub models: Vec<ModelDeclaration>,
    pub functions: Vec<FunctionSlot>,
    pub externals: Vec<ExternalFunction>,
    pub span: SourceSpan,
    /// Computed static storage the adapter declares, each initialized by its planned initializer function.
    pub statics: Vec<StaticCell>,
    /// A library plan's public names, each re-exported at the crate root; an executable plan has none.
    pub exports: Vec<PlanExport>,
    /// Collected test entry functions; the adapter registers these with rustc's native test harness.
    pub tests: Vec<String>,
    /// A governed runtime's checked zip result owns each consumer-local carrier; absent entries use the linked ABI.
    pub zip_carriers: Vec<ZipCarrier>,
    /// Canonically lowered program entries; rustc applies Termination to the one selected for this process.
    pub programs: Vec<String>,
    /// A library publishes each generic ADT once; concrete layouts alias its instantiations.
    pub generic_models: Vec<GenericModelDeclaration>,
    pub generic_enums: Vec<GenericEnumDeclaration>,
    /// Source-owned Rust trait declarations needed by this Loaf's open native items.
    pub open_traits: Vec<OpenTrait>,
}

impl<'de> Deserialize<'de> for Plan {
    /// Give the transported Plan one path allocation per source file for all of its native spans.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::span_file::with_decoded_span_files(|| Plan::deserialize(deserializer))
    }
}

/// The native wire order is shared by the owned Plan and a report that lends separately held body products.
#[derive(Serialize)]
#[serde(rename = "Plan")]
struct PlanSerialization<'a, Bodies: ?Sized> {
    enums: &'a [EnumDeclaration],
    models: &'a [ModelDeclaration],
    functions: &'a Bodies,
    externals: &'a [ExternalFunction],
    span: &'a SourceSpan,
    statics: &'a [StaticCell],
    exports: &'a [PlanExport],
    tests: &'a [String],
    zip_carriers: &'a [ZipCarrier],
    programs: &'a [String],
    generic_models: &'a [GenericModelDeclaration],
    generic_enums: &'a [GenericEnumDeclaration],
    open_traits: &'a [OpenTrait],
}

impl Serialize for Plan {
    /// Write the canonical wire order from one owned plan.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.serializable_with_functions(&self.functions).serialize(serializer)
    }
}

impl Plan {
    /// Lend the plan tables and an independently owned body sequence in the existing wire order.
    pub fn serializable_with_functions<'a>(&'a self, functions: &'a (impl Serialize + ?Sized)) -> impl Serialize + 'a {
        PlanSerialization {
            enums: &self.enums,
            models: &self.models,
            functions,
            externals: &self.externals,
            span: &self.span,
            statics: &self.statics,
            exports: &self.exports,
            tests: &self.tests,
            zip_carriers: &self.zip_carriers,
            programs: &self.programs,
            generic_models: &self.generic_models,
            generic_enums: &self.generic_enums,
            open_traits: &self.open_traits,
        }
    }

    /// A plan with no statics, exports, tests, zip carriers, programs or generic templates.
    pub fn new(
        enums: Vec<EnumDeclaration>,
        models: Vec<ModelDeclaration>,
        functions: Vec<Function>,
        externals: Vec<ExternalFunction>,
        span: SourceSpan,
    ) -> Self {
        Self {
            enums,
            models,
            functions: functions.into_iter().map(FunctionSlot::from).collect(),
            externals,
            span,
            statics: Vec::new(),
            exports: Vec::new(),
            tests: Vec::new(),
            zip_carriers: Vec::new(),
            programs: Vec::new(),
            generic_models: Vec::new(),
            generic_enums: Vec::new(),
            open_traits: Vec::new(),
        }
    }
}

/// A generic ADT field's checked type; function-pointer signatures retain inputs followed by one result entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum GenericLayoutType {
    Parameter(String),
    Concrete(PlanType),
    Applied(String, Vec<GenericLayoutType>),
    Tuple(Vec<GenericLayoutType>),
    /// Declaration-order native inputs followed by the result; never an empty signature.
    FunctionPointer(Vec<GenericLayoutType>),
    /// One shared callable input whose referent still contains the provider's layout binders.
    SharedReference(Box<GenericLayoutType>),
    /// The standard owning callable view with open layout binders and its checked receiver access.
    CallableView(Vec<GenericLayoutType>, bool),
}

impl GenericLayoutType {
    /// Detect when stored payloads impose a derive predicate. References and callable signatures lend or describe
    /// the named type without requiring its implementation of the storage derive.
    pub fn stores_parameter(&self, parameter: &str) -> bool {
        match self {
            Self::Parameter(name) => name == parameter,
            Self::Applied(_, arguments) | Self::Tuple(arguments) => {
                arguments.iter().any(|argument| argument.stores_parameter(parameter))
            }
            Self::Concrete(_) | Self::FunctionPointer(_) | Self::CallableView(..) | Self::SharedReference(_) => false,
        }
    }
}

/// One checked source trait in the Loaf that declares it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenTrait {
    /// The canonical native definition name.
    pub name: String,
    /// Ordered trait binders after Rust's implicit Self.
    pub parameters: Vec<String>,
    /// Native identities of the checked direct supertraits.
    pub supertraits: Vec<OpenBound>,
    /// Checked associated functions and methods in declaration order.
    pub methods: Vec<OpenTraitMethod>,
    /// Checked storage requirements represented as Rust reference accessors.
    pub fields: Vec<OpenTraitField>,
    /// Concrete implementations authorized by the checker's adoption or primitive adapter.
    pub implementations: Vec<OpenTraitImplementation>,
}

/// One checked field requirement of a source trait.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenTraitField {
    /// The authored name of the required field.
    pub name: String,
    /// The checked stored type after binding the declaring trait's parameters.
    pub ty: GenericLayoutType,
}

impl OpenTraitField {
    /// Name the trait slot that lends the authenticated adopter storage with the requested access.
    pub fn accessor(name: &str, mutable: bool) -> String {
        let mode = if mutable { "write" } else { "read" };
        format!("__incan_field_{mode}_{name}")
    }
}

/// A checked associated callable. A default invokes the same native body as an open Incan frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenTraitMethod {
    /// The Rust-visible member spelling of the checked slot.
    pub name: String,
    /// Whether the implicit Rust receiver borrows the owner mutably. None is an associated function.
    pub receiver: Option<bool>,
    /// Checked ordinary input ABI, in order after the optional receiver.
    pub inputs: Vec<GenericLayoutType>,
    /// The checked result type, possibly using the trait's Self or declared arguments.
    pub output: GenericLayoutType,
    /// Defining native function for a checked default body.
    pub default_body: Option<String>,
}

/// The native ABI of one checked concrete adopter and the bodies that fill its explicitly implemented slots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenTraitImplementation {
    /// Defining native layout of the adopter, or its checked primitive type.
    pub owner: GenericLayoutType,
    /// Explicit arguments of this trait adoption, apart from Self.
    pub arguments: Vec<GenericLayoutType>,
    /// Slot spelling and checked defining executable body, in trait declaration order.
    pub methods: Vec<(String, String)>,
    /// Native stored field names selected by conformance, in requirement declaration order.
    pub fields: Vec<String>,
}

/// One source field in a generic ADT, in declaration order and with its checked visibility.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct GenericLayoutField {
    pub name: String,
    pub ty: GenericLayoutType,
    pub public: bool,
}

/// A provider-owned generic ADT whose parameters, fields, and derive authority come from its checked declaration.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct GenericModelDeclaration {
    pub name: String,
    pub source_name: String,
    pub parameters: Vec<String>,
    pub fields: Vec<GenericLayoutField>,
    pub derives: Vec<String>,
    pub span: SourceSpan,
}

/// One authored variant with generic payload types in declaration order.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct GenericEnumVariant {
    pub name: String,
    pub fields: Vec<GenericLayoutType>,
}

/// One provider-owned generic enum template; closed plans alias it with exact type arguments.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct GenericEnumDeclaration {
    pub name: String,
    pub parameters: Vec<String>,
    pub variants: Vec<GenericEnumVariant>,
    pub derives: Vec<String>,
    pub span: SourceSpan,
}

/// Associate a builtin zip's checked element layouts with the published runtime result's closed source carrier.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ZipCarrier {
    pub left: TupleElement,
    pub right: TupleElement,
    pub target: PlanType,
}

/// One public name a library plan publishes, emitted as `pub use <path> as <name>;` at the crate root.
///
/// `path` is either a planned item of this crate (`crate::<item>`) or a Rust item the library re-exports (`::<path>`).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanExport {
    pub name: String,
    pub path: String,
    /// The checked publication binding, used before the adapter consumes the resolved crate-relative path.
    /// Authored placement is never part of the serialized native export.
    #[serde(skip)]
    pub declaration: Option<incan_semantics_core::CanonicalSymbolId>,
}

/// One computed module static's native storage: a lazily initialized cell holding a value of `ty`.
///
/// The adapter declares the cell and its load, store and force accessors; `initializer` names the planned function with
/// no parameters that computes the first value, run at most once, when the cell is first forced or read.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct StaticCell {
    pub slot: i64,
    pub ty: PlanType,
    pub initializer: String,
    pub span: SourceSpan,
    /// Only the first computed cell of a module owns its initialization completion flag.
    pub module_completion: bool,
}

/// Spell a native operation attached to the unit's storage slot. Only producer-local plans use slot names.
pub fn static_accessor_name(slot: i64, operation: &str) -> String {
    format!("__incan_static_{operation}_{slot}")
}

/// Name a whole-loop guard accessor from an existing stable initializer or published shared-access identity.
pub fn static_loan_accessor(owner: &str) -> String {
    format!("{owner}__read_guard")
}

/// Checked source poll and item carrier authorizing an ordinary native SDK iterator implementation.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct IteratorMethods {
    pub item: PlanType,
    pub next: String,
}

/// Complete standard default selection and the source poll body authorizing one concrete native implementation.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct FallibleIteratorMethods {
    pub item: PlanType,
    pub error: PlanType,
    pub next: String,
}

/// A Rust trait method filled by a planned source method; rustc checks the implementation's signature.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeTraitMethod {
    pub name: String,
    pub function: String,
}

/// A class's request to implement a concrete Rust trait; rustc proves the implementation, not this record.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeTraitAdoption {
    pub path: String,
    pub methods: Vec<NativeTraitMethod>,
}

/// Checked field layout and implicit derives for one concrete source nominal layout.
///
/// A newtype has exactly one field named `0`, emitted as a tuple slot. Validated newtypes keep this slot private.
/// Named model fields retain their declared names and visibility.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelDeclaration {
    pub name: String,
    pub public: bool,
    pub fields: Vec<Parameter>,
    pub field_public: Vec<bool>,
    pub derives: Vec<String>,
    pub span: SourceSpan,
    /// Source-owned closed generic carriers retain one native lifetime parameter for each reference in their field
    /// layout. Zero keeps the ordinary owned-layout declaration.
    pub view_lifetime_count: i64,
    /// A specialized carrier keeps its source name for derived Debug and declaration metadata.
    pub source_name: String,
    /// A stdlib layout names the compiled SDK crate item that owns its storage; the plan never declares it. With no
    /// fields the layout is opaque: its values move and drop, but no field is read or written.
    pub library_item: String,
    /// A closed SDK alias keeps the checked arguments of its declaring model's type parameters.
    pub library_type_arguments: Vec<PlanType>,
    /// Per field, the name a serde form uses where a checked alias renames it; an empty entry keeps the field name,
    /// and no entries means no field is renamed.
    pub field_serde_names: Vec<String>,
    /// A checked Deserialize forwards std String ingress to this exact planned root; empty keeps ordinary derives.
    pub checked_deserialize: String,
    /// None grants no generated hook; an empty list is an authorized empty metadata surface.
    pub reflection_metadata: Option<Vec<FieldMetadata>>,
    /// The checked primitive declaration owns generated field records. Equal-spelled user records do not gain this
    /// role.
    pub field_metadata_carrier: bool,
    /// Exact source comparison symbols: equality alone, or equality followed by lt/le/gt/ge. Empty grants no bridge.
    pub comparison_methods: Vec<String>,
    /// A source adoption grants native authority only after every standard slot and the poll ABI are checked.
    pub fallible_iterator: Option<FallibleIteratorMethods>,
    /// Ordinary native Iterator needs only the selected poll; its sum default remains SDK-owned.
    pub iterator: Option<IteratorMethods>,
    /// A checked standard callable member and its ordered input and output carriers. Empty grants no bridge.
    pub callable_method: String,
    pub callable_signature: Vec<PlanType>,
    /// The selected source SDK TryFrom[str] identity authenticates this planned Incan conversion root. Empty paired
    /// fields grant no conversion, independently of serde's native Rust TryFrom contract.
    pub string_conversion_root: String,
    pub string_conversion_trait: String,
    /// Rust traits a source class implements with its own methods; empty implements none.
    pub native_trait_adoptions: Vec<NativeTraitAdoption>,
    /// Native field slots the plan cannot carry. Each keeps a unit placeholder type that never authorizes a read, a
    /// write or a construction of the layout.
    pub unavailable_native_fields: Vec<i64>,
}

impl ModelDeclaration {
    /// A model layout with every optional native authority absent.
    pub fn new(
        name: String,
        public: bool,
        fields: Vec<Parameter>,
        field_public: Vec<bool>,
        derives: Vec<String>,
        span: SourceSpan,
    ) -> Self {
        Self {
            name,
            public,
            fields,
            field_public,
            derives,
            span,
            view_lifetime_count: 0,
            source_name: String::new(),
            library_item: String::new(),
            library_type_arguments: Vec::new(),
            field_serde_names: Vec::new(),
            checked_deserialize: String::new(),
            reflection_metadata: None,
            field_metadata_carrier: false,
            comparison_methods: Vec::new(),
            fallible_iterator: None,
            iterator: None,
            callable_method: String::new(),
            callable_signature: Vec::new(),
            string_conversion_root: String::new(),
            string_conversion_trait: String::new(),
            native_trait_adoptions: Vec::new(),
            unavailable_native_fields: Vec::new(),
        }
    }
}

/// Producer-declared roles of native type arguments whose callable storage carries a loan.
/// Unlisted arguments are direct, call-scoped callbacks. Container slots name payloads of the
/// operation's checked storage; a returned view names the input whose existing loan it retains.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExternalLoanContract {
    /// Type-argument positions stored in a collection, never inferred from a native path or trait bound.
    pub container_payloads: Vec<i64>,
    /// Input supplying a returned view; absence requires an independently owned result.
    pub result_source: Option<i64>,
}

/// The signature of a canonical dependency function used by this plan.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalFunction {
    /// Checked payload roles and returned-view dependency, preserved through products and verification reuse.
    pub loan_contract: ExternalLoanContract,
    pub path: String,
    pub type_arguments: Vec<PlanType>,
    pub parameters: Vec<PlanType>,
    pub return_type: PlanType,
    pub span: SourceSpan,
}

impl ExternalFunction {
    /// Lend only the contract that this instantiation needs: producer roles are significant when a selected
    /// callable carries an erased loan. Ordinary scalar and nominal instantiations share their unchanged ABI.
    pub fn callable_loan_contract(&self) -> Option<&ExternalLoanContract> {
        self.type_arguments
            .iter()
            .any(crate::callable_contains_loan)
            .then_some(&self.loan_contract)
    }
}

/// Compare a retained carrier's exact checked type without reconstructing identity from diagnostic text.
pub fn semantic_type_matches(declaration: &EnumDeclaration, ty: &CheckedType) -> bool {
    declaration.semantic_key.as_ref() == Some(ty)
}

/// Which standard enum a retained layout instantiates. `Option` lays out `None` then `Some`, and `Result` lays out
/// `Ok` then `Err`; any other enum is `Declared`, with its variants in source declaration order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Carrier {
    Declared,
    Option,
    Result,
}

/// Checked normal enum layout; variant indices follow source declaration order.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumDeclaration {
    pub name: String,
    pub public: bool,
    pub variants: Vec<EnumVariant>,
    pub derives: Vec<String>,
    pub span: SourceSpan,
    /// Source-owned enum payloads retain one native lifetime parameter for each reference in source variant order.
    /// Zero keeps the ordinary owned-layout declaration.
    pub view_lifetime_count: i64,
    /// Standard carriers use their concrete type arguments from the variant fields.
    pub carrier: Carrier,
    /// The exact checked carrier witness is used for identity; `source_type` remains diagnostic presentation only.
    pub semantic_key: Option<CheckedType>,
    pub source_type: String,
    /// A union's Debug prints the member it holds, as legacy's hand-written impl does; it is never derived.
    pub member_debug: bool,
    /// A stdlib enum names the compiled SDK crate item that owns it; the plan never declares it.
    pub library_item: String,
    /// Closed SDK alias arguments retained from the checked enum instance, in declaration order.
    pub library_type_arguments: Vec<PlanType>,
    /// A value enum's backing ("str" or "int") and its raw values in variant order, which its serde form writes and
    /// reads as legacy's hand-written impls do; empty for any other enum.
    pub raw_kind: String,
    pub raw_values: Vec<String>,
    /// Checked source equality and ordering bodies; the adapter validates their exact enum input ABI before bridging.
    pub comparison_methods: Vec<String>,
    /// Exact callable object aliases for environment-holding union variants, in their physical order.
    pub closure_items: Vec<String>,
}

impl EnumDeclaration {
    /// A declared enum layout with every optional native authority absent.
    pub fn new(name: String, public: bool, variants: Vec<EnumVariant>, derives: Vec<String>, span: SourceSpan) -> Self {
        Self {
            name,
            public,
            variants,
            derives,
            span,
            view_lifetime_count: 0,
            carrier: Carrier::Declared,
            semantic_key: None,
            source_type: String::new(),
            member_debug: false,
            library_item: String::new(),
            library_type_arguments: Vec::new(),
            raw_kind: String::new(),
            raw_values: Vec::new(),
            comparison_methods: Vec::new(),
            closure_items: Vec::new(),
        }
    }
}

/// One unit or positional payload variant; its field types are checker facts.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumVariant {
    pub name: String,
    pub fields: Vec<PlanType>,
}

crate::structural_debug!(AttributeArgument, "AttributeArgument", name, value);
crate::structural_debug!(NativeAttribute, "NativeAttribute", path, arguments);
crate::structural_debug!(GenericLoan, "GenericLoan", slot, path, parameter, ty);
crate::structural_debug!(
    Function,
    "Function",
    name,
    parameters,
    return_type,
    locals,
    blocks,
    span,
    is_async,
    future_callee,
    attributes,
    signature_lifetimes,
    generic_loans,
    retained_result_source,
    open_parameters,
    open_owner,
);
crate::structural_debug!(
    Plan,
    "Plan",
    enums,
    models,
    functions,
    externals,
    span,
    statics,
    exports,
    tests,
    zip_carriers,
    programs,
    generic_models,
    generic_enums,
    open_traits,
);
crate::structural_debug!(GenericLayoutField, "GenericLayoutField", name, ty, public);
crate::structural_debug!(
    GenericModelDeclaration,
    "GenericModelDeclaration",
    name,
    source_name,
    parameters,
    fields,
    derives,
    span,
);
crate::structural_debug!(GenericEnumVariant, "GenericEnumVariant", name, fields);
crate::structural_debug!(
    GenericEnumDeclaration,
    "GenericEnumDeclaration",
    name,
    parameters,
    variants,
    derives,
    span
);
crate::structural_debug!(ZipCarrier, "ZipCarrier", left, right, target);
crate::structural_debug!(PlanExport, "PlanExport", name, path);
crate::structural_debug!(StaticCell, "StaticCell", slot, ty, initializer, span, module_completion);
crate::structural_debug!(IteratorMethods, "IteratorMethods", item, next);
crate::structural_debug!(FallibleIteratorMethods, "FallibleIteratorMethods", item, error, next);
crate::structural_debug!(NativeTraitMethod, "NativeTraitMethod", name, function);
crate::structural_debug!(NativeTraitAdoption, "NativeTraitAdoption", path, methods);
crate::structural_debug!(
    ModelDeclaration,
    "ModelDeclaration",
    name,
    public,
    fields,
    field_public,
    derives,
    span,
    view_lifetime_count,
    source_name,
    library_item,
    library_type_arguments,
    field_serde_names,
    checked_deserialize,
    reflection_metadata,
    field_metadata_carrier,
    comparison_methods,
    fallible_iterator,
    iterator,
    callable_method,
    callable_signature,
    string_conversion_root,
    string_conversion_trait,
    native_trait_adoptions,
    unavailable_native_fields,
);
crate::structural_debug!(
    ExternalFunction,
    "ExternalFunction",
    path,
    type_arguments,
    parameters,
    return_type,
    span
);
crate::structural_debug!(
    EnumDeclaration,
    "EnumDeclaration",
    name,
    public,
    variants,
    derives,
    span,
    view_lifetime_count,
    carrier,
    semantic_key,
    source_type,
    member_debug,
    library_item,
    library_type_arguments,
    raw_kind,
    raw_values,
    comparison_methods,
    closure_items,
);
crate::structural_debug!(EnumVariant, "EnumVariant", name, fields);
