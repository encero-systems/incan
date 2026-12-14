//! One compilation's record-backed native definitions and stable rustc definition index.

use super::native_frames::{MirFrames, MirRead};
use super::query_inputs::{ExternalSite, QueryInputs};
use super::{Arc, DriverError, Path, Plan, TyCtxt};
use incan_mir_plan_native::AdmittedDefinition;
use incan_mir_plan_native::FunctionSlot;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::OnceLock;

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

    /// The codegen unit of the definition, from its plan name: a comment that shifts byte offsets, and with them the
    /// record identity, leaves every definition in the unit it was in, so equal plans compile to equal bytes.
    pub(crate) fn partition(&self) -> usize {
        stable_partition(&self.name)
    }
}

/// A record-backed plan reader. Missing record input keeps ordinary compilation available but makes the unit
/// ineligible for native incremental reuse.
pub(crate) struct PlanReader {
    plan: Plan,
    mir: Option<MirFrames>,
    original_externals: Option<Arc<Vec<crate::plan::ExternalFunction>>>,
    by_name: HashMap<String, usize>,
    open_methods: HashMap<String, HashMap<String, usize>>,
    function_inputs: HashMap<String, DefinitionInput>,
    alias_inputs: HashMap<String, DefinitionInput>,
    named_items: OnceLock<HashMap<String, DefId>>,
    partition: bool,
    pub(super) query_inputs: Arc<QueryInputs>,
}

impl PlanReader {
    /// Open the unit's records and retain its declaration namespace across metadata refinement.
    pub(super) fn for_unit(
        plan: Plan,
        report: Option<&Path>,
        compact: Vec<AdmittedDefinition>,
        partition: bool,
    ) -> Result<Self, String> {
        let mut reader = Self::new(plan, report, compact)?;
        reader.partition = partition;
        Ok(reader)
    }

    /// Issue independent HIR input owners for a request with an incremental session.
    pub(super) fn issue_query_inputs(&mut self) -> Result<(), String> {
        self.query_inputs = Arc::new(QueryInputs::issued(self)?);
        Ok(())
    }

    /// Authenticate the native-interface and every per-function product before exposing query answers.
    fn new(plan: Plan, report: Option<&Path>, compact: Vec<AdmittedDefinition>) -> Result<Self, String> {
        let mut reader = Self::with_inputs(plan, HashMap::new(), HashMap::new());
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
                reader.function_inputs = reader.read_function_inputs(report, compact)?;
            }
            // Without the whole-unit interface, the report's events and definitions must name every active function;
            // otherwise the unit stays an ordinary compilation, ineligible for native incremental reuse.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match reader.read_function_inputs(report, compact) {
                    Ok(inputs) => reader.function_inputs = inputs,
                    Err(reason) if strict => return Err(reason),
                    Err(reason) => {
                        tracing::debug!(target: "incan::invocation", %reason, "native incremental reuse unavailable");
                        return Ok(reader);
                    }
                }
            }
            Err(error) => return Err(format!("cannot read native-interface record: {error}")),
        }
        reader.alias_inputs = Self::layout_inputs(&reader.plan)?;
        Ok(reader)
    }

    /// Index the plan's functions by name, the first position winning, beside the given function and layout inputs.
    fn with_inputs(
        plan: Plan,
        function_inputs: HashMap<String, DefinitionInput>,
        alias_inputs: HashMap<String, DefinitionInput>,
    ) -> Self {
        let mut by_name = HashMap::new();
        let mut open_methods = HashMap::<_, HashMap<_, _>>::new();
        for (position, function) in plan.functions.iter().enumerate() {
            by_name.entry(function.name.to_string()).or_insert(position);
            if let Some(owner) = &function.open_owner {
                open_methods
                    .entry(owner.item.clone())
                    .or_default()
                    .insert(owner.method.clone(), position);
            }
        }
        Self {
            plan,
            mir: None,
            original_externals: None,
            by_name,
            open_methods,
            function_inputs,
            alias_inputs,
            named_items: OnceLock::new(),
            partition: false,
            query_inputs: Arc::default(),
        }
    }

    /// Whether every active function's authenticated record input was read, so native incremental reuse is sound.
    pub(super) fn has_record_inputs(&self) -> bool {
        !self.function_inputs.is_empty()
    }

    /// Keep authenticated definition inputs when native metadata refines only invocation-local plan facts.
    pub(super) fn with_plan(&self, plan: Plan) -> Self {
        let mut reader = Self::with_inputs(plan, self.function_inputs.clone(), self.alias_inputs.clone());
        // Metadata refinement needs the original external selectors, never the replaced executable frames.
        reader.original_externals = Some(
            self.original_externals
                .clone()
                .unwrap_or_else(|| Arc::new(self.plan.externals.clone())),
        );
        reader.partition = self.partition;
        reader.query_inputs = Arc::clone(&self.query_inputs);
        reader
    }

    /// Validate each authenticated compact definition against the existing indexed active plan exactly once.
    fn index_compact_definitions(
        &self,
        definitions: Vec<AdmittedDefinition>,
    ) -> Result<HashMap<String, DefinitionInput>, String> {
        let mut indexed = HashMap::with_capacity(definitions.len());
        for definition in definitions {
            let function = definition.function.clone();
            let input = self.admitted_definition_input(definition)?;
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
            let event = incan_mir_plan_native::decode_lowering_event(
                &std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?,
            )
            .map_err(|error| format!("cannot decode {}: {error}", path.display()))?;
            if event.role == "entry" {
                continue;
            }
            let product = incan_mir_plan_native::decode_plan_function_record(&event.product)
                .map_err(|error| format!("cannot decode native function product for {}: {error}", event.function))?;
            let key = incan_semantics_core::semantic_digest::semantic_digest(&product.inputs)
                .map_err(|error| format!("cannot fingerprint native function inputs: {error}"))?;
            if key.strip_prefix("sha256:") != Some(event.key.as_str()) {
                return Err(format!("native function event key differs for {}", event.function));
            }
            let digest = incan_mir_plan_native::plan_function_digest(&product.function, &product.requests)
                .map_err(|error| format!("cannot fingerprint native function product: {error}"))?;
            if digest != product.digest {
                return Err(format!("native function product digest differs for {}", event.function));
            }
            let fingerprint = incan_semantics_core::semantic_digest::semantic_digest(&vec![
                event.key.clone(),
                product.digest.clone(),
            ])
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
        if inputs.len() != self.plan.functions.len()
            || self
                .plan
                .functions
                .iter()
                .any(|value| !inputs.contains_key(&value.name))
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
            inputs.insert(function, self.admitted_definition_input(definition)?);
        }
        Ok(())
    }

    /// Bind a scalar or compact product to the same exact active function and native fingerprint.
    fn admitted_definition_input(&self, definition: AdmittedDefinition) -> Result<DefinitionInput, String> {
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
        })
    }

    /// Check one definition against the existing active function index.
    fn contains_active_function(&self, name: &str) -> bool {
        #[cfg(test)]
        tests::record_active_function_probe();
        self.by_name.contains_key(name)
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
                },
            );
        }
        Ok(inputs)
    }

    /// The active plan, for the decisions that must be made before the session's first query.
    pub(super) fn plan(&self) -> &Plan {
        &self.plan
    }

    /// Borrow an indexed declaration before its executable frames move to their rustc owners.
    pub(crate) fn declared_function(&self, name: &str) -> Option<&crate::plan::Function> {
        self.by_name
            .get(name)
            .and_then(|position| self.plan.functions.get(*position))
            .map(|slot| &**slot)
    }

    /// Return the unconsumed Plan when macro selection defers compilation before expansion.
    pub(super) fn into_plan(self) -> Plan {
        self.plan
    }

    /// Move executable frames to their selected body owners after native verification reads the complete Plan.
    pub(super) fn prepare_mir(&mut self, tcx: TyCtxt<'_>, owners: impl Iterator<Item = LocalDefId>) {
        let functions = std::mem::take(&mut self.plan.functions);
        self.mir = Some(MirFrames::new(tcx, owners, functions, &self.by_name, |def| {
            self.open_method_index(tcx, def)
        }));
    }

    /// Borrow the active signature while keeping executable lifetime independent of its metadata.
    pub(super) fn function(&self, name: &str) -> Result<Option<FunctionSlot>, DriverError> {
        let Some(&position) = self.by_name.get(name) else {
            return Ok(None);
        };
        self.function_at_index(position).map(Some)
    }

    /// Borrow an indexed callable from the appropriate phase of the Plan.
    fn function_at_index(&self, index: usize) -> Result<FunctionSlot, DriverError> {
        match &self.mir {
            Some(mir) => mir.function(index),
            None => Ok(self.plan.functions[index].clone()),
        }
    }

    /// Open the Plan frame selected by one rustc body owner.
    pub(super) fn mir_function(&self, tcx: TyCtxt<'_>, def: LocalDefId) -> Result<Option<MirRead<'_>>, DriverError> {
        match &self.mir {
            Some(mir) => mir.read(def),
            None => {
                // Metadata verification can ask for stock constant MIR before opening the native body readers.
                let Some((name, _)) = super::native_frames::owner(tcx, def) else {
                    return Ok(None);
                };
                if self.by_name.contains_key(name.as_str()) {
                    return Err(DriverError::State);
                }
                Ok(None)
            }
        }
    }

    /// Report which frames can still supply an executable to the query session.
    pub(super) fn remaining_mir(&self) -> Result<(usize, usize, usize), DriverError> {
        self.mir.as_ref().ok_or(DriverError::State)?.remaining()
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
        let original = self.original_externals.as_deref().unwrap_or(&self.plan.externals);
        let (index, _) = original
            .iter()
            .enumerate()
            .find(|(_, external)| {
                external.path == path
                    && external.type_arguments == types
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
    pub(super) fn function_name_at(&self, tcx: TyCtxt<'_>, def: LocalDefId) -> Option<rustc_span::Symbol> {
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
        self.by_name.contains_key(name.as_str()).then_some(name)
    }

    /// Resolve a driver-injected inherent item's checked body by its exact local nominal and method.
    fn open_method_index(&self, tcx: TyCtxt<'_>, def: LocalDefId) -> Option<usize> {
        if self.open_methods.is_empty() || tcx.def_kind(def) != DefKind::AssocFn {
            return None;
        }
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
        methods.get(tcx.item_name(def.to_def_id()).as_str()).copied()
    }

    /// Select the indexed signature even after native MIR takes ownership of its executable.
    pub(super) fn open_method_at(&self, tcx: TyCtxt<'_>, def: LocalDefId) -> Option<FunctionSlot> {
        let position = self.open_method_index(tcx, def)?;
        Some(
            self.function_at_index(position)
                .unwrap_or_else(|error| tcx.dcx().fatal(error.to_string())),
        )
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
        if super::late_hir::active() {
            return super::late_hir::item(name);
        }
        if let Some(function) = self
            .function(name)
            .unwrap_or_else(|error| tcx.dcx().fatal(error.to_string()))
            && let Some(owner) = &function.open_owner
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
                        .is_some_and(|frame| frame.name == name)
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
                    if self.by_name.contains_key(name) && self.function_name_at(tcx, item.owner_id.def_id).is_none() {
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
mod tests {
    use super::PlanReader;
    use crate::plan::{Function, Plan, PlanType, Terminator, TerminatorKind};
    use incan_mir_plan_native::{
        AdmittedDefinition, BasicBlock, Local, NATIVE_DEFINITIONS, NativeInterface, admitted_definitions_filename,
        decode_lowering_event, decode_plan_function_record, decode_plan_module, decode_product,
        encode_admitted_definitions, encode_native_interface, encode_record_plan, native_interface_filename,
        source_span,
    };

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
        let reader = PlanReader::new(plan(&names), Some(report.path()), Vec::new())?;
        assert_eq!(
            ACTIVE_FUNCTION_PROBES.replace(0),
            names.len(),
            "native admission must make one indexed membership probe per definition"
        );
        assert!(reader.has_record_inputs());
        assert!(names.iter().all(|name| reader.function_input(name).is_some()));
        std::fs::write(report.path().join(NATIVE_DEFINITIONS), definitions(&names[..1])?)?;
        let partial = PlanReader::new(plan(&names), Some(report.path()), Vec::new())?;
        assert!(!partial.has_record_inputs());
        Ok(())
    }

    /// Admit selected ordinary and synthetic native functions through one indexed reader with either report form.
    #[test]
    fn compact_members_and_helpers_cover_the_plan_with_both_report_forms() -> Result<(), Box<dyn std::error::Error>> {
        let bytes = include_bytes!("../fixtures/plan_module_selection/70726f6265.incnmodule.positioned");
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
            let read = |compact| PlanReader::new(plan.clone(), Some(report.path()), compact);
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
                    .functions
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
