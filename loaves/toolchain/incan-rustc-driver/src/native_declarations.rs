//! Indexed declarations shared by compact preflight and the rustc adapter.

#[cfg(test)]
use incan_mir_plan_native::Local;
use incan_mir_plan_native::SpanFile;
use incan_mir_plan_native::{
    FunctionSlot, GenericLoan, NativeBodyUse, OpenOwner, OpenParameter, PositionedFunction, ZipCarrier,
    fold_native_callee, fold_native_type,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::sync::OnceLock;

use crate::plan::{
    Callee, EnumDeclaration, ExternalFunction, Function, GenericEnumDeclaration, GenericModelDeclaration,
    ModelDeclaration, NativeAttribute, Parameter, Plan, PlanType, SourceSpan, StaticCell,
};

/// Stable positions in a compilation's native declaration roster. Metadata may refine values at the same positions.
#[derive(Serialize, Deserialize)]
pub(crate) struct DeclarationIndexes {
    functions: HashMap<String, usize>,
    repeated_functions: HashSet<usize>,
    externals: HashMap<String, ExternalPositions>,
}

/// A path's admitted order retains its original wire shape. Its per-site index is request-local and only built when
/// a caller demands it, so unrelated paths are neither traversed nor indexed a second time.
#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
struct ExternalPositions {
    indices: Vec<usize>,
    #[serde(skip)]
    sites: OnceLock<HashMap<(SpanFile, i64, i64), Vec<usize>>>,
}

impl DeclarationIndexes {
    /// Index the first function by name and every external in its admitted order.
    pub(crate) fn new(functions: &[FunctionSlot], externals: &[ExternalFunction]) -> Self {
        Self::for_names(functions.iter().map(|function| function.name.as_str()), externals)
    }

    /// Index the declared symbol roster without requiring any executable products.
    pub(crate) fn for_names<'a>(
        functions: impl ExactSizeIterator<Item = &'a str>,
        externals: &[ExternalFunction],
    ) -> Self {
        let mut function_positions = HashMap::with_capacity(functions.len());
        let mut repeated_functions = HashSet::new();
        for (position, name) in functions.enumerate() {
            match function_positions.entry(name.to_owned()) {
                Entry::Vacant(slot) => {
                    slot.insert(position);
                }
                Entry::Occupied(slot) => {
                    repeated_functions.insert(*slot.get());
                }
            }
        }
        let mut external_positions: HashMap<String, ExternalPositions> = HashMap::new();
        for (position, external) in externals.iter().enumerate() {
            match external_positions.get_mut(&external.path) {
                Some(positions) => positions.indices.push(position),
                None => {
                    external_positions.insert(
                        external.path.clone(),
                        ExternalPositions {
                            indices: vec![position],
                            ..Default::default()
                        },
                    );
                }
            }
        }
        Self {
            functions: function_positions,
            repeated_functions,
            externals: external_positions,
        }
    }

    /// Find a callable declaration's position without reading an executable value.
    pub(crate) fn function(&self, name: &str) -> Option<usize> {
        self.functions.get(name).copied()
    }

    /// Lend the available exact equations for this path in declaration order.
    pub(crate) fn externals(&self, path: &str) -> &[usize] {
        self.externals
            .get(path)
            .map_or(&[], |positions| positions.indices.as_slice())
    }

    /// Lend the exact call equations at one source site. Build only this path's index once, sharing file handles and
    /// retaining row positions across metadata refinement; the index is released with the declaration roster.
    pub(crate) fn externals_at(&self, externals: &[ExternalFunction], path: &str, span: &SourceSpan) -> &[usize] {
        let Some(positions) = self.externals.get(path) else {
            return &[];
        };
        let sites = positions.sites.get_or_init(|| {
            let mut sites: HashMap<_, Vec<usize>> = HashMap::new();
            for &position in &positions.indices {
                let source = &externals[position].span;
                sites
                    .entry((source.file.clone(), source.line, source.column))
                    .or_default()
                    .push(position);
            }
            sites
        });
        sites
            .get(&(span.file.clone(), span.line, span.column))
            .map_or(&[], Vec::as_slice)
    }
}

/// A placed callable declaration with the effects visible to rustc.
#[derive(Serialize, Deserialize)]
pub(crate) struct CallableHeader {
    /// Independently placed signature and Rust item declarations.
    pub(crate) abi: CallableHeaderAbi,
    /// Native effects selected before the frame grants any executable access.
    pub(crate) native_effects: Vec<Callee>,
}

impl std::ops::Deref for CallableHeader {
    type Target = CallableHeaderAbi;

    /// Lend the callable ABI independently of where its effects are carried during transfer.
    fn deref(&self) -> &Self::Target {
        &self.abi
    }
}

/// The placed callable ABI and its independent injected and Rust item declarations.
#[derive(Serialize, Deserialize)]
pub(crate) struct CallableHeaderAbi {
    /// Exact native symbol selected by the checked declaration.
    pub(crate) name: String,
    /// The declaration's native ordered parameter carriers and positions.
    pub(crate) parameters: Vec<Parameter>,
    /// The declaration's checked return representation.
    pub(crate) return_type: PlanType,
    /// Whether rustc owns the injected coroutine shell.
    pub(crate) is_async: bool,
    /// Source location of the declaration.
    pub(crate) span: SourceSpan,
    /// Exact native boxing target, when a generated constructor declares one.
    pub(crate) future_callee: Option<Callee>,
    /// Declared callback and capture operation of the generated native environment.
    pub(crate) injected_call: Option<Callee>,
    /// Checked named Rust constant operands demanded by this callable.
    pub(crate) rust_items: Vec<String>,
    /// Checked native attributes in source application order.
    pub(crate) attributes: Vec<NativeAttribute>,
    /// Source reference binders carried by the signature.
    pub(crate) signature_lifetimes: Vec<Vec<String>>,
    /// Native type provenance that refines the stock signature.
    pub(crate) generic_loans: Vec<GenericLoan>,
    /// Input slot whose loan a returned native carrier preserves.
    pub(crate) retained_result_source: i64,
    /// Retained Rust-visible parameters and predicates of an open callable.
    pub(crate) open_parameters: Vec<OpenParameter>,
    /// The exact inherent impl owner when this callable is an associated method.
    pub(crate) open_owner: Option<OpenOwner>,
    /// Return and first input storage for conversion-root validation.
    pub(crate) leading_slots: [Option<PlanType>; 2],
}

impl TryFrom<(incan_lowering::OrdinaryFrameSignature<'_>, i64)> for CallableHeader {
    type Error = String;

    /// Place the checked declaration for the native evaluator before its body source is available.
    fn try_from((signature, source_enums): (incan_lowering::OrdinaryFrameSignature<'_>, i64)) -> Result<Self, String> {
        let parameters: Vec<_> = signature
            .yield_parameter
            .into_iter()
            .chain(signature.parameters)
            .map(|parameter| {
                Ok(Parameter {
                    name: parameter.name.clone(),
                    ty: fold_native_type(&parameter.ty, source_enums)?,
                    span: parameter.span.clone(),
                })
            })
            .collect::<Result<_, String>>()?;
        let return_type = fold_native_type(signature.return_type, source_enums)?;
        let leading_slots = [
            Some(return_type.clone()),
            parameters.first().map(|parameter| parameter.ty.clone()),
        ];
        let mut generic_loans = signature.generic_loans.to_vec();
        for loan in &mut generic_loans {
            loan.ty = fold_native_type(&loan.ty, source_enums)?;
        }
        let place_callee = |declared: Option<&Callee>| -> Result<Option<Callee>, String> {
            let Some(mut callee) = declared.cloned() else {
                return Ok(None);
            };
            fold_native_callee(&mut callee, source_enums)?;
            Ok(Some(callee))
        };
        Ok(Self {
            native_effects: place_checked_effects(signature.native_effects, source_enums)?,
            abi: CallableHeaderAbi {
                name: signature.name.to_owned(),
                parameters,
                return_type,
                is_async: signature.is_async,
                span: signature.span.clone(),
                future_callee: place_callee(signature.future_callee)?,
                injected_call: place_callee(signature.injected_call)?,
                rust_items: signature.rust_items.to_vec(),
                attributes: signature.attributes.to_vec(),
                signature_lifetimes: signature.signature_lifetimes.to_vec(),
                generic_loans,
                retained_result_source: signature.retained_result_source,
                open_parameters: Vec::new(),
                open_owner: None,
                leading_slots,
            },
        })
    }
}

/// Apply the same native carrier placement to checked effects under either process placement.
fn place_checked_effects(effects: &[Callee], source_enums: i64) -> Result<Vec<Callee>, String> {
    effects
        .iter()
        .map(|callee| {
            let mut callee = callee.clone();
            fold_native_callee(&mut callee, source_enums)?;
            Ok(callee)
        })
        .collect()
}

impl CallableHeader {
    /// Admit the callable ABI and indexed effects of a placed open product without retaining its body here.
    pub(crate) fn from_open(product: &FunctionSlot) -> Self {
        let function = CallableDeclaration::from(&**product);
        let mut native_effects = Vec::new();
        let mut rust_items = Vec::new();
        for effect in product.native_uses() {
            match effect {
                NativeBodyUse::Call(callee) => native_effects.push(callee.clone()),
                NativeBodyUse::RustItem(path) => rust_items.push(path.to_owned()),
            }
        }
        Self {
            native_effects,
            abi: CallableHeaderAbi {
                name: function.name.into(),
                parameters: function.parameters.to_vec(),
                return_type: function.return_type.clone(),
                is_async: function.is_async,
                span: function.span.clone(),
                future_callee: function.future_callee.cloned(),
                injected_call: None,
                rust_items,
                attributes: function.attributes.to_vec(),
                signature_lifetimes: function.signature_lifetimes.to_vec(),
                generic_loans: function.generic_loans.to_vec(),
                retained_result_source: function.retained_result_source,
                open_parameters: function.open_parameters.to_vec(),
                open_owner: function.open_owner.cloned(),
                leading_slots: function.leading_slots.map(|slot| slot.cloned()),
            },
        }
    }

    /// Require the requested product to keep its injected signature and owning definition.
    pub(crate) fn matches(&self, function: &Function) -> bool {
        self.name == function.name
            && self.parameters == function.parameters
            && self.return_type == function.return_type
            && self.span == function.span
            && self.is_async == function.is_async
            && self.future_callee == function.future_callee
            && self.attributes == function.attributes
            && self.signature_lifetimes == function.signature_lifetimes
            && self.generic_loans == function.generic_loans
            && self.retained_result_source == function.retained_result_source
            && self.open_parameters == function.open_parameters
            && self.open_owner == function.open_owner
    }

    /// Verify that every placed native effect belongs to this checked owner. Metadata injection has already
    /// taken place, so an effect that had no declaration cannot grant new authority at executable demand.
    pub(crate) fn verify_effects(&self, product: &PositionedFunction) -> Result<(), String> {
        for effect in product.native_uses() {
            match effect {
                NativeBodyUse::Call(callee)
                    if self
                        .injected_call
                        .iter()
                        .chain(&self.native_effects)
                        .any(|declared| declared.kind == callee.kind) => {}
                NativeBodyUse::Call(callee) => {
                    return Err(format!(
                        "checked body selected an undeclared native operation {:?} at {}:{}:{}",
                        callee.kind, callee.span.file, callee.span.line, callee.span.column
                    ));
                }
                NativeBodyUse::RustItem(path) if self.rust_items.iter().any(|item| item == path) => {}
                NativeBodyUse::RustItem(path) => {
                    return Err(format!("checked body selected an undeclared native Rust item `{path}`"));
                }
            }
        }
        Ok(())
    }
}

/// The callable data needed for native declaration injection and the checked conversion-root preflight.
pub(crate) struct CallableDeclaration<'a> {
    pub(crate) name: &'a str,
    pub(crate) parameters: &'a [Parameter],
    pub(crate) return_type: &'a PlanType,
    pub(crate) is_async: bool,
    /// Checked location of the declaration, shared with the authored native diagnostics.
    pub(crate) span: &'a SourceSpan,
    /// Exact callee a native constructor boxes without running its body.
    pub(crate) future_callee: Option<&'a Callee>,
    /// Checked source macro attributes in application order.
    pub(crate) attributes: &'a [NativeAttribute],
    /// Retained source reference binders of the inputs and result.
    pub(crate) signature_lifetimes: &'a [Vec<String>],
    /// Checked type-parameter loans independently of the executable frame.
    pub(crate) generic_loans: &'a [GenericLoan],
    /// Input slot whose loan a returned native carrier preserves.
    pub(crate) retained_result_source: i64,
    /// Native generic binders and their checked predicates.
    pub(crate) open_parameters: &'a [OpenParameter],
    /// Inherent method's defining nominal and receiver contract.
    pub(crate) open_owner: Option<&'a OpenOwner>,
    /// Type of the return slot and first input slot, when these slots exist.
    pub(crate) leading_slots: [Option<&'a PlanType>; 2],
}

impl<'a> From<&'a CallableHeader> for CallableDeclaration<'a> {
    /// Lend the same declaration interface from a source-owned header.
    fn from(header: &'a CallableHeader) -> Self {
        Self {
            name: &header.name,
            parameters: &header.parameters,
            return_type: &header.return_type,
            is_async: header.is_async,
            span: &header.span,
            future_callee: header.future_callee.as_ref(),
            attributes: &header.attributes,
            signature_lifetimes: &header.signature_lifetimes,
            generic_loans: &header.generic_loans,
            retained_result_source: header.retained_result_source,
            open_parameters: &header.open_parameters,
            open_owner: header.open_owner.as_ref(),
            leading_slots: [header.leading_slots[0].as_ref(), header.leading_slots[1].as_ref()],
        }
    }
}

/// One admitted callable roster, shared by validation and injection regardless of how its declarations arrived.
pub(crate) enum CallableDeclarations<'a> {
    /// Declarations lent by positioned products produced before native compilation.
    Positioned(&'a [FunctionSlot]),
    /// Declared signatures independent of the executable reader.
    Headers(&'a [CallableHeader]),
}

impl<'a> CallableDeclarations<'a> {
    /// Check whether an exact native symbol is already declared at the unit root.
    pub(crate) fn contains(&self, name: &str) -> bool {
        match self {
            Self::Positioned(functions) => functions.iter().any(|function| function.name == name),
            Self::Headers(declarations) => declarations.iter().any(|header| header.name == name),
        }
    }

    /// Number of symbols, including duplicate names whose validation must keep their original order.
    fn len(&self) -> usize {
        match self {
            Self::Positioned(functions) => functions.len(),
            Self::Headers(declarations) => declarations.len(),
        }
    }

    /// Borrow the declaration at a position from the invocation's exact indexed roster.
    fn get(&self, position: usize) -> Option<CallableDeclaration<'a>> {
        match self {
            Self::Positioned(functions) => functions
                .get(position)
                .map(|function| CallableDeclaration::from(&**function)),
            Self::Headers(declarations) => declarations.get(position).map(CallableDeclaration::from),
        }
    }
}

impl<'a> From<&'a Function> for CallableDeclaration<'a> {
    /// Project the admitted declaration without borrowing its blocks or remaining locals.
    fn from(function: &'a Function) -> Self {
        Self {
            name: &function.name,
            parameters: &function.parameters,
            return_type: &function.return_type,
            is_async: function.is_async,
            span: &function.span,
            future_callee: function.future_callee.as_ref(),
            attributes: &function.attributes,
            signature_lifetimes: &function.signature_lifetimes,
            generic_loans: &function.generic_loans,
            retained_result_source: function.retained_result_source,
            open_parameters: &function.open_parameters,
            open_owner: function.open_owner.as_ref(),
            leading_slots: [function.locals.first(), function.locals.get(1)].map(|slot| slot.map(|local| &local.ty)),
        }
    }
}

/// Unit-wide declarations needed by native linkage and injected metadata.
pub(crate) struct NativeUnitDeclarations<'a> {
    pub(crate) models: &'a [ModelDeclaration],
    pub(crate) enums: &'a [EnumDeclaration],
    pub(crate) externals: &'a [ExternalFunction],
    pub(crate) zip_carriers: &'a [ZipCarrier],
}

impl<'a> From<&'a Plan> for NativeUnitDeclarations<'a> {
    /// Lend the unit's declaration tables independently of its executable products.
    fn from(plan: &'a Plan) -> Self {
        Self {
            models: &plan.models,
            enums: &plan.enums,
            externals: &plan.externals,
            zip_carriers: &plan.zip_carriers,
        }
    }
}

/// The body producer's owned ABI effects and borrowed checked storage for one declaration.
pub(crate) struct NativeBodyDeclarations<'a> {
    pub(crate) callable: CallableDeclaration<'a>,
    locals: DeclaredLocals<'a>,
    uses: DeclaredUses<'a>,
}

/// Effects issued by the source declaration or indexed on its immutable placed product.
enum DeclaredUses<'a> {
    Header(&'a CallableHeader),
    #[cfg(test)]
    Positioned(&'a FunctionSlot),
}

/// Locals declared independently of a frame, or lent by an existing positioned product.
enum DeclaredLocals<'a> {
    Checked(&'a [PlanType]),
    Header,
    #[cfg(test)]
    Positioned(&'a [Local]),
}

impl<'a> NativeBodyDeclarations<'a> {
    /// Admit placed ABI and additional locals, including a generated native environment's explicit callback.
    pub(crate) fn from_header(header: &'a CallableHeader, declared_locals: Option<&'a [PlanType]>) -> Self {
        Self {
            callable: CallableDeclaration::from(header),
            locals: declared_locals.map_or(DeclaredLocals::Header, DeclaredLocals::Checked),
            uses: DeclaredUses::Header(header),
        }
    }

    /// Lend the local carriers in their declaration order without looking at executable operations.
    pub(crate) fn visit_local_types(&self, mut visit: impl FnMut(&'a PlanType)) {
        match self.locals {
            DeclaredLocals::Header => {
                visit(self.callable.return_type);
                for parameter in self.callable.parameters {
                    visit(&parameter.ty);
                }
            }
            DeclaredLocals::Checked(locals) => {
                for local in locals {
                    visit(local);
                }
            }
            #[cfg(test)]
            DeclaredLocals::Positioned(locals) => {
                for local in locals {
                    visit(&local.ty);
                }
            }
        }
    }

    /// Visit the exact declaration effects in their established order without assembling a new collection.
    pub(crate) fn visit_uses(&self, mut visit: impl FnMut(NativeBodyUse<'a>)) {
        match self.uses {
            DeclaredUses::Header(header) => {
                for path in &header.rust_items {
                    visit(NativeBodyUse::RustItem(path));
                }
                for callee in header.injected_call.iter().chain(&header.native_effects) {
                    visit(NativeBodyUse::Call(callee));
                }
            }
            #[cfg(test)]
            DeclaredUses::Positioned(function) => function.native_uses().for_each(visit),
        }
    }

    /// Use the preflight index issued when the current eager producer places its product.
    #[cfg(test)]
    pub(crate) fn from_product(function: &'a FunctionSlot) -> Self {
        Self {
            callable: CallableDeclaration::from(&**function),
            locals: DeclaredLocals::Positioned(&function.locals),
            uses: DeclaredUses::Positioned(function),
        }
    }
}

/// Standalone declaration readers own an empty demand index; body readers borrow their validation generation's
/// shared index. Both forms use the same ABI relation and never retain a signature across metadata refinement.
enum SignatureIndex<'a> {
    /// A declaration view can resolve signatures independently before any executable body is demanded.
    Local(crate::native_signatures::NativeSignatures),
    /// Independent body readers share the same fixed-generation ABI facts.
    Shared(&'a crate::native_signatures::NativeSignatures),
}

/// All non-body inputs used by the validation pass. A body is supplied separately as one product at a time.
pub(crate) struct DeclarationInputs<'a> {
    pub(crate) models: &'a [ModelDeclaration],
    pub(crate) enums: &'a [EnumDeclaration],
    pub(crate) generic_models: &'a [GenericModelDeclaration],
    pub(crate) generic_enums: &'a [GenericEnumDeclaration],
    /// Checked source traits and their native slot names.
    pub(crate) open_traits: &'a [incan_mir_plan_native::OpenTrait],
    pub(crate) statics: &'a [StaticCell],
    pub(crate) externals: &'a [ExternalFunction],
    pub(crate) span: &'a SourceSpan,
    pub(crate) programs: &'a [String],
    functions: CallableDeclarations<'a>,
    indexes: &'a DeclarationIndexes,
    native_signatures: SignatureIndex<'a>,
}

impl<'a> DeclarationInputs<'a> {
    /// Borrow declarations owned by the current producer. Its function slots are exposed only as compact headers.
    pub(crate) fn from_plan(plan: &'a Plan, indexes: &'a DeclarationIndexes) -> Self {
        Self::from_parts(plan, CallableDeclarations::Positioned(&plan.functions), indexes)
    }

    /// Borrow the declaration tables separately from the positioned products that still lend callable headers.
    pub(crate) fn from_parts(
        plan: &'a Plan,
        functions: CallableDeclarations<'a>,
        indexes: &'a DeclarationIndexes,
    ) -> Self {
        Self {
            models: &plan.models,
            enums: &plan.enums,
            generic_models: &plan.generic_models,
            generic_enums: &plan.generic_enums,
            open_traits: &plan.open_traits,
            statics: &plan.statics,
            externals: &plan.externals,
            span: &plan.span,
            programs: &plan.programs,
            functions,
            indexes,
            native_signatures: SignatureIndex::Local(Default::default()),
        }
    }

    /// Lend this declaration view under the validation owner for its exact immutable generation, without copying
    /// declaration payloads or rebuilding signature facts for each independently demanded body.
    pub(crate) fn with_native_signatures<'b>(
        &'b self,
        signatures: &'b crate::native_signatures::NativeSignatures,
    ) -> DeclarationInputs<'b> {
        let functions = match &self.functions {
            CallableDeclarations::Positioned(values) => CallableDeclarations::Positioned(values),
            CallableDeclarations::Headers(values) => CallableDeclarations::Headers(values),
        };
        DeclarationInputs {
            models: self.models,
            enums: self.enums,
            generic_models: self.generic_models,
            generic_enums: self.generic_enums,
            open_traits: self.open_traits,
            statics: self.statics,
            externals: self.externals,
            span: self.span,
            programs: self.programs,
            functions,
            indexes: self.indexes,
            native_signatures: SignatureIndex::Shared(signatures),
        }
    }

    /// Select a canonical ABI or an independent const-result equation under the same normalized comparison used
    /// by preflight. The index is demand-built once per native path and fixed declaration generation.
    pub(crate) fn external_signature(
        &self,
        path: &str,
        arguments: &[PlanType],
        span: &SourceSpan,
    ) -> Result<Option<&'a ExternalFunction>, crate::error::PlanError> {
        let signatures = match &self.native_signatures {
            SignatureIndex::Local(index) => index,
            SignatureIndex::Shared(index) => index,
        };
        signatures
            .select(self.externals, self.indexes.externals(path), path, arguments, span)
            .map(|position| position.map(|position| &self.externals[position]))
    }

    /// Lend callable headers in canonical order, including duplicates for validation.
    pub(crate) fn functions(&self) -> impl Iterator<Item = CallableDeclaration<'a>> + '_ {
        (0..self.functions.len()).filter_map(|position| self.functions.get(position))
    }

    /// Resolve a checked callable by exact name.
    pub(crate) fn function(&self, name: &str) -> Option<CallableDeclaration<'a>> {
        self.functions.get(self.indexes.function(name)?)
    }

    /// Resolve a checked bridge target and preserve the distinction between absent and ambiguous declarations.
    pub(crate) fn function_with_uniqueness(&self, name: &str) -> Option<(CallableDeclaration<'a>, bool)> {
        let position = self.indexes.function(name)?;
        Some((
            self.functions.get(position)?,
            !self.indexes.repeated_functions.contains(&position),
        ))
    }

    /// Resolve the admitted external equations for a path without scanning other externals.
    pub(crate) fn externals_for(&self, path: &str) -> impl Iterator<Item = &'a ExternalFunction> {
        self.indexes
            .externals(path)
            .iter()
            .map(|&position| &self.externals[position])
    }
}
