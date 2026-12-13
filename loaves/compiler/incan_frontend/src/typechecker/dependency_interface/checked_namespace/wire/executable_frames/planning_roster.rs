//! The retained inputs ordered by the native planner, apart from independently selected executable scopes.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParamDefault, DefaultComputation, SharedIdentities, StaticInitializer,
};
use incan_semantics_core::executable_representation::{decode_module, encode_module, executable_owner_scopes};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolNamespace};
use internal_models_native::namespace_nominal_records::{FrameCarrierRead, FrameMemberReceiver, NominalFrameFacts};

use crate::body_ir::{CallRebindings, apply_default_call_rebindings};

use super::{ExecutableScopeRecords, validate_scope_slots};

const SCOPE_DIRECTORY_VERSION: u32 = 1;
const LAYOUT_BINDINGS_VERSION: u32 = 2;
const COMPACT_SCOPE_VERSION: u32 = 3;
const DECORATED_SCOPE_VERSION: u32 = 4;
const STATIC_ROLE_VERSION: u32 = 5;
const PLAN_ROSTER_VERSION: u32 = 6;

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
    // The planning roster retains embedded executables inline. Its directory addresses the visible owners only.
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
    let defaults = encode_default_rows(module)?;
    let mut bytes = postcard::to_allocvec(&(source, digests, slots)).map_err(|error| error.to_string())?;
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
    let encoded = encode_module(module);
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
    bytes.extend(encoded.map_err(|error| error.to_string())?);
    let mut payload = postcard::to_allocvec(&(PLAN_ROSTER_VERSION, bytes.len())).map_err(|error| error.to_string())?;
    payload.extend(bytes);
    payload.extend(defaults);
    Ok(payload)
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
fn plan_roster_payload(bytes: &[u8]) -> Result<(u32, &[u8], &[u8]), String> {
    let ((version, roster_bytes), data): ((u32, usize), _) =
        postcard::take_from_bytes(bytes).map_err(|error| error.to_string())?;
    if !matches!(
        version,
        SCOPE_DIRECTORY_VERSION
            | LAYOUT_BINDINGS_VERSION
            | COMPACT_SCOPE_VERSION
            | DECORATED_SCOPE_VERSION
            | STATIC_ROLE_VERSION
            | PLAN_ROSTER_VERSION
    ) || roster_bytes > data.len()
    {
        return Err("unsupported namespace planning roster or invalid field length".into());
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

/// Concatenate each independently readable default in canonical owner and parameter order.
fn encode_default_rows(module: &BodyIrModule) -> Result<Vec<u8>, String> {
    let mut rows = BTreeMap::new();
    for body in module.bodies.iter().filter(|body| has_deferred_declaration(body)) {
        for (index, param) in body.params.iter().enumerate() {
            if let CallableParamDefault::Source(default) = &param.default
                && rows
                    .insert((body.direct_call_id.path(), index), default.as_ref())
                    .is_some()
            {
                return Err("multiple callable defaults for one selected parameter".into());
            }
        }
    }
    let mut data = Vec::new();
    let mut directory = Vec::with_capacity(rows.len());
    for ((owner, index), default) in rows {
        data.extend(postcard::to_allocvec(default).map_err(|error| error.to_string())?);
        directory.push((owner, index, data.len()));
    }
    let mut encoded = postcard::to_allocvec(&directory).map_err(|error| error.to_string())?;
    encoded.extend(data);
    Ok(encoded)
}

type DefaultRow = (Range<usize>, OnceLock<Result<DefaultComputation, String>>);

/// Directory of defaults in one authenticated planning companion. Each payload is decoded at its first use.
pub struct NamespaceDefaultRows {
    offset: usize,
    rows: BTreeMap<String, BTreeMap<usize, DefaultRow>>,
}

impl NamespaceDefaultRows {
    /// Validate the index once while leaving the individual declaration payloads unopened.
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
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
                .insert(slot, (start..end, OnceLock::new()));
            start = end;
        }
        if start != data.len() {
            return Err("unindexed namespace default payload".into());
        }
        Ok(Self {
            offset: bytes.len() - data.len(),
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
        let (range, value) = self
            .rows
            .get(owner)
            .and_then(|slots| slots.get(&slot))
            .ok_or_else(|| format!("namespace declaration omits default {owner}:{slot}"))?;
        value
            .get_or_init(|| {
                let payload = bytes
                    .get(self.offset..)
                    .and_then(|data| data.get(range.clone()))
                    .ok_or("namespace default payload differs from its selected directory")?;
                let _span = tracing::trace_span!(
                    target: "incan::invocation", "incan_rustc_driver::decode_namespace_declaration",
                    module = source, reason = "resolved omitted parameter", owner, slot, bytes = payload.len(),
                )
                .entered();
                let (mut default, rest) = postcard::take_from_bytes(payload).map_err(|error| error.to_string())?;
                if !rest.is_empty() {
                    return Err("invalid namespace default declaration trailer".into());
                }
                apply_default_call_rebindings(&mut default, rebindings);
                Ok(default)
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Lend the immutable scope keys for a selected companion without decoding its declarations or defaults.
pub fn namespace_plan_scope_digests(bytes: &[u8], expected_source: &str) -> Result<Vec<String>, String> {
    let (_, bytes, _) = plan_roster_payload(bytes)?;
    let (source, scopes, slots): (&str, Vec<Option<String>>, Vec<usize>) =
        postcard::take_from_bytes(bytes).map_err(|error| error.to_string())?.0;
    if source != expected_source || source.is_empty() {
        return Err("planning scope directory belongs to another namespace".into());
    }
    validate_scope_slots(&scopes, &slots)?;
    Ok(scopes.into_iter().flatten().collect())
}

/// Reopen the compact planning inputs. Ordinary free frames need just their recorded placement and layout facts.
/// The current roster supplies resolved bindings for native preparation. The checker may ask for the full selected
/// declarations and scope, and executable consumers recover the full scope with the selected body.
pub fn open_namespace_plan_roster(
    bytes: &[u8],
    expected_source: &str,
    declaration_use: Option<&str>,
    mut resolve: impl FnMut(&str, &str, &str) -> Result<SharedIdentities, String>,
) -> Result<BodyIrModule, String> {
    let (version, bytes, _) = plan_roster_payload(bytes)?;
    let ((source, scopes, slots), module): ((&str, Vec<Option<String>>, Vec<usize>), _) =
        postcard::take_from_bytes(bytes).map_err(|error| error.to_string())?;
    if source != expected_source || source.is_empty() {
        return Err("planning roster belongs to another namespace".into());
    }
    validate_scope_slots(&scopes, &slots)?;
    let mut module = decode_module(module).map_err(|error| error.to_string())?;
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
    if executable_owner_scopes(&mut module).count() != slots.len() + inline_originals
        || executable_owner_scopes(&mut module)
            .take(separate_scopes)
            .any(|scope| !scope.is_empty())
        || module.bodies.iter().any(|body| !is_projected(body))
        || (version >= STATIC_ROLE_VERSION && computed_static_bodies(&mut module).any(|body| !is_projected(body)))
        || (version >= PLAN_ROSTER_VERSION && decorated_bodies(&mut module).any(|body| !is_projected(body)))
    {
        return Err("planning roster has conflicting executable scope ownership".into());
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
        Ok::<_, String>(bindings)
    };
    let (body_slots, layout_slots) = slots.split_at(module.bodies.len());
    for (body, &slot) in module.bodies.iter_mut().zip(body_slots) {
        if declaration_use.is_some() || (version < COMPACT_SCOPE_VERSION && !has_deferred_declaration(body)) {
            let reason = declaration_use.unwrap_or("generic or member planning");
            body.named_type_identities = scope(slot, reason, body.direct_call_id.path())?;
        }
    }
    if declaration_use.is_some() || version == SCOPE_DIRECTORY_VERSION {
        let owner = module.module_id.path().to_owned();
        let layout_count =
            module.nominal_declarations.len() + module.enum_declarations.len() + module.type_alias_declarations.len();
        for (bindings, &slot) in executable_owner_scopes(&mut module)
            .skip(body_slots.len())
            .take(layout_count)
            .zip(layout_slots)
        {
            *bindings = scope(slot, "joined layout declarations", &owner)?;
        }
    }
    Ok(module)
}

/// Free functions carry a placement and calling contract. Model field defaults stay with their owning layout.
pub fn has_deferred_declaration(body: &Body) -> bool {
    body.type_parameters.is_empty()
        && body.canonical.as_ref().is_some_and(|identity| {
            identity.namespace == SymbolNamespace::OrdinaryLexical
                && identity.kind == SemanticSourceTargetKind::Function
        })
}
