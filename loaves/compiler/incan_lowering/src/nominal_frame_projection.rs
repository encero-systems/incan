//! Publish one role's checked layout and effect demands without opening its executable.

use std::{collections::BTreeMap, convert::Infallible};

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault, Statement};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use internal_models_native::namespace_nominal_records::{ClosureBranch, ExternalUseOrder, NominalFrameFacts};

use super::{
    DeclaredFrameInput, FrameNativeUse, GenericCall, checked_native_use, closure_frames, member_read, native_call,
    records_nominal_frame, visit_declared_inputs,
};
use crate::frame_storage_inputs::{FrameStorageProjection, visit_frame_statements};

/// Keep one positioned source fact per unambiguous owner above the executable frame's statement boundary.
pub fn namespace_nominal_frames(module: &BodyIrModule) -> Vec<NominalFrameFacts> {
    let mut declarations = BTreeMap::new();
    let mut owners = BTreeMap::new();
    for (body, role) in module.executable_roles() {
        if role == CheckedBodyRole::Callable
            && let Some(identity) = &body.canonical
        {
            declarations
                .entry(identity)
                .and_modify(|previous| *previous = None)
                .or_insert(Some(body));
        }
        if records_nominal_frame(body) {
            owners
                .entry(role.record_owner(&body.direct_call_id))
                .and_modify(|previous| *previous = None)
                .or_insert(Some(body));
        }
    }
    let mut facts = owners
        .into_iter()
        .filter_map(|(owner, body)| {
            let body = body?;
            project_frame(
                module,
                &declarations,
                body,
                &body.block.stmts,
                owner.into_owned(),
                body.is_generator(),
            )
        })
        .collect::<Vec<_>>();
    for model in &module.nominal_declarations {
        if let Some(body) = model.field_default_body.as_deref()
            && records_nominal_frame(body)
        {
            for (slot, parameter) in body.params.iter().enumerate() {
                if let CallableParamDefault::Source(computation) = &parameter.default
                    && let Some(projected) = project_frame(
                        module,
                        &declarations,
                        body,
                        &computation.stmts,
                        model_default_owner(body, slot),
                        false,
                    )
                {
                    facts.push(projected);
                }
            }
        }
    }
    facts.sort_by(|first, second| first.owner.cmp(&second.owner));
    facts
}

/// Name a constructor default's demands independently of the caller and the constructor's other fields.
pub(crate) fn model_default_owner(body: &Body, slot: usize) -> String {
    format!("{}/field-default/{slot}", body.direct_call_id.path())
}

/// Project an available declaration-owned field default when an older namespace has no demand record for it.
pub(crate) fn project_model_default(
    module: &BodyIrModule,
    body: &Body,
    computation: &incan_semantics_core::body_ir::DefaultComputation,
    slot: usize,
) -> Option<NominalFrameFacts> {
    let mut declarations = BTreeMap::new();
    for body in &module.bodies {
        if let Some(identity) = &body.canonical {
            declarations
                .entry(identity)
                .and_modify(|previous| *previous = None)
                .or_insert(Some(body));
        }
    }
    project_frame(
        module,
        &declarations,
        body,
        &computation.stmts,
        model_default_owner(body, slot),
        false,
    )
}

/// Retain declaration inputs from the selected statement sequence and its own checked local storage.
fn project_frame(
    module: &BodyIrModule,
    declarations: &BTreeMap<&CanonicalSymbolId, Option<&Body>>,
    body: &Body,
    statements: &[Statement],
    owner: String,
    generator: bool,
) -> Option<NominalFrameFacts> {
    let mut generic_calls = Vec::new();
    let mut member_reads = Vec::new();
    let mut runtime_calls = Vec::new();
    let mut foreign_calls = Vec::new();
    let mut field_tables = Vec::new();
    let mut native_calls = Vec::new();
    let mut collection_calls = Vec::new();
    let mut clone_calls = Vec::new();
    let mut formats = Vec::new();
    let mut owned_clones = Vec::new();
    let mut static_accesses = Vec::new();
    let mut static_writes = Vec::new();
    let mut static_collections = Vec::new();
    let mut static_methods = Vec::new();
    let mut rust_items = Vec::new();
    let mut external_order = Vec::new();
    let mut last_external_start = None;
    let mut nonlexical_external_order = false;
    let mut order_external = |order, start| {
        if last_external_start.is_some_and(|last| last > start) {
            nonlexical_external_order = true;
        }
        last_external_start = Some(start);
        external_order.push(order);
    };
    let mut callables = closure_frames::Projection::default();
    let mut storage = FrameStorageProjection::default();
    let mut project_statement = |statement: &incan_semantics_core::body_ir::Statement| {
        storage.observe(body, statement);
        if let incan_semantics_core::body_ir::StatementKind::Call { callee, args, .. } = &statement.kind {
            if let Some(read) = member_read(callee, args) {
                member_reads.push(read);
            }
            if let Some(call) = GenericCall::from_callee(callee) {
                generic_calls.push(call.record());
            }
        }
        Ok::<_, Infallible>(())
    };
    let _ = visit_frame_statements(statements, &mut project_statement);
    let storage = storage.finish();
    let mut visit_statement = |position, statement: &Statement, branches: &[ClosureBranch]| {
        if !generator && !body.is_async {
            callables.observe(body, statement, position, branches);
        }
    };
    visit_declared_inputs(
        |identity| declarations.get(identity).copied().flatten(),
        (body, statements),
        Some(generator),
        &storage,
        Some(&module.static_declarations),
        |input, start| match input {
            DeclaredFrameInput::Runtime(path) | DeclaredFrameInput::TypedRuntime(path, _) => {
                let local = match input {
                    DeclaredFrameInput::TypedRuntime(_, local) => Some(local),
                    _ => None,
                };
                runtime_calls.push(internal_models_native::namespace_nominal_records::RuntimeCallFacts {
                    path: path.to_owned(),
                    start,
                    local,
                });
                order_external(ExternalUseOrder::Runtime, start);
            }
            DeclaredFrameInput::Collection(call) => {
                collection_calls.push(call);
                order_external(ExternalUseOrder::Collection, start);
            }
            DeclaredFrameInput::Clone(call) => {
                if !call.projection.is_empty() {
                    order_external(ExternalUseOrder::ProjectedClone, start);
                }
                clone_calls.push(call);
            }
            DeclaredFrameInput::Format(format) => formats.push(format),
            DeclaredFrameInput::OwnedClone(clone) => {
                order_external(ExternalUseOrder::OwnedClone, start);
                owned_clones.push(clone);
            }
            DeclaredFrameInput::StaticMethod(call) => static_methods.push(call),
            DeclaredFrameInput::StaticAccess(access) => static_accesses.push(access),
            DeclaredFrameInput::StaticWrite(write) => {
                order_external(ExternalUseOrder::StaticWrite, start);
                static_writes.push(write);
            }
            DeclaredFrameInput::StaticCollectionRead(read) => {
                order_external(ExternalUseOrder::StaticCollectionRead, start);
                static_collections.push(read);
            }
            DeclaredFrameInput::RustItem(path) => {
                if !rust_items.iter().any(|item| item == path) {
                    rust_items.push(path.to_owned());
                }
            }
            DeclaredFrameInput::SelectedCall(call) => {
                order_external(ExternalUseOrder::Native, start);
                native_calls.push(call);
            }
            DeclaredFrameInput::Call(callee, args, destination) => {
                match checked_native_use(callee, args) {
                    Some(FrameNativeUse::Foreign(target)) => foreign_calls.push((target.clone(), start)),
                    Some(FrameNativeUse::FieldTable(target)) => field_tables.push((target.clone(), start)),
                    Some(
                        FrameNativeUse::Clone(_)
                        | FrameNativeUse::Format(_)
                        | FrameNativeUse::OwnedClone(_)
                        | FrameNativeUse::StaticMethod(_),
                    )
                    | None => {}
                }
                if let Some(call) = native_call(body, callee, args, destination, start) {
                    native_calls.push(call);
                    order_external(ExternalUseOrder::Native, start);
                }
            }
        },
        Some(&mut visit_statement),
    );
    if collection_calls.is_empty()
        && owned_clones.is_empty()
        && static_writes.is_empty()
        && static_collections.is_empty()
        && clone_calls.iter().all(|call| call.projection.is_empty())
        && !nonlexical_external_order
    {
        external_order.clear();
    }
    Some(NominalFrameFacts {
        owner,
        canonical: body.canonical.clone()?,
        local_count: body.locals.len(),
        generic_calls,
        demands: internal_models_native::namespace_nominal_records::FrameDemandFacts {
            generator,
            receiver_aliases: crate::class_inheritance::receiver_alias_edges(body),
            carriers: crate::carrier_reads::record_carrier_reads(body, &storage.taking),
            members: member_reads,
            runtime_calls,
            foreign_calls,
            field_tables,
            closures: callables.closures,
            callable_arguments: callables.arguments,
            native_calls,
            collection_calls,
            clone_calls,
            formats,
            owned_clones,
            static_methods,
            static_accesses,
            static_writes,
            static_collections,
            rust_items,
            external_order,
            storage,
        },
    })
}
