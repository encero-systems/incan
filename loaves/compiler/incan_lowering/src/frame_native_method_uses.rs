//! Resolve checked method instances once the lifted argument has its native storage.

use std::collections::BTreeMap;

use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::body_ir::NativeCallableParameter;
use internal_models_native::namespace_nominal_records::{
    FrameDemandFacts, FrameFieldRead, FrameMemberRead, FrameMemberReceiver, NativeCallFacts,
};
use internal_models_native::namespace_operation_sites::{OperationAddress, SiteOrdinal};

use super::{FrameDeclaration, FrameDependencies, FrameSelection};
use crate::native_callables::{CheckedNativeCallbacks, declare_native_callbacks};
use crate::operation_recipes::OperationClosure;

/// A call already present in an authenticated demand list or projected by an authored frame.
pub(super) enum NativeCallInput<'a> {
    Authored(NativeCallFacts),
    Retained(usize, &'a NativeCallFacts),
}

impl NativeCallInput<'_> {
    /// Lend the same checked selection to immediate and deferred declarations.
    pub(super) fn facts(&self) -> &NativeCallFacts {
        match self {
            Self::Authored(facts) => facts,
            Self::Retained(_, facts) => facts,
        }
    }
}

/// Keep authenticated facts in their existing list and move newly projected facts into the pending request.
enum DeferredCall {
    Authored(NativeCallFacts),
    Retained(usize),
}

struct MethodOrder {
    calls: usize,
    externals: usize,
    instances: usize,
    helpers: usize,
}

/// A checked call reached before its lifted arguments have their native storage.
pub(super) struct DeferredNativeCall {
    call: DeferredCall,
    target: DeferredNativeTarget,
    order: MethodOrder,
    default_parent: Option<SiteOrdinal>,
    address: Option<OperationAddress>,
}

/// Native declarations resumed after the enclosing frame selects its concrete callable carriers.
pub(super) enum DeferredNativeTarget {
    /// A source or compiled method uses the checked receiver and its native arguments.
    Method { receiver: usize, span: SourceSpan },
    /// A Rust generic signature retains the declared positions occupied by callback environments.
    Metadata {
        declaration: ExternalFunction,
        callbacks: Vec<NativeCallableParameter>,
    },
}

impl FrameDependencies<'_> {
    /// Record the call's original dependency positions for single-pass publication in source order.
    pub(super) fn defer_call(
        &mut self,
        input: NativeCallInput<'_>,
        address: Option<OperationAddress>,
        target: DeferredNativeTarget,
    ) {
        let call = match input {
            NativeCallInput::Authored(facts) => DeferredCall::Authored(facts),
            NativeCallInput::Retained(position, _) => DeferredCall::Retained(position),
        };
        if let Some(pending) = &mut self.deferred_calls {
            pending.push(DeferredNativeCall {
                call,
                target,
                order: MethodOrder {
                    calls: self.calls.len(),
                    externals: self.externals.len(),
                    instances: self.required_callables.len(),
                    helpers: self.guarded_helpers.len(),
                },
                default_parent: self.default_parent,
                address,
            });
        }
    }
}

impl FrameSelection<'_> {
    /// Declare the generated member selected by the checked receiver and its owning identity.
    pub(super) fn declare_member_input(
        &self,
        member: &FrameMemberRead,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<bool, String> {
        if let FrameMemberReceiver::Token(receiver) = &member.receiver {
            return self.declare_stored_shape(&member.target, receiver, intrinsics, span, dependencies);
        }
        let serialize = crate::model_values::is_json_serialize_identity(&member.target);
        if !serialize && !matches!(member.target.declaration_name.as_str(), "message" | "__field_value__") {
            return Ok(false);
        }
        let (slot, fields) = match &member.receiver {
            FrameMemberReceiver::Local(slot) => (*slot, Vec::new()),
            FrameMemberReceiver::Fields { local, path } => {
                let fields = path
                    .iter()
                    .map(|field| FrameFieldRead {
                        name: field.declaration_name.to_string(),
                        identity: field.clone(),
                    })
                    .collect();
                (*local, fields)
            }
            FrameMemberReceiver::Token(_) => return Ok(false),
        };
        let ty = crate::frame_collection_uses::selected_field_type(self, slot, &fields, intrinsics)?;
        if let PlanType::Model(index, name) | PlanType::ModelRef(index, name) | PlanType::ModelMutRef(index, name) = &ty
        {
            let Some(declaration) = self.program.nominals.get(crate::plan_indices::table_position(*index)) else {
                return Ok(false);
            };
            let external = if serialize && declaration.derives.iter().any(|derive| derive == "serde::Serialize") {
                crate::json_builtins::serialize_borrowed_declaration(
                    PlanType::Model(*index, name.clone()),
                    PlanType::ModelRef(*index, name.clone()),
                    &span,
                )
            } else if crate::reflection::has_reflected_lookup(&member.target, declaration) {
                // Each field name is copied into owned text before the key is compared with it.
                dependencies
                    .externals
                    .push(crate::frame_runtime::FrameRuntimeCall::CloneTextSlice.declare(&span));
                crate::frame_runtime::FrameRuntimeCall::EqualText.declare(&span)
            } else {
                return Ok(false);
            };
            dependencies.externals.push(external);
            return Ok(true);
        }
        let (PlanType::Enum(index, _) | PlanType::EnumRef(index, _) | PlanType::EnumMutRef(index, _)) = ty else {
            return Ok(false);
        };
        let Some(layout) = self
            .module
            .enum_declarations
            .get(crate::plan_indices::table_position(index))
        else {
            return Ok(false);
        };
        if !crate::value_enums::generated_enum_message(&member.target, &layout.canonical) {
            return Ok(false);
        }
        dependencies
            .externals
            .push(crate::frame_runtime::FrameRuntimeCall::CloneTextSlice.declare(&span));
        Ok(true)
    }

    /// Use the exact lifted carrier to close instance and operand declarations at the original call position.
    pub(super) fn finish_deferred_calls(
        &self,
        pending: Vec<DeferredNativeCall>,
        facts: Option<&FrameDemandFacts>,
        intrinsics: &[EnumDeclaration],
        checked: &CheckedNativeCallbacks<'_>,
        declaration: &mut FrameDeclaration,
        operations: &mut OperationClosure,
        helper_start: usize,
        sort_externals: Option<usize>,
        externals: &mut Vec<ExternalFunction>,
    ) -> Result<(), String> {
        if pending.is_empty() {
            return Ok(());
        }
        let mut calls = Vec::new();
        let mut linked = Vec::new();
        let mut instances = Vec::new();
        let mut helpers = Vec::new();
        let mut defaults = Vec::new();
        let mut inserted_calls = 0;
        let mut inserted_helpers = 0;
        for deferred in pending {
            let call = match &deferred.call {
                DeferredCall::Authored(call) => call,
                DeferredCall::Retained(position) => facts
                    .and_then(|demands| demands.native_calls.get(*position))
                    .ok_or("checked call lost its native call selection")?,
            };
            let mut selected = FrameDependencies {
                default_parent: deferred.default_parent,
                deferred_default_recipes: deferred.default_parent.map(|_| Vec::new()),
                ..FrameDependencies::default()
            };
            match deferred.target {
                DeferredNativeTarget::Method { receiver, span } => self.declare_method_call(
                    call,
                    receiver,
                    intrinsics,
                    span,
                    (declaration.native_owner(), deferred.address),
                    Some(checked.carriers),
                    &mut selected,
                )?,
                DeferredNativeTarget::Metadata {
                    declaration: signature,
                    callbacks,
                } => {
                    let signature = declare_native_callbacks(self, call, &callbacks, signature, checked, intrinsics)?;
                    operations.external_call(deferred.address, call, &signature)?;
                    self.declare_external_operands(
                        call,
                        intrinsics,
                        signature,
                        declaration.native_owner(),
                        &mut selected,
                    )?;
                }
            }
            if let Some(parent) = deferred.default_parent
                && let Some(recipes) = selected.deferred_default_recipes
                && !recipes.is_empty()
            {
                defaults.push((
                    parent,
                    deferred.order.calls + inserted_calls,
                    helper_start + deferred.order.helpers + inserted_helpers,
                    recipes,
                ));
            }
            inserted_calls += selected.calls.len();
            inserted_helpers += selected.guarded_helpers.len();
            calls.push((deferred.order.calls, selected.calls));
            linked.push((deferred.order.externals, selected.externals));
            instances.push((deferred.order.instances, selected.required_callables));
            helpers.push((helper_start + deferred.order.helpers, selected.guarded_helpers));
        }
        operations.insert_deferred_positions(
            calls.iter().map(|(position, values)| (*position, values.len())),
            helpers.iter().map(|(position, values)| (*position, values.len())),
        );
        for declaration in &mut declaration.helpers {
            if let Some(scope) = declaration.scoped_operations_mut()? {
                crate::operation_recipes::insert_helpers(
                    scope,
                    helpers.iter().map(|(position, values)| (*position, values.len())),
                );
            }
        }
        for (parent, call_start, helper_start, recipes) in defaults {
            for (slot, recipe) in recipes {
                operations.attach_deferred_default(parent, slot, recipe, call_start, helper_start);
            }
        }
        insert_in_order(&mut declaration.native_effects, calls);
        let prefix = sort_externals.map(|length| length + linked.iter().map(|(_, rows)| rows.len()).sum::<usize>());
        insert_in_order(externals, linked);
        if let Some(prefix) = prefix {
            externals[..prefix].sort_by_key(|external| (external.span.line, external.span.column));
        }
        insert_in_order(&mut declaration.required_callables, instances);
        insert_in_order(&mut declaration.helpers, helpers);
        Ok(())
    }

    /// Resolve the receiver's implementation once before publishing its linked entry or retained executable.
    pub(super) fn declare_method_call(
        &self,
        call: &NativeCallFacts,
        receiver: usize,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        use_site: (&str, Option<OperationAddress>),
        carriers: Option<&BTreeMap<usize, PlanType>>,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        self.declare_selected_method(call, receiver, intrinsics, span, use_site, carriers, dependencies)
            .map_err(|why| {
                format!(
                    "{why} while declaring {} in {}",
                    call.target.render_compact(),
                    self.body.name
                )
            })
    }

    /// Keep a compiled member or retained instance tied to the same checked receiver and actual callback carrier.
    fn declare_selected_method(
        &self,
        call: &NativeCallFacts,
        receiver: usize,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        (native_owner, address): (&str, Option<OperationAddress>),
        carriers: Option<&BTreeMap<usize, PlanType>>,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let observed = crate::frame_method_arguments::selected_method_receiver(self, call, receiver, intrinsics)?;
        if crate::method_calls::is_std_primitives_identity(&call.target, "traits", "callable", "__call__")
            && let Ok(signature) = crate::closures::callable_signature(
                crate::scalar_reads::implicit_scalar_referent(&observed)?.unwrap_or(&observed),
            )
        {
            return self.declare_callable_bound_operands(call, &signature, intrinsics, &span, dependencies);
        }
        if self.declare_stored_walk(call, receiver, &observed, intrinsics, &span, dependencies)? {
            return Ok(());
        }
        if self.declare_direct_comparison(call, receiver, &observed, intrinsics, &span, dependencies)? {
            return Ok(());
        }
        let Some(owner) = crate::method_calls::nominal_owner(self.module, &observed) else {
            return self.declare_adapted_method(call, &observed, intrinsics, (&span, native_owner), dependencies);
        };
        let selected = crate::frame_method_arguments::selected_implementation(self, call, &owner)?;
        if matches!(selected.identity.origin, SymbolOrigin::Package { .. })
            && let Some(declaration) = self.compiled_call(&selected.identity, Some(&owner), intrinsics, span.clone())?
        {
            let writable = matches!(
                declaration.parameters.first(),
                Some(PlanType::ModelMutRef(..) | PlanType::EnumMutRef(..))
            );
            crate::frame_method_arguments::declare_indexed_receiver(
                self,
                call,
                &owner,
                writable,
                true,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            if call.uses_ordinary_defaults()
                && let Some(body) = self
                    .module
                    .loaf_callables
                    .iter()
                    .find(|declaration| declaration.canonical == selected.identity)
                    .and_then(|declaration| declaration.declaration_frame())
            {
                self.declare_default_slots((body, &[]), call, intrinsics, &span, native_owner, dependencies)?;
            }
            return self.declare_external_operands(call, intrinsics, declaration, native_owner, dependencies);
        }
        if let Some((method, receiver_type)) =
            crate::frame_method_arguments::selected_method_request(self, call, &owner, &selected, intrinsics, carriers)?
        {
            let frame = &self.module.bodies[method.position];
            let invocation = if let Some(address) = address.filter(|_| {
                call.uses_positioned_receiver_abi() && selected.identity == call.target && selected.adoption.is_none()
            }) && crate::frame_method_arguments::supports_positioned_method(
                self.module,
                self.program,
                frame,
                call.operands.len(),
            )? {
                Some(address)
            } else {
                None
            };
            let parameters = crate::frame_method_arguments::declare_method_operands(
                self,
                call,
                (&owner, &method),
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
                invocation.is_some(),
            )?;
            if let Some(address) = invocation {
                let result = crate::layout_types::native_source_type(
                    &self.program.constructors,
                    &self.program.nominals,
                    &self.program.enums,
                    self.unions,
                    &frame.return_type,
                    intrinsics,
                    self.file,
                )?;
                dependencies.operations.receiver_call(
                    address,
                    call,
                    crate::classes::function_name(self.module, frame),
                    (receiver, receiver_type),
                    parameters,
                    result,
                    &span,
                )?;
            }
            self.declare_default_slots(
                (frame, &method.arguments),
                call,
                intrinsics,
                &span,
                native_owner,
                dependencies,
            )?;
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
                dependencies.required_callables.push(method);
            }
        }
        Ok(())
    }
}

impl FrameSelection<'_> {
    /// Declare a standard comparison method whose receiver closes to text, a tuple, a collection, a number or a
    /// boolean, which lowering compares directly rather than dispatching. Returns whether the call was such a
    /// comparison.
    fn declare_direct_comparison(
        &self,
        call: &NativeCallFacts,
        receiver: usize,
        observed: &PlanType,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<bool, String> {
        let Some(operator) = crate::derived_methods::comparison_dunder_identity(&call.target) else {
            return Ok(false);
        };
        let (externals, effects) = (&mut dependencies.externals, &mut dependencies.calls);
        if crate::frame_comparisons::compares_structurally(observed) {
            crate::frame_comparisons::declare_structural_dunder(
                self, call, receiver, operator, intrinsics, span, externals, effects,
            )?;
        } else if crate::numerics::numeric_carrier(observed) || *observed == PlanType::Bool {
            crate::frame_comparisons::declare_scalar_dunder(
                self, call, receiver, intrinsics, span, externals, effects,
            )?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Declare a callable bound's `__call__` on a function or closure value against the value's own signature. Its
    /// lowering calls the held value with the written operands that follow the receiver, so each operand prepares at
    /// the parameter it fills there.
    fn declare_callable_bound_operands(
        &self,
        call: &NativeCallFacts,
        signature: &[PlanType],
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let (_, inputs) = signature
            .split_last()
            .ok_or("checked callable bound has no result carrier")?;
        for operand in call.ordinary_operands() {
            let expected = operand
                .parameter
                .checked_sub(1)
                .and_then(|position| inputs.get(position))
                .ok_or("checked callable bound lost its written operand slot")?;
            crate::frame_native_operands::declare_retained_operand(
                self,
                operand,
                expected,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
        }
        Ok(())
    }

    /// Require the implementation a primitive receiver reaches through its source adapter.
    ///
    /// Lowering wraps the receiver in the adapter model and dispatches the method on it (`normalized_primitive_call`).
    /// An implementation compiled with the adapter's Loaf is its linked method, as for any compiled owner. A trait
    /// default the adapter inherits is a lazily instantiated body, which this frame requires.
    fn declare_adapted_method(
        &self,
        call: &NativeCallFacts,
        observed: &PlanType,
        intrinsics: &[EnumDeclaration],
        (span, native_owner): (&SourceSpan, &str),
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if !crate::callable_calls::has_adapter_slot(self.module, &call.target) {
            return Ok(());
        }
        let close = |source: &incan_semantics_core::IncanType| {
            crate::layout_types::native_source_type(
                &self.program.constructors,
                &self.module.nominal_declarations,
                &self.module.enum_declarations,
                self.unions,
                source,
                intrinsics,
                self.file,
            )
        };
        let Some(adapter) =
            crate::primitive_traits::primitive_adapter_owner(self.module, &call.target, observed, &close)?
        else {
            return Ok(());
        };
        let name = self.module.nominal_declarations[adapter].name.clone();
        let owner = close(&incan_semantics_core::IncanType::Named(name))?;
        let selected = crate::frame_method_arguments::selected_implementation(self, call, &owner)?;
        if matches!(selected.identity.origin, SymbolOrigin::Package { .. })
            && let Some(declaration) = self.compiled_call(&selected.identity, Some(&owner), intrinsics, span.clone())?
        {
            return self.declare_external_operands(call, intrinsics, declaration, native_owner, dependencies);
        }
        let Some((method, _)) =
            crate::frame_method_arguments::selected_method_request(self, call, &owner, &selected, intrinsics, None)?
        else {
            return Ok(());
        };
        if crate::traits::is_lazy_method_body(self.module, &self.module.bodies[method.position]) {
            dependencies.required_callables.push(method);
        }
        Ok(())
    }

    /// Declare a receiverless trait slot called through the frame's type parameter with the implementation the closed
    /// parameter selects. A primitive reaches it through its source adapter, as `normalized_primitive_static` lowers
    /// it. Any other owner keeps the slot's own compiled declaration, and a source body needs no linkage.
    pub(super) fn declare_static_receiver(
        &self,
        call: &NativeCallFacts,
        address: Option<OperationAddress>,
        intrinsics: &[EnumDeclaration],
        (span, native_owner): (&SourceSpan, &str),
        dependencies: &mut FrameDependencies,
    ) -> Result<bool, String> {
        let ([receiver], Some(_)) = (call.arguments.as_slice(), &call.trait_arguments) else {
            return Ok(false);
        };
        if call.receiver.is_some()
            || call.target.kind != incan_semantics_core::SemanticSourceTargetKind::Method
            || !call.operands.is_empty()
            || internal_models_native::namespace_nominal_records::is_stored_reconstruction(&call.target)
        {
            return Ok(false);
        }
        let close = |source: &incan_semantics_core::IncanType| {
            crate::layout_types::native_source_type(
                &self.program.constructors,
                &self.module.nominal_declarations,
                &self.module.enum_declarations,
                self.unions,
                source,
                intrinsics,
                self.file,
            )
        };
        let closed = crate::frame_call_types::close_arguments(self, std::slice::from_ref(receiver))?;
        let observed = close(closed.first().ok_or("checked static receiver lost its owner")?)?;
        let adapter = if crate::callable_calls::has_adapter_slot(self.module, &call.target) {
            crate::primitive_traits::primitive_adapter_owner(self.module, &call.target, &observed, &close)?
        } else {
            None
        };
        let identity = match adapter {
            Some(owner) => {
                crate::primitive_traits::adapter_associated_implementation(self.module, owner, &call.target)?
            }
            None if matches!(call.target.origin, SymbolOrigin::Package { .. }) => call.target.clone(),
            None => return Ok(true),
        };
        if self.program.body_indices.unique(&identity).is_some() {
            return Ok(true);
        }
        let Some(declaration) = self.compiled_call(&identity, None, intrinsics, span.clone())? else {
            return Ok(true);
        };
        dependencies.operations.external_call(address, call, &declaration)?;
        self.declare_external_operands(call, intrinsics, declaration, native_owner, dependencies)?;
        Ok(true)
    }
}

/// Merge deferred declarations between existing events without moving any payload more than once.
fn insert_in_order<T>(events: &mut Vec<T>, inserts: Vec<(usize, Vec<T>)>) {
    if !inserts.iter().any(|(_, values)| !values.is_empty()) {
        return;
    }
    let capacity = events.len() + inserts.iter().map(|(_, values)| values.len()).sum::<usize>();
    let original = std::mem::replace(events, Vec::with_capacity(capacity));
    let mut remaining = original.into_iter();
    let mut assigned = 0;
    for (position, additional) in inserts {
        events.extend(remaining.by_ref().take(position - assigned));
        events.extend(additional);
        assigned = position;
    }
    events.extend(remaining);
}
