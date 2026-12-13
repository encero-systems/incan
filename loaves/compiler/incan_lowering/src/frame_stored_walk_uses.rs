//! Declare the codec calls synthesized by a checked model walk.

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib::stored_value as slots;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{Body, CallableParam, nominal_carrier_key};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind, generic};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use super::{FrameDependencies, FrameSelection, native_source_type};
use crate::frame_call_types::close_arguments;
use crate::frame_method_arguments::CheckedCallableRequest;
use crate::method_calls::selected_method_body;
use crate::plan_indices::table_position;
use crate::stored_dispatch::{copies_metadata, select_stored_callback};
use crate::stored_members::{declare_shape_accessor, primitive_reflection_identity, selects_generated_member};

impl FrameSelection<'_> {
    /// Select generated model callbacks from the same shape declaration and codec adoption as the filled walk.
    pub(super) fn declare_stored_model_walk(
        &self,
        call: &NativeCallFacts,
        owner: &PlanType,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<bool, String> {
        let member = magic_methods::as_str(MagicMethodId::Walk);
        let PlanType::Model(index, _) = owner else {
            return Ok(false);
        };
        let model = &self.program.nominals[table_position(*index)];
        if model.canonical.kind == SemanticSourceTargetKind::Newtype
            || call.target.declaration_name != member
            || !primitive_reflection_identity(&call.target)
        {
            return Ok(false);
        }
        let trait_arguments = call
            .trait_arguments
            .as_ref()
            .map(|arguments| close_arguments(self, arguments))
            .transpose()?;
        if !selects_generated_member(self.module, owner, &call.target, member, trait_arguments.as_deref())? {
            return Ok(false);
        }
        let (error, codec) = self.stored_walker(call, intrinsics)?;
        let base = nominal_carrier_key(&model.canonical).ok_or("stored model walk has no checked nominal key")?;
        let receiver = if model.native_type_arguments.is_empty() {
            IncanType::Named(base)
        } else {
            generic(base, model.native_type_arguments.clone())
        };
        let shape = declare_shape_accessor(self, &receiver)?;
        let CalleeKind::ShapeMetadata(_, shape_index, metadata) = &shape else {
            return Err("stored model walk lost its checked shape".into());
        };

        self.declare_stored_callback(&codec, &error, slots::BEGIN_MODEL, &[], intrinsics, span, dependencies)?;
        if !metadata.root.fields.is_empty() {
            let layout = &self.program.nominals[table_position(*shape_index)];
            let slot = layout
                .fields
                .iter()
                .position(|name| name == "fields")
                .ok_or("stored model shape has no field metadata table")?;
            let fields = native_source_type(
                &self.program.constructors,
                &self.program.nominals,
                &self.program.enums,
                self.unions,
                &layout.field_types[slot],
                intrinsics,
                self.file,
            )?;
            dependencies
                .externals
                .push(crate::stored_walking::frozen_item_declaration(&fields, span)?);
            for field in &metadata.root.fields {
                let position = table_position(field.position);
                let declared = model
                    .field_types
                    .get(position)
                    .ok_or("stored model field is outside the checked layout")?;
                let argument = self.declare_stored_callback(
                    &codec,
                    &error,
                    slots::FIELD,
                    std::slice::from_ref(declared),
                    intrinsics,
                    span,
                    dependencies,
                )?;
                if let Some(PlanType::SliceRef(expected)) = argument {
                    let actual = crate::layout_types::stored_field_type(
                        &self.program.constructors,
                        &self.program.nominals,
                        &self.program.enums,
                        self.unions,
                        model,
                        position,
                        intrinsics,
                    )?;
                    declare_callback_slice(&actual, &expected, span, dependencies)?;
                }
            }
        }
        self.declare_stored_callback(&codec, &error, slots::END_MODEL, &[], intrinsics, span, dependencies)?;
        dependencies.calls.push(Callee {
            kind: shape,
            span: span.clone(),
        });
        Ok(true)
    }

    /// Declare slice access and codec callbacks selected by a whole checked list or optional value.
    #[allow(clippy::too_many_arguments)] // The selected walk uses the caller's exact receiver and dependency inventory.
    pub(super) fn declare_stored_sequence_walk(
        &self,
        call: &NativeCallFacts,
        receiver: usize,
        observed: &PlanType,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<bool, String> {
        let member = magic_methods::as_str(MagicMethodId::Walk);
        if call.target.declaration_name != member
            || !primitive_reflection_identity(&call.target)
            || call.receiver_operand().is_some_and(|operand| {
                !operand.fields.is_empty()
                    || !matches!(
                        operand.access,
                        internal_models_native::namespace_nominal_records::CheckedOperandAccess::Direct
                    )
            })
        {
            return Ok(false);
        }
        let local = self
            .body
            .locals
            .get(receiver)
            .ok_or("stored walk has no checked receiver slot")?;
        let arguments = close_arguments(self, std::slice::from_ref(&local.ty))?;
        let [checked] = arguments.as_slice() else {
            return Err("stored walk has no closed receiver type".into());
        };
        let checked = match checked {
            IncanType::Ref(inner) | IncanType::RefMut(inner) => inner,
            checked => checked,
        };
        if let Some([item]) = checked.collection_arguments(CollectionTypeId::List) {
            let Some((leaf, depth)) = crate::slice_inputs::viewed_list_shape(observed) else {
                return Ok(false);
            };
            let (error, codec) = self.stored_walker(call, intrinsics)?;
            let element = crate::lists::list_element(&leaf, depth);
            if crate::slice_inputs::slice_element(observed).is_none() {
                dependencies
                    .externals
                    .push(crate::operand_borrows::list_slice_declaration(
                        PlanType::ListRef(leaf, depth),
                        std::slice::from_ref(&element),
                        false,
                        span,
                    )?);
            }
            dependencies
                .externals
                .push(crate::slice_inputs::slice_length_declaration(&element, span));
            self.declare_stored_callback(
                &codec,
                &error,
                slots::BEGIN_SEQUENCE,
                &[],
                intrinsics,
                span,
                dependencies,
            )?;
            dependencies
                .externals
                .push(crate::slice_inputs::slice_element_declaration(&element, span)?);
            let argument = self.declare_stored_callback(
                &codec,
                &error,
                slots::ELEMENT,
                std::slice::from_ref(item),
                intrinsics,
                span,
                dependencies,
            )?;
            if let Some(PlanType::SliceRef(expected)) = argument {
                declare_callback_slice(&element, &expected, span, dependencies)?;
            }
            self.declare_stored_callback(&codec, &error, slots::END_SEQUENCE, &[], intrinsics, span, dependencies)?;
            return Ok(true);
        }
        if let Some([item]) = checked.collection_arguments(CollectionTypeId::Option) {
            let (error, codec) = self.stored_walker(call, intrinsics)?;
            self.declare_stored_callback(&codec, &error, slots::NONE, &[], intrinsics, span, dependencies)?;
            let argument = self.declare_stored_callback(
                &codec,
                &error,
                slots::SOME,
                std::slice::from_ref(item),
                intrinsics,
                span,
                dependencies,
            )?;
            if let Some(PlanType::SliceRef(expected)) = argument {
                let actual = native_source_type(
                    &self.program.constructors,
                    &self.program.nominals,
                    &self.program.enums,
                    self.unions,
                    item,
                    intrinsics,
                    self.file,
                )?;
                declare_callback_slice(&actual, &expected, span, dependencies)?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Close the walker and its error type from the exact arguments retained at the checked call.
    fn stored_walker(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
    ) -> Result<(IncanType, PlanType), String> {
        let mut arguments = close_arguments(self, &call.arguments)?.into_iter();
        let (Some(error), Some(codec), None) = (arguments.next(), arguments.next(), arguments.next()) else {
            return Err("stored walk has no checked error and codec type arguments".into());
        };
        let codec = native_source_type(
            &self.program.constructors,
            &self.program.nominals,
            &self.program.enums,
            self.unions,
            &codec,
            intrinsics,
            self.file,
        )?;
        let codec = crate::method_calls::nominal_owner(self.module, &codec)
            .ok_or("stored walk has no checked codec receiver")?;
        Ok((error, codec))
    }

    /// Settle the codec's template and lend the ABI of the synthesized value operand when the callback has one.
    #[allow(clippy::too_many_arguments)] // The selected callback writes to the original frame's declaration inventory.
    fn declare_stored_callback(
        &self,
        codec: &PlanType,
        error: &IncanType,
        member: &str,
        arguments: &[IncanType],
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<Option<PlanType>, String> {
        let selected = select_stored_callback(self.module, codec, slots::WALKER, error, member)?;
        if let Some(position) = selected_method_body(self.module, self.program, &selected, codec, intrinsics)? {
            let body = &self.module.bodies[position];
            if body.type_parameters.len() != arguments.len() {
                return Err(format!("stored callback `{member}` has a different checked type arity"));
            }
            if !arguments.is_empty() || crate::traits::is_lazy_method_body(self.module, body) {
                dependencies.required_callables.push(CheckedCallableRequest {
                    position,
                    arguments: arguments.to_vec(),
                    owned_callable_slots: Vec::new(),
                    callable_defaults: Vec::new(),
                });
            }
            if copies_metadata(member) {
                let metadata = body
                    .params
                    .get(1)
                    .ok_or("stored callback has no checked metadata input")?;
                let native = self.declare_callback_input(body, metadata, arguments, intrinsics)?;
                declare_metadata_copy(&native, span, dependencies);
            }
            if matches!(member, slots::FIELD | slots::ELEMENT | slots::SOME) {
                let value = body.params.last().ok_or("stored callback has no checked value input")?;
                return self
                    .declare_callback_input(body, value, arguments, intrinsics)
                    .map(Some);
            }
        } else if let Some(declaration) =
            self.compiled_call(&selected.identity, Some(codec), intrinsics, span.clone())?
        {
            if copies_metadata(member) {
                let metadata = declaration
                    .parameters
                    .get(1)
                    .ok_or("stored callback has no checked metadata input")?;
                declare_metadata_copy(metadata, span, dependencies);
            }
            dependencies.externals.push(declaration);
        } else {
            return Err(format!("stored callback `{member}` has no checked native declaration"));
        }
        Ok(None)
    }

    /// Resolve a checked callback parameter without instantiating the executable body.
    fn declare_callback_input(
        &self,
        body: &Body,
        parameter: &CallableParam,
        arguments: &[IncanType],
        intrinsics: &[EnumDeclaration],
    ) -> Result<PlanType, String> {
        if arguments.is_empty() {
            return crate::call_arguments::declare_call_parameter_type(
                self.program,
                body.into(),
                parameter,
                self.unions,
                intrinsics,
                self.file,
            );
        }
        let result = crate::type_parameters::substitute(&body.return_type, &body.type_parameters, arguments)?;
        crate::call_arguments::declare_instantiated_parameter_type(
            self.program,
            body,
            parameter,
            arguments,
            &result,
            self.unions,
            intrinsics,
            self.file,
        )
    }
}

/// Declare the same model copy used when a codec accepts immutable metadata by value.
fn declare_metadata_copy(native: &PlanType, span: &SourceSpan, dependencies: &mut FrameDependencies<'_>) {
    if let PlanType::Model(owner, name) = native {
        dependencies.calls.push(Callee {
            kind: CalleeKind::CloneModel(*owner, name.clone()),
            span: span.clone(),
        });
    }
}

/// Declare the same shared view obtained when the stored callback lends a vector as its selected slice ABI.
fn declare_callback_slice(
    actual: &PlanType,
    expected: &[PlanType],
    span: &SourceSpan,
    dependencies: &mut FrameDependencies<'_>,
) -> Result<(), String> {
    if let Some(element) = crate::slice_inputs::slice_element(actual) {
        if expected != [element] {
            return Err("stored codec slice element type mismatch".into());
        }
        return Ok(());
    }
    let (leaf, depth) = crate::lists::require_list_shape(actual, "stored codec value does not lend a list")?;
    let element = crate::lists::list_element(&leaf, depth);
    if expected != [element] {
        return Err("stored codec slice element type mismatch".into());
    }
    dependencies
        .externals
        .push(crate::operand_borrows::list_slice_declaration(
            PlanType::ListRef(leaf, depth),
            expected,
            false,
            span,
        )?);
    Ok(())
}
