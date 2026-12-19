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
