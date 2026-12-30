//! One compilation's record-backed native definitions and stable rustc definition index.

use super::query_inputs::{ExternalSite, QueryInputs};
use super::{Arc, DriverError, Path, Plan, TyCtxt};
use crate::native_declarations::{CallableDeclarations, CallableHeader, DeclarationIndexes, DeclarationInputs};
use crate::native_requirements::{InjectedBody, LiftedClosure};
use crate::validation::BodyValidation;
#[cfg(test)]
use incan_mir_plan_native::AdmittedDefinition;
use incan_mir_plan_native::{Callee, Function, FunctionSlot, GenericLoan, PositionedFunction};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
#[cfg(test)]
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};

#[path = "active_checked_frames.rs"]
pub(super) mod checked_frames;
#[path = "active_plan_products.rs"]
mod products;
use products::CheckedPlanReport;

/// The fixed number of native codegen partitions; a `u64` so the partition hash is reduced the same way on every host.
const NATIVE_CGU_PARTITIONS: u64 = 16;

#[cfg(test)]
#[path = "placeholder_tests.rs"]
mod placeholder_tests;

/// The exact record input attached to one compiler definition.
#[derive(Clone)]
pub(crate) struct DefinitionInput {
    /// The plan's name for the definition; it chooses the codegen unit and carries no source position.
    name: String,
    identity: String,
    fingerprint: String,
    /// An admitted checked body supplied the producer key for this definition.
    checked_body: bool,
}

impl DefinitionInput {
    /// The record identity the definition was admitted under, such as `pub::probe::run`; a layout's is its name.
    pub(crate) fn identity(&self) -> &str {
        &self.identity
    }

    /// The bare hex digest of the definition's record input, which its tracked-input attribute carries to rustc.
    pub(crate) fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Lend the authenticated owner evidence for bodies selected by checked records.
    pub(super) fn checked_body(&self) -> Option<&str> {
        self.checked_body.then_some(&self.fingerprint)
    }

    /// The codegen unit of the definition, from its plan name: a comment that shifts byte offsets, and with them the
    /// record identity, leaves every definition in the unit it was in, so equal plans compile to equal bytes.
    pub(crate) fn partition(&self) -> usize {
        stable_partition(&self.name)
    }
}

/// One native query owner's signature inputs and constructor role survive its executable body.
pub(super) struct NativeQueryOwner {
    pub(super) name: String,
    is_async: bool,
    boxes_future: bool,
    pub(super) retained_result_source: i64,
    pub(super) generic_loans: Vec<GenericLoan>,
}

/// Exact input to the stock MIR boundary for the requested native definition.
#[derive(serde::Serialize)]
pub(super) enum MirSource<'a> {
    /// rustc owns this body, including ordinary constructor scaffolding.
    Stock,
    /// The selected Incan product supplies the frame. A captured generator also needs its injected environment.
    Frame { generator: Option<&'a Callee> },
    /// The executable frame belongs to the primary coroutine inside its stock constructor.
    Coroutine,
    /// The injected environment calls the declared generator producer.
    GeneratorCallback(&'a Callee),
    /// The injected environment calls the lifted closure using its declared capture ABI.
    ClosureCallback(&'a LiftedClosure),
}

impl NativeQueryOwner {
    /// Select the body reader without opening an executable. A stock constructor and its injected child can have
    /// distinct inputs even though they share a declaration.
    pub(super) fn mir_source<'a>(&self, injected: Option<&'a InjectedBody>, child: bool) -> MirSource<'a> {
        let generator = injected.and_then(|roles| roles.generator.as_ref());
        let closure = injected.and_then(|roles| roles.closure.as_ref());
        if child {
            if self.is_async {
                MirSource::Coroutine
            } else if let Some(generator) = generator {
                MirSource::GeneratorCallback(generator)
            } else if let Some(closure) = closure {
                MirSource::ClosureCallback(closure)
            } else {
                MirSource::Stock
            }
        } else if self.is_async || self.boxes_future || closure.is_some() || injected.is_some_and(|roles| roles.shared)
        {
            MirSource::Stock
        } else {
            MirSource::Frame { generator }
        }
    }

    /// Whether either definition will consume the owner's positioned product.
    pub(super) fn has_executable(&self, injected: Option<&InjectedBody>) -> bool {
        self.is_async || matches!(self.mir_source(injected, false), MirSource::Frame { .. })
    }
}

impl From<&Function> for NativeQueryOwner {
    /// Keep the declaration facts rustc can query after MIR owns the executable.
    fn from(function: &Function) -> Self {
        Self {
            name: function.name.clone(),
            is_async: function.is_async,
            boxes_future: function.future_callee.is_some(),
            retained_result_source: function.retained_result_source,
            generic_loans: function.generic_loans.clone(),
        }
    }
}

impl From<&CallableHeader> for NativeQueryOwner {
    /// Read native query signature adjustments from an independent checked declaration.
    fn from(header: &CallableHeader) -> Self {
        Self {
            name: header.name.clone(),
            is_async: header.is_async,
            boxes_future: header.future_callee.is_some(),
            retained_result_source: header.retained_result_source,
            generic_loans: header.generic_loans.clone(),
        }
    }
}

/// Supply the positioned executable selected by a native query owner. Declaration readers never call this source.
pub(super) trait NativeBodySource: Send + Sync {
    /// Lend the checked identity of a declared executable, when this source settles checked frames.
    fn checked_input(&self, _position: usize) -> Result<Option<&str>, String> {
        Ok(None)
    }

    /// Lend the identity of every checked frame of a library together.
    fn library_input(&self) -> Option<[u8; 32]> {
        None
    }

    /// Lend the module admissions that the unit's publication notes.
    fn plan_admissions(&self) -> Option<&incan_lowering::PlanAdmissions> {
        None
    }

    /// Transfer one body for MIR conversion without retaining a source lock across rustc queries. The caller
    /// enforces one placement per position; consuming sources may release their pending owner here.
    fn claim(&self, position: usize, declarations: &DeclarationInputs<'_>) -> Result<Arc<PositionedFunction>, String>;

    /// Read a body for optional publication or reporting. Replayable sources override this independently of native
    /// consumption. The default preserves existing claim behavior for sources without a separate report lifecycle.
    fn read(&self, position: usize, declarations: &DeclarationInputs<'_>) -> Result<Arc<PositionedFunction>, String> {
        self.claim(position, declarations)
    }
}

/// One offer per checked owner whose executable product has already been positioned.
#[cfg(test)]
pub(super) struct PositionedBodySource(pub(super) Mutex<Vec<Option<Arc<PositionedFunction>>>>);

#[cfg(test)]
impl NativeBodySource for PositionedBodySource {
    /// Transfer the selected positioned product out of its slot so another demand cannot consume it twice.
    fn claim(&self, position: usize, _: &DeclarationInputs<'_>) -> Result<Arc<PositionedFunction>, String> {
        let mut executable = self
            .0
            .lock()
            .map_err(|_| "native body provider state is unavailable".to_owned())?;
        executable
            .get_mut(position)
            .and_then(Option::take)
            .ok_or_else(|| "native body requested without a pending executable product".to_owned())
    }
}

/// What a checked body has been used for. Its settled product stays readable by position for the whole session.
#[derive(Default)]
pub(super) struct BodyUse {
    /// The body agreed with its declaration and the unit's native requirements.
    verified: AtomicBool,
    /// rustc's MIR provider took the body.
    placed: AtomicBool,
}

/// The callable declarations available to one session and any typed validation they authorize.
enum ReaderDeclarations {
    #[cfg(test)]
    Positioned {
        preflight: Option<Arc<Vec<FunctionSlot>>>,
        signatures: Arc<[FunctionSlot]>,
    },
    Checked {
        headers: Arc<[CallableHeader]>,
        library: bool,
        validation: Arc<BodyValidation>,
        report: Option<Arc<Mutex<Option<CheckedPlanReport>>>>,
        uses: Arc<[BodyUse]>,
    },
}

/// A record-backed plan reader. Missing record input keeps ordinary compilation available but makes the unit
/// ineligible for native incremental reuse.
pub(crate) struct PlanReader {
    plan: Arc<Plan>,
    declarations: ReaderDeclarations,
    /// External positions whose original checked type arguments were empty before native inference.
    inferred_externals: Option<Arc<[usize]>>,
    indexes: Arc<DeclarationIndexes>,
    open_methods: Arc<HashMap<String, HashMap<String, usize>>>,
    /// Native storage and alias symbols shared by injection and MIR call resolution.
    pub(crate) static_names: Arc<crate::static_native_names::StaticNativeNames>,
    injected_bodies: Arc<BTreeMap<String, InjectedBody>>,
    query_owners: Arc<[NativeQueryOwner]>,
    executable: Arc<dyn NativeBodySource>,
    function_inputs: Arc<HashMap<String, DefinitionInput>>,
    alias_inputs: Arc<HashMap<String, DefinitionInput>>,
    named_items: OnceLock<HashMap<String, DefId>>,
    partition: bool,
    pub(super) query_inputs: Arc<QueryInputs>,
}

impl PlanReader {
    /// Authenticate per-function products and retain the unit's indexed declarations across metadata refinement.
    #[cfg(test)]
    pub(super) fn for_unit(
        mut plan: Plan,
        indexes: DeclarationIndexes,
        injected_bodies: BTreeMap<String, InjectedBody>,
        report: Option<&Path>,
        compact: Vec<AdmittedDefinition>,
        partition: bool,
    ) -> Result<Self, String> {
        let functions = std::mem::take(&mut plan.functions);
        let (query_owners, executable): (Vec<_>, Vec<_>) = functions
            .iter()
            .map(|function| {
                let owner = NativeQueryOwner::from(&**function);
                let body = owner
                    .has_executable(injected_bodies.get(&function.name))
                    .then(|| function.share_body());
                (owner, body)
            })
            .unzip();
        let open_methods = Self::index_open_methods(functions.iter().map(|frame| frame.open_owner.as_ref()));
        let mut reader = Self {
            static_names: Arc::new(crate::static_native_names::StaticNativeNames::new(
                &plan.statics,
                &plan.exports,
            )),
            plan: Arc::new(plan),
            declarations: ReaderDeclarations::Positioned {
                preflight: Some(Arc::new(functions)),
                signatures: Arc::default(),
            },
            inferred_externals: None,
            indexes: Arc::new(indexes),
            open_methods: Arc::new(open_methods),
            injected_bodies: Arc::new(injected_bodies),
            query_owners: Arc::from(query_owners),
            executable: Arc::new(PositionedBodySource(Mutex::new(executable))),
            function_inputs: Arc::default(),
            alias_inputs: Arc::default(),
            named_items: OnceLock::new(),
            partition,
            query_inputs: Arc::default(),
        };
        let compact = reader.index_compact_definitions(compact)?;
        let strict = !compact.is_empty();
        let Some(report) = report else {
            if strict {
                return Err("compact native definitions have no native report directory".into());
            }
            return Ok(reader);
        };
        match std::fs::read(report.join(incan_mir_plan_native::native_interface_filename())) {
            Ok(bytes) => {
                let empty = incan_mir_plan_native::native_interface_plan_is_empty(bytes)
                    .map_err(|error| format!("cannot decode native-interface record: {error}"))?;
                if empty {
                    return Err("native-interface record has no encoded plan".into());
                }
                reader.function_inputs = Arc::new(reader.read_function_inputs(report, compact)?);
            }
            // Without the whole-unit interface, the report's events and definitions must name every active function;
            // otherwise the unit stays an ordinary compilation, ineligible for native incremental reuse.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match reader.read_function_inputs(report, compact) {
                    Ok(inputs) => reader.function_inputs = Arc::new(inputs),
                    Err(reason) if strict => return Err(reason),
                    Err(reason) => {
                        tracing::debug!(target: "incan::invocation", %reason, "native incremental reuse unavailable");
                        return Ok(reader);
                    }
                }
            }
            Err(error) => return Err(format!("cannot read native-interface record: {error}")),
        }
        reader.alias_inputs = Arc::new(Self::layout_inputs(&reader.plan)?);
        Ok(reader)
    }

    /// Admit a native session from checked callable headers and a body source, with no executable product roster.
    pub(super) fn for_checked_unit(
        plan: Arc<Plan>,
        headers: Arc<[CallableHeader]>,
        indexes: Arc<DeclarationIndexes>,
        executable: Arc<dyn NativeBodySource>,
        injected_bodies: Arc<BTreeMap<String, InjectedBody>>,
        kind: crate::adapter::UnitKind,
        interface_report: Option<&Path>,
        product_records: Option<&Path>,
        partition: bool,
    ) -> Result<Self, DriverError> {
        if !plan.functions.is_empty() {
            return Err(DriverError::Invocation(
                "a checked native declaration table contains executable products".into(),
            ));
        }
        let library = kind != crate::adapter::UnitKind::Program;
        let declarations = DeclarationInputs::from_parts(&plan, CallableDeclarations::Headers(&headers), &indexes);
        let validation = BodyValidation::prepare(&declarations, library)?;
        let query_owners = headers.iter().map(NativeQueryOwner::from).collect();
        let alias_inputs = Self::layout_inputs(&plan).map_err(DriverError::Invocation)?;
        let report = CheckedPlanReport::requested(interface_report, product_records)
            .map(|report| Arc::new(Mutex::new(Some(report))));
        let uses = headers.iter().map(|_| BodyUse::default()).collect();
        let open_methods = Self::index_open_methods(headers.iter().map(|header| header.open_owner.as_ref()));
        Ok(Self {
            static_names: Arc::new(crate::static_native_names::StaticNativeNames::new(
                &plan.statics,
                &plan.exports,
            )),
            plan,
            declarations: ReaderDeclarations::Checked {
                headers,
                library,
                validation: Arc::new(validation),
                report,
                uses,
            },
            inferred_externals: None,
            indexes,
            open_methods: Arc::new(open_methods),
            injected_bodies,
            query_owners,
            executable,
            function_inputs: Arc::default(),
            alias_inputs: Arc::new(alias_inputs),
            named_items: OnceLock::new(),
            partition,
            query_inputs: Arc::default(),
        })
    }

    /// Lend the production roster; eager positioned products are confined to the test harness.
    fn checked_headers(&self) -> Option<&[CallableHeader]> {
        match &self.declarations {
            ReaderDeclarations::Checked { headers, .. } => Some(headers),
            #[cfg(test)]
            ReaderDeclarations::Positioned { .. } => None,
        }
    }

    /// Fingerprint the declarations and checked body authorities that define a library's native symbols.
    pub(super) fn library_digest(&self, root: &Path) -> Result<[u8; 32], String> {
        let Some(headers) = self.checked_headers() else {
            return Err("native library metadata requires checked callable declarations".into());
        };
        let bodies = self
            .executable
            .library_input()
            .ok_or("native library metadata requires its checked body inputs")?;
        let mut digest = crate::native_plan_report::PlanDigest::new(std::io::sink());
        incan_mir_plan_native::with_logical_span_paths(root, || {
            postcard::to_io(
                &("incan.library-checked-inputs/2", &*self.plan, headers, bodies),
                &mut digest,
            )
            .map(|_| ())
            .map_err(|why| why.to_string())
        })?;
        Ok(digest.finish().1)
    }

    /// Issue independent HIR input owners for a request with an incremental session.
    pub(super) fn issue_query_inputs(&mut self) -> Result<(), String> {
        if self.alias_inputs.is_empty() {
            self.alias_inputs = Arc::new(Self::layout_inputs(&self.plan)?);
        }
        self.query_inputs = Arc::new(QueryInputs::issued(self)?);
        Ok(())
    }

    /// Whether every active function's authenticated record input was read, so native incremental reuse is sound.
    pub(super) fn has_record_inputs(&self) -> bool {
        !self.function_inputs.is_empty() || matches!(self.declarations, ReaderDeclarations::Checked { .. })
    }

    /// Resolve the leased checked input of an independently declared owner, without opening its body.
    pub(super) fn checked_body_input(&self, position: usize, owner: &str) -> Result<Option<String>, String> {
        if !matches!(self.declarations, ReaderDeclarations::Checked { .. }) {
            return Ok(None);
        }
        let input = self
            .executable
            .checked_input(position)?
            .ok_or_else(|| format!("no leased checked body input for {owner}"))?;
        Ok(Some(input.trim_start_matches("sha256:").to_owned()))
    }

    /// Validate refined declaration values at the same indexed positions as the input unit.
    pub(super) fn declarations_for<'a>(&'a self, refined: &'a Plan) -> DeclarationInputs<'a> {
        let functions = match &self.declarations {
            ReaderDeclarations::Checked { headers, .. } => CallableDeclarations::Headers(headers),
            #[cfg(test)]
            ReaderDeclarations::Positioned { preflight, signatures } => {
                CallableDeclarations::Positioned(preflight.as_deref().map_or(signatures.as_ref(), Vec::as_slice))
            }
        };
        DeclarationInputs::from_parts(refined, functions, &self.indexes)
    }

    /// Lend the preflight product roster until AST injection, metadata verification and reporting finish.
    pub(super) fn preflight_products(&self) -> &[FunctionSlot] {
        match &self.declarations {
            #[cfg(test)]
            ReaderDeclarations::Positioned { preflight, .. } => preflight.as_deref().map_or(&[], Vec::as_slice),
            ReaderDeclarations::Checked { .. } => &[],
        }
    }

    /// Keep authenticated definition inputs when native metadata refines only invocation-local plan facts.
    pub(super) fn with_plan(
        &self,
        plan: Arc<Plan>,
        inferred_externals: Option<Vec<usize>>,
    ) -> Result<Self, super::PlanError> {
        let declarations = match &self.declarations {
            #[cfg(test)]
            ReaderDeclarations::Positioned { preflight, signatures } => ReaderDeclarations::Positioned {
                preflight: preflight.clone(),
                signatures: Arc::clone(signatures),
            },
            ReaderDeclarations::Checked {
                headers,
                library,
                report,
                uses,
                ..
            } => {
                let declarations = self.declarations_for(&plan);
                ReaderDeclarations::Checked {
                    headers: Arc::clone(headers),
                    library: *library,
                    validation: Arc::new(BodyValidation::prepare(&declarations, *library)?),
                    report: report.clone(),
                    uses: Arc::clone(uses),
                }
            }
        };
        Ok(Self {
            plan,
            declarations,
            inferred_externals: inferred_externals
                .map(Arc::from)
                .or_else(|| self.inferred_externals.clone()),
            indexes: Arc::clone(&self.indexes),
            open_methods: Arc::clone(&self.open_methods),
            static_names: Arc::clone(&self.static_names),
            injected_bodies: Arc::clone(&self.injected_bodies),
            query_owners: Arc::clone(&self.query_owners),
            executable: Arc::clone(&self.executable),
            function_inputs: Arc::clone(&self.function_inputs),
            alias_inputs: Arc::clone(&self.alias_inputs),
            named_items: OnceLock::new(),
            partition: self.partition,
            query_inputs: Arc::clone(&self.query_inputs),
        })
    }

    /// Validate each authenticated compact definition against the existing indexed active plan exactly once.
    #[cfg(test)]
    fn index_compact_definitions(
        &self,
        definitions: Vec<AdmittedDefinition>,
    ) -> Result<HashMap<String, DefinitionInput>, String> {
        let mut indexed = HashMap::with_capacity(definitions.len());
        for definition in definitions {
            let function = definition.function.clone();
            let input = self.admitted_definition_input(definition, true)?;
            if indexed.insert(function.clone(), input).is_some() {
                return Err(format!("compact admission repeats native function {function}"));
            }
        }
        Ok(indexed)
    }

    /// Read authenticated function events and admitted definitions, requiring coverage of the active plan.
    #[cfg(test)]
    fn read_function_inputs(
        &self,
        report: &Path,
        compact: HashMap<String, DefinitionInput>,
    ) -> Result<HashMap<String, DefinitionInput>, String> {
        let mut inputs = HashMap::new();
        for event in incan_lowering::read_native_definition_events(report)? {
            let definition = event?;
            let function = definition.function.clone();
            let input = self.admitted_definition_input(definition, true)?;
            if inputs.insert(function.clone(), input).is_some() {
                return Err(format!("native plan report repeats function {function}"));
            }
        }
        self.read_admitted_definitions(
            report,
            incan_mir_plan_native::admitted_definitions_filename(),
            &compact,
            &mut inputs,
        )?;
        self.read_admitted_definitions(
            report,
            incan_mir_plan_native::NATIVE_DEFINITIONS.to_owned(),
            &compact,
            &mut inputs,
        )?;
        for (function, input) in compact {
            match inputs.entry(function) {
                Entry::Vacant(entry) => {
                    entry.insert(input);
                }
                Entry::Occupied(entry) => {
                    return Err(format!(
                        "native plan report repeats compact function {} as a changed event",
                        entry.key()
                    ));
                }
            }
        }
        if inputs.len() != self.query_owners.len()
            || self.query_owners.iter().any(|owner| !inputs.contains_key(&owner.name))
        {
            return Err("native plan report does not cover every active function".into());
        }
        Ok(inputs)
    }

    /// Add the definitions a report lists in `filename` for functions that reported no event: those restored from
    /// admitted module plan records, and the native definitions of helper frames and generated functions. A function
    /// that also reported an event keeps the input its event authenticated.
    #[cfg(test)]
    fn read_admitted_definitions(
        &self,
        report: &Path,
        filename: String,
        compact: &HashMap<String, DefinitionInput>,
        inputs: &mut HashMap<String, DefinitionInput>,
    ) -> Result<(), String> {
        let checked_body = filename != incan_mir_plan_native::NATIVE_DEFINITIONS;
        let path = report.join(filename);
        if !path.is_file() {
            return Ok(());
        }
        let definitions = incan_mir_plan_native::decode_admitted_definitions(
            &std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?,
        )
        .map_err(|error| format!("cannot decode {}: {error}", path.display()))?;
        for definition in definitions {
            if compact.contains_key(&definition.function) {
                return Err(format!(
                    "native plan report repeats compact function {} as a scalar definition",
                    definition.function
                ));
            }
            if inputs.contains_key(&definition.function) {
                continue;
            }
            let function = definition.function.clone();
            inputs.insert(function, self.admitted_definition_input(definition, checked_body)?);
        }
        Ok(())
    }

    /// Bind a scalar or compact product to the same exact active function and native fingerprint.
    #[cfg(test)]
    fn admitted_definition_input(
        &self,
        definition: AdmittedDefinition,
        checked_body: bool,
    ) -> Result<DefinitionInput, String> {
        if !self.contains_active_function(&definition.function) {
            return Err(format!(
                "admitted function product is outside the active plan for {}",
                definition.function
            ));
        }
        let fingerprint =
            incan_semantics_core::semantic_digest::semantic_digest(&vec![definition.key, definition.digest])
                .map_err(|error| format!("cannot fingerprint native function record: {error}"))?;
        Ok(DefinitionInput {
            name: definition.function,
            identity: definition.identity,
            fingerprint: fingerprint.trim_start_matches("sha256:").to_owned(),
            checked_body,
        })
    }

    /// Check one definition against the existing active function index.
    #[cfg(test)]
    fn contains_active_function(&self, name: &str) -> bool {
        #[cfg(test)]
        tests::record_active_function_probe();
        self.indexes.function(name).is_some()
    }

    /// Fingerprint the inputs read by the native alias query. Rustc tracks ordinary declarations and layout
    /// access separately through their HIR and ADT queries.
    fn layout_inputs(plan: &Plan) -> Result<HashMap<String, DefinitionInput>, String> {
        let mut inputs = HashMap::new();
        for layout in plan.models.iter().filter(|layout| !layout.library_item.is_empty()) {
            let fingerprint = incan_semantics_core::semantic_digest::semantic_digest(&(
                &layout.library_item,
                &layout.library_type_arguments,
            ))
            .map_err(|error| format!("cannot fingerprint native layout input: {error}"))?;
            inputs.insert(
                layout.name.clone(),
                DefinitionInput {
                    name: layout.name.clone(),
                    identity: layout.name.clone(),
                    fingerprint: fingerprint.trim_start_matches("sha256:").to_owned(),
                    checked_body: false,
                },
            );
        }
        for layout in plan
            .enums
            .iter()
            .filter(|layout| layout.carrier != crate::plan::Carrier::Declared || !layout.library_item.is_empty())
        {
            let fields: Vec<_> = layout.variants.iter().map(|variant| &variant.fields).collect();
            let fingerprint = if layout.carrier == crate::plan::Carrier::Declared {
                incan_semantics_core::semantic_digest::semantic_digest(&(
                    &layout.carrier,
                    &layout.library_item,
                    &layout.library_type_arguments,
                ))
            } else {
                incan_semantics_core::semantic_digest::semantic_digest(&(&layout.carrier, fields))
            }
            .map_err(|error| format!("cannot fingerprint native layout input: {error}"))?;
            inputs.insert(
                layout.name.clone(),
                DefinitionInput {
                    name: layout.name.clone(),
                    identity: layout.name.clone(),
                    fingerprint: fingerprint.trim_start_matches("sha256:").to_owned(),
                    checked_body: false,
                },
            );
        }
        Ok(inputs)
    }

    /// End the preflight reader's lease after validation, metadata refinement and reporting have finished.
    pub(super) fn release_preflight_bodies(&mut self) -> Result<(), DriverError> {
        #[cfg(test)]
        if let ReaderDeclarations::Positioned { preflight, signatures } = &mut self.declarations {
            let products = preflight.take().ok_or(DriverError::State)?;
            let mut products = Arc::try_unwrap(products).map_err(|_| {
                DriverError::Invocation("native preflight products still have a declaration reader".into())
            })?;
            for slot in &mut products {
                slot.release_executable();
            }
            *signatures = products.into();
        }
        Ok(())
    }

    /// Resolve a checked definition's generated environment without inspecting its executable blocks.
    pub(super) fn injected_body(&self, name: &str) -> Option<&InjectedBody> {
        self.injected_bodies.get(name)
    }

    /// Lend the owners in the same order used to index the executable leases.
    pub(super) fn query_owners(&self) -> impl Iterator<Item = &NativeQueryOwner> {
        self.query_owners.iter()
    }

    /// Select the checked external signature used for disambiguation or a call site's const-argument equation.
    /// Record order is preserved when a native metadata refinement supplies inferred type arguments.
    pub(crate) fn external(
        &self,
        tcx: TyCtxt<'_>,
        path: &str,
        types: &[crate::plan::PlanType],
        site: ExternalSite<'_>,
    ) -> Result<&crate::plan::ExternalFunction, super::PlanError> {
        let at_site = match site {
            ExternalSite::Signature => None,
            ExternalSite::Call(span) => {
                Some(self.checked_rows(self.indexes.externals_at(&self.externals, path, span), types))
            }
        };
        let declared = self.checked_rows(self.indexes.externals(path), types);
        let index = external_row(&self.externals, at_site, declared)
            .ok_or_else(|| super::PlanError::UnknownCallee(path.into()))?;
        self.query_inputs.track_external(tcx, index, site);
        Ok(&self.externals[index])
    }

    /// The external rows among `positions` whose checked type arguments are `types`, in record order.
    fn checked_rows<'p>(
        &'p self,
        positions: &'p [usize],
        types: &'p [crate::plan::PlanType],
    ) -> impl Iterator<Item = usize> + 'p {
        positions.iter().copied().filter(move |&index| {
            let external = &self.externals[index];
            let inferred = self
                .inferred_externals
                .as_deref()
                .is_some_and(|indices| indices.binary_search(&index).is_ok());
            let checked_types = if inferred {
                &[]
            } else {
                external.type_arguments.as_slice()
            };
            checked_types == types
        })
    }

    /// Select only the owner emitted for this Plan function. The process dispatcher and macro-generated items
    /// may have the same spelling without owning the record.
    pub(super) fn function_at(&self, tcx: TyCtxt<'_>, def: LocalDefId) -> Option<(usize, &NativeQueryOwner)> {
        if tcx.def_kind(def) == DefKind::AssocFn && !self.open_methods.is_empty() {
            return self.open_method_at(tcx, def);
        }
        if tcx.def_kind(def) != DefKind::Fn {
            return None;
        }
        let id = def.to_def_id();
        let name = tcx.opt_item_name(id)?;
        let parent = tcx.parent(id);
        if self.partition {
            if tcx.def_kind(parent) != DefKind::Mod || !tcx.opt_parent(parent).is_some_and(DefId::is_crate_root) {
                return None;
            }
            let partition = tcx.opt_item_name(parent).and_then(|module| {
                module
                    .as_str()
                    .strip_prefix(super::declarations::PARTITION_MODULE_PREFIX)
                    .and_then(|partition| partition.parse::<usize>().ok())
            });
            if partition != Some(self.function_partition(name.as_str())) {
                return None;
            }
        } else if !parent.is_crate_root() {
            return None;
        }
        let position = self.indexes.function(name.as_str())?;
        Some((position, self.query_owners.get(position)?))
    }

    /// Select the indexed query owner admitted by a mixed rustc binding.
    pub(super) fn query_owner(&self, name: &str) -> Option<(usize, &NativeQueryOwner)> {
        let position = self.indexes.function(name)?;
        Some((position, self.query_owners.get(position)?))
    }

    /// Index inherent callable owners independently of their executable products.
    fn index_open_methods<'a>(
        owners: impl Iterator<Item = Option<&'a incan_mir_plan_native::OpenOwner>>,
    ) -> HashMap<String, HashMap<String, usize>> {
        let mut methods = HashMap::<_, HashMap<_, _>>::new();
        for (position, owner) in owners.enumerate().filter_map(|(slot, owner)| Some((slot, owner?))) {
            methods
                .entry(owner.item.clone())
                .or_default()
                .insert(owner.method.clone(), position);
        }
        methods
    }

    /// Resolve a driver-injected inherent item's checked body by its exact local nominal and method.
    fn open_method_at(&self, tcx: TyCtxt<'_>, def: LocalDefId) -> Option<(usize, &NativeQueryOwner)> {
        let implementation = tcx.impl_of_assoc(def.to_def_id())?;
        if !matches!(tcx.def_kind(implementation), DefKind::Impl { of_trait: false }) {
            return None;
        }
        let owner = tcx.type_of(implementation).instantiate_identity().skip_normalization();
        let rustc_middle::ty::Adt(owner, _) = owner.kind() else {
            return None;
        };
        if !owner.did().is_local() {
            return None;
        }
        let methods = self.open_methods.get(tcx.item_name(owner.did()).as_str())?;
        let position = methods.get(tcx.item_name(def.to_def_id()).as_str())?;
        Some((*position, self.query_owners.get(*position)?))
    }

    /// The authenticated record input of the active function `name`, when the report supplied one.
    pub(super) fn function_input(&self, name: &str) -> Option<&DefinitionInput> {
        self.function_inputs.get(name)
    }

    /// The record input of the model or enum layout `name`, which its type alias carries as a tracked input.
    pub(super) fn alias_input(&self, name: &str) -> Option<&DefinitionInput> {
        self.alias_inputs.get(name)
    }

    /// The codegen unit of function `name`: its record input's partition, or the same stable partition of `name`
    /// itself when it has no record input.
    pub(super) fn function_partition(&self, name: &str) -> usize {
        self.function_inputs
            .get(name)
            .map(DefinitionInput::partition)
            .unwrap_or_else(|| stable_partition(name))
    }

    /// Lend the callable header selected by a native path without claiming its body.
    pub(crate) fn callable_declaration(
        &self,
        name: &str,
    ) -> Option<crate::native_declarations::CallableDeclaration<'_>> {
        self.declarations_for(self).function(name)
    }

    /// Resolve a source function in its issued namespace or an adapter bridge emitted outside the Plan's roster.
    pub(crate) fn item(&self, tcx: TyCtxt<'_>, name: &str) -> Option<DefId> {
        if super::late_hir::active() {
            return super::late_hir::item(name);
        }
        if let Some(function) = self.callable_declaration(name)
            && let Some(owner) = function.open_owner
        {
            let native = crate::callees::native_type_item(tcx, &format!("crate::{}", owner.item)).ok()?;
            return tcx
                .inherent_impls(native)
                .iter()
                .flat_map(|implementation| tcx.associated_item_def_ids(*implementation))
                .copied()
                .filter_map(DefId::as_local)
                .find(|method| {
                    self.open_method_at(tcx, *method)
                        .is_some_and(|(_, frame)| frame.name == name)
                })
                .map(LocalDefId::to_def_id);
        }
        self.named_items
            .get_or_init(|| {
                let mut items = HashMap::new();
                for item in tcx.hir_crate_items(()).free_items() {
                    let definition = item.owner_id.to_def_id();
                    if tcx.def_kind(definition) != DefKind::Fn {
                        continue;
                    }
                    let Some(symbol) = tcx.opt_item_name(definition) else {
                        continue;
                    };
                    let name = symbol.as_str();
                    if self.indexes.function(name).is_some() && self.function_at(tcx, item.owner_id.def_id).is_none() {
                        continue;
                    }
                    items.entry(name.to_owned()).or_insert(definition);
                }
                items
            })
            .get(name)
            .copied()
            .inspect(|def| {
                // This per-definition read also applies when the request-local index was already populated.
                let _ = tcx.def_kind(*def);
            })
    }

    /// Emit deterministic test evidence only when explicitly requested by the caller.
    pub(super) fn write_fingerprint_report(&self) -> Result<(), DriverError> {
        let Some(path) = incan_driver::invocation_inputs::setting("INCAN_NATIVE_FINGERPRINT_REPORT") else {
            return Ok(());
        };
        let mut rows = match &self.declarations {
            ReaderDeclarations::Checked { .. } => self.checked_fingerprint_rows().map_err(DriverError::Invocation)?,
            #[cfg(test)]
            ReaderDeclarations::Positioned { .. } => self
                .function_inputs
                .iter()
                .map(|(name, input)| {
                    format!(
                        "{}\t{}\t{}\t{}",
                        input.identity(),
                        name,
                        input.fingerprint(),
                        input.partition()
                    )
                })
                .collect::<Vec<_>>(),
        };
        rows.sort();
        std::fs::write(path, format!("{}\n", rows.join("\n")))
            .map_err(|error| DriverError::Invocation(format!("cannot write native fingerprint report: {error}")))
    }

    /// Report each executable checked owner under its native name, with the leased checked body input its tracked
    /// rustc input carries and the codegen unit its name selects.
    fn checked_fingerprint_rows(&self) -> Result<Vec<String>, String> {
        let mut rows = Vec::new();
        for (position, owner) in self.query_owners.iter().enumerate() {
            if !owner.has_executable(self.injected_bodies.get(&owner.name)) {
                continue;
            }
            if let Some(input) = self.checked_body_input(position, &owner.name)? {
                let partition = stable_partition(&owner.name);
                rows.push(format!("{}\t{}\t{input}\t{partition}", owner.name, owner.name));
            }
        }
        Ok(rows)
    }
}

/// A fixed, deterministic partition independent of declaration count and source-file ordering.
fn stable_partition(value: &str) -> usize {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in value.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    // The remainder is below the partition count, so it fits every target's `usize`.
    usize::try_from(hash % NATIVE_CGU_PARTITIONS).unwrap_or_default()
}

/// Select the external row a lookup reads: at a call site, the site's own row; otherwise, or when the site has no row
/// of its own, the declaration's first row. Lowering keeps a site's own row only where its path and type arguments
/// have more than one ABI, so a call site without a row reads the shared row only when every declared row has one
/// ABI; a missing site of a declaration with several ABIs selects no other site's equation.
fn external_row(
    externals: &[crate::plan::ExternalFunction],
    at_site: Option<impl Iterator<Item = usize>>,
    mut declared: impl Iterator<Item = usize>,
) -> Option<usize> {
    let call = at_site.is_some();
    if let Some(row) = at_site.and_then(|mut rows| rows.next()) {
        return Some(row);
    }
    let first = declared.next()?;
    let abi = |index: usize| {
        (
            &externals[index].parameters,
            &externals[index].return_type,
            externals[index].callable_loan_contract(),
        )
    };
    (!call || declared.all(|index| abi(index) == abi(first))).then_some(first)
}

impl std::ops::Deref for PlanReader {
    type Target = Plan;

    fn deref(&self) -> &Plan {
        &self.plan
    }
}

#[cfg(test)]
#[path = "active_plan_checked_source_tests.rs"]
mod checked_source_tests;

#[cfg(test)]
#[path = "active_plan_positioned_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "active_plan_external_rows_tests.rs"]
mod external_rows_tests;
