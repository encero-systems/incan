//! Declare native effects of the exact source computation that supplies an omitted input.

use incan_mir_plan_native::{EnumDeclaration, SourceSpan};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use super::{FrameDependencies, FrameSelection};

impl FrameSelection<'_> {
    /// Declare each selected field computation under its original owner and the caller's source anchor.
    pub(super) fn declare_model_defaults(
        &self,
        model: &incan_semantics_core::body_ir::NominalDeclaration,
        slots: &[usize],
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        for &slot in slots {
            let body = crate::defaults::field_default_frame(&self.program.nominals, model, slot)?
                .ok_or("checked construction lost its selected field default")?;
            self.declare_default_computation((body, &[]), slot, intrinsics, span, native_owner, dependencies)?;
        }
        Ok(())
    }

    /// Declare the source defaults and compiled validator selected by a generated Validate constructor.
    pub(super) fn declare_validated_constructor(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<bool, String> {
        if !self.program.constructors.validated_constructors.contains(&call.target) {
            return Ok(false);
        }
        let (owner, model, contract) = self
            .module
            .nominal_declarations
            .iter()
            .enumerate()
            .find_map(|(owner, model)| {
                let contract = model.validated_constructor.as_ref()?;
                (contract.constructor == call.target).then_some((owner, model, contract))
            })
            .ok_or("checked Validate constructor lost its declared owner")?;
        for slot in 0..model.fields.len() {
            if contract.required_fields.binary_search(&slot).is_err() {
                self.declare_model_defaults(model, &[slot], intrinsics, span, native_owner, dependencies)?;
            }
        }
        if let Some(declaration) =
            crate::validated_constructors::compiled_validator(self.module, owner, &contract.validator, span, |ty| {
                super::native_source_type(
                    &self.program.constructors,
                    &self.module.nominal_declarations,
                    &self.module.enum_declarations,
                    self.unions,
                    ty,
                    intrinsics,
                    "",
                )
            })?
        {
            dependencies.externals.push(declaration);
        }
        Ok(true)
    }

    /// Resolve the declaration and share the bindings between its selected defaults and written operands.
    pub(super) fn declare_ordinary_defaults(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<Option<Vec<IncanType>>, String> {
        if call.receiver.is_some() || !call.uses_ordinary_defaults() {
            return Ok(None);
        }
        let body = self
            .program
            .body_indices
            .unique(&call.target)
            .and_then(|position| self.module.bodies.get(position))
            .or_else(|| {
                self.module
                    .loaf_callables
                    .iter()
                    .find(|declaration| declaration.canonical == call.target)
                    .and_then(|declaration| declaration.declaration_frame())
            });
        let Some(body) = body else { return Ok(None) };
        let arguments = crate::frame_call_types::close_arguments(self, &call.arguments)?;
        self.declare_default_slots((body, &arguments), call, intrinsics, span, native_owner, dependencies)?;
        Ok(Some(arguments))
    }

    /// Declare a call through a callable value, or a variant or model construction, each of which prepares its own
    /// operands. Returns whether the call was one of them.
    pub(super) fn declare_value_call(
        &self,
        call: &NativeCallFacts,
        address: Option<internal_models_native::namespace_operation_sites::OperationAddress>,
        intrinsics: &[EnumDeclaration],
        (span, native_owner): (&SourceSpan, &str),
        dependencies: &mut FrameDependencies,
    ) -> Result<bool, String> {
        if call.uses_callable_parameter() {
            let signature = crate::frame_source_operands::declare_callable_input(
                self,
                call,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
                &mut dependencies.stored_items,
            )?;
            if let (Some(address), Some((receiver, signature))) = (address, signature) {
                dependencies
                    .operations
                    .dynamic_call(address, call, receiver, signature)?;
            }
        } else if call.uses_variant_operands() {
            crate::frame_source_operands::declare_variant_operands(
                self,
                call,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
        } else if call.native_constructor || crate::frame_source_operands::constructor_kind(&call.target.kind) {
            let model = crate::frame_source_operands::declare_constructor_operands(
                self,
                call,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
                &mut dependencies.stored_items,
            )?;
            if let Some(model) = model {
                self.declare_model_defaults(model, &call.defaults, intrinsics, span, native_owner, dependencies)?;
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Declare a call through a callable parameter that its closed frame binds to the item's declaration, with the
    /// omitted defaults that declaration computes and, at a positioned site, its bound slots.
    pub(super) fn declare_forwarded_default(
        &self,
        call: &NativeCallFacts,
        address: Option<internal_models_native::namespace_operation_sites::OperationAddress>,
        intrinsics: &[EnumDeclaration],
        (span, native_owner): (&SourceSpan, &str),
        dependencies: &mut FrameDependencies,
    ) -> Result<bool, String> {
        let Some((selected, receiver_slots)) =
            crate::generic_callable_defaults::forwarded_default(self.body, call, dependencies.forwarded_defaults)
        else {
            return Ok(false);
        };
        let callee = self
            .program
            .body_indices
            .unique(&selected.source.declaration)
            .and_then(|position| self.module.bodies.get(position))
            .ok_or("forwarded callable default lost its declaration")?;
        if !callee.type_parameters.is_empty() {
            return Err("unsupported generic callable default declaration".into());
        }
        for &slot in &call.defaults {
            let slot = slot
                .checked_sub(receiver_slots)
                .ok_or("checked call omitted its invoked callable")?;
            self.declare_default_computation((callee, &[]), slot, intrinsics, span, native_owner, dependencies)?;
        }
        let positioned = match address {
            Some(address)
                if !callee.is_async
                    && !self.program.recorded.is_generator(callee)?
                    && call.operands.len() + call.defaults.len() == callee.params.len() =>
            {
                Some((&mut dependencies.operations, address))
            }
            _ => None,
        };
        crate::frame_source_operands::declare_fixed_source_operands(
            self,
            call,
            (callee, receiver_slots),
            intrinsics,
            span,
            (&mut dependencies.externals, &mut dependencies.calls),
            &mut dependencies.stored_items,
            positioned,
        )?;
        Ok(true)
    }

    /// Prepare exactly the omitted defaults of the declaration selected for the call.
    pub(super) fn declare_default_slots(
        &self,
        selected: (&incan_semantics_core::body_ir::Body, &[IncanType]),
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        for &slot in &call.defaults {
            self.declare_default_computation(selected, slot, intrinsics, span, native_owner, dependencies)?;
        }
        Ok(())
    }

    /// Declare only the selected source default, with the callee's bindings at the evaluating call site.
    pub(super) fn declare_default_computation(
        &self,
        selected: (&incan_semantics_core::body_ir::Body, &[IncanType]),
        slot: usize,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        use incan_semantics_core::body_ir::CallableParamDefault;

        let (body, type_arguments) = selected;
        let parameter = body
            .params
            .get(slot)
            .ok_or("checked call omitted a nonexistent parameter")?;
        let CallableParamDefault::Source(inline) = &parameter.default else {
            return Ok(());
        };
        let ordinary = body.canonical.as_ref().is_some_and(|owner| {
            matches!(
                owner.kind,
                SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
            )
        });
        let computation = if ordinary {
            self.program.recorded.source_default(body, slot, inline)?
        } else {
            std::borrow::Cow::Borrowed(inline.as_ref())
        };
        let recorded = if ordinary {
            None
        } else {
            self.program.recorded.namespace_model_default(body, slot)?
        };
        let default = FrameSelection {
            module: self.module,
            program: self.program,
            body,
            unions: self.unions,
            file: self.file,
            type_arguments,
            role: self.role,
        };
        let fallback = if recorded.is_none() {
            crate::nominal_frames::project_default(&default, &computation, slot)
        } else {
            None
        };
        let facts = recorded
            .as_ref()
            .map(|record| record.facts)
            .or(fallback.as_ref())
            .ok_or("checked call lost its selected default demands")?;
        let key = (body.direct_call_id.clone(), slot);
        if dependencies.active_defaults.contains(&key) {
            return Err("unsupported recursive checked default arguments".into());
        }
        dependencies.active_defaults.push(key);
        // The supplier's lexical ordinal zero is independent of the enclosing call's checked directory.
        let caller_operations = std::mem::take(&mut dependencies.operations);
        let deferred_defaults = dependencies.deferred_default_recipes.take();
        let result = default.declare_retained_native_inputs(
            &facts.demands,
            intrinsics,
            &|_| span.clone(),
            native_owner,
            dependencies,
        );
        let selected = std::mem::replace(&mut dependencies.operations, caller_operations);
        dependencies.deferred_default_recipes = deferred_defaults;
        dependencies.active_defaults.pop();
        result?;
        if let Some(parent) = dependencies.default_parent {
            let selected = selected.finish(0);
            if let Some(deferred) = &mut dependencies.deferred_default_recipes {
                if !selected.operations.is_empty() {
                    deferred.push((slot, selected));
                }
            } else {
                dependencies.operations.attach_default(parent, slot, selected);
            }
        }
        default.declare_default_literal(parameter, &computation.result, intrinsics, span, dependencies)
    }

    /// Close a default's terminal literal at the same typed boundary as a supplied argument.
    fn declare_default_literal(
        &self,
        parameter: &incan_semantics_core::body_ir::CallableParam,
        result: &incan_semantics_core::body_ir::Operand,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        use incan_semantics_core::body_ir::{Constant, Operand};

        if !matches!(
            result,
            Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_) | Constant::Bytes(_))
        ) {
            return Ok(());
        }
        let Some(input) = crate::frame_native_operands::checked_operand(0, result) else {
            return Ok(());
        };
        let resolved =
            crate::type_parameters::substitute(&parameter.ty, &self.body.type_parameters, self.type_arguments)?;
        let expected = super::native_source_type(
            &self.program.constructors,
            &self.program.nominals,
            &self.program.enums,
            self.unions,
            &resolved,
            intrinsics,
            self.file,
        )?;
        crate::frame_native_operands::declare_retained_operand(
            self,
            &input,
            &expected,
            intrinsics,
            span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )
    }
}
