//! The retained inputs ordered by the native planner, apart from independently selected executable scopes.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParamDefault, DefaultComputation, SharedIdentities, StaticInitializer,
};
use incan_semantics_core::executable_representation::{decode_module, executable_owner_scopes};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolNamespace};
use internal_models::MappedView;
use internal_models_native::namespace_nominal_records::{FrameCarrierRead, FrameMemberReceiver, NominalFrameFacts};

use crate::body_ir::{CallRebindings, apply_default_call_rebindings};
use crate::checker_records::{NamespaceDeclarationUse, NamespacePlanningError};

use super::{ExecutableScopeRecords, validate_scope_slots};

mod typed;
use typed::{TypedRoster, encode_defaults, encode_roster};
mod positioned;
pub use positioned::PositionedDeclarations;

const SCOPE_DIRECTORY_VERSION: u32 = 1;
const LAYOUT_BINDINGS_VERSION: u32 = 2;
const COMPACT_SCOPE_VERSION: u32 = 3;
const DECORATED_SCOPE_VERSION: u32 = 4;
const STATIC_ROLE_VERSION: u32 = 5;
const DECORATED_EXECUTION_VERSION: u32 = 6;
const TYPED_ROSTER_VERSION: u32 = 7;

/// Publish the planner's frame order and layout tables under the kernel's versioned
/// checked-module codec. Keep executable statements and full nominal environments with their own graph records.
/// Ordinary callable defaults travel beside the roster and are read when a call omits an argument.
pub fn encode_namespace_plan_roster(
    source: &str,
    module: &mut BodyIrModule,
    scopes: &ExecutableScopeRecords,
    nominal_frames: &[NominalFrameFacts],
) -> Result<Vec<u8>, String> {
    let owner_count = executable_owner_scopes(module).count();
    if source.is_empty() {
        return Err("planning scope directory differs from its checked module".into());
    }
    // Transfer needs the graph digests for visible owners and computed statics. Keep the scope bytes in the graph.
    let slots = scopes
        .slots
        .get(..owner_count)
        .ok_or("planning scope directory does not cover its checked owners")?;
    let count = slots.iter().copied().max().map_or(0, |slot| slot.saturating_add(1));
    let digests = scopes
        .digests
        .get(..count)
        .ok_or("planning scope slots do not name retained digests")?;
    validate_scope_slots(digests, slots)?;
    let static_range = super::static_initializer_scope_range(module, scopes.slots.len())?;
    let mut complete_slots = slots.to_vec();
    let mut complete_digests = digests.to_vec();
    let mut static_slots = BTreeMap::new();
    for &slot in &scopes.slots[static_range] {
        let compact_slot = if slot < count {
            slot
        } else {
            *static_slots.entry(slot).or_insert_with(|| {
                let position = complete_digests.len();
                complete_digests.push(scopes.digests[slot].clone());
                position
            })
        };
        complete_slots.push(compact_slot);
    }
    let defaults = encode_defaults(module)?;
    let bodies: Vec<_> = module.bodies.iter_mut().map(take_body_execution).collect();
    let statics: Vec<_> = computed_static_bodies(module).map(take_body_execution).collect();
    let decorators: Vec<_> = decorated_bodies(module).map(take_body_execution).collect();
    let default_statements = take_default_statements(module);
    // Decorator original scope slots follow these scopes in the directory.
    let projected_scopes = compact_frame_scopes(module, nominal_frames)
        .into_iter()
        .chain(compact_layout_scopes(module));
    let bindings: Vec<_> = executable_owner_scopes(module)
        .zip(projected_scopes)
        .map(|(scope, projection)| std::mem::replace(scope, projection))
        .collect();
    let encoded = encode_roster(source, module, &complete_digests, &complete_slots, defaults);
    for (default, statements) in ordinary_defaults_mut(module).zip(default_statements) {
        default.stmts = statements;
    }
    for (body, execution) in module.bodies.iter_mut().zip(bodies) {
        restore_body_execution(body, execution);
    }
    for (body, execution) in computed_static_bodies(module).zip(statics) {
        restore_body_execution(body, execution);
    }
    for (body, execution) in decorated_bodies(module).zip(decorators) {
        restore_body_execution(body, execution);
    }
    for (scope, original) in executable_owner_scopes(module).zip(bindings) {
        *scope = original;
    }
    encoded
}

/// A body's executable fields move out while its checked declaration is encoded, then return to the producer.
pub(super) type BodyExecution = (
    Arc<incan_semantics_core::body_ir::Block>,
    Vec<incan_semantics_core::body_ir::PanicFact>,
    Vec<incan_semantics_core::body_ir::ScopeInfo>,
);

/// Move the body payload without reading or copying any statements.
pub(super) fn take_body_execution(body: &mut Body) -> BodyExecution {
    (
        body.take_statement_block(),
        std::mem::take(&mut body.panic_facts),
        std::mem::take(&mut body.scopes),
    )
}

/// Return the checked execution fields after the declaration writer releases its borrow.
pub(super) fn restore_body_execution(body: &mut Body, execution: BodyExecution) {
    (body.block, body.panic_facts, body.scopes) = execution;
}

/// Select only the static initializer bodies that have an address in the exact graph executable.
pub(super) fn computed_static_bodies(module: &mut BodyIrModule) -> impl Iterator<Item = &mut Body> {
    module
        .static_declarations
        .iter_mut()
        .filter_map(|declaration| match &mut declaration.initial {
            StaticInitializer::Computed(body) => Some(body.as_mut()),
            _ => None,
        })
}

/// Lend each original and optional initializer in the same order as the executable namespace.
pub(super) fn decorated_bodies(module: &mut BodyIrModule) -> impl Iterator<Item = &mut Body> {
    module
        .decorated_bindings
        .iter_mut()
        .flat_map(|binding| std::iter::once(&mut binding.original_body).chain(binding.initializer.as_deref_mut()))
}

/// Prove a declaration projection has no attached executable fields.
pub(super) fn is_projected(body: &Body) -> bool {
    body.block.stmts.is_empty() && body.panic_facts.is_empty() && body.scopes.is_empty()
}

/// Split the versioned roster field into its checked inventory and the independently read default rows.
fn plan_roster_payload(bytes: &[u8]) -> Result<(u32, &[u8], &[u8]), NamespacePlanningError> {
    let ((version, roster_bytes), data): ((u32, usize), _) =
        postcard::take_from_bytes(bytes).map_err(|error| NamespacePlanningError::Admission(error.to_string()))?;
    if !matches!(
        version,
        SCOPE_DIRECTORY_VERSION
            | LAYOUT_BINDINGS_VERSION
            | COMPACT_SCOPE_VERSION
            | DECORATED_SCOPE_VERSION
            | STATIC_ROLE_VERSION
            | DECORATED_EXECUTION_VERSION
    ) {
        return Err(NamespacePlanningError::Version(format!(
            "unsupported namespace planning roster version {version}"
        )));
    }
    if roster_bytes > data.len() {
        return Err(NamespacePlanningError::Admission(
            "invalid namespace planning roster field length".into(),
        ));
    }
    let (roster, defaults) = data.split_at(roster_bytes);
    Ok((version, roster, defaults))
}

/// Bind exactly the callable storage and statement-derived types the planner can read before executable demand.
fn compact_frame_scopes(module: &BodyIrModule, facts: &[NominalFrameFacts]) -> Vec<SharedIdentities> {
    module
        .bodies
        .iter()
        .map(|body| {
            let mut selected = BTreeMap::new();
            let mut retain = |ty| retain_type_bindings(ty, &body.named_type_identities, &mut selected);
            retain(&body.return_type);
            for ty in body
                .locals
                .iter()
                .map(|local| &local.ty)
                .chain(body.params.iter().map(|parameter| &parameter.ty))
                .chain(
                    body.implements
                        .iter()
                        .flat_map(|implementation| &implementation.arguments),
                )
            {
                retain(ty);
            }
            if let Some(profile) = &body.checked_input_profile {
                for (_, ty) in &profile.result_requirements {
                    retain(ty);
                }
            }
            if let Ok(index) = facts.binary_search_by(|fact| fact.owner.as_str().cmp(body.direct_call_id.path())) {
                retain_fact_bindings(&facts[index], retain);
            }
            incan_semantics_core::body_ir::IdentityScope::share(selected)
        })
        .collect()
}

/// Include checked types supplied by the nominal and carrier producers instead of revisiting executable statements.
fn retain_fact_bindings<'a>(facts: &'a NominalFrameFacts, mut retain: impl FnMut(&'a IncanType)) {
    for call in &facts.generic_calls {
        for ty in call.receiver.iter().chain(&call.arguments) {
            retain(ty);
        }
    }
    for demand in &facts.demands.carriers {
        match demand {
            FrameCarrierRead::Call { arguments, .. } => arguments.iter().for_each(&mut retain),
            FrameCarrierRead::Argument(ty) => retain(ty),
            FrameCarrierRead::Iteration(_) | FrameCarrierRead::MatchBinding(_) | FrameCarrierRead::StoredWalk(_) => {}
        }
    }
    for member in &facts.demands.members {
        if let FrameMemberReceiver::Token(ty) = &member.receiver {
            retain(ty);
        }
    }
}

/// Capture the already checked identities of the types a native layout reads, in scope-directory order.
fn compact_layout_scopes(module: &BodyIrModule) -> Vec<SharedIdentities> {
    let models = module.nominal_declarations.iter().map(|declaration| {
        let bindings = &declaration.named_type_identities;
        let mut selected = BTreeMap::new();
        let own = [
            declaration.name.clone(),
            declaration.carrier_name(),
            declaration.template_carrier_name(),
        ];
        for name in &own {
            retain_binding(name, bindings, &mut selected);
        }
        for ty in declaration.field_types.iter().chain(&declaration.native_type_arguments) {
            retain_type_bindings(ty, bindings, &mut selected);
        }
        for adoption in &declaration.trait_adoptions {
            for ty in &adoption.arguments {
                retain_type_bindings(ty, bindings, &mut selected);
            }
            if let Some(adapter) = &adoption.primitive_adapter {
                retain_type_bindings(&adapter.receiver_type, bindings, &mut selected);
            }
        }
        incan_semantics_core::body_ir::IdentityScope::share(selected)
    });
    let enums = module.enum_declarations.iter().map(|declaration| {
        let bindings = &declaration.named_type_identities;
        let mut selected = BTreeMap::new();
        retain_binding(&declaration.name, bindings, &mut selected);
        for ty in declaration
            .native_type_arguments
            .iter()
            .chain(declaration.variants.iter().flat_map(|variant| &variant.fields))
        {
            retain_type_bindings(ty, bindings, &mut selected);
        }
        incan_semantics_core::body_ir::IdentityScope::share(selected)
    });
    let aliases = module.type_alias_declarations.iter().map(|declaration| {
        let mut selected = BTreeMap::new();
        retain_type_bindings(&declaration.ty, &declaration.named_type_identities, &mut selected);
        incan_semantics_core::body_ir::IdentityScope::share(selected)
    });
    models.chain(enums).chain(aliases).collect()
}

/// Walk checked storage types without resolving anything by spelling in the consuming unit.
fn retain_type_bindings(
    ty: &IncanType,
    bindings: &SharedIdentities,
    selected: &mut BTreeMap<String, CanonicalSymbolId>,
) {
    match ty {
        IncanType::Named(name) => retain_binding(name, bindings, selected),
        IncanType::Generic { base, args } => {
            retain_binding(base, bindings, selected);
            for argument in args {
                retain_type_bindings(argument, bindings, selected);
            }
        }
        IncanType::Tuple(items) => {
            for item in items {
                retain_type_bindings(item, bindings, selected);
            }
        }
        IncanType::Function { params, return_type } => {
            for parameter in params {
                retain_type_bindings(&parameter.ty, bindings, selected);
            }
            retain_type_bindings(return_type, bindings, selected);
        }
        IncanType::TypeToken(ty)
        | IncanType::Ref(ty)
        | IncanType::RefMut(ty)
        | IncanType::NativeArray { element: ty, .. }
        | IncanType::NativePointer { pointee: ty, .. } => retain_type_bindings(ty, bindings, selected),
        _ => {}
    }
}

/// Record a binding only when the producer had an exact checked declaration for it.
fn retain_binding(name: &str, bindings: &SharedIdentities, selected: &mut BTreeMap<String, CanonicalSymbolId>) {
    if let Some(identity) = bindings.get(name) {
        selected.entry(name.to_owned()).or_insert_with(|| identity.clone());
    }
}

/// Strip the executable part of a default while retaining its argument contract and source position.
fn take_default_statements(module: &mut BodyIrModule) -> Vec<Vec<incan_semantics_core::body_ir::Statement>> {
    ordinary_defaults_mut(module)
        .map(|default| std::mem::take(&mut default.stmts))
        .collect()
}

/// Enumerate declaration defaults in the same authored order before and after projection.
fn ordinary_defaults_mut(module: &mut BodyIrModule) -> impl Iterator<Item = &mut DefaultComputation> {
    module
        .bodies
        .iter_mut()
        .filter(|body| has_deferred_declaration(body))
        .flat_map(|body| &mut body.params)
        .filter_map(|param| match &mut param.default {
            CallableParamDefault::Source(default) => Some(default.as_mut()),
            _ => None,
        })
}

/// Location of a default in either the old byte extent or the typed list.
enum DefaultAddress {
    Legacy(Range<usize>),
    Typed(usize),
}

type DefaultRow = (DefaultAddress, OnceLock<Result<DefaultComputation, String>>);

/// Directory of defaults in one authenticated planning companion. Each payload is decoded at its first use.
pub struct NamespaceDefaultRows {
    offset: usize,
    typed: Option<Arc<TypedRoster>>,
    rows: BTreeMap<String, BTreeMap<usize, DefaultRow>>,
}

impl NamespaceDefaultRows {
    /// Validate a freshly written roster's default directory for its codec round trip.
    #[cfg(test)]
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        if TypedRoster::is_typed(bytes) {
            Self::open_typed(Arc::new(TypedRoster::open_bytes(bytes)?))
        } else {
            Self::open_legacy(bytes)
        }
    }

    /// Keep a typed default at its indexed position without restoring any computation.
    fn open_typed(typed: Arc<TypedRoster>) -> Result<Self, String> {
        let mut rows = BTreeMap::<_, BTreeMap<_, _>>::new();
        for (position, (owner, slot)) in typed.default_parameters()?.into_iter().enumerate() {
            rows.entry(owner)
                .or_default()
                .insert(slot, (DefaultAddress::Typed(position), OnceLock::new()));
        }
        Ok(Self {
            offset: 0,
            typed: Some(typed),
            rows,
        })
    }

    /// Validate the legacy byte directory without opening any computation.
    fn open_legacy(bytes: &[u8]) -> Result<Self, String> {
        let (_, _, defaults) = plan_roster_payload(bytes)?;
        let (directory, data): (Vec<(String, usize, usize)>, _) =
            postcard::take_from_bytes(defaults).map_err(|error| error.to_string())?;
        if directory
            .windows(2)
            .any(|pair| (&pair[0].0, pair[0].1) >= (&pair[1].0, pair[1].1))
        {
            return Err("unordered or duplicate namespace default records".into());
        }
        let mut start = 0;
        let mut rows = BTreeMap::<_, BTreeMap<_, _>>::new();
        for (owner, slot, end) in directory {
            if owner.is_empty() || end <= start || end > data.len() {
                return Err("invalid namespace default declaration range".into());
            }
            rows.entry(owner)
                .or_default()
                .insert(slot, (DefaultAddress::Legacy(start..end), OnceLock::new()));
            start = end;
        }
        if start != data.len() {
            return Err("unindexed namespace default payload".into());
        }
        Ok(Self {
            offset: bytes.len() - data.len(),
            typed: None,
            rows,
        })
    }

    /// Decode exactly the default owned by the selected frame and omitted parameter.
    pub fn read(
        &self,
        bytes: &[u8],
        frame: &Body,
        slot: usize,
        source: &str,
        rebindings: &CallRebindings,
    ) -> Result<&DefaultComputation, String> {
        let owner = frame.direct_call_id.path();
        let (address, value) = self
            .rows
            .get(owner)
            .and_then(|slots| slots.get(&slot))
            .ok_or_else(|| format!("namespace declaration omits default {owner}:{slot}"))?;
        value
            .get_or_init(|| {
                let _span = tracing::trace_span!(
                    target: "incan::invocation", "incan_rustc_driver::decode_namespace_declaration",
                    module = source, reason = "resolved omitted parameter", owner, slot,
                )
                .entered();
                let mut default = match address {
                    DefaultAddress::Typed(position) => self
                        .typed
                        .as_ref()
                        .ok_or("missing typed default roster")?
                        .default_computation(*position)?,
                    DefaultAddress::Legacy(range) => self.read_legacy(bytes, range.clone())?,
                };
                apply_default_call_rebindings(&mut default, rebindings);
                Ok(default)
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl NamespaceDefaultRows {
    /// Read the legacy computation from its authenticated selected range.
    fn read_legacy(&self, bytes: &[u8], range: Range<usize>) -> Result<DefaultComputation, String> {
        let payload = bytes
            .get(self.offset..)
            .and_then(|data| data.get(range))
            .ok_or("namespace default payload differs from its selected directory")?;
        let (default, rest) = postcard::take_from_bytes(payload).map_err(|error| error.to_string())?;
        if !rest.is_empty() {
            return Err("invalid namespace default declaration trailer".into());
        }
        Ok(default)
    }
}

/// One roster selected from a namespace layout. All typed readers share one mapped admission.
pub struct NamespacePlanRoster {
    view: MappedView,
    source: String,
    typed: bool,
    typed_rows: OnceLock<Result<Arc<TypedRoster>, NamespacePlanningError>>,
    directory: OnceLock<Result<RosterDirectory, NamespacePlanningError>>,
}

type ScopeDirectory = (Vec<Option<String>>, Vec<usize>);

/// Scope keys and, for an old roster, the selected module range following their positional directory.
struct RosterDirectory {
    scopes: ScopeDirectory,
    legacy_module: Option<(u32, Range<usize>)>,
}

impl NamespacePlanRoster {
    /// Select the typed model or the exact legacy format while leaving declarations and defaults unopened.
    pub fn open(view: MappedView, source: &str) -> Result<Self, NamespacePlanningError> {
        let typed = TypedRoster::is_typed(view.0.as_bytes());
        Ok(Self {
            view,
            source: source.to_owned(),
            typed,
            typed_rows: OnceLock::new(),
            directory: OnceLock::new(),
        })
    }

    /// Admit the default directory only for a consumer using the complete typed roster or selecting a default.
    fn typed_rows(&self) -> Result<&Arc<TypedRoster>, NamespacePlanningError> {
        self.typed_rows
            .get_or_init(|| {
                TypedRoster::open(&self.view)
                    .map(Arc::new)
                    .map_err(NamespacePlanningError::Admission)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Lend the mapped bytes for a selected legacy default extent.
    pub fn bytes(&self) -> &[u8] {
        self.view.0.as_bytes()
    }

    /// Lend the scope directory, remembering the authenticated source it was validated against.
    fn directory(&self) -> Result<&RosterDirectory, NamespacePlanningError> {
        self.directory
            .get_or_init(|| match self.typed {
                true => Ok(RosterDirectory {
                    scopes: self.typed_rows()?.scope_directory(&self.source)?,
                    legacy_module: None,
                }),
                false => {
                    let bytes = self.bytes();
                    let (version, roster, defaults) = plan_roster_payload(bytes)?;
                    let (scopes, module) = legacy_directory(roster, &self.source)?;
                    let end = bytes.len() - defaults.len();
                    Ok(RosterDirectory {
                        scopes,
                        legacy_module: Some((version, end - module.len()..end)),
                    })
                }
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Lend the scope digests without opening declarations or default bodies.
    pub fn scope_digests(&self) -> Result<impl Iterator<Item = &String>, NamespacePlanningError> {
        Ok(self.directory()?.scopes.0.iter().flatten())
    }

    /// Open the default directory without reading any individual computation.
    pub fn defaults(&self) -> Result<NamespaceDefaultRows, NamespacePlanningError> {
        if self.typed {
            NamespaceDefaultRows::open_typed(Arc::clone(self.typed_rows()?)).map_err(NamespacePlanningError::Projection)
        } else {
            NamespaceDefaultRows::open_legacy(self.bytes()).map_err(NamespacePlanningError::Projection)
        }
    }

    /// Restore the selected declarations and resolve only the scopes required by this consumer.
    pub fn declarations(
        &self,
        demand: NamespaceDeclarationUse<'_>,
        resolve: impl FnMut(&str, &str, &str) -> Result<SharedIdentities, NamespacePlanningError>,
    ) -> Result<BodyIrModule, NamespacePlanningError> {
        let directory = self.directory()?;
        let (version, module) = if let Some((version, range)) = &directory.legacy_module {
            let module = self
                .bytes()
                .get(range.clone())
                .ok_or_else(|| NamespacePlanningError::Admission("legacy planning module exceeds its roster".into()))?;
            (*version, decode_module(module)?)
        } else {
            (
                TYPED_ROSTER_VERSION,
                self.typed_rows()?
                    .module()
                    .map_err(NamespacePlanningError::Projection)?,
            )
        };
        restore_roster(module, version, &directory.scopes, demand, resolve)
    }

    /// Share the roster's immutable backing with a request's positioned declaration selection.
    pub fn positioned(
        &self,
        index: internal_models_native::namespace_layout_records::DeclarationIndex,
    ) -> Result<PositionedDeclarations, NamespacePlanningError> {
        if !self.typed {
            return Err(NamespacePlanningError::Version(
                "indexed planning companion has no typed roster".into(),
            ));
        }
        PositionedDeclarations::open(&self.view, &self.source, index)
    }

    /// Finish native placement by moving retained rows into their original positions.
    pub fn finish_positioned(
        &self,
        rows: PositionedDeclarations,
        demand: NamespaceDeclarationUse<'_>,
        resolve: impl FnMut(&str, &str, &str) -> Result<SharedIdentities, NamespacePlanningError>,
    ) -> Result<BodyIrModule, NamespacePlanningError> {
        if rows.is_unopened() {
            return self.declarations(demand, resolve);
        }
        let directory = self
            .directory
            .get_or_init(|| {
                Ok(RosterDirectory {
                    scopes: rows.scope_directory().map_err(NamespacePlanningError::Projection)?,
                    legacy_module: None,
                })
            })
            .as_ref()
            .map_err(Clone::clone)?;
        restore_roster(
            rows.finish().map_err(NamespacePlanningError::Projection)?,
            TYPED_ROSTER_VERSION,
            &directory.scopes,
            demand,
            resolve,
        )
    }
}

/// Read the legacy directory and leave the checked declaration extent borrowed from the original backing.
fn legacy_directory<'a>(
    bytes: &'a [u8],
    expected_source: &str,
) -> Result<(ScopeDirectory, &'a [u8]), NamespacePlanningError> {
    let ((source, scopes, slots), module): ((&str, Vec<Option<String>>, Vec<usize>), _) =
        postcard::take_from_bytes(bytes).map_err(|error| NamespacePlanningError::Admission(error.to_string()))?;
    if source != expected_source || source.is_empty() {
        return Err(NamespacePlanningError::Owner(
            "planning roster belongs to another namespace".into(),
        ));
    }
    validate_scope_slots(&scopes, &slots).map_err(NamespacePlanningError::Projection)?;
    Ok(((scopes, slots), module))
}

/// Reopen the compact planning inputs. Ordinary free frames need just their recorded placement and layout facts.
/// The current roster supplies resolved bindings for native preparation. The checker may ask for the full selected
/// declarations and scope, and executable consumers recover the full scope with the selected body.
pub fn open_namespace_plan_roster(
    bytes: &[u8],
    expected_source: &str,
    demand: NamespaceDeclarationUse<'_>,
    resolve: impl FnMut(&str, &str, &str) -> Result<SharedIdentities, NamespacePlanningError>,
) -> Result<BodyIrModule, NamespacePlanningError> {
    if TypedRoster::is_typed(bytes) {
        let typed = TypedRoster::open_bytes(bytes).map_err(NamespacePlanningError::Admission)?;
        let directory = typed.scope_directory(expected_source)?;
        return restore_roster(
            typed.module().map_err(NamespacePlanningError::Projection)?,
            TYPED_ROSTER_VERSION,
            &directory,
            demand,
            resolve,
        );
    }
    let (version, bytes, _) = plan_roster_payload(bytes)?;
    let (directory, module) = legacy_directory(bytes, expected_source)?;
    let module = decode_module(module)?;
    restore_roster(module, version, &directory, demand, resolve)
}

/// Bind the independently admitted nominal scopes to the exact owners of the checked declaration projection.
fn restore_roster(
    mut module: BodyIrModule,
    version: u32,
    (scopes, slots): &ScopeDirectory,
    demand: NamespaceDeclarationUse<'_>,
    mut resolve: impl FnMut(&str, &str, &str) -> Result<SharedIdentities, NamespacePlanningError>,
) -> Result<BodyIrModule, NamespacePlanningError> {
    let separate_scopes = match version {
        SCOPE_DIRECTORY_VERSION => slots.len(),
        LAYOUT_BINDINGS_VERSION => module.bodies.len(),
        _ => 0,
    };
    let inline_originals = if version < DECORATED_SCOPE_VERSION {
        module.decorated_bindings.len()
    } else {
        0
    };
    let owner_count = executable_owner_scopes(&mut module)
        .count()
        .checked_sub(inline_originals)
        .ok_or_else(|| NamespacePlanningError::Projection("invalid planning scope owners".into()))?;
    let complete_count = owner_count + computed_static_bodies(&mut module).count();
    let valid_count = slots.len() == owner_count || (version == TYPED_ROSTER_VERSION && slots.len() == complete_count);
    if !valid_count
        || executable_owner_scopes(&mut module)
            .take(separate_scopes)
            .any(|scope| !scope.is_empty())
        || module.bodies.iter().any(|body| !is_projected(body))
        || (version >= STATIC_ROLE_VERSION && computed_static_bodies(&mut module).any(|body| !is_projected(body)))
        || (version >= DECORATED_EXECUTION_VERSION && decorated_bodies(&mut module).any(|body| !is_projected(body)))
    {
        return Err(NamespacePlanningError::Projection(
            "planning roster has conflicting executable scope ownership".into(),
        ));
    }
    let mut opened = vec![None; scopes.len()];
    let mut scope = |slot: usize, reason: &str, owner: &str| {
        if let Some(bindings) = &opened[slot] {
            return Ok(Arc::clone(bindings));
        }
        let bindings = match &scopes[slot] {
            Some(digest) => resolve(digest, reason, owner)?,
            None => SharedIdentities::default(),
        };
        opened[slot] = Some(Arc::clone(&bindings));
        Ok::<_, NamespacePlanningError>(bindings)
    };
    let (body_slots, layout_slots) = slots[..owner_count].split_at(module.bodies.len());
    for (body, &slot) in module.bodies.iter_mut().zip(body_slots) {
        let reason = match demand {
            NamespaceDeclarationUse::ReceiverInheritance => Some("receiver inheritance"),
            NamespaceDeclarationUse::NativePreparation(selected)
                if body.canonical.as_ref().is_some_and(|id| selected.contains(id)) =>
            {
                Some("checked source member")
            }
            _ if version < COMPACT_SCOPE_VERSION && !has_deferred_declaration(body) => {
                Some("generic or member planning")
            }
            _ => None,
        };
        if let Some(reason) = reason {
            body.named_type_identities = scope(slot, reason, body.direct_call_id.path())?;
        }
    }
    restore_layout_scopes(&mut module, layout_slots, version, demand, scope)?;
    Ok(module)
}

/// Join a selected layout's full bindings in published scope-directory order, including field and variant owners.
/// The first legacy format keeps layout bindings only in the directory.
fn restore_layout_scopes(
    module: &mut BodyIrModule,
    slots: &[usize],
    version: u32,
    demand: NamespaceDeclarationUse<'_>,
    mut scope: impl FnMut(usize, &str, &str) -> Result<SharedIdentities, NamespacePlanningError>,
) -> Result<(), NamespacePlanningError> {
    let selected = match demand {
        NamespaceDeclarationUse::NativePreparation(selected) if version != SCOPE_DIRECTORY_VERSION => Some(selected),
        _ => None,
    };
    if selected.is_some_and(|selection| selection.is_empty()) {
        return Ok(());
    }
    let models = module.nominal_declarations.iter_mut().map(|layout| {
        let required = selected.is_none_or(|selection| {
            selection.contains(&layout.canonical) || layout.field_identities.iter().any(|id| selection.contains(id))
        });
        (required, &mut layout.named_type_identities)
    });
    let enums = module.enum_declarations.iter_mut().map(|layout| {
        let required = selected.is_none_or(|selection| {
            selection.contains(&layout.canonical)
                || layout
                    .variants
                    .iter()
                    .any(|variant| selection.contains(&variant.canonical))
        });
        (required, &mut layout.named_type_identities)
    });
    let aliases = module.type_alias_declarations.iter_mut().map(|alias| {
        (
            selected.is_none_or(|selection| selection.contains(&alias.canonical)),
            &mut alias.named_type_identities,
        )
    });
    for ((required, bindings), &slot) in models.chain(enums).chain(aliases).zip(slots) {
        if required {
            *bindings = scope(slot, "joined layout declarations", module.module_id.path())?;
        }
    }
    Ok(())
}

/// Free functions carry a placement and calling contract. Model field defaults stay with their owning layout.
pub fn has_deferred_declaration(body: &Body) -> bool {
    body.type_parameters.is_empty()
        && body.canonical.as_ref().is_some_and(|identity| {
            identity.namespace == SymbolNamespace::OrdinaryLexical
                && identity.kind == SemanticSourceTargetKind::Function
        })
}
