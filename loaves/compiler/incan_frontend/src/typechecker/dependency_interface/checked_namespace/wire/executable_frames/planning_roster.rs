//! The retained inputs ordered by the native planner, apart from independently selected executable scopes.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault, DefaultComputation, SharedIdentities};
use incan_semantics_core::executable_representation::{decode_module, encode_module, executable_owner_scopes};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolNamespace};

use crate::body_ir::{CallRebindings, apply_default_call_rebindings};

use super::{ExecutableScopeRecords, validate_scope_slots};

const PLAN_ROSTER_VERSION: u32 = 1;

/// Publish the planner's frame order and layout tables under the kernel's versioned
/// checked-module codec. Keep executable statements and full nominal environments with their own graph records.
/// Ordinary callable defaults travel beside the roster and are read when a call omits an argument.
pub fn encode_namespace_plan_roster(
    source: &str,
    module: &mut BodyIrModule,
    scopes: &ExecutableScopeRecords,
) -> Result<Vec<u8>, String> {
    let owner_count = executable_owner_scopes(module).count();
    if source.is_empty() || owner_count != scopes.slots.len() {
        return Err("planning scope directory differs from its checked module".into());
    }
    validate_scope_slots(&scopes.digests, &scopes.slots)?;
    let defaults = encode_default_rows(module)?;
    let mut bytes =
        postcard::to_allocvec(&(source, &scopes.digests, &scopes.slots)).map_err(|error| error.to_string())?;
    let bodies: Vec<_> = module
        .bodies
        .iter_mut()
        .map(|body| {
            (
                std::mem::take(&mut body.block.stmts),
                std::mem::take(&mut body.panic_facts),
                std::mem::take(&mut body.scopes),
            )
        })
        .collect();
    let default_statements = take_default_statements(module);
    let bindings: Vec<_> = executable_owner_scopes(module).map(std::mem::take).collect();
    let encoded = encode_module(module);
    for (default, statements) in ordinary_defaults_mut(module).zip(default_statements) {
        default.stmts = statements;
    }
    for (body, (statements, panics, lexical_scopes)) in module.bodies.iter_mut().zip(bodies) {
        body.block.stmts = statements;
        body.panic_facts = panics;
        body.scopes = lexical_scopes;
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

/// Split the versioned roster field into its checked inventory and the independently read default rows.
fn plan_roster_payload(bytes: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let ((version, roster_bytes), data): ((u32, usize), _) =
        postcard::take_from_bytes(bytes).map_err(|error| error.to_string())?;
    if version != PLAN_ROSTER_VERSION || roster_bytes > data.len() {
        return Err("unsupported namespace planning roster or invalid field length".into());
    }
    Ok(data.split_at(roster_bytes))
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
        let (_, defaults) = plan_roster_payload(bytes)?;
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

/// Reopen the compact planning inputs. Ordinary free frames need just their recorded placement and layout facts.
/// A checker reading receiver contracts, or the planner specializing a generic or member, needs nominal bindings.
/// Layout declarations independently need their own bindings when contributing to the final unit's tables.
pub fn open_namespace_plan_roster(
    bytes: &[u8],
    expected_source: &str,
    declaration_use: Option<&str>,
    mut resolve: impl FnMut(&str, &str, &str) -> Result<SharedIdentities, String>,
) -> Result<BodyIrModule, String> {
    let (bytes, _) = plan_roster_payload(bytes)?;
    let ((source, scopes, slots), module): ((&str, Vec<Option<String>>, Vec<usize>), _) =
        postcard::take_from_bytes(bytes).map_err(|error| error.to_string())?;
    if source != expected_source || source.is_empty() {
        return Err("planning roster belongs to another namespace".into());
    }
    validate_scope_slots(&scopes, &slots)?;
    let mut module = decode_module(module).map_err(|error| error.to_string())?;
    if executable_owner_scopes(&mut module).count() != slots.len()
        || executable_owner_scopes(&mut module).any(|scope| !scope.is_empty())
        || module
            .bodies
            .iter()
            .any(|body| !body.block.stmts.is_empty() || !body.panic_facts.is_empty() || !body.scopes.is_empty())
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
        if declaration_use.is_some() || !has_deferred_declaration(body) {
            let reason = declaration_use.unwrap_or("generic or member planning");
            body.named_type_identities = scope(slot, reason, body.direct_call_id.path())?;
        }
    }
    let owner = module.module_id.path().to_owned();
    for (bindings, &slot) in executable_owner_scopes(&mut module)
        .skip(body_slots.len())
        .zip(layout_slots)
    {
        *bindings = scope(slot, "joined layout declarations", &owner)?;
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
