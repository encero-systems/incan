//! Publish one role's checked layout and effect demands without opening its executable.

use std::{collections::BTreeMap, convert::Infallible};

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParamDefault, LoafCallable, Operand, Rvalue, Statement, StatementKind,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use internal_models_native::namespace_nominal_records::{
    ClosureBranch, ClosureFrameFacts, CollectionCallKind, ExternalUseOrder, FrameDemandFacts, NativeCallFacts,
    NominalFrameFacts, RuntimeCallFacts, StaticCollectionOperation,
};
use internal_models_native::namespace_operation_sites::{
    CheckedOperation, CheckedOperationSites, LexicalComponent, OperationAddress, OperationFact, OperationFactKind,
    OperationInput, OperationSiteBuilder,
};

use super::frame_walk::{ReachedStatement, StatementSelection};
use super::{
    DeclaredFrameInput, FrameNativeUse, GenericCall, checked_native_use, closure_frames, member_read, native_call,
    records_nominal_frame, visit_declared_inputs,
};
use crate::frame_storage_inputs::{FrameStorageProjection, visit_frame_statements};
use crate::helper_sites::HelperSite;

/// Keep one positioned source fact per unambiguous owner above the executable frame's statement boundary.
///
/// `callables` is the checked callable inventory that declares `module`'s Rust callees. A module holds its own until
/// the unit joins every module's inventory into its entry module, so a module projected after that join reads the
/// entry's.
pub fn namespace_nominal_frames(module: &BodyIrModule, callables: &[LoafCallable]) -> Vec<NominalFrameFacts> {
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
    let mut facts = Vec::new();
    let declaration = |identity: &CanonicalSymbolId| declarations.get(identity).copied().flatten();
    for (owner, body) in owners {
        let Some(body) = body else { continue };
        if let Some(frame) = project_frame(
            (module, callables),
            declaration,
            body,
            &body.block.stmts,
            owner.into_owned(),
            body.is_generator(),
            &mut facts,
            None,
        ) {
            facts.push(frame);
        }
    }
    for model in &module.nominal_declarations {
        if let Some(body) = model.field_default_body.as_deref()
            && records_nominal_frame(body)
        {
            for (slot, parameter) in body.params.iter().enumerate() {
                if let CallableParamDefault::Source(computation) = &parameter.default
                    && let Some(projected) = project_frame(
                        (module, callables),
                        declaration,
                        body,
                        &computation.stmts,
                        model_default_owner(body, slot),
                        false,
                        &mut facts,
                        None,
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

/// Project the selected declaration-owned default using the program's existing callable index.
pub(crate) fn project_default(
    frame: &crate::function_frames::FrameSelection<'_>,
    computation: &incan_semantics_core::body_ir::DefaultComputation,
    slot: usize,
) -> Option<NominalFrameFacts> {
    let body = frame.body;
    project_frame(
        (frame.module, &frame.module.loaf_callables),
        |identity| {
            frame
                .program
                .body_indices
                .unique(identity)
                .and_then(|position| frame.module.bodies.get(position))
        },
        body,
        &computation.stmts,
        model_default_owner(body, slot),
        false,
        &mut Vec::new(),
        Some((&computation.result, body.span.start)),
    )
}

/// Project the authored winner scope using the already selected race arm's checked statements and result.
pub(crate) fn project_race_arm(
    frame: &crate::function_frames::FrameSelection<'_>,
    arm: &incan_semantics_core::body_ir::RaceArm,
    owner: String,
    start: usize,
) -> Option<NominalFrameFacts> {
    project_lifted_scope(frame, &arm.body.stmts, &arm.result, owner, start)
}

/// Project the authored statements and result of an independently declared evaluator.
pub(crate) fn project_lifted_scope(
    frame: &crate::function_frames::FrameSelection<'_>,
    statements: &[Statement],
    result: &Operand,
    owner: String,
    start: usize,
) -> Option<NominalFrameFacts> {
    project_frame(
        (frame.module, &frame.module.loaf_callables),
        |identity| {
            frame
                .program
                .body_indices
                .unique(identity)
                .and_then(|position| frame.module.bodies.get(position))
        },
        frame.body,
        statements,
        owner,
        false,
        &mut Vec::new(),
        Some((result, start)),
    )
}

/// Identify one evaluator declaration inside the authored frame's checked lexical tree.
pub(crate) fn evaluator_owner(parent: &str, site: &ClosureFrameFacts) -> String {
    format!(
        "{parent}/evaluator{}",
        HelperSite::closure_suffix(&site.branches, site.statement)
    )
}

/// Retain declaration inputs from the selected statement sequence and its own checked local storage.
fn project_frame<'body>(
    (module, rust_callables): (&BodyIrModule, &[LoafCallable]),
    declaration: impl Copy + Fn(&CanonicalSymbolId) -> Option<&'body Body>,
    body: &'body Body,
    statements: &'body [Statement],
    owner: String,
    generator: bool,
    evaluators: &mut Vec<NominalFrameFacts>,
    evaluator_result: Option<(&Operand, usize)>,
) -> Option<NominalFrameFacts> {
    let mut generic_calls = Vec::new();
    let mut projection = DemandProjection::default();
    let mut callables = closure_frames::Projection::for_namespace(body);
    let scopes = std::cell::RefCell::new(Vec::new());
    let mut storage = FrameStorageProjection::default();
    let mut defaults = crate::callable_default_projection::CallableDefaultProjection::new(body);
    let mut project_statement = |statement: &incan_semantics_core::body_ir::Statement| {
        storage.observe(body, statement);
        defaults.observe(statement, declaration);
        if let incan_semantics_core::body_ir::StatementKind::Call { callee, args, .. } = &statement.kind {
            if let Some(read) = member_read(callee, args) {
                projection.facts.members.push(read);
            }
            if let Some(call) = GenericCall::from_callee(callee) {
                generic_calls.push(call.record());
            }
        }
        Ok::<_, Infallible>(())
    };
    let _ = visit_frame_statements(statements, false, &mut project_statement);
    let storage = storage.finish();
    let mut visit_statement = |position, statement: &'body Statement, branches: &[ClosureBranch]| {
        let mut selection = StatementSelection::default();
        if !generator {
            let previous = callables.closures.len();
            selection.named_return_source =
                callables.observe(body, statement, position, branches, declaration, rust_callables);
            if let Some(site) = callables.closures.get(previous)
                && let StatementKind::Assign {
                    rvalue: Rvalue::Closure { body: closure, .. },
                    ..
                } = &statement.kind
            {
                scopes.borrow_mut().push((
                    evaluator_owner(&owner, site),
                    &closure.stmts[..],
                    &closure.result,
                    site.start,
                ));
                selection.scoped_evaluator = true;
            }
        }
        selection
    };
    visit_declared_inputs(
        declaration,
        (body, statements),
        Some(generator),
        &storage,
        Some(&module.static_declarations),
        |input, start, site| {
            if let DeclaredFrameInput::Race(call, arms) = &input
                && let CollectionCallKind::Race(race) = &call.kind
            {
                let suffix = HelperSite::closure_suffix(&race.branches, race.statement);
                let mut scopes = scopes.borrow_mut();
                for (index, arm) in arms.iter().enumerate() {
                    scopes.push((
                        crate::frame_races::race_arm_owner(&owner, &suffix, index),
                        &arm.body.stmts,
                        &arm.result,
                        start,
                    ));
                }
            }
            projection.observe(body, input, start, site);
        },
        Some(&mut visit_statement),
    );
    for (address, statements, result, start) in scopes.into_inner() {
        if let Some(mut evaluator) = project_frame(
            (module, rust_callables),
            declaration,
            body,
            statements,
            address,
            false,
            evaluators,
            Some((result, start)),
        ) {
            generic_calls.append(&mut evaluator.generic_calls);
            projection.facts.members.append(&mut evaluator.demands.members);
            evaluators.push(evaluator);
        }
    }
    if let Some((result, start)) = evaluator_result
        && let Some(copy) = crate::frame_clone_uses::closure_result_copy(body, result, start)
    {
        projection.observe(body, DeclaredFrameInput::OwnedClone(copy), start, None);
    }
    projection.record_callable_arguments(&callables.arguments);
    projection.record_closure_bindings(body, &callables.closures);
    let mut demands = projection.finish();
    demands.generator = generator;
    if evaluator_result.is_none() {
        demands.receiver_aliases = crate::class_inheritance::receiver_alias_edges(body);
        demands.carriers = crate::carrier_reads::record_carrier_reads(body, &storage.taking);
    }
    demands.closures = callables.closures;
    demands.callable_arguments = callables.arguments;
    demands.callable_items = callables.items;
    demands.callable_defaults = defaults.finish();
    demands.storage = storage;
    Some(NominalFrameFacts {
        owner,
        canonical: body.canonical.clone()?,
        local_count: body.locals.len(),
        generic_calls,
        demands,
    })
}

/// The independently retained effects and the order in which the checker selected them.
#[derive(Default)]
struct DemandProjection {
    facts: FrameDemandFacts,
    sites: OperationSiteBuilder,
    operations: Vec<CheckedOperation>,
    last_external: Option<usize>,
    nonlexical: bool,
}

impl DemandProjection {
    /// Record the independently declared evaluator at the original closure binding and child address.
    fn record_closure_bindings(&mut self, body: &Body, closures: &[ClosureFrameFacts]) {
        for (position, closure) in closures.iter().enumerate() {
            if closure_frames::has_scoped_evaluator(body, closure) {
                let parent = self.sites.statement(&closure.branches, closure.statement);
                self.sites.intern(Some(parent), LexicalComponent::Evaluator);
                self.operations.push(CheckedOperation {
                    address: OperationAddress {
                        site: parent,
                        input: OperationInput::Primary,
                    },
                    facts: vec![OperationFact {
                        kind: OperationFactKind::Closure,
                        position,
                    }],
                });
            }
        }
    }

    /// Reuse the reached statement's lexical prefix and keep the original input position.
    fn record_operation(
        &mut self,
        reached: ReachedStatement<'_>,
        input: OperationInput,
        kind: OperationFactKind,
        position: usize,
    ) {
        let site = self.sites.statement(reached.branches, reached.position);
        self.operations.push(CheckedOperation {
            address: OperationAddress { site, input },
            facts: vec![OperationFact { kind, position }],
        });
    }

    /// Bind each written callable argument to its checked parameter, including calls with other omitted slots.
    fn record_callable_arguments(
        &mut self,
        arguments: &[internal_models_native::namespace_nominal_records::CallableArgumentFacts],
    ) {
        for (position, argument) in arguments.iter().enumerate() {
            let site = self.sites.statement(&argument.branches, argument.statement);
            self.operations.push(CheckedOperation {
                address: OperationAddress {
                    site,
                    input: OperationInput::BoundParameter(argument.slot),
                },
                facts: vec![OperationFact {
                    kind: OperationFactKind::CallableArgument,
                    position,
                }],
            });
        }
    }

    /// Reserve each race arm's own child prefix before closure computes its callback ABI.
    fn record_race(&mut self, reached: ReachedStatement<'_>, position: usize) {
        let site = self.sites.statement(reached.branches, reached.position);
        for arm in 0..2 {
            self.sites.intern(Some(site), LexicalComponent::RaceArm(arm));
        }
        self.operations.push(CheckedOperation {
            address: OperationAddress {
                site,
                input: OperationInput::Primary,
            },
            facts: vec![OperationFact {
                kind: OperationFactKind::Collection,
                position,
            }],
        });
    }

    /// Record the merge order of linkage and native effects across source operands.
    fn ordered(&mut self, order: ExternalUseOrder, start: usize) {
        self.nonlexical |= self.last_external.is_some_and(|last| last > start);
        self.last_external = Some(start);
        self.facts.external_order.push(order);
    }

    /// Keep a default-bearing call's owner in the same lexical directory as the caller's other operations.
    fn observe_native_call(
        &mut self,
        body: &Body,
        call: NativeCallFacts,
        start: usize,
        site: Option<ReachedStatement<'_>>,
    ) {
        if site.is_none() && call.uses_positioned_source_abi() && call.operands.is_empty() && call.defaults.is_empty() {
            return;
        }
        if (!call.defaults.is_empty()
            || call.uses_positioned_rust_abi()
            || call.string_conversion_receiver().is_some()
            || call.uses_positioned_source_abi()
            || call.uses_positioned_receiver_abi()
            || body.type_parameters.is_empty() && call.uses_positioned_generic_abi()
            || crate::frame_source_operands::is_declared_value_call(body, &call))
            && let Some(site) = site
        {
            self.record_operation(
                site,
                OperationInput::Callee,
                OperationFactKind::NativeCall,
                self.facts.native_calls.len(),
            );
        }
        self.facts.native_calls.push(call);
        self.ordered(ExternalUseOrder::Native, start);
    }

    /// Retain the checked declaration associated with one reached executable operation.
    fn observe(
        &mut self,
        body: &Body,
        input: DeclaredFrameInput<'_>,
        start: usize,
        site: Option<ReachedStatement<'_>>,
    ) {
        match input {
            DeclaredFrameInput::Runtime(path)
            | DeclaredFrameInput::TypedRuntime(path, _)
            | DeclaredFrameInput::PositionedRuntime(path, _) => {
                if let (DeclaredFrameInput::PositionedRuntime(_, position), Some(site)) = (&input, site) {
                    self.record_operation(
                        site,
                        *position,
                        OperationFactKind::Runtime,
                        self.facts.runtime_calls.len(),
                    );
                }
                let local = match input {
                    DeclaredFrameInput::TypedRuntime(_, local) => Some(local),
                    _ => None,
                };
                self.facts.runtime_calls.push(RuntimeCallFacts {
                    path: path.to_owned(),
                    start,
                    local,
                });
                self.ordered(ExternalUseOrder::Runtime, start);
            }
            DeclaredFrameInput::JsonWriter(path, local) => {
                if let Some(site) = site {
                    self.record_operation(
                        site,
                        OperationInput::Primary,
                        OperationFactKind::Runtime,
                        self.facts.runtime_calls.len(),
                    );
                }
                self.facts.runtime_calls.push(RuntimeCallFacts {
                    path: path.to_owned(),
                    start,
                    local,
                });
                self.ordered(ExternalUseOrder::Runtime, start);
            }
            DeclaredFrameInput::IndexedValue(call, input) => {
                if let Some(site) = site {
                    self.record_operation(
                        site,
                        input,
                        OperationFactKind::Collection,
                        self.facts.collection_calls.len(),
                    );
                }
                self.facts.collection_calls.push(call);
                self.ordered(ExternalUseOrder::Collection, start);
            }
            DeclaredFrameInput::Collection(call) | DeclaredFrameInput::Race(call, _) => {
                if let Some(site) = site {
                    let position = self.facts.collection_calls.len();
                    match &call.kind {
                        CollectionCallKind::Race(_) => self.record_race(site, position),
                        CollectionCallKind::CarrierRead(read)
                            if read.fallback.is_none() && read.fallback_operand.is_none() =>
                        {
                            self.record_operation(site, OperationInput::Result, OperationFactKind::Collection, position)
                        }
                        CollectionCallKind::Length(_)
                        | CollectionCallKind::Contains(_)
                        | CollectionCallKind::ContainsOperand { .. } => self.record_operation(
                            site,
                            OperationInput::Receiver,
                            OperationFactKind::Collection,
                            position,
                        ),
                        CollectionCallKind::Method(method)
                            if crate::frame_collection_methods::local_list_membership(method) =>
                        {
                            self.record_operation(
                                site,
                                OperationInput::Receiver,
                                OperationFactKind::Collection,
                                position,
                            );
                        }
                        CollectionCallKind::Method(method)
                            if crate::frame_collection_methods::closes_list_method(method.method)
                                || crate::frame_collection_methods::local_hash_action(method).is_some() =>
                        {
                            self.record_operation(
                                site,
                                OperationInput::Primary,
                                OperationFactKind::Collection,
                                position,
                            )
                        }
                        _ => {}
                    }
                }
                self.facts.collection_calls.push(call);
                self.ordered(ExternalUseOrder::Collection, start);
            }
            DeclaredFrameInput::Clone(call) => {
                if !call.projection.is_empty() {
                    self.ordered(ExternalUseOrder::ProjectedClone, start);
                }
                self.facts.clone_calls.push(call);
            }
            DeclaredFrameInput::Format(input, format) => {
                if let Some(site) = site {
                    self.record_operation(site, input, OperationFactKind::Format, self.facts.formats.len());
                }
                self.facts.formats.push(format);
            }
            DeclaredFrameInput::FormatText(position) => {
                if let Some(site) = site {
                    let site = self.sites.statement(site.branches, site.position);
                    self.operations.push(CheckedOperation {
                        address: OperationAddress {
                            site,
                            input: OperationInput::FormatPart(position),
                        },
                        facts: Vec::new(),
                    });
                }
            }
            DeclaredFrameInput::OwnedClone(clone) => {
                self.ordered(ExternalUseOrder::OwnedClone, start);
                self.facts.owned_clones.push(clone);
            }
            DeclaredFrameInput::StaticMethod(call) => {
                if let Some(site) = site {
                    self.record_operation(
                        site,
                        OperationInput::Primary,
                        OperationFactKind::StaticMethod,
                        self.facts.static_methods.len(),
                    );
                }
                self.facts.static_methods.push(call);
            }
            DeclaredFrameInput::StaticAccess(access, input) => {
                if let Some((site, input)) = site.zip(input) {
                    self.record_operation(
                        site,
                        input,
                        OperationFactKind::StaticAccess,
                        self.facts.static_accesses.len(),
                    );
                }
                self.facts.static_accesses.push(access);
            }
            DeclaredFrameInput::StaticWrite(write) => {
                self.ordered(ExternalUseOrder::StaticWrite, start);
                self.facts.static_writes.push(write);
            }
            DeclaredFrameInput::StaticCollectionRead(read, input) => {
                if matches!(
                    read.operation,
                    StaticCollectionOperation::StructuralComparison(_) | StaticCollectionOperation::TextComparison(_)
                ) && let Some(site) = site
                {
                    self.record_operation(
                        site,
                        OperationInput::Primary,
                        OperationFactKind::StaticCollection,
                        self.facts.static_collections.len(),
                    );
                } else if let Some((site, input)) = site.zip(input) {
                    self.record_operation(
                        site,
                        input,
                        OperationFactKind::StaticCollection,
                        self.facts.static_collections.len(),
                    );
                }
                self.ordered(ExternalUseOrder::StaticCollectionRead, start);
                self.facts.static_collections.push(read);
            }
            DeclaredFrameInput::RustItem(path) => {
                if !self.facts.rust_items.iter().any(|item| item == path) {
                    self.facts.rust_items.push(path.to_owned());
                }
            }
            DeclaredFrameInput::SelectedCall(call) => self.observe_native_call(body, call, start, site),
            DeclaredFrameInput::Call(callee, args, destination) => {
                match checked_native_use(callee, args) {
                    Some(FrameNativeUse::Foreign(target)) => {
                        if let Some(site) = site {
                            self.record_operation(
                                site,
                                OperationInput::Primary,
                                OperationFactKind::Foreign,
                                self.facts.foreign_calls.len(),
                            );
                        }
                        self.facts.foreign_calls.push((target.clone(), start));
                    }
                    Some(FrameNativeUse::FieldTable(target)) => self.facts.field_tables.push((target.clone(), start)),
                    Some(
                        FrameNativeUse::Clone(_) | FrameNativeUse::OwnedClone(_) | FrameNativeUse::StaticMethod(..),
                    )
                    | None => {}
                }
                if let Some(call) = native_call(body, callee, args, destination, start) {
                    self.observe_native_call(body, call, start, site);
                }
            }
        }
    }

    /// Keep a merge row only when source offsets and declaration families cannot recover the order.
    fn finish(mut self) -> FrameDemandFacts {
        let facts = &mut self.facts;
        facts.operation_sites = Some(CheckedOperationSites {
            sites: self.sites.finish().into(),
            operations: self.operations,
        });
        if facts.collection_calls.is_empty()
            && facts.owned_clones.is_empty()
            && facts.static_writes.is_empty()
            && facts.static_collections.is_empty()
            && facts.clone_calls.iter().all(|call| call.projection.is_empty())
            && !self.nonlexical
        {
            facts.external_order.clear();
        }
        self.facts
    }
}
