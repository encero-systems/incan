//! Native injected declarations selected by one checked executable's projected facts.

use std::collections::BTreeMap;

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess, IncanType, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CallableArgumentSource, ExternalUseOrder, FrameDemandFacts, FrameStorageFacts,
    NativeCallFacts, RuntimeCallFacts, StaticFieldWriteFacts,
};

use super::{CheckedFrameLocals, FrameDeclaration, FrameSelection, frame_local_storage};
use crate::call_arguments::declare_call_parameter_type;
use crate::callable_values::CallableView;
use crate::checked_values::indexed_location;
use crate::closure_evaluator::{BorrowedArgumentFrame, LiftedDeclaration, PointerCallableFrame};
use crate::closures::{callable_signature, function_pointer_storage};
use crate::foreign_calls::checked_foreign_declaration;
use crate::frame_collection_uses::declare_collection_call;
use crate::frame_runtime::{FrameRuntimeCall, ScalarFormatter};
use crate::frame_storage_inputs::FrameStorageProjection;
use crate::helper_sites::HelperSite;
use crate::layout_types::native_source_type;
use crate::nominal_frames::{
    DeclaredFrameInput, FrameNativeUse, checked_native_use, closure_frames, native_call, visit_declared_inputs,
};
use crate::plan_indices::plan_index;
use crate::reflection::field_metadata_carrier;
use crate::sequence_builtins::TextJoinInput;
use crate::strings::CheckedTextHelper;
use crate::type_metadata::{require_field_table, type_metadata_owner};
use crate::type_parameters::substitute;

/// Native call and linkage declarations emitted from the same checked owner.
#[derive(Default)]
struct FrameDependencies {
    calls: Vec<Callee>,
    externals: Vec<ExternalFunction>,
    rust_items: Vec<String>,
    required_methods: Vec<crate::frame_method_arguments::CheckedMethodRequest>,
    guarded_helpers: Vec<LiftedDeclaration>,
    authored_callables: closure_frames::Projection,
    active_defaults: Vec<(incan_semantics_core::CompilerNodeId, usize)>,
}

impl FrameSelection<'_> {
    /// Settle checked storage and native call obligations for the selected executable role.
    /// A storage refusal stays with the body so it can quote the exact checked input.
    pub(crate) fn declare_inputs(
        &self,
        intrinsics: &[EnumDeclaration],
        role: CheckedBodyRole,
        declaration: &mut FrameDeclaration,
    ) -> Result<Vec<ExternalFunction>, String> {
        if !self.body.nominal_instantiation.is_empty() || self.body.trait_default_instantiation.is_some() {
            return Ok(Vec::new());
        }
        self.declare_selected_inputs(intrinsics, role, declaration)
    }

    /// Resolve declaration dependencies for a selected ordinary or closed guarded frame.
    pub(crate) fn declare_selected_inputs(
        &self,
        intrinsics: &[EnumDeclaration],
        role: CheckedBodyRole,
        declaration: &mut FrameDeclaration,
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
        let native = self
            .declared_native_inputs(
                intrinsics,
                &declaration.line_starts,
                demands,
                storage,
                generator,
                declaration.native_owner(),
            )
            .map_err(|why| format!("{why} while declaring native inputs for {}", self.body.name))?;
        declaration.native_effects = native.calls;
        declaration.rust_items = native.rust_items;
        declaration.required_methods = native.required_methods;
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
        if demands.is_none() && sites.is_empty() && callable_arguments.is_empty() && items.is_empty() {
            declaration.authored_storage = authored_storage;
            return Ok(externals);
        }
        if let Ok(types) = frame_local_storage(
            &self.program.constructors,
            self.module,
            self.body,
            &declaration.return_type,
            self.file,
            intrinsics,
            generator,
            storage,
            |ty, _| ty,
        ) {
            for item in items {
                let target = types
                    .get(item.destination + 1)
                    .ok_or("checked named callable has no destination carrier")?;
                let span = indexed_location(
                    &declaration.line_starts,
                    &HirSourceSpan::new(item.start, item.start),
                    self.file,
                );
                if let Some(adapter) = crate::callable_item_declarations::ItemAdapter::declare(
                    self,
                    item,
                    target,
                    intrinsics,
                    declaration.native_owner(),
                    &span,
                    &mut externals,
                )? {
                    declaration.helpers.push(LiftedDeclaration::ItemAdapter(adapter));
                }
            }
            let mut final_carriers = BTreeMap::new();
            let mut arguments = callable_arguments.iter().peekable();
            let pointer_storage = if sites.is_empty() {
                Vec::new()
            } else {
                function_pointer_storage(self.body)
            };
            for (position, site) in sites.iter().enumerate() {
                let slot = site.destination + 1;
                let evaluator = self.declare_evaluator_inputs(
                    &role.record_owner(&self.body.direct_call_id),
                    site,
                    intrinsics,
                    declaration,
                )?;
                externals.extend(evaluator.externals);
                declaration.required_methods.extend(evaluator.required_methods);
                declaration.helpers.extend(evaluator.guarded_helpers);
                let span = indexed_location(
                    &declaration.line_starts,
                    &HirSourceSpan::new(site.start, site.start),
                    self.file,
                );
                let captures = crate::frame_capture_inputs::declare_capture_storage(
                    self,
                    &types,
                    &final_carriers,
                    site,
                    intrinsics,
                    &span,
                    &mut externals,
                    &mut declaration.native_effects,
                )?;
                let target = types.get(slot).ok_or("checked closure destination has no carrier")?;
                let (helpers, carrier) = LiftedDeclaration::for_site(
                    declaration.native_owner(),
                    target,
                    &captures,
                    site,
                    pointer_storage.contains(&plan_index(slot)),
                    self.file,
                    &declaration.line_starts,
                    evaluator.calls,
                    evaluator.rust_items,
                )?;
                declaration.helpers.extend(helpers);
                final_carriers.insert(slot, carrier);
                while arguments.peek().is_some_and(|argument| {
                    sites
                        .get(position + 1)
                        .is_none_or(|next| argument.lexical_address().cmp(next.lexical_address()).is_lt())
                }) {
                    let Some(argument) = arguments.next() else { break };
                    self.declare_selected_callable_argument(declaration, argument, sites, &final_carriers, intrinsics)?;
                }
            }
            for argument in arguments {
                self.declare_selected_callable_argument(declaration, argument, sites, &final_carriers, intrinsics)?;
            }
            declaration.locals = Some(CheckedFrameLocals {
                types,
                final_carriers,
                iteration: storage.polls.clone(),
            });
        }
        declaration.authored_storage = authored_storage;
        Ok(externals)
    }

    /// Close the evaluator's own checked runtime and native uses at its stable lifted identity.
    fn declare_evaluator_inputs(
        &self,
        parent: &str,
        site: &internal_models_native::namespace_nominal_records::ClosureFrameFacts,
        intrinsics: &[EnumDeclaration],
        declaration: &FrameDeclaration,
    ) -> Result<FrameDependencies, String> {
        let location = |start| indexed_location(&declaration.line_starts, &HirSourceSpan::new(start, start), self.file);
        let mut dependencies = FrameDependencies::default();
        let address = crate::nominal_frames::evaluator_owner(parent, site);
        if let Some(record) = self.program.recorded.namespace_evaluator(self.body, &address)? {
            let suffix = HelperSite::closure_suffix(&site.branches, site.statement);
            let name = crate::closure_lifting::lifted_closure_name(declaration.native_owner(), &suffix);
            self.declare_retained_native_inputs(&record.facts.demands, intrinsics, location, &name, &mut dependencies)?;
        } else {
            for format in &site.formats {
                let span = location(format.start);
                if let Some(kind) = crate::frame_format_uses::declare_format_use(
                    self,
                    format,
                    intrinsics,
                    &span,
                    &mut dependencies.externals,
                )? {
                    dependencies.calls.push(Callee { kind, span });
                }
            }
        }
        Ok(dependencies)
    }

    /// Lend the argument's actual evaluator carrier or its checked independent pointer storage.
    fn declare_selected_callable_argument(
        &self,
        declaration: &mut FrameDeclaration,
        argument: &CallableArgumentFacts,
        sites: &[internal_models_native::namespace_nominal_records::ClosureFrameFacts],
        carriers: &BTreeMap<usize, PlanType>,
        intrinsics: &[EnumDeclaration],
    ) -> Result<(), String> {
        match argument.source {
            CallableArgumentSource::Local(slot) => {
                let carrier =
                    crate::frame_collection_uses::selected_field_type(self, slot, &argument.fields, intrinsics)?;
                if crate::closures::callable_copy_type(&carrier) {
                    self.declare_callable_argument(declaration, argument, &carrier, intrinsics)?;
                }
            }
            CallableArgumentSource::ScopedClosure(_) | CallableArgumentSource::Closure(_) => {
                if let Some(carrier) = argument
                    .closure_source(sites)
                    .and_then(|site| carriers.get(&(site.destination + 1)))
                {
                    self.declare_callable_argument(declaration, argument, carrier, intrinsics)?;
                }
            }
        }
        Ok(())
    }

    /// Declare the borrowed envelope only when the exact checked target requires a call-owned callable input.
    fn declare_callable_argument(
        &self,
        declaration: &mut FrameDeclaration,
        argument: &CallableArgumentFacts,
        carrier: &PlanType,
        intrinsics: &[EnumDeclaration],
    ) -> Result<(), String> {
        let Some(position) = self.program.body_indices.unique(&argument.target) else {
            return Ok(());
        };
        let target = &self.module.bodies[position];
        let Some(parameter) = target.params.get(argument.slot) else {
            return Ok(());
        };
        if !target.type_parameters.is_empty() || parameter.input_access != IncanInputAccess::Inferred {
            return Ok(());
        }
        let expected = declare_call_parameter_type(
            self.program,
            target.into(),
            parameter,
            self.unions,
            intrinsics,
            self.file,
        )?;
        let PlanType::ExclusiveClosure(signature) = expected else {
            return Ok(());
        };
        let pointer = crate::closures::callable_copy_type(carrier);
        if !(pointer
            || matches!(
                carrier,
                PlanType::Closure(_) | PlanType::ExclusiveClosure(_) | PlanType::BorrowingClosure(_)
            ))
            || callable_signature(carrier)? != signature
        {
            return Ok(());
        }
        let span = indexed_location(
            &declaration.line_starts,
            &HirSourceSpan::new(argument.start, argument.start),
            self.file,
        );
        let site = format!(
            "{}{}",
            HelperSite::closure_suffix(&argument.branches, argument.statement),
            HelperSite::Input(argument.slot).suffix(),
        );
        let view = if pointer {
            let frame = PointerCallableFrame::declare(declaration.native_owner(), &site, &signature, &span)?;
            declaration.helpers.extend([
                LiftedDeclaration::PointerForwarder(frame.evaluator),
                LiftedDeclaration::Constructor(frame.constructor),
            ]);
            CallableView::declare(PlanType::Closure(signature.clone()), &signature)?
        } else {
            CallableView::declare(carrier.clone(), &signature)?
        };
        let borrowed = BorrowedArgumentFrame::declare(
            declaration.native_owner(),
            &site,
            view.carrier().clone(),
            &signature,
            &span,
        )?;
        declaration.helpers.extend([
            LiftedDeclaration::BorrowedArgument(borrowed.evaluator),
            LiftedDeclaration::Constructor(borrowed.constructor),
        ]);
        Ok(())
    }

    /// Resolve native effects and fixed runtime signatures from the selected role's call facts.
    fn declared_native_inputs(
        &self,
        intrinsics: &[EnumDeclaration],
        line_starts: &[i64],
        facts: Option<&FrameDemandFacts>,
        storage: &FrameStorageFacts,
        generator: bool,
        native_owner: &str,
    ) -> Result<FrameDependencies, String> {
        let mut dependencies = FrameDependencies::default();
        let location = |start| indexed_location(line_starts, &HirSourceSpan::new(start, start), self.file);
        let retain = |effect: FrameNativeUse<'_>, start: usize, dependencies: &mut FrameDependencies| {
            let span = location(start);
            if let Some(kind) = self.native_use(intrinsics, effect, &span, dependencies, native_owner)? {
                dependencies.calls.push(Callee { kind, span });
            }
            Ok::<_, String>(())
        };
        if let Some(facts) = facts {
            self.declare_retained_native_inputs(facts, intrinsics, location, native_owner, &mut dependencies)?;
        } else {
            let mut selected = Ok(());
            let mut callables = closure_frames::Projection::default();
            let mut helper_site = |position, statement: &incan_semantics_core::body_ir::Statement, branches: &[_]| {
                if !generator && !self.body.is_async {
                    callables.observe(self.body, statement, position, branches, |identity| {
                        self.program
                            .body_indices
                            .unique(identity)
                            .and_then(|index| self.module.bodies.get(index))
                    });
                }
                false
            };
            visit_declared_inputs(
                |identity| {
                    self.program
                        .body_indices
                        .unique(identity)
                        .and_then(|index| self.module.bodies.get(index))
                },
                (self.body, &self.body.block.stmts),
                Some(generator),
                storage,
                Some(&self.program.statics),
                |input, start| {
                    if selected.is_err() {
                        return;
                    }
                    selected = match input {
                        DeclaredFrameInput::Runtime(path) => {
                            declare_fixed_runtime(path, &location(start), &mut dependencies.externals);
                            Ok(())
                        }
                        DeclaredFrameInput::TypedRuntime(path, local) => self.declare_runtime_use(
                            path,
                            Some(local),
                            intrinsics,
                            &location(start),
                            &mut dependencies.externals,
                        ),
                        DeclaredFrameInput::Collection(call) => declare_collection_call(
                            self,
                            &call,
                            intrinsics,
                            &location(start),
                            &mut dependencies.externals,
                            &mut dependencies.calls,
                        ),
                        DeclaredFrameInput::Clone(call) => {
                            retain(FrameNativeUse::Clone(&call), call.start, &mut dependencies)
                        }
                        DeclaredFrameInput::Format(format) => {
                            retain(FrameNativeUse::Format(&format), format.start, &mut dependencies)
                        }
                        DeclaredFrameInput::OwnedClone(clone) => {
                            retain(FrameNativeUse::OwnedClone(&clone), clone.start, &mut dependencies)
                        }
                        DeclaredFrameInput::SelectedCall(call) => self.declare_native_call(
                            &call,
                            intrinsics,
                            location(start),
                            native_owner,
                            None,
                            &mut dependencies,
                        ),
                        DeclaredFrameInput::StaticAccess(access) => {
                            crate::frame_static_access::declare_access(self, &access).map(|kind| {
                                if let Some(kind) = kind {
                                    dependencies.calls.push(Callee {
                                        kind,
                                        span: location(access.start),
                                    });
                                }
                            })
                        }
                        DeclaredFrameInput::StaticWrite(write) => self.declare_static_write(
                            &write,
                            native_owner,
                            intrinsics,
                            &location(start),
                            &mut dependencies,
                        ),
                        DeclaredFrameInput::StaticCollectionRead(read) => self.declare_static_collection_read(
                            &read,
                            native_owner,
                            intrinsics,
                            &location(start),
                            &mut dependencies,
                        ),
                        DeclaredFrameInput::StaticMethod(call) => {
                            retain(FrameNativeUse::StaticMethod(&call), call.start, &mut dependencies)
                        }
                        DeclaredFrameInput::RustItem(path) => {
                            if !dependencies.rust_items.iter().any(|item| item == path) {
                                dependencies.rust_items.push(path.to_owned());
                            }
                            Ok(())
                        }
                        DeclaredFrameInput::Call(callee, arguments, destination) => {
                            if let Some(effect) = checked_native_use(callee, arguments) {
                                retain(effect, start, &mut dependencies)
                            } else if let Some(call) = native_call(self.body, callee, arguments, destination, start) {
                                self.declare_native_call(
                                    &call,
                                    intrinsics,
                                    location(start),
                                    native_owner,
                                    None,
                                    &mut dependencies,
                                )
                            } else {
                                Ok(())
                            }
                        }
                    };
                },
                Some(&mut helper_site),
            );
            selected?;
            dependencies.authored_callables = callables;
        }
        Ok(dependencies)
    }

    /// Close checked declarations without opening the executable that named them.
    fn declare_retained_native_inputs(
        &self,
        facts: &FrameDemandFacts,
        intrinsics: &[EnumDeclaration],
        location: impl Fn(usize) -> SourceSpan + Copy,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let mut retain = |effect: FrameNativeUse<'_>, start: usize, dependencies: &mut FrameDependencies| {
            let span = location(start);
            if let Some(kind) = self.native_use(intrinsics, effect, &span, dependencies, native_owner)? {
                dependencies.calls.push(Callee { kind, span });
            }
            Ok::<_, String>(())
        };
        for item in &facts.rust_items {
            if !dependencies.rust_items.contains(item) {
                dependencies.rust_items.push(item.clone());
            }
        }
        for (target, start) in &facts.foreign_calls {
            retain(FrameNativeUse::Foreign(target), *start, dependencies)?;
        }
        for (target, start) in &facts.field_tables {
            retain(FrameNativeUse::FieldTable(target), *start, dependencies)?;
        }
        for call in facts.clone_calls.iter().filter(|call| call.projection.is_empty()) {
            retain(FrameNativeUse::Clone(call), call.start, dependencies)?;
        }
        for format in &facts.formats {
            retain(FrameNativeUse::Format(format), format.start, dependencies)?;
        }
        for access in &facts.static_accesses {
            if let Some(kind) = crate::frame_static_access::declare_access(self, access)? {
                dependencies.calls.push(Callee {
                    kind,
                    span: location(access.start),
                });
            }
        }
        for call in &facts.static_methods {
            retain(FrameNativeUse::StaticMethod(call), call.start, dependencies)?;
        }
        self.declare_recorded_external_inputs(facts, intrinsics, location, native_owner, &mut retain, dependencies)?;
        Ok(())
    }

    /// Merge positioned selections in checked operand evaluation order. Older records order declarations by location.
    fn declare_recorded_external_inputs(
        &self,
        facts: &FrameDemandFacts,
        intrinsics: &[EnumDeclaration],
        location: impl Fn(usize) -> SourceSpan,
        native_owner: &str,
        retain: &mut impl FnMut(FrameNativeUse<'_>, usize, &mut FrameDependencies) -> Result<(), String>,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let mut runtime = facts.runtime_calls.iter();
        let mut native = facts.native_calls.iter();
        let mut list = facts.collection_calls.iter();
        let mut clones = facts.owned_clones.iter();
        let mut writes = facts.static_writes.iter();
        let mut reads = facts.static_collections.iter();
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
            for call in runtime {
                self.declare_recorded_runtime(call, intrinsics, &location(call.start), &mut dependencies.externals)?;
            }
            for call in native {
                self.declare_native_call(
                    call,
                    intrinsics,
                    location(call.start),
                    native_owner,
                    Some(facts),
                    dependencies,
                )?;
            }
            dependencies
                .externals
                .sort_by_key(|external| (external.span.line, external.span.column));
            return Ok(());
        }
        let mismatch = "namespace external effect order differs from its declared uses";
        for order in &facts.external_order {
            match order {
                ExternalUseOrder::Runtime => {
                    let call = runtime.next().ok_or(mismatch)?;
                    self.declare_recorded_runtime(
                        call,
                        intrinsics,
                        &location(call.start),
                        &mut dependencies.externals,
                    )?;
                }
                ExternalUseOrder::Native => {
                    let call = native.next().ok_or(mismatch)?;
                    self.declare_native_call(
                        call,
                        intrinsics,
                        location(call.start),
                        native_owner,
                        Some(facts),
                        dependencies,
                    )?;
                }
                ExternalUseOrder::Collection => {
                    let call = list.next().ok_or(mismatch)?;
                    declare_collection_call(
                        self,
                        call,
                        intrinsics,
                        &location(call.start),
                        &mut dependencies.externals,
                        &mut dependencies.calls,
                    )?;
                }
                ExternalUseOrder::OwnedClone => {
                    let clone = clones.next().ok_or(mismatch)?;
                    retain(FrameNativeUse::OwnedClone(clone), clone.start, dependencies)?;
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
                    let read = reads.next().ok_or(mismatch)?;
                    self.declare_static_collection_read(
                        read,
                        native_owner,
                        intrinsics,
                        &location(read.storage.start),
                        dependencies,
                    )?;
                }
                ExternalUseOrder::ProjectedClone => {
                    let call = projected.next().ok_or(mismatch)?;
                    retain(FrameNativeUse::Clone(call), call.start, dependencies)?;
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

    /// Admit the helper signature and static guard for a checked shared collection read.
    fn declare_static_collection_read(
        &self,
        read: &internal_models_native::namespace_nominal_records::StaticCollectionReadFacts,
        native_owner: &str,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if let Some((header, kind)) = crate::frame_static_collections::declare_read(
            self,
            read,
            native_owner,
            intrinsics,
            span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )? {
            dependencies
                .guarded_helpers
                .push(LiftedDeclaration::StaticCollectionRead(header));
            dependencies.calls.push(Callee {
                kind,
                span: span.clone(),
            });
        }
        Ok(())
    }

    /// Admit the writer's callable header and register the guard as an effect of its enclosing frame.
    fn declare_static_write(
        &self,
        write: &StaticFieldWriteFacts,
        native_owner: &str,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if let Some((writer, kind)) = crate::frame_static_writer::declare_field_write(
            self,
            write,
            native_owner,
            intrinsics,
            span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )? {
            dependencies
                .guarded_helpers
                .push(LiftedDeclaration::StaticFieldWriter(writer));
            dependencies.calls.push(Callee {
                kind,
                span: span.clone(),
            });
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

    /// Close the call's checked ABI before declaring the effects of preparing each operand.
    fn declare_native_call(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        native_owner: &str,
        facts: Option<&FrameDemandFacts>,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if call.uses_callable_parameter() {
            return crate::frame_source_operands::declare_callable_input(
                self,
                call,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            );
        }
        if call.uses_variant_operands() {
            return crate::frame_source_operands::declare_variant_operands(
                self,
                call,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            );
        }
        if crate::frame_source_operands::constructor_kind(&call.target.kind) {
            let model = crate::frame_source_operands::declare_constructor_operands(
                self,
                call,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            if let Some(model) = model {
                self.declare_model_defaults(model, &call.defaults, intrinsics, &span, native_owner, dependencies)?;
            }
            return Ok(());
        }
        if let Some(receiver) = call.receiver {
            return self
                .declare_method_call(call, receiver, intrinsics, span, native_owner, dependencies)
                .map_err(|why| {
                    format!(
                        "{why} while declaring {} in {}",
                        call.target.render_compact(),
                        self.body.name
                    )
                });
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
        if !call.operands.is_empty()
            && crate::frame_source_operands::declare_source_operands(
                self,
                call,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?
        {
            return Ok(());
        }
        let Some(declaration) = self.metadata_call(call, intrinsics, span, facts)? else {
            return Ok(());
        };
        self.declare_external_operands(call, intrinsics, declaration, native_owner, dependencies)
    }

    /// Resolve the receiver's implementation once before publishing its linked entry or retained executable.
    fn declare_method_call(
        &self,
        call: &NativeCallFacts,
        receiver: usize,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let observed = crate::frame_method_arguments::selected_method_receiver(self, call, receiver, intrinsics)?;
        let Some(owner) = crate::method_calls::nominal_owner(self.module, &observed) else {
            return Ok(());
        };
        let selected = crate::frame_method_arguments::selected_implementation(self, call, &owner)?;
        if matches!(selected.identity.origin, SymbolOrigin::Package { .. })
            && let Some(declaration) = self.compiled_call(&selected.identity, Some(&owner), intrinsics, span.clone())?
        {
            crate::frame_method_arguments::declare_indexed_receiver(
                self,
                call,
                &owner,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            return self.declare_external_operands(call, intrinsics, declaration, native_owner, dependencies);
        }
        if let Some(method) =
            crate::frame_method_arguments::selected_method_request(self, call, &owner, &selected, intrinsics)?
        {
            crate::frame_method_arguments::declare_method_operands(
                self,
                call,
                (&owner, &method),
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            let frame = &self.module.bodies[method.position];
            if frame.is_async && call.future_site.is_some() {
                let constructor = self.declare_source_future(
                    call,
                    method.position,
                    (&method.arguments, &method.owned_callable_slots),
                    intrinsics,
                    native_owner,
                    &span,
                )?;
                dependencies.guarded_helpers.extend(constructor);
            }
            if !method.arguments.is_empty() || crate::traits::is_lazy_method_body(self.module, frame) {
                dependencies.required_methods.push(method);
            }
        }
        Ok(())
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

    /// Declare each selected field computation under its original owner and the caller's source anchor.
    fn declare_model_defaults(
        &self,
        model: &incan_semantics_core::body_ir::NominalDeclaration,
        slots: &[usize],
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        use incan_semantics_core::body_ir::CallableParamDefault;

        for &slot in slots {
            let body = crate::defaults::field_default_frame(&self.program.nominals, model, slot)?
                .ok_or("checked construction lost its selected field default")?;
            let CallableParamDefault::Source(computation) = &body.params[slot].default else {
                continue;
            };
            let recorded = self.program.recorded.namespace_model_default(body, slot)?;
            let fallback = if recorded.is_none() {
                crate::nominal_frames::project_model_default(self.module, body, computation, slot)
            } else {
                None
            };
            let facts = recorded
                .as_ref()
                .map(|record| record.facts)
                .or(fallback.as_ref())
                .ok_or("checked construction lost its selected default demands")?;
            let key = (body.direct_call_id.clone(), slot);
            if dependencies.active_defaults.contains(&key) {
                return Err("unsupported recursive checked default arguments".into());
            }
            dependencies.active_defaults.push(key);
            let default = FrameSelection {
                module: self.module,
                program: self.program,
                body,
                unions: self.unions,
                file: self.file,
                type_arguments: &[],
                role: self.role,
            };
            let result = default.declare_retained_native_inputs(
                &facts.demands,
                intrinsics,
                |_| span.clone(),
                native_owner,
                dependencies,
            );
            dependencies.active_defaults.pop();
            result?;
        }
        Ok(())
    }

    /// Declare the exact checked Rust ABI when the result and type arguments select a direct signature.
    fn metadata_call(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        facts: Option<&FrameDemandFacts>,
    ) -> Result<Option<ExternalFunction>, String> {
        if let Some((policy, source)) = call.numeric_resize() {
            return crate::frame_resize::declare_resize(self, call, policy, source, intrinsics, &span).map(Some);
        }
        if let Some(declaration) =
            crate::frozen_key_probes::declare_checked_frozen_text_probe(self, call, intrinsics, &span)?
        {
            return Ok(Some(declaration));
        }
        if let SymbolOrigin::RustCrate(path) = &call.target.origin
            && path
                .iter()
                .map(String::as_str)
                .eq(crate::builtin_calls::value_error_path())
        {
            return Ok(Some(crate::builtin_calls::value_error_declaration(&span)));
        }
        if matches!(call.target.origin, SymbolOrigin::Package { .. }) {
            return if call.arguments.is_empty() {
                self.compiled_call(&call.target, None, intrinsics, span)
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
        // These ABIs require additional selections at the call's checked operand or trait boundary.
        if !declaration.type_parameters.is_empty()
            || declaration.declaration_frame().is_some()
            || !declaration.native_callable_parameters.is_empty() && facts.is_none()
        {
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
        if !declaration.native_callable_parameters.is_empty()
            && !crate::native_callables::declares_pointer_callbacks(
                self,
                call,
                declaration,
                facts,
                &parameters,
                &type_arguments,
                intrinsics,
            )?
        {
            return Ok(None);
        }
        Ok(Some(ExternalFunction {
            path: declaration.item.clone(),
            parameters,
            return_type,
            type_arguments,
            span,
        }))
    }

    /// Lend the same checked ABI used by a directly linked compiled Loaf call.
    fn compiled_call(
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
    fn native_use(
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
            FrameNativeUse::Format(format) => crate::frame_format_uses::declare_format_use(
                self,
                format,
                intrinsics,
                span,
                &mut dependencies.externals,
            ),
            FrameNativeUse::OwnedClone(clone) => {
                crate::frame_clone_uses::declare_owned_clone(self, clone, intrinsics, span, &mut dependencies.externals)
            }
            FrameNativeUse::StaticMethod(call) => {
                let Some(method) =
                    crate::frame_static_methods::declare_static_method(self, call, intrinsics, native_owner, span)?
                else {
                    return Ok(None);
                };
                if crate::traits::is_lazy_method_body(self.module, &self.module.bodies[method.position]) {
                    dependencies
                        .required_methods
                        .push(crate::frame_method_arguments::CheckedMethodRequest {
                            position: method.position,
                            arguments: Vec::new(),
                            owned_callable_slots: Vec::new(),
                        });
                }
                dependencies
                    .guarded_helpers
                    .extend(method.helper.map(LiftedDeclaration::StaticProjection));
                Ok(Some(method.guard))
            }
        }
    }
}

/// Retain fixed runtime contracts at their original ordinal and source location.
fn declare_fixed_runtime(path: &str, span: &SourceSpan, externals: &mut Vec<ExternalFunction>) {
    if let Some(operation) = crate::decls::ScalarCellOperation::for_path(path) {
        externals.push(operation.declare(span));
        return;
    }
    if path == crate::frame_text_reads::STRING_SLICE_BOUNDS {
        externals.push(crate::frame_text_reads::TextRead::Bounds.declare(false, span));
        return;
    }
    externals.extend(crate::callable_values::callable_registration_declaration(path, span));
    let calls = FrameRuntimeCall::for_checked_call(path);
    externals.extend(calls.iter().map(|call| call.declare(span)));
    externals.extend(ScalarFormatter::for_path(path).map(|formatter| formatter.declare(span)));
    externals.extend(CheckedTextHelper::for_path(path).map(|helper| helper.declare(span)));
    externals.extend(TextJoinInput::for_path(path).map(|join| join.declare(span)));
    externals.extend(crate::builtins::ScalarBuiltin::for_path(path).map(|builtin| builtin.declare(span)));
    externals.extend(crate::text_primitives::TextPrimitive::for_path(path).map(|primitive| primitive.declare(span)));
}
