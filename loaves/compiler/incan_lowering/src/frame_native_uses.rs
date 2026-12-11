//! Native injected declarations selected by one checked executable's projected facts.

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::{HirSourceSpan, IncanType, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{
    ExternalUseOrder, FrameDemandFacts, FrameStorageFacts, NativeCallFacts,
};

use super::FrameSelection;
use crate::checked_values::indexed_location;
use crate::foreign_calls::checked_foreign_declaration;
use crate::frame_collection_uses::declare_collection_call;
use crate::frame_runtime::{FrameRuntimeCall, ScalarFormatter};
use crate::layout_types::native_source_type;
use crate::nominal_frames::{
    DeclaredFrameInput, FrameNativeUse, checked_native_use, native_call, visit_declared_inputs,
};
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
}

impl FrameSelection<'_> {
    /// Resolve native effects and fixed runtime signatures from the selected role's call facts.
    pub(super) fn declared_native_inputs(
        &self,
        intrinsics: &[EnumDeclaration],
        line_starts: &[i64],
        facts: Option<&FrameDemandFacts>,
        storage: &FrameStorageFacts,
    ) -> Result<(Vec<Callee>, Vec<ExternalFunction>, Vec<String>), String> {
        let mut dependencies = FrameDependencies::default();
        let location = |start| indexed_location(line_starts, &HirSourceSpan::new(start, start), self.file);
        let mut retain = |effect: FrameNativeUse<'_>, start: usize, dependencies: &mut FrameDependencies| {
            let span = location(start);
            if let Some(kind) = self.native_use(intrinsics, effect, &span, &mut dependencies.externals)? {
                dependencies.calls.push(Callee { kind, span });
            }
            Ok::<_, String>(())
        };
        if let Some(facts) = facts {
            dependencies.rust_items.clone_from(&facts.rust_items);
            for (target, start) in &facts.foreign_calls {
                retain(FrameNativeUse::Foreign(target), *start, &mut dependencies)?;
            }
            for (target, start) in &facts.field_tables {
                retain(FrameNativeUse::FieldTable(target), *start, &mut dependencies)?;
            }
            for call in &facts.clone_calls {
                retain(FrameNativeUse::Clone(call), call.start, &mut dependencies)?;
            }
            for format in &facts.formats {
                retain(FrameNativeUse::Format(format), format.start, &mut dependencies)?;
            }
            for call in &facts.static_methods {
                retain(FrameNativeUse::StaticMethod(call), call.start, &mut dependencies)?;
            }
            self.declare_recorded_external_inputs(facts, intrinsics, location, &mut retain, &mut dependencies)?;
        } else {
            let mut selected = Ok(());
            visit_declared_inputs(
                |identity| {
                    self.program
                        .body_indices
                        .unique(identity)
                        .and_then(|index| self.module.bodies.get(index))
                },
                self.body,
                None,
                storage,
                |input, start| {
                    if selected.is_err() {
                        return;
                    }
                    selected = match input {
                        DeclaredFrameInput::Runtime(path) => {
                            declare_fixed_runtime(path, &location(start), &mut dependencies.externals);
                            Ok(())
                        }
                        DeclaredFrameInput::Collection(call) => declare_collection_call(
                            self,
                            &call,
                            intrinsics,
                            &location(start),
                            &mut dependencies.externals,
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
                        DeclaredFrameInput::Constructor(call) => {
                            self.declare_native_call(&call, intrinsics, location(start), &mut dependencies)
                        }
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
                            } else if let Some(call) = native_call(callee, arguments, destination, start) {
                                self.declare_native_call(&call, intrinsics, location(start), &mut dependencies)
                            } else {
                                Ok(())
                            }
                        }
                    };
                },
                None,
            );
            selected?;
        }
        Ok((dependencies.calls, dependencies.externals, dependencies.rust_items))
    }

    /// Merge positioned selections in checked operand evaluation order. Older records order declarations by location.
    fn declare_recorded_external_inputs(
        &self,
        facts: &FrameDemandFacts,
        intrinsics: &[EnumDeclaration],
        location: impl Fn(usize) -> SourceSpan,
        retain: &mut impl FnMut(FrameNativeUse<'_>, usize, &mut FrameDependencies) -> Result<(), String>,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let mut runtime = facts.runtime_calls.iter();
        let mut native = facts.native_calls.iter();
        let mut list = facts.collection_calls.iter();
        let mut clones = facts.owned_clones.iter();
        if facts.external_order.is_empty() && list.len() == 0 && clones.len() == 0 {
            for (path, start) in runtime {
                declare_fixed_runtime(path, &location(*start), &mut dependencies.externals);
            }
            for call in native {
                self.declare_native_call(call, intrinsics, location(call.start), dependencies)?;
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
                    let (path, start) = runtime.next().ok_or(mismatch)?;
                    declare_fixed_runtime(path, &location(*start), &mut dependencies.externals);
                }
                ExternalUseOrder::Native => {
                    let call = native.next().ok_or(mismatch)?;
                    self.declare_native_call(call, intrinsics, location(call.start), dependencies)?;
                }
                ExternalUseOrder::Collection => {
                    let call = list.next().ok_or(mismatch)?;
                    declare_collection_call(
                        self,
                        call,
                        intrinsics,
                        &location(call.start),
                        &mut dependencies.externals,
                    )?;
                }
                ExternalUseOrder::OwnedClone => {
                    let clone = clones.next().ok_or(mismatch)?;
                    retain(FrameNativeUse::OwnedClone(clone), clone.start, dependencies)?;
                }
            }
        }
        if runtime.len() != 0 || native.len() != 0 || list.len() != 0 || clones.len() != 0 {
            return Err(mismatch.into());
        }
        Ok(())
    }

    /// Close the call's checked ABI before declaring the effects of preparing each operand.
    fn declare_native_call(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if crate::frame_source_operands::constructor_kind(&call.target.kind) {
            return crate::frame_source_operands::declare_constructor_operands(
                self,
                call,
                intrinsics,
                &span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            );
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
        let Some(declaration) = self.metadata_call(call, intrinsics, span)? else {
            return Ok(());
        };
        crate::frame_native_operands::declare_native_operands(
            self,
            &call.operands,
            &declaration.parameters,
            intrinsics,
            &declaration.span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )?;
        dependencies.externals.push(declaration);
        Ok(())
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
        } else if frame.declaring_receiver_type().is_some()
            || crate::callable_calls::retained_trait_slot(self.module, &call.target)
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
        externals: &mut Vec<ExternalFunction>,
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
            FrameNativeUse::Clone(call) => crate::frame_clone_uses::declare_clone(self, call, intrinsics),
            FrameNativeUse::Format(format) => crate::frame_format_uses::declare_format_use(self, format, intrinsics),
            FrameNativeUse::OwnedClone(clone) => {
                crate::frame_clone_uses::declare_owned_clone(self, clone, intrinsics, span, externals)
            }
            FrameNativeUse::StaticMethod(call) => {
                crate::frame_static_methods::declare_static_method(self, call, intrinsics)
            }
        }
    }
}

/// Retain fixed runtime contracts at their original ordinal and source location.
fn declare_fixed_runtime(path: &str, span: &SourceSpan, externals: &mut Vec<ExternalFunction>) {
    let calls = FrameRuntimeCall::for_checked_call(path);
    externals.extend(calls.iter().map(|call| call.declare(span)));
    externals.extend(ScalarFormatter::for_path(path).map(|formatter| formatter.declare(span)));
    externals.extend(CheckedTextHelper::for_path(path).map(|helper| helper.declare(span)));
    externals.extend(TextJoinInput::for_path(path).map(|join| join.declare(span)));
}
