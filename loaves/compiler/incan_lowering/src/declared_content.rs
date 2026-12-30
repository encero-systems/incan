//! What a lowered frame takes from other declarations, recorded by the act of taking it.
//!
//! Lowering copies some content of a declaration into the frame that uses it: the default of an argument the call
//! omits, the raw values of an enum, the first value of a literal static. Such a frame is current only while that
//! content is. Each function here that lends such content also writes it into the frame's ledger, and the lowering
//! routines that place it accept only a [`Taken`] value, so a frame cannot hold content its product does not name.
//!
//! 1. [`ProgramContext::lowering_frame`] opens the ledger of one frame. The builders of its closures and helpers clone
//!    the program of the frame, and write into the same ledger. Without an open ledger, taking is refused.
//! 2. [`DeclaredContent::settle`] names each supplier independently of where its source lies, when the frame is done.
//!    Without a unique checked supplier, it keeps the actual takes in order and refuses product storage.
//! 3. A stored product carries those names with the digest of the content, and serves only while every digest holds.
//!    The frame's native input joins them, so rustc also compiles the frame again when, and only when, one changes.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard};

use incan_mir_plan_native::{SharedShape, decode_checked_layout, encode_checked_layout};
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParamDefault, DefaultComputation, LoafCallable, NominalDeclaration, StaticInitializer,
    ValidatedConstructor, ValueEnumDeclaration, ValueEnumVariantDeclaration,
};
use incan_semantics_core::semantic_digest::{
    default_computation_digest, frame_closing_digest, model_layout_witness, model_specialization_digest,
    semantic_digest,
};
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{CanonicalSymbolId, IncanType};

use crate::compiler_record_adapters::native_checked_type;
use crate::declared_content_records::{self, ContentRecord, ContentSupplierRecord};
use crate::default_storage::default_local_count;
use crate::defaults::{checked_computation, field_default_frame};
use crate::instance_products::checked_argument;
use crate::program_context::ProgramContext;
use crate::stored_members::selected_program_shape;

mod default_reads;
use default_reads::{DefaultCache, default_digest};
pub(crate) use default_reads::{DefaultRead, HeldDefaults};

/// Content of a declaration that its frame has recorded. Only this module makes one, so holding it proves the record.
#[derive(Debug)]
pub(crate) struct Taken<T>(T);

impl<T> Taken<T> {
    /// Content of the declaration that the frame itself is lowered from, which the frame's own input already names.
    pub(crate) fn own(value: T) -> Self {
        Self(value)
    }
}

impl<T> Deref for Taken<T> {
    type Target = T;

    /// Read the recorded content.
    fn deref(&self) -> &T {
        &self.0
    }
}

/// The kinds of content a frame can take from a declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// The default of one parameter, field or method partial preset.
    Default,
    /// Which declaration supplies the default of one field, or that none does.
    FieldSupplier,
    /// The backing and the raw values of a value enum, in declaration order.
    RawValues,
    /// The first value of a literal static.
    FirstValue,
    /// A whole model, class or newtype, whose fields, predicates and validator the frame spells out.
    Nominal,
    /// Only the checked validating-constructor selection and its required-field contract.
    ValidatedConstructor,
    /// The stored shape of one closed type.
    Shape,
}

impl Kind {
    /// Every kind, as a stored row can name it.
    const ALL: [Self; 7] = [
        Self::Default,
        Self::FieldSupplier,
        Self::RawValues,
        Self::FirstValue,
        Self::Nominal,
        Self::ValidatedConstructor,
        Self::Shape,
    ];

    /// The spelling of this kind in a stored row.
    fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::FieldSupplier => "field-supplier",
            Self::RawValues => "raw-values",
            Self::FirstValue => "first-value",
            Self::Nominal => "nominal",
            Self::ValidatedConstructor => "validated-constructor",
            Self::Shape => "shape",
        }
    }
}

/// The place that content came from, named without a source position. An empty name has no such spelling.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Supplier {
    kind: Kind,
    name: String,
    /// The receiver and type arguments that close the declaration, by which copies of it differ.
    closing: String,
    slot: usize,
    /// The closed type of a stored shape, which has no declaration name of its own.
    shape: Option<IncanType>,
}

impl Supplier {
    /// Name the content of `kind` that the declaration `identity` supplies.
    fn declared(kind: Kind, identity: Option<&CanonicalSymbolId>, closing: String, slot: usize) -> Self {
        Self {
            kind,
            name: identity.and_then(supplier_name).unwrap_or_default(),
            closing,
            slot,
            shape: None,
        }
    }

    /// Name the stored shape of `ty`.
    fn shape(ty: &IncanType) -> Self {
        Self {
            kind: Kind::Shape,
            name: Kind::Shape.as_str().into(),
            closing: String::new(),
            slot: 0,
            shape: Some(ty.clone()),
        }
    }
}

/// Name a module declaration without positions. A nested declaration requires checked lexical ownership, which this
/// boundary does not carry; refusing its name preserves its exact native input without inventing a portable identity.
fn supplier_name(identity: &CanonicalSymbolId) -> Option<String> {
    StableDeclarationId::from_canonical(identity, None, None).map(|name| name.render_compact())
}

/// Use the callable's checked signature and member owner when available. Lexical nested ownership is never guessed.
fn frame_name(frame: &Body) -> Option<String> {
    frame.stable_callable_identity(None).map(|name| name.render_compact())
}

/// A partial is its declaring owner's binding, independently of the method whose parameter surface it retains.
/// The digest is an identity of structured facts; no physical location or delimiter grammar is persisted.
fn partial_name(owner: &NominalDeclaration, binding: &str, frame: &Body) -> Option<String> {
    semantic_digest(&(
        "incan.partial-default/1",
        supplier_name(&owner.canonical)?,
        binding,
        frame_name(frame)?,
    ))
    .ok()
}

/// Fingerprint exactly the constructor/validator selection and required-field list that expansion consumes.
fn validated_constructor_digest(owner: &NominalDeclaration) -> Result<String, String> {
    semantic_digest(&("incan.validated-constructor/1", &owner.validated_constructor)).map_err(|why| why.to_string())
}

/// The content one frame took, under the names by which a later build finds it again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeclaredContent {
    rows: BTreeMap<Supplier, String>,
    /// Effective content in read order. A specialized default can differ from its declaration-owned source witness;
    /// the product key authenticates the application and these rows authenticate its current suppliers.
    native: Option<String>,
    /// Actual content that cannot be authenticated by a unique supplier, in the order it was taken. Distinct unnamed
    /// suppliers can have the same digest, so neither keys nor a set can retain their association with call sites.
    /// These takes keep the native input exact and prevent storage that a later build could not validate.
    unnamed: Vec<String>,
}

impl DeclaredContent {
    /// Name everything the frame of `program` took by the declarations of `context`.
    ///
    /// Suppliers without a unique current content witness keep their exact input but cannot publish a stored product.
    pub(crate) fn settle(context: &BodyIrModule, program: &ProgramContext) -> Result<Self, String> {
        let Some(ledger) = &program.declared.frame else {
            return Err("a frame without a ledger of declared content cannot be completed".into());
        };
        let taken = std::mem::take(&mut *locked(ledger)?);
        let actual: Vec<_> = taken.iter().map(|(_, _, native)| native).collect();
        let mut content = Self {
            native: (!actual.is_empty())
                .then(|| semantic_digest(&actual).map_err(|why| why.to_string()))
                .transpose()?,
            ..Self::default()
        };
        for (supplier, digest, _) in taken {
            // A supplier that cannot be read again is one that no later build can check.
            let current = candidates(context, program, &supplier).unwrap_or_default();
            let exact: BTreeSet<&str> = current
                .iter()
                .filter(|(closing, _)| *closing == supplier.closing)
                .map(|(_, digest)| digest.as_str())
                .collect();
            if exact.len() == 1 && exact.contains(digest.as_str()) {
                content.rows.insert(supplier, digest);
            } else {
                // A possible supplier is not proof of the one read. Keep the actual take in rustc's input, and refuse
                // storage when no unique current witness authenticates it.
                content.unnamed.push(digest);
            }
        }
        Ok(content)
    }

    /// Encode one row per supplier, or refuse a product that holds content without a name.
    pub(crate) fn encode(&self) -> Result<Vec<Vec<u8>>, String> {
        if !self.unnamed.is_empty() {
            return Err("the frame holds content of a declaration that has no stable name".into());
        }
        let mut rows = self
            .rows
            .iter()
            .map(|(supplier, witness)| {
                let shape = supplier
                    .shape
                    .as_ref()
                    .map(|ty| encode_checked_layout(&checked_argument(ty)?))
                    .transpose()?;
                declared_content_records::encode_supplier(ContentSupplierRecord {
                    kind: supplier.kind.as_str().into(),
                    name: supplier.name.clone(),
                    closing: supplier.closing.clone(),
                    slot: supplier.slot,
                    witness: witness.clone(),
                    shape,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        if let Some(native) = &self.native {
            rows.push(declared_content_records::encode_native(native)?);
        }
        Ok(rows)
    }

    /// Admit a typed source witness only while its exact current supplier still provides that content. Native content
    /// is derived under the same complete product key and is retained only with the authenticated source rows.
    pub(crate) fn restore_row(
        &mut self,
        record: ContentRecord,
        context: &BodyIrModule,
        program: &ProgramContext,
    ) -> Option<()> {
        let record = match record {
            ContentRecord::Native(native) => {
                if self.native.is_some() || native.is_empty() {
                    return None;
                }
                self.native = Some(native);
                return Some(());
            }
            ContentRecord::Supplier(record) => record,
        };
        let shape = match record.shape {
            Some(encoded) => Some(native_checked_type(&decode_checked_layout(&encoded).ok()?).ok()?),
            None => None,
        };
        let supplier = Supplier {
            kind: Kind::ALL.into_iter().find(|kind| kind.as_str() == record.kind)?,
            name: record.name,
            closing: record.closing,
            slot: record.slot,
            shape,
        };
        if (supplier.kind == Kind::Shape) != supplier.shape.is_some() {
            return None;
        }
        let current = candidates(context, program, &supplier).ok()?;
        if current_digest(&current, &supplier).ok()?.as_deref() != Some(record.witness.as_str()) {
            return None;
        }
        self.rows.insert(supplier, record.witness);
        Some(())
    }

    /// A frame with recorded suppliers must also retain the native content they produced. An earlier row form has no
    /// such witness and is absent, rather than silently yielding a different native input.
    pub(crate) fn complete(&self) -> bool {
        if self.rows.is_empty() && self.unnamed.is_empty() {
            self.native.is_none()
        } else {
            self.native.is_some()
        }
    }

    /// The part of the frame's native input that these takes decide, or none for a frame that took nothing.
    pub(crate) fn input(&self) -> Result<Option<String>, String> {
        if !self.complete() {
            return Err("declared content has no authenticated native witness".into());
        }
        if self.native.is_none() {
            return Ok(None);
        }
        let rows: Vec<_> = self
            .rows
            .iter()
            .map(|(supplier, digest)| (supplier.kind.as_str(), &supplier.name, supplier.slot, digest))
            .collect();
        semantic_digest(&("incan.declared-content/1", rows, &self.native))
            .map(Some)
            .map_err(|why| why.to_string())
    }
}

/// The content of every declaration of `supplier`'s closing, or none when no declaration has it.
fn current_digest(current: &[(String, String)], supplier: &Supplier) -> Result<Option<String>, String> {
    let digests: BTreeSet<&str> = current
        .iter()
        .filter(|(closing, _)| *closing == supplier.closing)
        .map(|(_, digest)| digest.as_str())
        .collect();
    Ok(match (digests.len(), digests.first()) {
        (1, Some(value)) => Some((*value).to_owned()),
        _ => None,
    })
}

/// The ledger of the frame that is being lowered, and the index by which suppliers are found again.
#[derive(Clone, Default)]
pub(crate) struct ContentLedger {
    frame: Option<Arc<Mutex<Vec<(Supplier, String, String)>>>>,
    index: Arc<Mutex<SupplierIndex>>,
    /// Demand-only immutable supplier payloads and witnesses, shared until this compilation releases its program.
    reads: Arc<Mutex<DefaultCache>>,
}

/// One declaration that can supply content, by its position in the checked module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Body(usize),
    /// A method partial's preset frame, inside its nominal.
    Partial(usize, usize),
    Callable(usize),
    Nominal(usize),
    ValueEnum(usize),
    Static(usize),
}

/// The declarations of the checked module by name. The module only appends declarations, so the index follows it.
#[derive(Default)]
struct SupplierIndex {
    names: BTreeMap<String, Vec<Source>>,
    /// How many bodies, Loaf callables, nominals, value enums and statics are indexed.
    indexed: [usize; 5],
    /// The closing and digest of content that was already asked for.
    contents: BTreeMap<(Kind, Source, usize), Option<(String, String)>>,
}

impl SupplierIndex {
    /// Index the declarations `context` has gained.
    fn follow(&mut self, context: &BodyIrModule) {
        let counts = [
            context.bodies.len(),
            context.loaf_callables.len(),
            context.nominal_declarations.len(),
            context.value_enum_declarations.len(),
            context.static_declarations.len(),
        ];
        if self.indexed == counts {
            return;
        }
        if self.indexed.iter().zip(&counts).any(|(indexed, count)| indexed > count) {
            *self = Self::default();
        }
        let [bodies, callables, nominals, value_enums, statics] = std::mem::replace(&mut self.indexed, counts);
        for (position, body) in context.bodies.iter().enumerate().skip(bodies) {
            if declares_default(body) {
                self.frame_name(body, Source::Body(position));
            }
        }
        for (position, callable) in context.loaf_callables.iter().enumerate().skip(callables) {
            if !callable.parameter_defaults.is_empty() || callable.declaration_frame().is_some_and(declares_default) {
                match callable.declaration_frame() {
                    Some(frame) => self.frame_name(frame, Source::Callable(position)),
                    None => self.name(Some(&callable.canonical), Source::Callable(position)),
                }
            }
        }
        for (position, nominal) in context.nominal_declarations.iter().enumerate().skip(nominals) {
            self.name(Some(&nominal.canonical), Source::Nominal(position));
            if let Some(frame) = nominal.field_default_body.as_deref() {
                self.frame_name(frame, Source::Nominal(position));
            }
            for (preset, partial) in nominal.method_partial_defaults.iter().enumerate() {
                if let Some(name) = partial_name(nominal, &partial.name, &partial.frame) {
                    self.names
                        .entry(name)
                        .or_default()
                        .push(Source::Partial(position, preset));
                }
            }
        }
        for (position, value_enum) in context.value_enum_declarations.iter().enumerate().skip(value_enums) {
            self.name(Some(&value_enum.canonical), Source::ValueEnum(position));
        }
        for (position, declaration) in context.static_declarations.iter().enumerate().skip(statics) {
            self.name(Some(&declaration.canonical), Source::Static(position));
        }
    }

    /// Index the checked callable identity without dropping its signature or member owner.
    fn frame_name(&mut self, frame: &Body, source: Source) {
        if let Some(name) = frame_name(frame) {
            self.names.entry(name).or_default().push(source);
        }
    }

    /// Add one declaration under its name. Content of a declaration without a name is never looked up.
    fn name(&mut self, identity: Option<&CanonicalSymbolId>, source: Source) {
        if let Some(name) = identity.and_then(supplier_name) {
            self.names.entry(name).or_default().push(source);
        }
    }
}

/// Whether a callable declares any default.
fn declares_default(body: &Body) -> bool {
    body.params
        .iter()
        .any(|parameter| !matches!(parameter.default, CallableParamDefault::Required))
}

/// Hold a shared table, or refuse one whose earlier holder failed.
fn locked<T>(table: &Mutex<T>) -> Result<MutexGuard<'_, T>, String> {
    table
        .lock()
        .map_err(|_| "a table of declared content was interrupted".to_owned())
}

/// The closing and digest of every declaration in `context` that `supplier` can name.
fn candidates(
    context: &BodyIrModule,
    program: &ProgramContext,
    supplier: &Supplier,
) -> Result<Vec<(String, String)>, String> {
    if let Some(ty) = &supplier.shape {
        // A type whose shape no longer closes has no current content.
        return Ok(selected_program_shape(context, program, ty)
            .and_then(|shape| program.cached_shape_witness(ty, &shape))
            .map(|digest| vec![(String::new(), digest)])
            .unwrap_or_default());
    }
    let mut index = locked(&program.declared.index)?;
    index.follow(context);
    let sources = index.names.get(&supplier.name).cloned().unwrap_or_default();
    let mut current = Vec::new();
    for source in sources {
        let key = (supplier.kind, source, supplier.slot);
        let content = match index.contents.get(&key) {
            Some(content) => content.clone(),
            None => {
                let content = source_content(context, program, source, supplier)?;
                index.contents.insert(key, content.clone());
                content
            }
        };
        current.extend(content);
    }
    Ok(current)
}

/// The closing and digest of the content that one declaration supplies, or none when it supplies no such content.
fn source_content(
    context: &BodyIrModule,
    program: &ProgramContext,
    source: Source,
    supplier: &Supplier,
) -> Result<Option<(String, String)>, String> {
    let slot = supplier.slot;
    let nominals = &context.nominal_declarations;
    let framed = |frame: &Body| match default_digest(program, frame, slot, source)? {
        Some(digest) => Ok::<_, String>(Some((closing(frame)?, digest))),
        None => Ok(None),
    };
    match (supplier.kind, source) {
        (Kind::Default, Source::Body(position)) => framed(&context.bodies[position]),
        (Kind::Default, Source::Partial(nominal, preset)) => {
            framed(&nominals[nominal].method_partial_defaults[preset].frame)
        }
        (Kind::Default, Source::Nominal(position)) => match nominals[position].field_default_body.as_deref() {
            Some(frame) => framed(frame),
            None => Ok(None),
        },
        (Kind::Default, Source::Callable(position)) => {
            let callable = &context.loaf_callables[position];
            match (callable.declaration_frame(), callable.parameter_defaults.get(slot)) {
                (Some(frame), _) => framed(frame),
                (None, Some(default)) => Ok(Some((
                    String::new(),
                    program.constant_witness(default, slot, Some(source))?,
                ))),
                (None, None) => Ok(None),
            }
        }
        (Kind::FieldSupplier, Source::Nominal(position)) if slot < nominals[position].field_identities.len() => {
            let owner = &nominals[position];
            let digest = program.cached_witness(source, supplier, || {
                field_supplier_digest(field_default_frame(nominals, owner, slot)?)
            })?;
            Ok(Some((specialization(owner)?, digest)))
        }
        (Kind::ValidatedConstructor, Source::Nominal(position)) => {
            let owner = &nominals[position];
            let closing = specialization(owner)?;
            let digest = program.cached_witness(source, supplier, || validated_constructor_digest(owner))?;
            Ok(Some((closing, digest)))
        }
        (Kind::Nominal, Source::Nominal(position)) => {
            let owner = &nominals[position];
            let digest = program.cached_witness(source, supplier, || {
                model_layout_witness(owner)
                    .map(|(_, digest)| digest)
                    .map_err(|why| why.to_string())
            })?;
            Ok(Some((specialization(owner)?, digest)))
        }
        (Kind::RawValues, Source::ValueEnum(position)) => {
            let digest = program.cached_witness(source, supplier, || {
                raw_values_digest(&context.value_enum_declarations[position])
            })?;
            Ok(Some((String::new(), digest)))
        }
        (Kind::FirstValue, Source::Static(position)) => {
            let digest = program.cached_witness(source, supplier, || {
                first_value_digest(&context.static_declarations[position].initial)
            })?;
            Ok(Some((String::new(), digest)))
        }
        _ => Ok(None),
    }
}

/// The receiver and type arguments that close a callable's frame.
fn closing(frame: &Body) -> Result<String, String> {
    frame_closing_digest(frame).map_err(|why| why.to_string())
}

/// Compare a candidate's checked receiver closing without letting an invalid closing select a template.
fn closing_matches(frame: &Body, expected: &str) -> bool {
    closing(frame).is_ok_and(|actual| actual == expected)
}

/// The type arguments that close a nominal.
fn specialization(nominal: &NominalDeclaration) -> Result<String, String> {
    model_specialization_digest(nominal).map_err(|why| why.to_string())
}

/// Digest a computation under the names and local types of the frame that declares it.
fn computation_digest(frame: &Body, computation: &DefaultComputation) -> Result<String, String> {
    default_computation_digest(frame, computation, default_local_count(computation)).map_err(|why| why.to_string())
}

/// Digest a default that a callable keeps without a frame, which is a constant.
fn constant_default_digest(default: &CallableParamDefault) -> Result<String, String> {
    semantic_digest(&("incan.constant-default/1", default)).map_err(|why| why.to_string())
}

/// Digest which declaration supplies a field's default, or that none does.
fn field_supplier_digest(frame: Option<&Body>) -> Result<String, String> {
    let supplier = match frame {
        Some(frame) => Some((frame_name(frame), closing(frame)?)),
        None => None,
    };
    semantic_digest(&("incan.field-supplier/1", supplier)).map_err(|why| why.to_string())
}

/// Digest the backing and the raw values of a value enum, in declaration order.
fn raw_values_digest(declaration: &ValueEnumDeclaration) -> Result<String, String> {
    let values: Vec<_> = declaration.variants.iter().map(|variant| &variant.raw_value).collect();
    semantic_digest(&("incan.raw-values/1", &declaration.backing, values)).map_err(|why| why.to_string())
}

/// Digest the first value of a static.
fn first_value_digest(initial: &StaticInitializer) -> Result<String, String> {
    semantic_digest(&("incan.first-value/1", initial)).map_err(|why| why.to_string())
}

/// Digest a stored shape with every declaration it closes over.
fn shape_digest(shape: &SharedShape) -> Result<String, String> {
    semantic_digest(&("incan.taken-shape/1", shape)).map_err(|why| why.to_string())
}

impl ProgramContext {
    /// Share this program with one frame that is about to be lowered, and open the frame's ledger.
    pub(crate) fn lowering_frame(&self) -> Self {
        let mut program = self.clone();
        program.declared.frame = Some(Arc::default());
        program
    }

    /// Append one take to the open ledger. Order distinguishes unnameable suppliers even when their keys collide.
    fn record_taken(&self, supplier: Supplier, digest: String) -> Result<(), String> {
        let ledger = self
            .declared
            .frame
            .as_ref()
            .ok_or("content of a declaration was taken outside the frame that would record it")?;
        // These are fixed-size fingerprints, not copies of the declaration payload.
        locked(ledger)?.push((supplier, digest.clone(), digest));
        Ok(())
    }

    /// Take which frame supplies the default of `owner`'s field `slot`, or that the field has none.
    pub(crate) fn take_field_supplier(&self, owner: usize, slot: usize) -> Result<Option<&Body>, String> {
        let position = owner;
        let owner = &self.nominals[position];
        let frame = field_default_frame(&self.nominals, owner, slot)?;
        let supplier = Supplier::declared(
            Kind::FieldSupplier,
            Some(&owner.canonical),
            specialization(owner)?,
            slot,
        );
        let digest = self.cached_witness(Source::Nominal(position), &supplier, || field_supplier_digest(frame))?;
        self.record_taken(supplier, digest)?;
        Ok(frame)
    }

    /// Take the raw value of every variant of value enum `owner`, in declaration order.
    pub(crate) fn take_raw_values(&self, owner: usize) -> Result<Taken<&[ValueEnumVariantDeclaration]>, String> {
        let declaration = &self.value_enums[owner];
        let supplier = Supplier::declared(Kind::RawValues, Some(&declaration.canonical), String::new(), 0);
        let digest = self.cached_witness(Source::ValueEnum(owner), &supplier, || raw_values_digest(declaration))?;
        self.record_taken(supplier, digest)?;
        Ok(Taken(declaration.variants.as_slice()))
    }

    /// Take the first value of the literal static at `slot`.
    pub(crate) fn take_first_value(&self, slot: usize) -> Result<Taken<StaticInitializer>, String> {
        let declaration = &self.statics[slot];
        let supplier = Supplier::declared(Kind::FirstValue, Some(&declaration.canonical), String::new(), 0);
        let digest = self.cached_witness(Source::Static(slot), &supplier, || {
            first_value_digest(&declaration.initial)
        })?;
        self.record_taken(supplier, digest)?;
        Ok(Taken(declaration.initial.clone()))
    }

    /// Take a whole nominal, for a frame that spells out its fields, predicates and validator.
    pub(crate) fn take_nominal(&self, owner: usize) -> Result<Taken<&NominalDeclaration>, String> {
        let declaration = &self.nominals[owner];
        let supplier = Supplier::declared(
            Kind::Nominal,
            Some(&declaration.canonical),
            specialization(declaration)?,
            0,
        );
        let digest = self.cached_witness(Source::Nominal(owner), &supplier, || {
            model_layout_witness(declaration)
                .map(|(_, digest)| digest)
                .map_err(|why| why.to_string())
        })?;
        self.record_taken(supplier, digest)?;
        Ok(Taken(declaration))
    }

    /// Take only the checked validating-constructor contract, excluding metadata, unused defaults and partials.
    /// Defaults the expansion actually evaluates are recorded separately at their own take boundary.
    pub(crate) fn take_validated_constructor(&self, owner: usize) -> Result<Taken<&ValidatedConstructor>, String> {
        let declaration = &self.nominals[owner];
        let contract = declaration
            .validated_constructor
            .as_ref()
            .ok_or("missing checked validating constructor")?;
        let supplier = Supplier::declared(
            Kind::ValidatedConstructor,
            Some(&declaration.canonical),
            specialization(declaration)?,
            0,
        );
        let digest = self.cached_witness(Source::Nominal(owner), &supplier, || {
            validated_constructor_digest(declaration)
        })?;
        self.record_taken(supplier, digest)?;
        Ok(Taken(contract))
    }

    /// Take the stored shape of a closed type.
    pub(crate) fn take_shape(&self, module: &BodyIrModule, ty: &IncanType) -> Result<SharedShape, String> {
        let shape = selected_program_shape(module, self, ty)?;
        self.record_taken(Supplier::shape(ty), self.cached_shape_witness(ty, &shape)?)?;
        Ok(shape)
    }
}
