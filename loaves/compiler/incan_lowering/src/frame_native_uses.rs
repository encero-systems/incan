//! Native injected declarations selected by one checked executable's projected facts.

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::{HirSourceSpan, IncanType, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{FrameDemandFacts, NativeCallFacts};

use super::FrameSelection;
use crate::checked_values::indexed_location;
use crate::foreign_calls::checked_foreign_declaration;
use crate::frame_runtime::{FrameRuntimeCall, ScalarFormatter};
use crate::layout_types::native_source_type;
use crate::nominal_frames::{
    DeclaredFrameInput, FrameNativeUse, checked_native_use, native_call, visit_declared_inputs,
};
use crate::reflection::field_metadata_carrier;
use crate::strings::CheckedTextHelper;
use crate::type_metadata::{require_field_table, type_metadata_owner};
use crate::type_parameters::substitute;

impl FrameSelection<'_> {
    /// Resolve native effects and fixed runtime signatures from the selected role's call facts.
    pub(super) fn declared_native_inputs(
        &self,
        intrinsics: &[EnumDeclaration],
        line_starts: &[i64],
        facts: Option<&FrameDemandFacts>,
    ) -> Result<(Vec<Callee>, Vec<ExternalFunction>), String> {
        let mut effects = Vec::new();
        let mut externals = Vec::new();
        let location = |start| indexed_location(line_starts, &HirSourceSpan::new(start, start), self.file);
        let mut retain = |effect: FrameNativeUse<'_>, start: usize| -> Result<(), String> {
            let kind = self.native_use(intrinsics, effect)?;
            let span = indexed_location(line_starts, &HirSourceSpan::new(start, start), self.file);
            effects.push(Callee { kind, span });
            Ok(())
        };
        let mut runtime = |path: &str, start| {
            let calls = FrameRuntimeCall::for_checked_call(path);
            let scalar = ScalarFormatter::for_path(path);
            let text = CheckedTextHelper::for_path(path);
            if scalar.is_some() || text.is_some() || !calls.is_empty() {
                let span = location(start);
                externals.extend(calls.iter().map(|call| call.declare(&span)));
                externals.extend(scalar.map(|formatter| formatter.declare(&span)));
                externals.extend(text.map(|helper| helper.declare(&span)));
            }
        };
        let mut metadata_calls = Vec::new();
        if let Some(facts) = facts {
            for (target, start) in &facts.foreign_calls {
                retain(FrameNativeUse::Foreign(target), *start)?;
            }
            for (target, start) in &facts.field_tables {
                retain(FrameNativeUse::FieldTable(target), *start)?;
            }
            for (path, start) in &facts.runtime_calls {
                runtime(path, *start);
            }
            for call in &facts.native_calls {
                metadata_calls.extend(self.metadata_call(call, intrinsics, location(call.start))?);
            }
        } else {
            let mut selected = Ok(());
            visit_declared_inputs(self.body, |input, start| match input {
                DeclaredFrameInput::Runtime(path) => runtime(path, start),
                DeclaredFrameInput::Call(callee, arguments, destination) => {
                    if selected.is_ok()
                        && let Some(effect) = checked_native_use(callee, arguments)
                    {
                        selected = retain(effect, start);
                    }
                    if selected.is_ok()
                        && let Some(call) = native_call(callee, arguments, destination, start)
                    {
                        selected = self.metadata_call(&call, intrinsics, location(start)).map(|external| {
                            metadata_calls.extend(external);
                        });
                    }
                }
            });
            selected?;
        }
        externals.extend(metadata_calls);
        externals.sort_by_key(|external| (external.span.line, external.span.column));
        Ok((effects, externals))
    }

    /// Declare the exact checked Rust ABI when the result and type arguments select a direct signature.
    fn metadata_call(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
    ) -> Result<Option<ExternalFunction>, String> {
        if matches!(call.target.origin, SymbolOrigin::Package { .. }) {
            return self.compiled_call(call, intrinsics, span);
        }
        let binders = (&self.body.type_parameters[..], self.type_arguments);
        let close = |ty: &IncanType| substitute(ty, binders.0, binders.1);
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
        if !declaration.native_callable_parameters.is_empty()
            || !declaration.type_parameters.is_empty()
            || declaration.declaration_frame().is_some()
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
        let declared_type = |ty: &IncanType| crate::calls::delegated_type(ty, binders, intrinsics, true, resolve);
        let return_type = declared_type(&declaration.return_type)?;
        if matches!(return_type, PlanType::Future(_)) {
            return Ok(None);
        }
        Ok(Some(ExternalFunction {
            path: declaration.item.clone(),
            parameters: declaration
                .parameters
                .iter()
                .map(declared_type)
                .collect::<Result<_, _>>()?,
            return_type,
            type_arguments: arguments.iter().map(resolve).collect::<Result<_, _>>()?,
            span,
        }))
    }

    /// Lend the same checked ABI used by a directly linked compiled Loaf call.
    fn compiled_call(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
    ) -> Result<Option<ExternalFunction>, String> {
        let Some(declaration) = self
            .module
            .loaf_callables
            .iter()
            .find(|callable| callable.canonical == call.target)
        else {
            return Ok(None);
        };
        let Some(frame) = declaration.declaration_frame() else {
            return Ok(None);
        };
        if !call.arguments.is_empty()
            || !declaration.type_parameters.is_empty()
            || !declaration.native_type_arguments.is_empty()
            || frame.is_async
        {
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
        if let Some(receiver) = call.receiver {
            let expected = frame.declaring_receiver_type();
            let observed = self
                .body
                .locals
                .get(receiver)
                .ok_or("compiled call lost its checked receiver")?;
            let observed = substitute(&observed.ty, &self.body.type_parameters, self.type_arguments)?;
            if expected != Some(&observed) {
                return Ok(None);
            }
            let declared = declaration
                .parameters
                .first()
                .ok_or("compiled method has no declared receiver loan")?;
            parameters.push(crate::library_methods::library_receiver_parameter_type(
                declared,
                native_type(&observed)?,
                &self.body.name,
                &span,
            )?);
        } else if frame.declaring_receiver_type().is_some() {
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
    fn native_use(&self, intrinsics: &[EnumDeclaration], effect: FrameNativeUse<'_>) -> Result<CalleeKind, String> {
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
            .map(CalleeKind::Foreign),
            FrameNativeUse::FieldTable(target) => {
                let owner = type_metadata_owner(
                    constructors,
                    nominals,
                    target,
                    (&self.body.type_parameters, self.type_arguments),
                )?;
                require_field_table(target)?;
                let (info, _) = field_metadata_carrier(nominals, owner)?;
                Ok(CalleeKind::FieldMetadata(owner, info))
            }
        }
    }
}
