//! Prepare checked collection calls and any native iterator helper bodies they require.

use incan_mir_plan_native::operation_recipe::OperandAccess;
use incan_mir_plan_native::{EnumDeclaration, SourceSpan};
use internal_models_native::namespace_nominal_records::{CollectionCallFacts, CollectionCallKind};

use super::FrameDependencies;
use crate::frame_collection_uses::declare_collection_call;
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;

impl FrameSelection<'_> {
    /// Declare each selected collection operation and any lifted helper the checked source requires.
    pub(super) fn declare_collection_input(
        &self,
        (call, position, lexical): (
            &CollectionCallFacts,
            Option<usize>,
            Option<(
                &[internal_models_native::namespace_nominal_records::ClosureBranch],
                usize,
            )>,
        ),
        authored_index: Option<internal_models_native::namespace_operation_sites::OperationInput>,
        pairs: &[i64],
        intrinsics: &[EnumDeclaration],
        native_owner: &str,
        location: &dyn Fn(usize) -> SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<(), String> {
        use internal_models_native::namespace_nominal_records::CheckedSequenceRead;
        use internal_models_native::namespace_operation_sites::{OperationFactKind, OperationInput};

        let span = &location(call.start);
        match &call.kind {
            CollectionCallKind::Read { fields, operation }
                if fields.is_empty()
                    && matches!(
                        operation,
                        CheckedSequenceRead::Index(_) | CheckedSequenceRead::BorrowElement { mutable: false, .. }
                    ) =>
            {
                let address = dependencies.operations.fact_address(
                    position.map(|position| (OperationFactKind::Collection, position)),
                    lexical.and_then(|(branches, statement)| authored_index.map(|input| (branches, statement, input))),
                );
                if let Some(address) = address {
                    let storage =
                        crate::frame_collection_uses::selected_field_type(self, call.local, fields, intrinsics)?;
                    let borrows_element = matches!(operation, CheckedSequenceRead::BorrowElement { .. });
                    if let Some(signature) =
                        crate::frame_sequence_reads::scalar_list_index_declaration(&storage, borrows_element, span)?
                    {
                        dependencies.operations.indexed_value(address, storage, &signature);
                        dependencies.externals.push(signature);
                        return Ok(());
                    }
                    return crate::frame_sequence_reads::declare_sequence_storage(
                        self,
                        storage,
                        *operation,
                        intrinsics,
                        span,
                        &mut dependencies.externals,
                        &mut dependencies.calls,
                    );
                }
            }
            CollectionCallKind::Contains(fields) | CollectionCallKind::ContainsOperand { fields, .. } => {
                let receiver = crate::frame_collection_uses::selected_field_type(self, call.local, fields, intrinsics)?;
                if let Some(selected) = crate::frame_membership::declare(
                    &receiver,
                    call.text_literal.is_some(),
                    span,
                    &mut dependencies.externals,
                )? {
                    if let CollectionCallKind::ContainsOperand { needle, .. } = &call.kind {
                        let [_, expected] = selected.contains.parameters.as_slice() else {
                            return Err("checked membership lost its declared needle carrier".into());
                        };
                        crate::frame_native_operands::declare_retained_operand(
                            self,
                            needle,
                            expected,
                            intrinsics,
                            span,
                            &mut dependencies.externals,
                            &mut dependencies.calls,
                        )?;
                    }
                    dependencies.operations.membership(
                        position,
                        lexical,
                        receiver,
                        &selected.contains,
                        selected.view.as_ref(),
                    )?;
                    dependencies.externals.extend(selected.view);
                    dependencies.externals.push(selected.contains);
                }
                return Ok(());
            }
            CollectionCallKind::CarrierRead(read) if read.fallback.is_none() && read.fallback_operand.is_none() => {
                let failure = crate::frame_carrier_methods::declare_carrier_read(
                    self,
                    call.local,
                    read,
                    intrinsics,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                )?;
                let address = dependencies.operations.fact_address(
                    position.map(|position| (OperationFactKind::Collection, position)),
                    lexical.map(|(branches, statement)| (branches, statement, OperationInput::Result)),
                );
                if let (Some(address), Some(failure)) = (address, failure) {
                    dependencies
                        .operations
                        .declared_call(address, &failure, OperandAccess::Move);
                }
                return Ok(());
            }
            CollectionCallKind::Length(fields) => {
                let storage = crate::frame_collection_uses::selected_field_type(self, call.local, fields, intrinsics)?;
                let signature = if let Some(element) = crate::slice_inputs::slice_element(&storage) {
                    Some(crate::slice_inputs::slice_length_declaration(&element, span))
                } else {
                    crate::list_methods::collection_length_declaration(&storage, span)?
                };
                if let Some(external) = signature {
                    dependencies.operations.collection_call(
                        position,
                        OperationInput::Receiver,
                        lexical,
                        Some((storage, &external, None)),
                    )?;
                    dependencies.externals.push(external);
                    return Ok(());
                }
                return crate::frame_sequence_builtins::declare_length(&storage, span, &mut dependencies.externals);
            }
            CollectionCallKind::Method(method) => {
                let storage = crate::frame_collection_methods::declare_collection_method(
                    self,
                    call.local,
                    method,
                    intrinsics,
                    (native_owner, span),
                    (&mut dependencies.externals, &mut dependencies.calls),
                    (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
                )?;
                if crate::frame_collection_methods::local_list_membership(method)
                    && let Some((receiver, predicate, view)) = storage
                {
                    let predicate = dependencies
                        .externals
                        .get(predicate)
                        .ok_or("membership method lost its native signature")?;
                    let view = view
                        .map(|position| {
                            dependencies
                                .externals
                                .get(position)
                                .ok_or("membership method lost its vector view")
                        })
                        .transpose()?;
                    return dependencies
                        .operations
                        .membership(position, lexical, receiver, predicate, view);
                }
                let hashed = crate::frame_collection_methods::local_hash_action(method);
                if crate::frame_collection_methods::closes_list_method(method.method) || hashed.is_some() {
                    let selected = storage
                        .map(|(storage, signature, _)| {
                            dependencies
                                .externals
                                .get(signature)
                                .map(|external| (storage, external, hashed))
                                .ok_or("checked collection method has no chosen ABI")
                        })
                        .transpose()?;
                    dependencies
                        .operations
                        .collection_call(position, OperationInput::Primary, lexical, selected)?;
                }
                return Ok(());
            }
            CollectionCallKind::TupleOperand(input) => {
                return crate::frame_source_operands::declare_tuple_operand(
                    self,
                    call.local,
                    input,
                    intrinsics,
                    (native_owner, span),
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                    (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
                );
            }
            CollectionCallKind::ProjectedReturn(input) => {
                return crate::frame_source_operands::declare_projected_return(
                    self,
                    input,
                    intrinsics,
                    (native_owner, call.local, span),
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                    (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
                );
            }
            CollectionCallKind::SpreadLiteral { fields, entries } => {
                let output = crate::frame_collection_uses::selected_field_type(self, call.local, fields, intrinsics)?;
                return crate::frame_literal_spreads::declare_literal(
                    self,
                    output,
                    entries,
                    intrinsics,
                    (native_owner, call.local, span),
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                    (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
                );
            }
            CollectionCallKind::Race(race) => {
                return self.declare_race_input(
                    (race, position, None),
                    call.local,
                    intrinsics,
                    native_owner,
                    (call.start, span, location),
                    dependencies,
                );
            }
            CollectionCallKind::FrozenGenerator(facts) => {
                return crate::frame_generator_expressions::declare_frozen(
                    self,
                    call.local,
                    facts,
                    intrinsics,
                    native_owner,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.guarded_helpers,
                );
            }
            CollectionCallKind::GeneratorExpression(facts) => {
                return crate::frame_generator_expressions::declare_local(
                    self,
                    call.local,
                    facts,
                    pairs,
                    intrinsics,
                    native_owner,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.guarded_helpers,
                );
            }
            CollectionCallKind::GeneratorMember(facts) => {
                for argument in &facts.arguments {
                    dependencies.stored_items.retain_observed_item(argument);
                }
                return crate::frame_generator_members::declare_member(
                    self,
                    call.local,
                    facts,
                    pairs,
                    intrinsics,
                    native_owner,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                    &mut dependencies.guarded_helpers,
                );
            }
            CollectionCallKind::GeneratorZip(inputs) => {
                return crate::frame_generator_members::declare_zip(
                    self,
                    call.local,
                    inputs,
                    pairs,
                    intrinsics,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                );
            }
            _ => {}
        }
        declare_collection_call(
            self,
            call,
            intrinsics,
            (native_owner, span),
            &mut dependencies.externals,
            &mut dependencies.calls,
            (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
        )
    }

    /// Close both declared race callbacks and their independent checked effects in source order.
    pub(super) fn declare_race_input(
        &self,
        (race, position, authored): (
            &internal_models_native::namespace_nominal_records::CheckedRace,
            Option<usize>,
            Option<[&incan_semantics_core::body_ir::RaceArm; 2]>,
        ),
        result: usize,
        intrinsics: &[EnumDeclaration],
        native_owner: &str,
        (start, span, location): (usize, &SourceSpan, &dyn Fn(usize) -> SourceSpan),
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<(), String> {
        use crate::closure_evaluator::LiftedDeclaration;

        let mut helpers = crate::frame_races::declare_race(self, result, race, intrinsics, native_owner, span)?;
        let parent = self.role.checked_role().record_owner(&self.body.direct_call_id);
        let suffix = HelperSite::closure_suffix(&race.branches, race.statement);
        for (index, helper) in helpers.iter_mut().take(race.arms.len()).enumerate() {
            let LiftedDeclaration::Evaluator(evaluator) = helper else {
                return Err("checked race lost its evaluator declaration".into());
            };
            let address = crate::frame_races::race_arm_owner(&parent, &suffix, index);
            let record = self.program.recorded.namespace_evaluator(self.body, &address)?;
            let fallback = if record.is_none() {
                authored.and_then(|arms| crate::nominal_frames::project_race_arm(self, arms[index], address, start))
            } else {
                None
            };
            let facts = record
                .as_ref()
                .map(|record| record.facts)
                .or(fallback.as_ref())
                .ok_or("checked race lost its independently selected evaluator demands")?;
            if facts.demands.operation_sites.is_none() {
                return Err("checked race evaluator has no positioned operation site directory".into());
            }
            let mut scope = FrameDependencies::default();
            let owner = evaluator.signature().name;
            self.declare_retained_native_inputs(&facts.demands, intrinsics, location, owner, &mut scope)?;
            crate::dictionary_key_text::declare_key_formatters(
                owner,
                &self.program.nominals,
                &self.program.enums,
                &mut scope.externals,
                &mut scope.guarded_helpers,
            )?;
            crate::frozen_key_probes::declare_key_predicates(owner, &mut scope.externals, &mut scope.guarded_helpers)?;
            let first_helper = dependencies.guarded_helpers.len();
            scope.operations.declared_natives(&scope.externals);
            let operations = scope.operations.finish(first_helper);
            for helper in &mut scope.guarded_helpers {
                if let Some(table) = helper.scoped_operations_mut()? {
                    crate::operation_recipes::offset_helpers(table, first_helper);
                }
            }
            dependencies.externals.extend(scope.externals);
            dependencies.required_callables.extend(scope.required_callables);
            dependencies.guarded_helpers.extend(scope.guarded_helpers);
            evaluator.retain_effects(scope.calls, scope.rust_items);
            evaluator.issue_scope(operations)?;
        }
        dependencies
            .operations
            .race(position, race, result, dependencies.guarded_helpers.len())?;
        dependencies.guarded_helpers.extend(helpers);
        Ok(())
    }
}
