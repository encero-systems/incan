//! Native injected declarations selected by one checked executable's projected facts.

use std::collections::BTreeMap;

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::NativeCallableParameter;
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CallableItemFacts, ClosureFrameFacts, ExternalUseOrder, FrameDemandFacts, FrameStorageFacts,
    NativeCallFacts, RuntimeCallFacts,
};

use super::{CheckedFrameLocals, FrameDeclaration, FrameSelection, frame_local_storage};
use crate::callable_item_declarations::StoredItemUses;
use crate::checked_values::indexed_location;
use crate::closure_evaluator::LiftedDeclaration;
use crate::closures::function_pointer_storage;
use crate::foreign_calls::checked_foreign_declaration;
use crate::frame_runtime::{FrameRuntimeCall, ScalarFormatter};
use crate::frame_storage_inputs::FrameStorageProjection;
use crate::helper_sites::HelperSite;
use crate::layout_types::native_source_type;
use crate::native_callables::{CheckedNativeCallbacks, declare_native_callbacks};
use crate::nominal_frames::{FrameNativeUse, closure_frames};
use crate::plan_indices::plan_index;
use crate::reflection::field_metadata_carrier;
use crate::sequence_builtins::TextJoinInput;
use crate::strings::CheckedTextHelper;
use crate::type_metadata::{require_field_table, type_metadata_owner};
use crate::type_parameters::substitute;

#[path = "frame_authored_native_uses.rs"]
mod authored;
#[path = "frame_native_callable_arguments.rs"]
mod callable_arguments;
#[path = "frame_native_collection_uses.rs"]
mod collections;
#[path = "frame_native_defaults.rs"]
mod defaults;
#[path = "frame_native_evaluator.rs"]
mod evaluator;
#[path = "guarded_comparison_recipe.rs"]
mod guarded_comparison;
#[path = "frame_native_method_uses.rs"]
mod methods;
#[path = "frame_scalar_format.rs"]
mod scalar_format;
#[path = "frame_native_static_uses.rs"]
mod statics;
#[path = "frame_stored_walk_uses.rs"]
mod stored_walk;
use methods::{DeferredNativeCall, DeferredNativeTarget, NativeCallInput};

/// Native call and linkage declarations emitted from the same checked owner.
#[derive(Default)]
struct FrameDependencies<'a> {
    deferred_calls: Option<Vec<DeferredNativeCall>>,
    defer_external_sort: bool,
    calls: Vec<Callee>,
    externals: Vec<ExternalFunction>,
    rust_items: Vec<String>,
    required_callables: Vec<crate::frame_method_arguments::CheckedCallableRequest>,
    guarded_helpers: Vec<LiftedDeclaration>,
    operations: crate::operation_recipes::OperationClosure,
    stored_items: StoredItemUses,
    authored_callables: closure_frames::Projection,
    authored_evaluators: BTreeMap<usize, internal_models_native::namespace_nominal_records::NominalFrameFacts>,
    active_defaults: Vec<(incan_semantics_core::CompilerNodeId, usize)>,
    default_parent: Option<internal_models_native::namespace_operation_sites::SiteOrdinal>,
    deferred_default_recipes: Option<Vec<(usize, incan_mir_plan_native::operation_recipe::FrameOperationTable)>>,
    forwarded_defaults: &'a [crate::generic_callable_defaults::GenericCallableDefault],
}

impl FrameSelection<'_> {
    /// Resolve declaration dependencies for a selected ordinary or closed guarded frame.
    pub(crate) fn declare_selected_inputs(
        &self,
        intrinsics: &[EnumDeclaration],
        role: CheckedBodyRole,
        declaration: &mut FrameDeclaration,
    ) -> Result<Vec<ExternalFunction>, String> {
        self.declare_selected_inputs_with_defaults(intrinsics, role, declaration, &[])
    }

    /// Resolve declaration dependencies with the exact suppliers this generic frame receives.
    pub(crate) fn declare_selected_inputs_with_defaults(
        &self,
        intrinsics: &[EnumDeclaration],
        role: CheckedBodyRole,
        declaration: &mut FrameDeclaration,
        forwarded: &[crate::generic_callable_defaults::GenericCallableDefault],
    ) -> Result<Vec<ExternalFunction>, String> {
        let recorded = if role == CheckedBodyRole::Callable {
            self.program.recorded.namespace_frame(self.body)?
        } else {
            self.program.recorded.namespace_role(self.body, role)?
        };
        let demands = recorded.as_ref().map(|record| &record.facts.demands);
        let authored_storage = demands.is_none().then(|| FrameStorageProjection::for_body(self.body));
        let storage = demands
            .map(|facts| &facts.storage)
            .or(authored_storage.as_ref())
            .ok_or("checked frame has no storage declaration")?;
        declaration.text_loops = storage.text_loops.clone();
        let generator = !matches!(&declaration.producer, Ok(None));
        let mut native = self
            .declared_native_inputs(
                intrinsics,
                &declaration.line_starts,
                demands,
                storage,
                generator,
                declaration.native_owner(),
                forwarded,
            )
            .map_err(|why| format!("{why} while declaring native inputs for {}", self.body.name))?;
        let deferred_calls = native.deferred_calls.unwrap_or_default();
        let method_helper_start = declaration.helpers.len();
        let recipes_issued = demands.is_none_or(|facts| facts.operation_sites.is_some());
        // The entry block's own calls are issued with the body's, so the prologue claims them as the body does.
        let prologue = declaration.prologue_externals(self.module, self.file);
        let mut operations = native.operations;
        operations.rebase(method_helper_start);
        for helper in &mut native.guarded_helpers {
            if let Some(scope) = helper.scoped_operations_mut()? {
                crate::operation_recipes::offset_helpers(scope, method_helper_start);
            }
        }
        let sort_externals = native.defer_external_sort.then_some(native.externals.len());
        declaration.native_effects = native.calls;
        declaration.rust_items = native.rust_items;
        declaration.required_callables = native.required_callables;
        declaration.helpers.extend(native.guarded_helpers);
        let mut externals = native.externals;
        let sites = demands.map_or(native.authored_callables.closures.as_slice(), |facts| {
            facts.closures.as_slice()
        });
        let callable_arguments = demands.map_or(native.authored_callables.arguments.as_slice(), |facts| {
            facts.callable_arguments.as_slice()
        });
        let items = demands.map_or(native.authored_callables.items.as_slice(), |facts| {
            facts.callable_items.as_slice()
        });
        if demands.is_none()
            && sites.is_empty()
            && callable_arguments.is_empty()
            && items.is_empty()
            && deferred_calls.is_empty()
            && !native.stored_items.has_pointer_uses()
        {
            declaration.authored_storage = authored_storage;
            operations.declared_natives(prologue.iter().chain(&externals));
            declaration.operation_table = recipes_issued.then(|| operations.finish(0));
            declaration.compact_native_effects()?;
            return Ok(externals);
        }
        let mut final_carriers = BTreeMap::new();
        let local_types = frame_local_storage(
            &self.program.constructors,
            self.module,
            self.body,
            &declaration.return_type,
            self.file,
            intrinsics,
            generator,
            storage,
            |ty, _| ty,
        )
        .ok();
        if let Some(types) = &local_types {
            self.declare_closure_inputs(
                declaration,
                types,
                (sites, callable_arguments, items),
                role,
                intrinsics,
                native.stored_items,
                &mut externals,
                &mut final_carriers,
                &mut operations,
                demands.is_some(),
                &native.authored_evaluators,
            )?;
        }
        self.finish_deferred_calls(
            deferred_calls,
            demands,
            intrinsics,
            &CheckedNativeCallbacks {
                arguments: callable_arguments,
                sites,
                carriers: &final_carriers,
            },
            declaration,
            &mut operations,
            method_helper_start,
            sort_externals,
            &mut externals,
        )?;
        operations.declared_natives(prologue.iter().chain(&externals));
        declaration.operation_table = recipes_issued.then(|| operations.finish(0));
        declaration.compact_native_effects()?;
        if let Some(types) = local_types {
            declaration.locals = Some(CheckedFrameLocals {
                types,
                final_carriers,
                iteration: storage.polls.clone(),
            });
        }
        declaration.authored_storage = authored_storage;
        Ok(externals)
    }

    /// Prepare stored items, lexical evaluators and forwarded callable arguments in their checked order.
    fn declare_closure_inputs(
        &self,
        declaration: &mut FrameDeclaration,
        types: &[PlanType],
        (sites, arguments, items): (&[ClosureFrameFacts], &[CallableArgumentFacts], &[CallableItemFacts]),
        role: CheckedBodyRole,
        intrinsics: &[EnumDeclaration],
        mut stored_items: StoredItemUses,
        externals: &mut Vec<ExternalFunction>,
        final_carriers: &mut BTreeMap<usize, PlanType>,
        operations: &mut crate::operation_recipes::OperationClosure,
        recorded: bool,
        authored_evaluators: &BTreeMap<usize, internal_models_native::namespace_nominal_records::NominalFrameFacts>,
    ) -> Result<(), String> {
        let helper_owner = declaration.native_owner().to_owned();
        let item_helpers = stored_items.declare(
            self,
            items,
            types,
            intrinsics,
            (&helper_owner, &declaration.line_starts),
            externals,
            final_carriers,
        )?;
        declaration.helpers.extend(item_helpers);
        let mut arguments = arguments.iter().enumerate().peekable();
        let pointer_storage = if sites.is_empty() {
            Vec::new()
        } else {
            function_pointer_storage(self.body)
        };
        for (position, site) in sites.iter().enumerate() {
            let slot = site.destination + 1;
            let (mut evaluator, scoped) = self.declare_evaluator_inputs(
                &role.record_owner(&self.body.direct_call_id),
                site,
                types,
                intrinsics,
                declaration,
                authored_evaluators.get(&position),
            )?;
            let first_helper = declaration.helpers.len();
            for helper in &mut evaluator.guarded_helpers {
                if let Some(scope) = helper.scoped_operations_mut()? {
                    crate::operation_recipes::offset_helpers(scope, first_helper);
                }
            }
            evaluator.operations.declared_natives(&evaluator.externals);
            externals.extend(evaluator.externals);
            declaration.required_callables.extend(evaluator.required_callables);
            declaration.helpers.extend(evaluator.guarded_helpers);
            let span = indexed_location(
                &declaration.line_starts,
                &HirSourceSpan::new(site.start, site.start),
                self.file,
            );
            let captures = crate::frame_capture_inputs::declare_capture_storage(
                self,
                types,
                final_carriers,
                site,
                intrinsics,
                &span,
                externals,
                &mut declaration.native_effects,
            )?;
            let target = types.get(slot).ok_or("checked closure destination has no carrier")?;
            let (mut helpers, carrier) = LiftedDeclaration::for_site(
                &helper_owner,
                target,
                &captures,
                site,
                intrinsics,
                pointer_storage.contains(&plan_index(slot)),
                self.file,
                &declaration.line_starts,
                evaluator.calls,
                evaluator.rust_items,
            )?;
            if scoped {
                let Some(LiftedDeclaration::Evaluator(body)) = helpers.first_mut() else {
                    return Err("checked closure binding has no evaluator declaration".into());
                };
                body.issue_scope(evaluator.operations.finish(first_helper))?;
                operations.closure_binding(
                    recorded.then_some(position),
                    site,
                    declaration.helpers.len(),
                    helpers.len(),
                    matches!(&carrier, PlanType::FunctionPointer(_)),
                )?;
            }
            declaration.helpers.extend(helpers);
            stored_items.declare_literal(site.destination, &carrier, &helper_owner, &mut declaration.helpers);
            final_carriers.insert(slot, carrier);
            while arguments.peek().is_some_and(|(_, argument)| {
                sites
                    .get(position + 1)
                    .is_none_or(|next| argument.lexical_address().cmp(next.lexical_address()).is_lt())
            }) {
                let Some((index, argument)) = arguments.next() else {
                    break;
                };
                self.declare_selected_callable_argument(
                    declaration,
                    (argument, recorded.then_some(index)),
                    sites,
                    final_carriers,
                    intrinsics,
                    &mut stored_items,
                    operations,
                )?;
            }
        }
        for (index, argument) in arguments {
            self.declare_selected_callable_argument(
                declaration,
                (argument, recorded.then_some(index)),
                sites,
                final_carriers,
                intrinsics,
                &mut stored_items,
                operations,
            )?;
        }
        stored_items.declare_pointer_uses(&helper_owner, final_carriers, &mut declaration.helpers)?;
        Ok(())
    }

    /// Resolve native effects and fixed runtime signatures from the selected role's call facts.
    fn declared_native_inputs<'a>(
        &self,
        intrinsics: &[EnumDeclaration],
        line_starts: &[i64],
        facts: Option<&FrameDemandFacts>,
        storage: &FrameStorageFacts,
        generator: bool,
        native_owner: &str,
        forwarded_defaults: &'a [crate::generic_callable_defaults::GenericCallableDefault],
    ) -> Result<FrameDependencies<'a>, String> {
        let mut dependencies = FrameDependencies {
            deferred_calls: Some(Vec::new()),
            forwarded_defaults,
            ..FrameDependencies::default()
        };
        let location = |start| indexed_location(line_starts, &HirSourceSpan::new(start, start), self.file);
        if let Some(facts) = facts {
            self.declare_retained_native_inputs(facts, intrinsics, &location, native_owner, &mut dependencies)?;
        } else {
            self.declare_authored_native_inputs(
                storage,
                generator,
                intrinsics,
                location,
                native_owner,
                &mut dependencies,
            )?;
        }
        crate::dictionary_key_text::declare_key_formatters(
            native_owner,
            &self.program.nominals,
            &self.program.enums,
            &mut dependencies.externals,
            &mut dependencies.guarded_helpers,
        )?;
        crate::frozen_key_probes::declare_key_predicates(
            native_owner,
            &mut dependencies.externals,
            &mut dependencies.guarded_helpers,
        )?;
        Ok(dependencies)
    }

    /// Close checked declarations without opening the executable that named them.
    fn declare_retained_native_inputs(
        &self,
        facts: &FrameDemandFacts,
        intrinsics: &[EnumDeclaration],
        location: &dyn Fn(usize) -> SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if let Some(sites) = &facts.operation_sites {
            dependencies.operations.retain(sites)?;
        }
        for item in &facts.rust_items {
            if !dependencies.rust_items.contains(item) {
                dependencies.rust_items.push(item.clone());
            }
        }
        for (position, (target, start)) in facts.foreign_calls.iter().enumerate() {
            self.declare_foreign_operation(
                target,
                Some(position),
                None,
                intrinsics,
                location(*start),
                native_owner,
                dependencies,
            )?;
        }
        for (target, start) in &facts.field_tables {
            self.retain_native_use(
                FrameNativeUse::FieldTable(target),
                intrinsics,
                location(*start),
                native_owner,
                dependencies,
            )?;
        }
        for member in &facts.members {
            self.declare_member_input(member, intrinsics, location(self.body.span.start), dependencies)?;
        }
        for call in facts.clone_calls.iter().filter(|call| call.projection.is_empty()) {
            self.retain_native_use(
                FrameNativeUse::Clone(call),
                intrinsics,
                location(call.start),
                native_owner,
                dependencies,
            )?;
        }
        for (position, format) in facts.formats.iter().enumerate() {
            self.declare_interpolation(
                format,
                Some(position),
                None,
                intrinsics,
                location(format.start),
                dependencies,
            )?;
        }
        for (position, access) in facts.static_accesses.iter().enumerate() {
            use internal_models_native::namespace_operation_sites::OperationFactKind;
            let address = dependencies
                .operations
                .fact_address(Some((OperationFactKind::StaticAccess, position)), None);
            self.declare_static_snapshot(
                access,
                address,
                native_owner,
                intrinsics,
                &location(access.start),
                dependencies,
            )?;
        }
        for (position, call) in facts.static_methods.iter().enumerate() {
            use internal_models_native::namespace_operation_sites::OperationFactKind;
            let address = dependencies
                .operations
                .fact_address(Some((OperationFactKind::StaticMethod, position)), None);
            self.retain_native_use(
                FrameNativeUse::StaticMethod(call, address),
                intrinsics,
                location(call.start),
                native_owner,
                dependencies,
            )?;
        }
        self.declare_recorded_external_inputs(facts, intrinsics, location, native_owner, dependencies)?;
        Ok(())
    }

    /// Merge positioned selections in checked operand evaluation order. Older records order declarations by location.
    fn declare_recorded_external_inputs(
        &self,
        facts: &FrameDemandFacts,
        intrinsics: &[EnumDeclaration],
        location: &dyn Fn(usize) -> SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let mut runtime = facts.runtime_calls.iter().enumerate();
        let mut native = facts.native_calls.iter().enumerate();
        let mut list = facts.collection_calls.iter().enumerate();
        let mut clones = facts.owned_clones.iter();
        let mut writes = facts.static_writes.iter();
        let mut reads = facts.static_collections.iter().enumerate();
        let mut projected = facts
            .clone_calls
            .iter()
            .filter(|call| !call.projection.is_empty())
            .peekable();
        if facts.external_order.is_empty()
            && list.len() == 0
            && clones.len() == 0
            && writes.len() == 0
            && reads.len() == 0
            && projected.peek().is_none()
        {
            return self.declare_legacy_external_inputs(facts, intrinsics, location, native_owner, dependencies);
        }
        let mismatch = "namespace external effect order differs from its declared uses";
        for order in &facts.external_order {
            match order {
                ExternalUseOrder::Runtime => {
                    let (position, call) = runtime.next().ok_or(mismatch)?;
                    self.declare_positioned_runtime(position, call, intrinsics, &location(call.start), dependencies)?;
                }
                ExternalUseOrder::Native => {
                    let (position, call) = native.next().ok_or(mismatch)?;
                    self.declare_native_call(
                        NativeCallInput::Retained(position, call),
                        None,
                        intrinsics,
                        location(call.start),
                        native_owner,
                        Some(facts),
                        dependencies,
                    )?;
                }
                ExternalUseOrder::Collection => {
                    let (position, call) = list.next().ok_or(mismatch)?;
                    self.declare_collection_input(
                        (call, Some(position), None),
                        None,
                        &facts.storage.pairs,
                        intrinsics,
                        native_owner,
                        location,
                        dependencies,
                    )?;
                }
                ExternalUseOrder::OwnedClone => {
                    let clone = clones.next().ok_or(mismatch)?;
                    self.retain_native_use(
                        FrameNativeUse::OwnedClone(clone),
                        intrinsics,
                        location(clone.start),
                        native_owner,
                        dependencies,
                    )?;
                }
                ExternalUseOrder::StaticWrite => {
                    let write = writes.next().ok_or(mismatch)?;
                    self.declare_static_write(
                        write,
                        native_owner,
                        intrinsics,
                        &location(write.storage.start),
                        dependencies,
                    )?;
                }
                ExternalUseOrder::StaticCollectionRead => {
                    use internal_models_native::namespace_operation_sites::OperationFactKind;
                    let (position, read) = reads.next().ok_or(mismatch)?;
                    let scalar = if read.operation.scalar_store().is_some() {
                        dependencies
                            .operations
                            .fact_address(Some((OperationFactKind::StaticCollection, position)), None)
                    } else {
                        None
                    };
                    self.declare_static_collection_read(
                        (read, Some(position), scalar),
                        native_owner,
                        intrinsics,
                        &location(read.storage.start),
                        dependencies,
                    )?;
                }
                ExternalUseOrder::ProjectedClone => {
                    let call = projected.next().ok_or(mismatch)?;
                    self.retain_native_use(
                        FrameNativeUse::Clone(call),
                        intrinsics,
                        location(call.start),
                        native_owner,
                        dependencies,
                    )?;
                }
            }
        }
        if runtime.len() != 0
            || native.len() != 0
            || list.len() != 0
            || clones.len() != 0
            || writes.len() != 0
            || reads.len() != 0
            || projected.next().is_some()
        {
            return Err(mismatch.into());
        }
        Ok(())
    }

    /// Restore older runtime and native inventories before applying their original source-order sort.
    fn declare_legacy_external_inputs(
        &self,
        facts: &FrameDemandFacts,
        intrinsics: &[EnumDeclaration],
        location: impl Fn(usize) -> SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        for (position, call) in facts.runtime_calls.iter().enumerate() {
            self.declare_positioned_runtime(position, call, intrinsics, &location(call.start), dependencies)?;
        }
        for (position, call) in facts.native_calls.iter().enumerate() {
            self.declare_native_call(
                NativeCallInput::Retained(position, call),
                None,
                intrinsics,
                location(call.start),
                native_owner,
                Some(facts),
                dependencies,
            )?;
        }
        if dependencies
            .deferred_calls
            .as_ref()
            .is_some_and(|methods| !methods.is_empty())
        {
            dependencies.defer_external_sort = true;
        } else {
            dependencies
                .externals
                .sort_by_key(|external| (external.span.line, external.span.column));
        }
        Ok(())
    }

    /// Restore the selected runtime ABI without opening the checked statements that named it.
    fn declare_recorded_runtime(
        &self,
        call: &RuntimeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        externals: &mut Vec<ExternalFunction>,
    ) -> Result<(), String> {
        self.declare_runtime_use(&call.path, call.local, intrinsics, span, externals)
    }

    /// Use a fixed runtime signature or close the concrete carrier selected by the checked local.
    fn declare_runtime_use(
        &self,
        path: &str,
        local: Option<usize>,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        externals: &mut Vec<ExternalFunction>,
    ) -> Result<(), String> {
        if let Some(local) = local {
            externals.extend(crate::frame_typed_runtime::declare(
                self, path, local, intrinsics, span,
            )?);
        } else {
            declare_fixed_runtime(path, span, externals);
        }
        Ok(())
    }

    /// Bind the callee's selected default computations to their original call position.
    fn declare_native_call(
        &self,
        input: NativeCallInput<'_>,
        lexical: Option<(
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
        )>,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        native_owner: &str,
        facts: Option<&FrameDemandFacts>,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        use internal_models_native::namespace_operation_sites::{OperationFactKind, OperationInput};

        let position = match &input {
            NativeCallInput::Retained(position, _) => Some(*position),
            NativeCallInput::Authored(_) => None,
        };
        let parent = if input.facts().defaults.is_empty() {
            None
        } else {
            dependencies.operations.default_parent(position, lexical)
        };
        let forwarded = crate::generic_callable_defaults::forwarded_default(
            self.body,
            input.facts(),
            dependencies.forwarded_defaults,
        );
        let address = if input.facts().uses_positioned_rust_abi()
            || input.facts().uses_positioned_source_abi()
            || input.facts().uses_positioned_receiver_abi()
            || self.body.type_parameters.is_empty() && input.facts().uses_positioned_generic_abi()
            || crate::frame_source_operands::is_declared_value_call(self.body, input.facts())
            || forwarded.is_some()
        {
            dependencies.operations.fact_address(
                position.map(|position| (OperationFactKind::NativeCall, position)),
                lexical.map(|(branches, statement)| (branches, statement, OperationInput::Callee)),
            )
        } else {
            None
        };
        // A selected string conversion closes its target at its own checked callee position.
        if let Some(receiver) = input.facts().string_conversion_receiver() {
            let address = dependencies.operations.fact_address(
                position.map(|position| (OperationFactKind::NativeCall, position)),
                lexical.map(|(branches, statement)| (branches, statement, OperationInput::Callee)),
            );
            if crate::string_conversion::declare_string_conversion(
                self,
                input.facts(),
                receiver,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
                address.map(|address| (&mut dependencies.operations, address)),
            )? {
                return Ok(());
            }
        }
        let outer = std::mem::replace(&mut dependencies.default_parent, parent);
        let result = self.close_native_call(
            input,
            (address, forwarded),
            intrinsics,
            span,
            native_owner,
            facts,
            dependencies,
        );
        dependencies.default_parent = outer;
        result
    }

    /// Close the call's checked ABI before declaring the effects of preparing each operand. `forwarded` is the
    /// demanded default the call omits through a callable parameter, selected once with the call's address.
    fn close_native_call(
        &self,
        input: NativeCallInput<'_>,
        (address, forwarded): (
            Option<internal_models_native::namespace_operation_sites::OperationAddress>,
            Option<(&crate::generic_callable_defaults::GenericCallableDefault, usize)>,
        ),
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        native_owner: &str,
        facts: Option<&FrameDemandFacts>,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let call = input.facts();
        if self.declare_special_native_call(call, intrinsics, &span, dependencies)? {
            return Ok(());
        }
        if let Some(forwarded) = forwarded {
            self.declare_forwarded_default(
                call,
                forwarded,
                address,
                intrinsics,
                (&span, native_owner),
                dependencies,
            )?;
            return Ok(());
        }
        if let Some(receiver) = call.receiver
            && dependencies.deferred_calls.is_some()
            && crate::frame_method_arguments::uses_lifted_argument(self, call)
        {
            dependencies.defer_call(input, address, DeferredNativeTarget::Method { receiver, span });
            return Ok(());
        }
        let default_bindings = self.declare_ordinary_defaults(call, intrinsics, &span, native_owner, dependencies)?;
        if self.declare_value_call(call, address, intrinsics, (&span, native_owner), dependencies)? {
            return Ok(());
        }
        if self.declare_validated_constructor(call, intrinsics, &span, native_owner, dependencies)?
            || self.declare_stored_reconstruction(call, intrinsics, &span, native_owner, dependencies)?
            || self.declare_static_receiver(call, address, intrinsics, (&span, native_owner), dependencies)?
        {
            return Ok(());
        }
        if let Some(receiver) = call.receiver {
            return self.declare_method_call(
                call,
                receiver,
                intrinsics,
                span,
                (native_owner, address),
                None,
                dependencies,
            );
        }
        if call.future_site.is_some()
            && let Some(target) = self.program.body_indices.unique(&call.target)
            && self.module.bodies[target].is_async
        {
            let arguments = crate::frame_call_types::close_arguments(self, &call.arguments)?;
            let constructor =
                self.declare_source_future(call, target, (&arguments, &[]), intrinsics, native_owner, &span)?;
            dependencies.guarded_helpers.extend(constructor);
        }
        if (call.uses_positioned_source_abi()
            || !call.operands.is_empty()
            || !call.arguments.is_empty()
                && matches!(
                    call.target.kind,
                    SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
                )
                && call.trait_arguments.is_none())
            && crate::frame_source_operands::declare_source_operands(
                self,
                call,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
                &mut dependencies.stored_items,
                &mut dependencies.required_callables,
                (facts, dependencies.forwarded_defaults, default_bindings),
                address.map(|address| (&mut dependencies.operations, address)),
            )?
        {
            return Ok(());
        }
        let Some((declaration, callbacks)) = self.metadata_call(call, intrinsics, span)? else {
            return Ok(());
        };
        let declaration = if callbacks.is_empty() {
            declaration
        } else if dependencies.deferred_calls.is_some() {
            dependencies.defer_call(
                input,
                address,
                DeferredNativeTarget::Metadata { declaration, callbacks },
            );
            return Ok(());
        } else {
            let facts = facts.ok_or("native evaluator callback has no checked declaration facts")?;
            let checked = CheckedNativeCallbacks {
                arguments: &facts.callable_arguments,
                sites: &facts.closures,
                carriers: &BTreeMap::new(),
            };
            declare_native_callbacks(self, call, &callbacks, declaration, &checked, intrinsics)?
        };
        dependencies.operations.external_call(address, call, &declaration)?;
        self.declare_external_operands(call, intrinsics, declaration, native_owner, dependencies)
    }

    /// Declare fixed checked operations that own their ABI before generic call preparation applies.
    fn declare_special_native_call(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<bool, String> {
        if let Some(declaration) = crate::frame_float_methods::declare_call(self, call, intrinsics, span)? {
            dependencies.externals.push(declaration);
            return Ok(true);
        }
        if let Some(selected) = call.nonlocal_sequence_input() {
            crate::frame_sequence_builtins::declare_nonlocal_sequence(
                self,
                selected,
                intrinsics,
                span,
                &mut dependencies.externals,
            )?;
            return Ok(true);
        }
        if let Some(selected) = call.indexed_list_length() {
            crate::frame_sequence_builtins::declare_indexed_list_length(
                self,
                selected,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            return Ok(true);
        }
        if let Some(selected) = call.indexed_observation() {
            crate::frame_sequence_builtins::declare_indexed_observation(
                self,
                selected,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            return Ok(true);
        }
        if crate::model_values::is_json_deserialize_identity(&call.target) {
            crate::frame_model_deserialize::declare_call(
                self,
                call,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Retain the checked storage preparation before publishing one compiled call's linkage.
    fn declare_external_operands(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        declaration: ExternalFunction,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        for input in call.ordinary_operands() {
            if let Some(expected) = declaration.parameters.get(input.parameter) {
                dependencies.stored_items.retain(input, expected, &declaration.span);
                if matches!(expected, PlanType::ScalarRef(_)) {
                    dependencies.stored_items.retain_parameter(
                        input,
                        expected,
                        incan_semantics_core::IncanInputAccess::InferredShared,
                        &declaration.span,
                    );
                }
            }
        }
        crate::frame_native_operands::declare_native_operands(
            self,
            call.ordinary_operands(),
            &declaration.parameters,
            intrinsics,
            &declaration.span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )?;
        if let PlanType::Future(outputs) = &declaration.return_type {
            let Some(site) = &call.future_site else { return Ok(()) };
            let [output] = outputs.as_slice() else {
                return Err("checked native future has no exact output".into());
            };
            let kind = if call.receiver.is_none() && declaration.type_arguments.is_empty() {
                CalleeKind::External(declaration.path)
            } else {
                CalleeKind::Instantiated(declaration.path, declaration.type_arguments)
            };
            let name = crate::async_::future_constructor_name(
                native_owner,
                &HelperSite::closure_suffix(&site.branches, site.statement),
            );
            dependencies.guarded_helpers.push(LiftedDeclaration::BoxFuture(
                crate::async_::BoxedFutureDeclaration::new(
                    name,
                    kind,
                    declaration.parameters,
                    output.clone(),
                    declaration.span,
                ),
            ));
        } else {
            dependencies.externals.push(declaration);
        }
        Ok(())
    }

    /// Declare the exact checked Rust ABI when the result and type arguments select a direct signature.
    fn metadata_call(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
    ) -> Result<Option<(ExternalFunction, Vec<NativeCallableParameter>)>, String> {
        if let Some((policy, source)) = call.numeric_resize() {
            return crate::frame_resize::declare_resize(self, call, policy, source, intrinsics, &span)
                .map(|declaration| Some((declaration, Vec::new())));
        }
        if let Some(declaration) =
            crate::frozen_key_probes::declare_checked_frozen_probe(self, call, intrinsics, &span)?
        {
            return Ok(Some((declaration, Vec::new())));
        }
        if let SymbolOrigin::RustCrate(path) = &call.target.origin
            && path
                .iter()
                .map(String::as_str)
                .eq(crate::builtin_calls::value_error_path())
        {
            return Ok(Some((crate::builtin_calls::value_error_declaration(&span), Vec::new())));
        }
        if matches!(call.target.origin, SymbolOrigin::Package { .. }) {
            return if call.arguments.is_empty() {
                self.compiled_call(&call.target, None, intrinsics, span)
                    .map(|declaration| declaration.map(|declaration| (declaration, Vec::new())))
            } else {
                Ok(None)
            };
        }
        let binders = (&self.body.type_parameters[..], self.type_arguments);
        let close = |ty: &IncanType| {
            substitute(
                &crate::frame_call_types::owner_scoped_type(self, ty),
                binders.0,
                binders.1,
            )
        };
        let arguments = call.arguments.iter().map(close).collect::<Result<Vec<_>, _>>()?;
        let result = call
            .result
            .map(|slot| {
                let local = self.body.locals.get(slot).ok_or("invalid checked native result slot")?;
                close(&local.ty)
            })
            .transpose()?;
        let selected = self.module.loaf_callables.iter().find(|callable| {
            callable.canonical == call.target
                && callable.native_type_arguments.len() == arguments.len()
                && callable
                    .native_type_arguments
                    .iter()
                    .zip(&arguments)
                    .all(|(retained, written)| close(retained).is_ok_and(|retained| retained == *written))
                && result
                    .as_ref()
                    .is_none_or(|result| close(&callable.return_type).is_ok_and(|ty| ty == *result))
        });
        let Some(declaration) = selected else {
            return Ok(None);
        };
        // These ABIs require a source declaration to close the selected binders.
        if !declaration.type_parameters.is_empty() || declaration.declaration_frame().is_some() {
            return Ok(None);
        }
        let resolve = |ty: &IncanType| {
            native_source_type(
                &self.program.constructors,
                &self.module.nominal_declarations,
                &self.module.enum_declarations,
                self.unions,
                ty,
                intrinsics,
                self.file,
            )
        };
        let declared_type = |ty: &IncanType| {
            crate::calls::delegated_type(
                &crate::frame_call_types::owner_scoped_type(self, ty),
                binders,
                intrinsics,
                true,
                resolve,
            )
        };
        let return_type = declared_type(&declaration.return_type)?;
        let parameters = declaration
            .parameters
            .iter()
            .map(declared_type)
            .collect::<Result<Vec<_>, _>>()?;
        let type_arguments = arguments.iter().map(resolve).collect::<Result<Vec<_>, _>>()?;
        Ok(Some((
            ExternalFunction {
                path: declaration.item.clone(),
                parameters,
                return_type,
                type_arguments,
                span,
            },
            declaration.native_callable_parameters.clone(),
        )))
    }

    /// Lend the same checked ABI used by a directly linked compiled Loaf call.
    pub(super) fn compiled_call(
        &self,
        identity: &CanonicalSymbolId,
        receiver: Option<&PlanType>,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
    ) -> Result<Option<ExternalFunction>, String> {
        let Some(declaration) = self
            .module
            .loaf_callables
            .iter()
            .find(|callable| callable.canonical == *identity)
        else {
            return Ok(None);
        };
        let Some(frame) = declaration.declaration_frame() else {
            return Ok(None);
        };
        if !declaration.type_parameters.is_empty() || !declaration.native_type_arguments.is_empty() {
            return Ok(None);
        }
        let native_type = |ty: &IncanType| {
            native_source_type(
                &self.program.constructors,
                &self.module.nominal_declarations,
                &self.module.enum_declarations,
                self.unions,
                ty,
                intrinsics,
                self.file,
            )
        };
        let mut parameters = Vec::with_capacity(frame.params.len());
        if let Some(observed) = receiver {
            let Some(expected) = frame.declaring_receiver_type() else {
                return Ok(None);
            };
            let expected = native_type(expected)?;
            if &expected != observed {
                return Ok(None);
            }
            let declared = declaration
                .parameters
                .first()
                .ok_or("compiled method has no declared receiver loan")?;
            parameters.push(crate::library_methods::library_receiver_parameter_type(
                declared,
                expected,
                &self.body.name,
                &span,
            )?);
        } else if frame.declaring_receiver_type().is_some()
            || crate::callable_calls::retained_trait_slot(self.module, identity)
        {
            return Ok(None);
        }
        for parameter in frame.params.iter().skip(parameters.len()) {
            parameters.push(crate::call_arguments::declare_call_parameter_type(
                self.program,
                frame.into(),
                parameter,
                self.unions,
                intrinsics,
                self.file,
            )?);
        }
        let result = native_type(&declaration.return_type)?;
        let return_type = crate::closures::return_representation(frame, result)?;
        Ok(Some(ExternalFunction {
            path: declaration.item.clone(),
            parameters,
            return_type,
            type_arguments: Vec::new(),
            span,
        }))
    }

    /// Build the native bridge or metadata requirement from checked identities and the declared layout tables.
    pub(super) fn native_use(
        &self,
        intrinsics: &[EnumDeclaration],
        effect: FrameNativeUse<'_>,
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
        native_owner: &str,
    ) -> Result<Option<CalleeKind>, String> {
        let constructors = &self.program.constructors;
        let nominals = &self.module.nominal_declarations;
        match effect {
            FrameNativeUse::Foreign(target) => checked_foreign_declaration(target, |ty| {
                native_source_type(
                    constructors,
                    nominals,
                    &self.module.enum_declarations,
                    self.unions,
                    ty,
                    intrinsics,
                    "",
                )
            })
            .map(|native| Some(CalleeKind::Foreign(native))),
            FrameNativeUse::FieldTable(target) => {
                let owner = type_metadata_owner(
                    constructors,
                    nominals,
                    target,
                    (&self.body.type_parameters, self.type_arguments),
                )?;
                require_field_table(target)?;
                let (info, _) = field_metadata_carrier(nominals, owner)?;
                Ok(Some(CalleeKind::FieldMetadata(owner, info)))
            }
            FrameNativeUse::Clone(call) => crate::frame_clone_uses::declare_clone(
                self,
                call,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            ),
            FrameNativeUse::OwnedClone(clone) => {
                crate::frame_clone_uses::declare_owned_clone(self, clone, intrinsics, span, &mut dependencies.externals)
            }
            FrameNativeUse::StaticMethod(call, address) => {
                let Some(method) =
                    crate::frame_static_methods::declare_static_method(self, call, intrinsics, native_owner, span)?
                else {
                    return Ok(None);
                };
                match method.callee {
                    crate::frame_static_methods::StaticMethodCallee::Source { position, helper } => {
                        if crate::traits::is_lazy_method_body(self.module, &self.module.bodies[position]) {
                            dependencies.required_callables.push(
                                crate::frame_method_arguments::CheckedCallableRequest {
                                    position,
                                    arguments: Vec::new(),
                                    owned_callable_slots: Vec::new(),
                                    callable_defaults: Vec::new(),
                                    invocation_issued: false,
                                },
                            );
                        }
                        dependencies
                            .guarded_helpers
                            .extend(helper.map(LiftedDeclaration::StaticProjection));
                    }
                    crate::frame_static_methods::StaticMethodCallee::Sdk(forwarder) => {
                        dependencies.externals.push(forwarder.external());
                        if let Some(address) = address {
                            dependencies
                                .operations
                                .declared_helper_call(address, dependencies.guarded_helpers.len());
                        }
                        dependencies
                            .guarded_helpers
                            .push(LiftedDeclaration::StaticSdk(forwarder));
                    }
                }
                Ok(Some(method.guard))
            }
        }
    }
}

/// Retain fixed runtime contracts at their original ordinal and source location.
fn declare_fixed_runtime(path: &str, span: &SourceSpan, externals: &mut Vec<ExternalFunction>) {
    if path == crate::patterns::TEXT_PATTERN_EQUAL {
        externals.push(crate::operand_borrows::string_slice_declaration(span));
        externals.push(crate::patterns::text_pattern_declaration(span));
        return;
    }
    if let Some(operation) = crate::decls::ScalarCellOperation::for_path(path) {
        externals.push(operation.declare(span));
        return;
    }
    if path == crate::frame_text_reads::STRING_SLICE_BOUNDS {
        externals.push(crate::frame_text_reads::TextRead::Bounds.declare(false, span));
        return;
    }
    if path == crate::frame_text_reads::STRING_SLICE {
        externals.push(crate::frame_text_reads::TextRead::Slice.declare(false, span));
        return;
    }
    externals.extend(crate::bytes_plan::byte_literal_runtime(path, span));
    externals.extend(crate::callable_values::callable_registration_declaration(path, span));
    externals.extend(crate::assertions::assertion_runtime_declaration(path, span));
    let calls = FrameRuntimeCall::for_checked_call(path);
    externals.extend(calls.iter().map(|call| call.declare(span)));
    externals.extend(ScalarFormatter::for_path(path).map(|formatter| formatter.declare(span)));
    externals.extend(CheckedTextHelper::for_path(path).map(|helper| helper.declare(span)));
    externals.extend(TextJoinInput::for_path(path).map(|join| join.declare(span)));
    externals.extend(crate::builtins::ScalarBuiltin::for_path(path).map(|builtin| builtin.declare(span)));
    externals.extend(crate::json_builtins::literal_json_declaration(path, span));
    externals.extend(crate::text_primitives::TextPrimitive::for_path(path).map(|primitive| primitive.declare(span)));
}
