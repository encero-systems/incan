//! One compilation's record-backed native definitions and stable rustc definition index.

use super::query_inputs::{ExternalSite, QueryInputs};
use super::{Arc, DriverError, Path, Plan, TyCtxt};
use crate::native_declarations::{CallableDeclarations, CallableHeader, DeclarationIndexes, DeclarationInputs};
use crate::native_requirements::{InjectedBody, LiftedClosure};
use crate::validation::BodyValidation;
use incan_mir_plan_native::{AdmittedDefinition, Callee, Function, FunctionSlot, GenericLoan, PositionedFunction};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

#[path = "active_checked_frames.rs"]
pub(super) mod checked_frames;
#[path = "active_plan_products.rs"]
mod products;
use products::CheckedPlanReport;

/// The fixed number of native codegen partitions; a `u64` so the partition hash is reduced the same way on every host.
const NATIVE_CGU_PARTITIONS: u64 = 16;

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
    /// Lend the checked identity when this source owns a declared executable that is still pending.
    fn checked_input(&self, _position: usize) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Move any compact module admissions into the request's ordered publication.
    fn take_plan_admissions(&self) -> Result<incan_lowering::PlanAdmissions, String> {
        Ok(incan_lowering::PlanAdmissions::default())
    }

    /// Claim one body for MIR conversion without retaining a source lock across rustc queries.
    fn claim(
        &self,
        position: usize,
        declarations: &DeclarationInputs<'_>,
    ) -> Result<Arc<PositionedFunction>, NativeBodyError>;
}

/// A pending source can refuse during checked lowering or fail native admission for the requested owner.
#[derive(Debug, thiserror::Error)]
pub(super) enum NativeBodyError {
    /// Loss of the checked authority or a mismatch with the native declaration roster.
    #[error("{0}")]
    Admission(String),
    /// The original typed lowering refusal, including the authoring site.
    #[error("{reason}")]
    Lowering {
        owner: usize,
        reason: incan_lowering::LoweringError,
    },
}

impl From<String> for NativeBodyError {
    /// Keep a reader or placement error on its requested native declaration.
    fn from(reason: String) -> Self {
        Self::Admission(reason)
    }
}

/// One offer per checked owner whose executable product has already been positioned.
struct PositionedBodySource(Mutex<Vec<Option<Arc<PositionedFunction>>>>);

impl NativeBodySource for PositionedBodySource {
    /// Transfer the selected positioned product out of its slot so another demand cannot consume it twice.
    fn claim(&self, position: usize, _: &DeclarationInputs<'_>) -> Result<Arc<PositionedFunction>, NativeBodyError> {
        let mut executable = self
            .0
            .lock()
            .map_err(|_| "native body provider state is unavailable".to_owned())?;
        executable.get_mut(position).and_then(Option::take).ok_or_else(|| {
            "native body requested without a pending executable product"
                .to_owned()
                .into()
        })
    }
}

/// The callable declarations available to one session and any typed validation they authorize.
enum ReaderDeclarations {
    Positioned(Option<Arc<Vec<FunctionSlot>>>),
    Checked {
        headers: Arc<[CallableHeader]>,
        library: bool,
        validation: Arc<BodyValidation>,
        report: Option<Arc<Mutex<Option<CheckedPlanReport>>>>,
        placements: Arc<[Mutex<Option<Result<(), super::PlanError>>>]>,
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
        let mut reader = Self {
            static_names: Arc::new(crate::static_native_names::StaticNativeNames::new(
                &plan.statics,
                &plan.exports,
            )),
            plan: Arc::new(plan),
            declarations: ReaderDeclarations::Positioned(Some(Arc::new(functions))),
            inferred_externals: None,
            indexes: Arc::new(indexes),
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
                let interface = incan_mir_plan_native::decode_native_interface(&bytes)
                    .map_err(|error| format!("cannot decode native-interface record: {error}"))?;
                if interface.plan.is_empty() {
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
        plan: Plan,
        headers: Vec<CallableHeader>,
        executable: Arc<dyn NativeBodySource>,
        injected_bodies: BTreeMap<String, InjectedBody>,
        kind: crate::adapter::UnitKind,
        interface_report: Option<&Path>,
        product_records: Option<&Path>,
    ) -> Result<Self, DriverError> {
        if !plan.functions.is_empty() {
            return Err(DriverError::Invocation(
                "a checked native declaration table contains executable products".into(),
            ));
        }
        let indexes = DeclarationIndexes::for_names(headers.iter().map(|header| header.name.as_str()), &plan.externals);
        let library = kind != crate::adapter::UnitKind::Program;
        let declarations = DeclarationInputs::from_parts(&plan, CallableDeclarations::Headers(&headers), &indexes);
        let validation = BodyValidation::prepare(&declarations, library)?;
        let query_owners = headers.iter().map(NativeQueryOwner::from).collect();
        let alias_inputs = Self::layout_inputs(&plan).map_err(DriverError::Invocation)?;
        let report = CheckedPlanReport::requested(headers.len(), interface_report, product_records)
            .map_err(DriverError::Invocation)?
            .map(|report| Arc::new(Mutex::new(Some(report))));
        let placements = (0..headers.len()).map(|_| Mutex::new(None)).collect();
        Ok(Self {
            static_names: Arc::new(crate::static_native_names::StaticNativeNames::new(
                &plan.statics,
                &plan.exports,
            )),
            plan: Arc::new(plan),
            declarations: ReaderDeclarations::Checked {
                headers: headers.into(),
                library,
                validation: Arc::new(validation),
                report,
                placements,
            },
            inferred_externals: None,
            indexes: Arc::new(indexes),
            injected_bodies: Arc::new(injected_bodies),
            query_owners,
            executable,
            function_inputs: Arc::default(),
            alias_inputs: Arc::new(alias_inputs),
            named_items: OnceLock::new(),
            partition: kind == crate::adapter::UnitKind::Program,
            query_inputs: Arc::default(),
        })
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
            ReaderDeclarations::Positioned(_) => CallableDeclarations::Positioned(self.preflight_products()),
        };
        DeclarationInputs::from_parts(refined, functions, &self.indexes)
    }

    /// Lend the preflight product roster until AST injection, metadata verification and reporting finish.
    pub(super) fn preflight_products(&self) -> &[FunctionSlot] {
        match &self.declarations {
            ReaderDeclarations::Positioned(products) => products.as_deref().map_or(&[], Vec::as_slice),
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
            ReaderDeclarations::Positioned(products) => ReaderDeclarations::Positioned(products.clone()),
            ReaderDeclarations::Checked {
                headers,
                library,
                report,
                placements,
                ..
            } => {
                let declarations = self.declarations_for(&plan);
                ReaderDeclarations::Checked {
                    headers: Arc::clone(headers),
                    library: *library,
                    validation: Arc::new(BodyValidation::prepare(&declarations, *library)?),
                    report: report.clone(),
                    placements: Arc::clone(placements),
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
    fn read_function_inputs(
        &self,
        report: &Path,
        compact: HashMap<String, DefinitionInput>,
    ) -> Result<HashMap<String, DefinitionInput>, String> {
        let mut paths = std::fs::read_dir(report)
            .map_err(|error| format!("cannot read native plan report: {error}"))?
            .map(|entry| {
                entry
                    .map(|value| value.path())
                    .map_err(|error| format!("cannot list {}: {error}", report.display()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        paths.sort();
        let mut inputs = HashMap::new();
        for path in paths {
            if path.extension().and_then(|value| value.to_str()) != Some("event") {
                continue;
            }
            let Some(event) = incan_lowering::read_native_definition_event(&path)? else {
                continue;
            };
            let fingerprint = incan_semantics_core::semantic_digest::semantic_digest(&vec![event.key, event.digest])
                .map_err(|error| format!("cannot fingerprint native function record: {error}"))?;
            if !self.contains_active_function(&event.function) {
                return Err(format!(
                    "native function product is outside the active plan for {}",
                    event.function
                ));
            }
            if inputs
                .insert(
                    event.function.clone(),
                    DefinitionInput {
                        name: event.function.clone(),
                        identity: event.identity,
                        fingerprint: fingerprint.trim_start_matches("sha256:").to_owned(),
                        checked_body: true,
                    },
                )
                .is_some()
            {
                return Err(format!("native plan report repeats function {}", event.function));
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
        let ReaderDeclarations::Positioned(preflight) = &mut self.declarations else {
            return Ok(());
        };
        let products = preflight.take().ok_or(DriverError::State)?;
        let products = Arc::try_unwrap(products)
            .map_err(|_| DriverError::Invocation("native preflight products still have a declaration reader".into()))?;
        drop(products);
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
        let index = self
            .indexes
            .externals(path)
            .iter()
            .copied()
            .find(|&index| {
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
                    && match site {
                        ExternalSite::Signature => true,
                        ExternalSite::Call(span) => external.span == *span,
                    }
            })
            .ok_or_else(|| super::PlanError::UnknownCallee(path.into()))?;
        self.query_inputs.track_external(tcx, index, site);
        Ok(&self.externals[index])
    }

    /// Select only the owner emitted for this Plan function. The process dispatcher and macro-generated items
    /// may have the same spelling without owning the record.
    pub(super) fn function_at(&self, tcx: TyCtxt<'_>, def: LocalDefId) -> Option<(usize, &NativeQueryOwner)> {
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

    /// Resolve a source function in its issued namespace or an adapter bridge emitted outside the Plan's roster.
    pub(crate) fn item(&self, tcx: TyCtxt<'_>, name: &str) -> Option<DefId> {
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
                tcx.def_kind(*def);
            })
    }

    /// Emit deterministic test evidence only when explicitly requested by the caller.
    pub(super) fn write_fingerprint_report(&self) -> Result<(), DriverError> {
        let Some(path) = incan_driver::invocation_inputs::setting("INCAN_NATIVE_FINGERPRINT_REPORT") else {
            return Ok(());
        };
        let mut rows = self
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
            .collect::<Vec<_>>();
        rows.sort();
        std::fs::write(path, format!("{}\n", rows.join("\n")))
            .map_err(|error| DriverError::Invocation(format!("cannot write native fingerprint report: {error}")))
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
mod tests {
    use super::super::{COMPILATION, Callbacks, compilation_arguments};
    use super::super::{active_plan, external_verification};
    use super::PlanReader;
    use crate::plan::{Callee, CalleeKind, Function, Parameter, Plan, PlanType, Terminator, TerminatorKind, Unwind};
    use incan_driver::invocation_inputs::{InvocationInputs, InvocationScope};
    use incan_driver::unit::UnitKind;
    use incan_mir_plan_native::{
        AdmittedDefinition, BasicBlock, Local, NATIVE_DEFINITIONS, NativeInterface, admitted_definitions_filename,
        decode_lowering_event, decode_plan_function_record, decode_plan_module, decode_product,
        encode_admitted_definitions, encode_native_interface, encode_record_plan, native_interface_filename,
        source_span,
    };
    use incan_mir_plan_native::{Constant, Operand, OperandKind, RvalueKind, assign, block, place};
    use rustc_driver::{Callbacks as RustcCallbacks, Compilation};
    use rustc_hir::def::DefKind;
    use rustc_interface::interface;
    use rustc_middle::ty::TyCtxt;
    use std::sync::Arc;

    /// Drive two real native query demands after the production callbacks finish preflight.
    struct OrderedProducts {
        native: Callbacks,
        order: [&'static str; 2],
        bodies: std::collections::BTreeMap<String, std::sync::Weak<incan_mir_plan_native::PositionedFunction>>,
        witnessed: bool,
    }

    impl OrderedProducts {
        /// Demand the stock constructor and its injected callback while the lifted evaluator is a separate owner.
        fn request_environment(reader: &PlanReader, tcx: TyCtxt<'_>) {
            let constructor = reader
                .item(tcx, "factory")
                .and_then(|item| item.as_local())
                .unwrap_or_else(|| tcx.dcx().fatal("missing the closure constructor"));
            let callback = tcx
                .hir_body_owners()
                .find(|owner| {
                    tcx.def_kind(*owner) == DefKind::Closure
                        && tcx.parent(owner.to_def_id()).as_local() == Some(constructor)
                })
                .unwrap_or_else(|| tcx.dcx().fatal("missing the injected closure body"));
            tcx.mir_built(constructor);
            tcx.mir_built(callback);
        }
    }

    impl RustcCallbacks for OrderedProducts {
        /// Install the production query providers and the prepared reader.
        fn config(&mut self, config: &mut interface::Config) {
            self.native.config(config);
        }

        /// Inject the same declarations for both demand orders.
        fn after_crate_root_parsing(
            &mut self,
            compiler: &interface::Compiler,
            krate: &mut rustc_ast::Crate,
        ) -> Compilation {
            self.native.after_crate_root_parsing(compiler, krate)
        }

        /// Observe ownership at each actual MIR allocation boundary, before rustc can ask for the next body.
        fn after_expansion(&mut self, compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
            let outcome = self.native.after_expansion(compiler, tcx);
            let reader = active_plan().unwrap_or_else(|error| tcx.dcx().fatal(error.to_string()));
            assert!(
                reader.preflight_products().is_empty(),
                "native preflight still owns the executable frames"
            );
            let observe = |name| -> Result<_, String> {
                let def = reader
                    .item(tcx, name)
                    .and_then(|def| def.as_local())
                    .ok_or_else(|| format!("missing compiler definition {name}"))?;
                let body = self
                    .bodies
                    .get(name)
                    .ok_or_else(|| format!("owner {name} has no pending body"))?;
                if body.upgrade().is_none() {
                    return Err(format!("owner {name} released its pending body before MIR"));
                }
                Ok((def, body))
            };
            let (first, first_body) = observe(self.order[0]).unwrap_or_else(|error| tcx.dcx().fatal(error));
            let (second, second_body) = observe(self.order[1]).unwrap_or_else(|error| tcx.dcx().fatal(error));
            if self.order[0] == "answer" {
                Self::request_environment(&reader, tcx);
                assert!(
                    first_body.upgrade().is_some(),
                    "the native callback took its lifted evaluator"
                );
            }
            tcx.mir_built(first);
            assert!(
                first_body.upgrade().is_none(),
                "rustc holds MIR but the first product is still live"
            );
            assert!(
                second_body.upgrade().is_some(),
                "the independent product was opened before its request"
            );
            if self.order[1] == "answer" {
                Self::request_environment(&reader, tcx);
                assert!(
                    second_body.upgrade().is_some(),
                    "the native callback took its lifted evaluator"
                );
            }
            tcx.mir_built(second);
            assert!(
                second_body.upgrade().is_none(),
                "the second product outlived its MIR allocation"
            );
            self.witnessed = true;
            outcome
        }

        /// Keep production analysis and code generation for the compared library.
        fn after_analysis(&mut self, compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
            self.native.after_analysis(compiler, tcx)
        }
    }

    /// Form two independent scalar owners and a closure constructor whose injected callback calls one of them.
    fn lease_test_plan(file: &std::path::Path) -> Plan {
        let span = incan_mir_plan_native::source_span(&file.to_string_lossy(), 1, 1);
        let captured = Parameter {
            name: "captured".into(),
            ty: PlanType::Int,
            span: span.clone(),
        };
        let mut functions: Vec<_> = [("answer", 42), ("independent", 7)]
            .into_iter()
            .map(|(name, value)| {
                let statement = assign(
                    place(0, &span),
                    RvalueKind::Use(Operand {
                        kind: OperandKind::Literal(Constant::Int(value)),
                        span: span.clone(),
                    }),
                    &span,
                );
                let mut function = Function::new(
                    name.into(),
                    Vec::new(),
                    PlanType::Int,
                    vec![Local {
                        ty: PlanType::Int,
                        span: span.clone(),
                    }],
                    vec![block(vec![statement], TerminatorKind::Return, &span)],
                    span.clone(),
                );
                if name == "answer" {
                    function.parameters.push(captured.clone());
                    function.locals.push(Local {
                        ty: PlanType::Int,
                        span: span.clone(),
                    });
                }
                function
            })
            .collect();
        let callable = PlanType::Closure(vec![PlanType::Int]);
        let constructor = TerminatorKind::Call(
            Callee {
                kind: CalleeKind::ClosureBody("answer".into(), 1),
                span: span.clone(),
            },
            vec![Operand {
                kind: OperandKind::Copy(place(1, &span)),
                span: span.clone(),
            }],
            place(0, &span),
            1,
            Unwind::Continue,
        );
        functions.push(Function::new(
            "factory".into(),
            vec![captured],
            callable.clone(),
            vec![
                Local {
                    ty: callable,
                    span: span.clone(),
                },
                Local {
                    ty: PlanType::Int,
                    span: span.clone(),
                },
            ],
            vec![
                block(Vec::new(), constructor, &span),
                block(Vec::new(), TerminatorKind::Return, &span),
            ],
            span.clone(),
        ));
        Plan::new(Vec::new(), Vec::new(), functions, Vec::new(), span)
    }

    /// Check real MIR allocation retires only the named owner and preserves bytes in either request order.
    #[test]
    fn native_products_release_at_mir_allocation_in_either_request_order() -> Result<(), Box<dyn std::error::Error>> {
        let _compilation = COMPILATION.lock().map_err(|error| error.to_string())?;
        let identity = crate::identity::verify_loaded_test_sysroot()?;
        let directory = tempfile::tempdir()?;
        let native_report = directory.path().join("native.tsv");
        let _settings = InvocationScope::enter(InvocationInputs {
            oven: String::new(),
            temporary: directory.path().to_string_lossy().into_owned(),
            environment: [(
                "INCAN_NATIVE_PLAN_REPORT".into(),
                native_report.to_string_lossy().into_owned(),
            )]
            .into(),
        });
        let source = directory.path().join("source.incn");
        std::fs::write(
            &source,
            "def answer(captured: int) -> int:\n    return 42\n\ndef independent() -> int:\n    return 7\n",
        )?;
        let output = directory.path().join("liblease_orders.rlib");
        let report = directory.path().join("records");
        std::fs::create_dir(&report)?;
        let args = compilation_arguments("lease_orders", &output, &identity, UnitKind::Library, false, &[]);
        let mut previous = None;
        for order in [["answer", "independent"], ["independent", "answer"]] {
            let plan = lease_test_plan(&source);
            let names: Vec<_> = plan.functions.iter().map(|frame| frame.name.as_str()).collect();
            std::fs::write(report.join(NATIVE_DEFINITIONS), definitions(&names)?)?;
            let bodies = plan
                .functions
                .iter()
                .map(|frame| (frame.name.clone(), Arc::downgrade(&frame.share_body())))
                .collect();
            let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
            super::super::validate_compile_plan(&plan, &indexes, UnitKind::Library, "lease_orders")?;
            let mut requirements = crate::native_requirements::NativeRequirements::from_plan(&plan);
            let mut reader = PlanReader::for_unit(
                plan,
                indexes,
                std::mem::take(&mut requirements.injected_bodies),
                Some(&report),
                Vec::new(),
                false,
            )?;
            assert!(reader.has_record_inputs(), "the request-order test lost tracked inputs");
            reader.issue_query_inputs()?;
            let mut callbacks = OrderedProducts {
                native: Callbacks {
                    features: Vec::new(),
                    library_facades: Vec::new(),
                    search: Vec::new(),
                    shared: Vec::new(),
                    development: false,
                    loaded: Vec::new(),
                    timing: crate::native_timing::Timing::requested(),
                    rustc_started: std::time::Instant::now(),
                    codegen_started: None,
                    completed_objects: None,
                    partition: false,
                    reader: Some(Arc::new(reader)),
                    requirements,
                    plan_report: None,
                    external_verification: external_verification::VerifiedExternals::empty(),
                },
                order,
                bodies,
                witnessed: false,
            };
            rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks))
                .map_err(|_| "native body request order test did not compile")?;
            assert!(callbacks.witnessed);
            let produced = std::fs::read(&output)?;
            let reported = std::fs::read(&native_report)?;
            assert!(reported.starts_with(b"incan-native-plan-report\t2\nplan-postcard\t"));
            if let Some((expected_artifact, expected_report)) = &previous {
                assert_eq!(
                    &produced, expected_artifact,
                    "native artifact changed with body request order"
                );
                assert_eq!(
                    &reported, expected_report,
                    "native Plan report changed with body request order"
                );
            }
            previous = Some((produced, reported));
        }
        Ok(())
    }

    thread_local! {
        static ACTIVE_FUNCTION_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Count each membership comparison on the native definition admission route.
    pub(super) fn record_active_function_probe() {
        ACTIVE_FUNCTION_PROBES.with(|probes| probes.set(probes.get() + 1));
    }

    fn plan(names: &[&str]) -> Plan {
        let span = source_span("reader.incn", 1, 1);
        let functions = names
            .iter()
            .map(|name| {
                Function::new(
                    (*name).into(),
                    Vec::new(),
                    PlanType::Unit,
                    Vec::new(),
                    Vec::new(),
                    span.clone(),
                )
            })
            .collect();
        Plan::new(Vec::new(), Vec::new(), functions, Vec::new(), span)
    }

    /// Open the fixture with the same declaration lookup as an ordinary compilation.
    fn fixture_reader(
        plan: Plan,
        report: &std::path::Path,
        compact: Vec<AdmittedDefinition>,
    ) -> Result<PlanReader, String> {
        let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
        PlanReader::for_unit(plan, indexes, Default::default(), Some(report), compact, false)
    }

    fn definitions(names: &[&str]) -> Result<Vec<u8>, String> {
        let listed: Vec<AdmittedDefinition> = names
            .iter()
            .map(|name| AdmittedDefinition {
                function: (*name).into(),
                identity: (*name).into(),
                key: "content".into(),
                digest: format!("sha256:{name}"),
            })
            .collect();
        encode_admitted_definitions(&listed)
    }

    /// A unit without a native-interface record still gives every function its record input when the report's native
    /// definitions name them all, so native incremental reuse can track each definition; a report naming only some
    /// keeps the unit an ordinary compilation.
    #[test]
    fn native_definitions_give_every_function_an_input_without_an_interface() -> Result<(), Box<dyn std::error::Error>>
    {
        let report = tempfile::tempdir()?;
        let names = ["main", "__incan_closure_main_0"];
        std::fs::write(report.path().join(NATIVE_DEFINITIONS), definitions(&names)?)?;
        ACTIVE_FUNCTION_PROBES.set(0);
        let reader = fixture_reader(plan(&names), report.path(), Vec::new())?;
        assert_eq!(
            ACTIVE_FUNCTION_PROBES.replace(0),
            names.len(),
            "native admission must make one indexed membership probe per definition"
        );
        assert!(reader.has_record_inputs());
        assert!(names.iter().all(|name| reader.function_input(name).is_some()));
        std::fs::write(report.path().join(NATIVE_DEFINITIONS), definitions(&names[..1])?)?;
        let partial = fixture_reader(plan(&names), report.path(), Vec::new())?;
        assert!(!partial.has_record_inputs());
        Ok(())
    }

    /// Admit selected ordinary and synthetic native functions through one indexed reader with either report form.
    #[test]
    fn compact_members_and_helpers_cover_the_plan_with_both_report_forms() -> Result<(), Box<dyn std::error::Error>> {
        let bytes = include_bytes!("../../tests/fixtures/plan_module_selection/70726f6265.incnmodule.positioned");
        let page = decode_plan_module(bytes)?;
        let [member] = page.functions.as_slice() else {
            return Err("the selected probe fixture must hold one function".into());
        };
        let event = decode_lowering_event(&member.event)?;
        let product = decode_plan_function_record(&event.product)?;
        assert_eq!(event.identity, member.symbol);
        assert_ne!(member.identity, member.symbol);
        let (function, externals) = decode_product(&product.function, &[])?;
        let mut plan = plan(&["__incan_probe_helper"]);
        let helper = plan.functions[0].make_mut();
        helper.locals.push(Local {
            ty: PlanType::Unit,
            span: helper.span.clone(),
        });
        helper.blocks.push(BasicBlock {
            statements: Vec::new(),
            terminator: Terminator {
                kind: TerminatorKind::Return,
                span: helper.span.clone(),
            },
            cleanup: false,
            span: helper.span.clone(),
        });
        plan.functions.push(function.into());
        plan.externals = externals;
        let compact = AdmittedDefinition {
            function: member.function.clone(),
            identity: member.symbol.clone(),
            key: event.key.clone(),
            digest: product.digest,
        };
        let fingerprint =
            incan_semantics_core::semantic_digest::semantic_digest(&vec![compact.key.clone(), compact.digest.clone()])?;
        let interface = encode_native_interface(&NativeInterface {
            plan: encode_record_plan(&plan)?,
        })?;
        for with_interface in [false, true] {
            let report = tempfile::tempdir()?;
            std::fs::write(
                report.path().join(NATIVE_DEFINITIONS),
                definitions(&["__incan_probe_helper"])?,
            )?;
            if with_interface {
                std::fs::write(report.path().join(native_interface_filename()), &interface)?;
            }
            ACTIVE_FUNCTION_PROBES.set(0);
            let read = |compact| fixture_reader(plan.clone(), report.path(), compact);
            let reader = read(vec![compact.clone()])?;
            let names = ["__incan_probe_helper", "probe_run"];
            let covered = names
                .iter()
                .filter(|name| reader.function_input(name).is_some())
                .count();
            assert_eq!(
                covered, 2,
                "the native reader covered {covered} definitions, expected 2"
            );
            assert_eq!(ACTIVE_FUNCTION_PROBES.replace(0), 2);
            let input = reader
                .function_input("probe_run")
                .ok_or("the selected function has no input")?;
            assert_eq!(input.identity(), "pub::probe::run");
            assert_eq!(input.fingerprint(), fingerprint.trim_start_matches("sha256:"));
            assert_eq!(
                reader
                    .preflight_products()
                    .iter()
                    .map(|function| function.name.as_str())
                    .collect::<Vec<_>>(),
                names
            );

            let mut outside = compact.clone();
            outside.function = "outside_active_plan".into();
            assert!(matches!(read(vec![outside]), Err(reason) if reason.contains("outside the active plan")));
            assert!(matches!(
                read(vec![compact.clone(), compact.clone()]),
                Err(reason) if reason.contains("repeats native function")
            ));
            let scalar_path = report.path().join(admitted_definitions_filename());
            let mut scalar = compact.clone();
            scalar.identity = "legacy::probe::run".into();
            std::fs::write(&scalar_path, encode_admitted_definitions(&[scalar])?)?;
            assert!(matches!(
                read(vec![compact.clone()]),
                Err(reason) if reason.contains("repeats compact function")
            ));
            std::fs::write(report.path().join(format!("{}.event", compact.key)), &member.event)?;
            let legacy = read(Vec::new())?;
            let input = legacy
                .function_input("probe_run")
                .ok_or("legacy event input was lost")?;
            assert_eq!(input.identity(), "pub::probe::run");
            assert_eq!(input.fingerprint(), fingerprint.trim_start_matches("sha256:"));
            std::fs::remove_file(&scalar_path)?;
            assert!(
                matches!(read(vec![compact.clone()]), Err(reason) if reason.contains("as a changed event")),
                "a changed event superseded an authenticated compact definition"
            );
        }
        Ok(())
    }
}
