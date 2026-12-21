//! Declare native callables from the selected stored walk or reconstruction.

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib::stored_value as slots;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, PlanType, SourceSpan};
use incan_semantics_core::body_ir::NominalDeclaration;
use incan_semantics_core::{CanonicalSymbolId, IncanType};
use internal_models_native::namespace_nominal_records::{NativeCallFacts, is_stored_reconstruction};

use super::{FrameDependencies, FrameSelection, native_source_type};
use crate::frame_call_types::close_arguments;
use crate::frame_method_arguments::CheckedCallableRequest;
use crate::frame_runtime::FrameRuntimeCall;
use crate::owner_implementations::owner_implementation;
use crate::plan_indices::table_position;
use crate::stored_dispatch::{StoredCallbackTarget, StoredInput, select_stored_callback};
use crate::stored_members::{
    declare_shape_accessor, is_shape_slot, is_stored_walk, metadata_slot, nominal_stored_type,
    selects_generated_member, union_members,
};
use crate::stored_model::{RestoreCompletion, RestoreField, StoredCallback, StoredEnumeration, StoredModel};
use crate::stored_operation::{StoredOperation, invalid_value, malformed_value, metadata_comparison, union_member};
use crate::stored_sequence::{StoredOptional, StoredSequenceKind};
use crate::type_parameters::indexed_associated_type_arguments;

impl FrameSelection<'_> {
    /// Declare the generated shape accessor or the compiled implementation selected by the closed Walk receiver.
    pub(super) fn declare_stored_shape(
        &self,
        target: &CanonicalSymbolId,
        receiver: &IncanType,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<bool, String> {
        if !is_shape_slot(target) {
            return Ok(false);
        }
        let receiver = close_arguments(self, std::slice::from_ref(receiver))?
            .pop()
            .ok_or("stored shape lost its checked owner")?;
        let owner = self.stored_type(&receiver, intrinsics)?;
        if selects_generated_member(self.module, &owner, target, &target.declaration_name, None)? {
            dependencies.calls.push(Callee {
                kind: declare_shape_accessor(self, &receiver)?,
                span,
            });
            return Ok(true);
        }
        let selected = if crate::callable_calls::retained_trait_slot(self.module, target) {
            owner_implementation(self.module, Some(target), None, None, &owner)?.identity
        } else {
            target.clone()
        };
        if self.program.body_indices.unique(&selected).is_some() {
            return Ok(false);
        }
        if let Some(declaration) = self.compiled_call(&selected, None, intrinsics, span)? {
            dependencies.externals.push(declaration);
            return Ok(true);
        }
        Ok(false)
    }

    /// Select the same generated walk and stored layout used when the body opens.
    pub(super) fn declare_stored_walk(
        &self,
        call: &NativeCallFacts,
        receiver: usize,
        observed: &PlanType,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<bool, String> {
        let member = magic_methods::as_str(MagicMethodId::Walk);
        if !is_stored_walk(&call.target) {
            return Ok(false);
        }
        let native = crate::explicit_arguments::reference_contract(observed)
            .ok()
            .filter(|_| !matches!(observed, PlanType::SliceRef(_)))
            .map_or_else(|| observed.clone(), |(referent, _)| referent);
        let owner = crate::method_calls::nominal_owner(self.module, &native)
            .as_ref()
            .unwrap_or(&native)
            .clone();
        let trait_arguments = call
            .trait_arguments
            .as_ref()
            .map(|arguments| close_arguments(self, arguments))
            .transpose()?;
        if !selects_generated_member(self.module, &owner, &call.target, member, trait_arguments.as_deref())? {
            return Ok(false);
        }
        let checked = if let Some(ty) = nominal_stored_type(self.module, self.program, &owner)? {
            ty
        } else {
            if call.receiver_operand().is_some_and(|operand| {
                !operand.fields.is_empty()
                    || !matches!(
                        operand.access,
                        internal_models_native::namespace_nominal_records::CheckedOperandAccess::Direct
                    )
            }) {
                return Ok(false);
            }
            let local = self
                .body
                .locals
                .get(receiver)
                .ok_or("stored walk has no checked receiver slot")?;
            let ty = match &local.ty {
                IncanType::Ref(inner) | IncanType::RefMut(inner) => inner,
                ty => ty,
            };
            close_arguments(self, std::slice::from_ref(ty))?
                .pop()
                .ok_or("stored walk has no closed receiver type")?
        };
        let codec = self.stored_walker(call, intrinsics)?;
        let mut declaration = StoredDeclaration {
            selection: self,
            codec,
            intrinsics,
            span,
            dependencies,
        };
        declaration.operation(&checked, &native, None)?;
        Ok(true)
    }

    /// Declare the associated reconstruction selected by the exact type token and checked source.
    pub(super) fn declare_stored_reconstruction(
        &self,
        call: &NativeCallFacts,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<bool, String> {
        if !is_stored_reconstruction(&call.target) {
            return Ok(false);
        }
        let arguments = call
            .stored_reconstruction_arguments()
            .ok_or("stored reconstruction lost its checked owner, error or source argument")?;
        let closed = close_arguments(self, arguments)?;
        let [receiver, error, codec] = closed.as_slice() else {
            return Err("stored reconstruction lost its checked owner, error or source argument".into());
        };
        let owner = self.stored_type(receiver, intrinsics)?;
        let trait_arguments = call
            .trait_arguments
            .as_ref()
            .map(|arguments| close_arguments(self, arguments))
            .transpose()?;
        if !selects_generated_member(
            self.module,
            &owner,
            &call.target,
            &call.target.declaration_name,
            trait_arguments.as_deref(),
        )? {
            return self.declare_written_reconstruction(
                call,
                receiver,
                (&owner, trait_arguments.as_deref()),
                &closed[1..],
                intrinsics,
                span,
                dependencies,
            );
        }
        let codec = StoredCodec {
            owner: self.stored_codec_owner(codec, intrinsics)?,
            error: error.clone(),
            protocol: slots::SOURCE,
        };
        let mut declaration = StoredDeclaration {
            selection: self,
            codec,
            intrinsics,
            span,
            dependencies,
        };
        declaration.operation(receiver, &owner, Some(native_owner))?;
        Ok(true)
    }

    /// Admit the authored reconstructor's selected generic frame and the effects of lending its source.
    #[allow(clippy::too_many_arguments)] // The selected owner and codec share the enclosing frame's effect inventory.
    fn declare_written_reconstruction(
        &self,
        call: &NativeCallFacts,
        receiver: &IncanType,
        (owner, trait_arguments): (&PlanType, Option<&[IncanType]>),
        method_arguments: &[IncanType],
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<bool, String> {
        let (identity, body) = crate::callable_calls::associated_method_body(
            self.module,
            self.program,
            Some(&call.target),
            trait_arguments,
            owner,
        )?;
        let Some(position) = body.or_else(|| self.program.body_indices.unique(&identity)) else {
            return Ok(false);
        };
        let body = &self.module.bodies[position];
        let arguments =
            indexed_associated_type_arguments(&self.program.constructors, Some(receiver), method_arguments)?;
        crate::frame_generic_arguments::declare_bound_operands(
            self,
            body,
            call.ordinary_operands(),
            &arguments,
            intrinsics,
            span,
            &mut dependencies.externals,
            &mut dependencies.calls,
            |input, expected, parameter| {
                dependencies.stored_items.retain_bound_parameter(
                    call.start,
                    input,
                    &expected,
                    parameter.input_access,
                    span,
                )
            },
        )?;
        if !self.program.constructors.open_callees.contains_key(&identity) {
            dependencies.required_callables.push(CheckedCallableRequest {
                position,
                arguments,
                owned_callable_slots: Vec::new(),
                callable_defaults: Vec::new(),
                invocation_issued: false,
            });
        }
        Ok(true)
    }

    /// Close the walker and its error type from the exact arguments retained at the checked call.
    fn stored_walker(&self, call: &NativeCallFacts, intrinsics: &[EnumDeclaration]) -> Result<StoredCodec, String> {
        let mut arguments = close_arguments(self, &call.arguments)?.into_iter();
        let (Some(error), Some(codec), None) = (arguments.next(), arguments.next(), arguments.next()) else {
            return Err("stored walk has no checked error and codec type arguments".into());
        };
        Ok(StoredCodec {
            owner: self.stored_codec_owner(&codec, intrinsics)?,
            error,
            protocol: slots::WALKER,
        })
    }

    /// Recover the native layout without opening the checked body that uses it.
    fn stored_type(&self, ty: &IncanType, intrinsics: &[EnumDeclaration]) -> Result<PlanType, String> {
        native_source_type(
            &self.program.constructors,
            &self.program.nominals,
            &self.program.enums,
            self.unions,
            ty,
            intrinsics,
            self.file,
        )
    }

    /// Close the concrete codec against the same nominal owner that emission resolves from its place.
    fn stored_codec_owner(&self, ty: &IncanType, intrinsics: &[EnumDeclaration]) -> Result<PlanType, String> {
        crate::method_calls::nominal_owner(self.module, &self.stored_type(ty, intrinsics)?)
            .ok_or("stored operation has no checked codec receiver".into())
    }

    /// Declare the exact local specialization or compiled linked target and retain its checked ordinary parameters.
    fn declare_stored_callback(
        &self,
        codec: &StoredCodec,
        callback: &StoredCallback<'_>,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<Vec<PlanType>, String> {
        let member = callback.member;
        let arguments = callback.arguments;
        let selected = select_stored_callback(
            self.module,
            self.program,
            intrinsics,
            &codec.owner,
            codec.protocol,
            &codec.error,
            member,
            arguments,
        )?;
        let identity = match selected {
            StoredCallbackTarget::Checked(position) => {
                let body = &self.module.bodies[position];
                if !arguments.is_empty() || crate::traits::is_lazy_method_body(self.module, body) {
                    dependencies.required_callables.push(CheckedCallableRequest {
                        position,
                        arguments: arguments.to_vec(),
                        owned_callable_slots: Vec::new(),
                        callable_defaults: Vec::new(),
                        invocation_issued: false,
                    });
                }
                if arguments.is_empty() {
                    return body
                        .params
                        .iter()
                        .skip(1)
                        .map(|parameter| {
                            crate::call_arguments::declare_call_parameter_type(
                                self.program,
                                body.into(),
                                parameter,
                                self.unions,
                                intrinsics,
                                self.file,
                            )
                        })
                        .collect();
                }
                let result = crate::type_parameters::substitute(&body.return_type, &body.type_parameters, arguments)?;
                return body
                    .params
                    .iter()
                    .skip(1)
                    .map(|parameter| {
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
                        .map(|(storage, _)| storage)
                    })
                    .collect();
            }
            StoredCallbackTarget::Linked(identity) => identity,
        };
        let declaration = self
            .compiled_call(&identity, Some(&codec.owner), intrinsics, span.clone())?
            .ok_or_else(|| format!("stored callback `{member}` has no checked native declaration"))?;
        let parameters = declaration.parameters.iter().skip(1).cloned().collect();
        dependencies.externals.push(declaration);
        Ok(parameters)
    }
}

/// The exact checked codec adoption used when selecting a generated slot.
struct StoredCodec {
    owner: PlanType,
    error: IncanType,
    protocol: &'static str,
}

/// Publish the callables and native operand conversions selected from one stored layout.
struct StoredDeclaration<'a, 'body, 'scope, 'deps> {
    selection: &'a FrameSelection<'body>,
    codec: StoredCodec,
    intrinsics: &'a [EnumDeclaration],
    span: &'a SourceSpan,
    dependencies: &'scope mut FrameDependencies<'deps>,
}

impl StoredDeclaration<'_, '_, '_, '_> {
    /// Declare each supported body shape from the shared classification, before consuming any source statements.
    fn operation(&mut self, ty: &IncanType, owner: &PlanType, restore: Option<&str>) -> Result<(), String> {
        let program = self.selection.program;
        match StoredOperation::select(program, ty, owner) {
            StoredOperation::Newtype(index) => {
                let nomination = &program.nominals[table_position(index)];
                let inner = nomination
                    .field_types
                    .first()
                    .ok_or("stored newtype has no underlying type")?;
                let resolved = self.selection.stored_type(inner, self.intrinsics)?;
                self.operation(inner, &resolved, restore)?;
                if restore.is_some()
                    && nomination
                        .newtype_predicates
                        .as_ref()
                        .is_some_and(|items| !items.is_empty())
                {
                    self.dependencies
                        .externals
                        .push(FrameRuntimeCall::CloneTextSlice.declare(self.span));
                    self.dependencies
                        .externals
                        .push(FrameRuntimeCall::ValidationError { coded: false }.declare(self.span));
                    self.callback(&invalid_value())?;
                }
            }
            StoredOperation::Model(index) => {
                self.model(
                    ty,
                    &program.nominals[table_position(index)],
                    restore.map(|native| (owner, native)),
                )?;
            }
            StoredOperation::Union(index) => self.union(ty, index, restore)?,
            StoredOperation::Enumeration(index) => self.enumeration(ty, index, restore.is_some())?,
            StoredOperation::Optional => self.optional(ty)?,
            StoredOperation::Tuple if let IncanType::Tuple(items) = ty => {
                self.tuple(items, restore.is_none().then_some(owner))?;
            }
            StoredOperation::List => self.list(ty, owner, restore.is_some())?,
            StoredOperation::Hashed => self.hashed(ty, owner, restore.is_some())?,
            StoredOperation::Frozen if restore.is_none() => self.frozen(ty, owner)?,
            StoredOperation::Tuple | StoredOperation::Frozen => {
                return Err(format!("invalid stored operation for {ty}"));
            }
            StoredOperation::Scalar => self.scalar(ty, owner)?,
        }
        Ok(())
    }

    /// Select the standard slice walk or the source's typed vector builder from the exact list ABI.
    fn list(&mut self, ty: &IncanType, owner: &PlanType, restore: bool) -> Result<(), String> {
        let arguments = ty
            .collection_arguments(CollectionTypeId::List)
            .ok_or("stored list has no checked element type")?;
        let (leaf, depth) =
            crate::slice_inputs::require_viewed_list_shape(owner, "stored list has no native element type")?;
        let kind = StoredSequenceKind::List;
        let element = crate::lists::list_element(&leaf, depth);
        if restore {
            self.callback(&kind.begin())?;
            self.dependencies
                .externals
                .push(crate::stored_collection_abi::restore_list_start(
                    &leaf, depth, self.span,
                ));
            self.callback(&kind.entry(arguments)?)?;
            self.dependencies
                .externals
                .push(crate::list_values::append_list_declaration(&leaf, depth, self.span));
            self.callback(&kind.end())?;
        } else {
            self.sliced_sequence(kind, arguments, owner, element)?;
        }
        Ok(())
    }

    /// Admit the collection constructor and insertion ABI or the exact borrowed iterator and codec slots.
    fn hashed(&mut self, ty: &IncanType, owner: &PlanType, restore: bool) -> Result<(), String> {
        let IncanType::Generic { base, args } = ty else {
            return Err("stored hashed collection has no checked arguments".into());
        };
        let id = incan_lang::lang::types::collections::from_str(base)
            .ok_or("stored hashed collection lost its checked kind")?;
        let kind = StoredSequenceKind::collection(id)?;
        self.callback(&kind.begin())?;
        if restore {
            self.dependencies
                .externals
                .push(crate::collections::empty_collection_declaration(owner, self.span)?);
            self.callback(&kind.entry(args)?)?;
            self.dependencies
                .externals
                .push(crate::collections::collection_insert_declaration(owner, self.span)?);
        } else {
            use crate::stored_collection_abi::StoredHashWalk;
            let (item, option) = StoredHashWalk::item(kind, args)?;
            let option = self.selection.stored_type(&option, self.intrinsics)?;
            let iterator = StoredHashWalk::select(owner, option, self.span)?;
            self.dependencies
                .externals
                .extend([iterator.length, iterator.start, iterator.next]);
            let item = self.selection.stored_type(&item, self.intrinsics)?;
            self.collection_entry(kind, &kind.entry(args)?, &item)?;
        }
        self.callback(&kind.end())?;
        Ok(())
    }

    /// Admit the frozen container's real baked slice ABI and its typed codec entry.
    fn frozen(&mut self, ty: &IncanType, owner: &PlanType) -> Result<(), String> {
        let frozen = crate::stored_collection_abi::FrozenStoredWalk::select(ty, owner, self.span)?;
        let element = frozen.element;
        let slice = frozen.view.return_type.clone();
        self.dependencies.externals.push(frozen.view);
        self.sliced_sequence(frozen.kind, frozen.arguments, &slice, element)
    }

    /// Admit the selected member discriminator and recurse only over the checked union members.
    fn union(&mut self, ty: &IncanType, owner: i64, restore: Option<&str>) -> Result<(), String> {
        self.callback(&union_member())?;
        if restore.is_some() {
            self.dependencies
                .externals
                .push(metadata_comparison(PlanType::FrozenStr, self.span));
            self.malformed(&malformed_value())?;
        }
        for member in union_members(
            self.selection.module,
            self.selection.program,
            self.selection.unions,
            self.intrinsics,
            ty,
            owner,
        )? {
            self.operation(member.declared, &member.native, restore)?;
        }
        Ok(())
    }

    /// Declare the enum's exact alternative metadata and the payload callbacks for each reachable arm.
    fn enumeration(&mut self, ty: &IncanType, owner: i64, restore: bool) -> Result<(), String> {
        let accessor = declare_shape_accessor(self.selection, ty)?;
        let CalleeKind::ShapeMetadata(_, shape_index, metadata) = &accessor else {
            return Err("stored enum lost its checked shape".into());
        };
        let program = self.selection.program;
        let layout = &program.nominals[table_position(*shape_index)];
        let carrier = PlanType::Model(*shape_index, layout.name.clone());
        let variants = self.metadata_item(&carrier, "variants")?;
        let enumeration = StoredEnumeration::new(metadata.clone(), ty, &program.enums, owner);
        self.callback(&enumeration.begin)?;
        let mut declared_fields = false;
        for variant in enumeration.variants() {
            let variant = variant?;
            if restore {
                self.dependencies
                    .externals
                    .push(metadata_comparison(PlanType::FrozenBytes, self.span));
            }
            for field in variant.fields() {
                if !declared_fields {
                    self.metadata_item(&variants, "fields")?;
                    declared_fields = true;
                }
                if restore {
                    self.callback(&field.callback)?;
                    self.field_restoration(&field.restoration(None))?;
                } else {
                    let native = self.selection.stored_type(field.declared, self.intrinsics)?;
                    self.callback_operands(&field.callback, &[None, Some(&native)])?;
                }
            }
            self.callback(&enumeration.end)?;
            if restore {
                self.completion(&RestoreCompletion::new())?;
            }
        }
        if restore {
            self.malformed(&malformed_value())?;
        }
        self.dependencies.calls.push(Callee {
            kind: accessor,
            span: self.span.clone(),
        });
        Ok(())
    }

    /// Record the frozen index used by both the metadata ABI and the actual field or variant access.
    fn metadata_item(&mut self, model: &PlanType, name: &str) -> Result<PlanType, String> {
        let (_, ty) = metadata_slot(&self.selection.program.nominals, model, name)?;
        let table = self.selection.stored_type(ty, self.intrinsics)?;
        let item = crate::stored_walking::frozen_item_declaration(&table, self.span)?;
        let element = item.return_type.clone();
        self.dependencies.externals.push(item);
        Ok(element)
    }

    /// Record the possible rejection callbacks of a selected field's absence policy.
    fn field_restoration(&mut self, read: &RestoreField<'_>) -> Result<(), String> {
        self.callback(&read.collect)?;
        if let Some(fallback) = &read.fallback {
            self.callback(&fallback.callback)?;
        }
        if let Some(missing) = &read.missing {
            self.callback(missing)?;
        }
        Ok(())
    }

    /// Declare the exact completion and structural failure branches shared by restored layouts.
    fn completion(&mut self, completion: &RestoreCompletion<'_>) -> Result<(), String> {
        self.callback(&completion.collected)?;
        self.malformed(&completion.malformed)
    }

    /// Declare only the optional branches the selected direction emits.
    fn optional(&mut self, ty: &IncanType) -> Result<(), String> {
        let optional = StoredOptional::select(ty)?;
        if self.codec.protocol == slots::WALKER {
            self.callback(&optional.missing)?;
            let native = self
                .selection
                .stored_type(&optional.present.arguments[0], self.intrinsics)?;
            self.callback_operands(&optional.present, &[Some(&native)])?;
        } else {
            self.callback(&optional.present)?;
        }
        Ok(())
    }

    /// Record every independently typed tuple entry and the source's short-input failure branch.
    fn tuple(&mut self, items: &[IncanType], observed: Option<&PlanType>) -> Result<(), String> {
        let kind = StoredSequenceKind::Tuple;
        self.callback(&kind.begin())?;
        if let Some(native) = observed {
            let PlanType::Tuple(elements) = native else {
                return Err("stored tuple walk lost its native layout".into());
            };
            for (item, element) in items.iter().zip(elements) {
                self.callback_operands(
                    &StoredSequenceKind::tuple_element(item),
                    &[Some(&incan_mir_plan_native::tuple_element_type(element))],
                )?;
            }
        } else {
            for item in items {
                self.callback(&StoredSequenceKind::tuple_element(item))?;
            }
            if !items.is_empty() {
                self.malformed(&malformed_value())?;
            }
        }
        self.callback(&kind.end())?;
        Ok(())
    }

    /// Declare the native view and typed entry observed when walking a live list or a baked slice.
    fn sliced_sequence(
        &mut self,
        kind: StoredSequenceKind,
        arguments: &[IncanType],
        observed: &PlanType,
        element: PlanType,
    ) -> Result<(), String> {
        declare_callback_slice(observed, std::slice::from_ref(&element), self.span, self.dependencies)?;
        self.dependencies
            .externals
            .push(crate::slice_inputs::slice_length_declaration(&element, self.span));
        self.callback(&kind.begin())?;
        self.dependencies
            .externals
            .push(crate::slice_inputs::slice_element_declaration(&element, self.span)?);
        self.collection_entry(kind, &kind.entry(arguments)?, &element)?;
        self.callback(&kind.end())?;
        Ok(())
    }

    /// Declare the selected element or the separate native loans of a dictionary key and value.
    fn collection_entry(
        &mut self,
        kind: StoredSequenceKind,
        callback: &StoredCallback<'_>,
        element: &PlanType,
    ) -> Result<(), String> {
        if kind == StoredSequenceKind::Dict {
            let PlanType::Tuple(fields) = element else {
                return Err("stored dictionary iterator entry lost its checked pair".into());
            };
            let [key, value] = fields.as_slice() else {
                return Err("stored dictionary iterator entry has invalid arity".into());
            };
            self.callback_operands(
                callback,
                &[
                    Some(&incan_mir_plan_native::tuple_element_type(key)),
                    Some(&incan_mir_plan_native::tuple_element_type(value)),
                ],
            )
        } else {
            self.callback_operands(callback, &[Some(element)])
        }
    }

    /// Declare the callback and string materialization shared by structural failure branches.
    fn malformed(&mut self, callback: &StoredCallback<'_>) -> Result<(), String> {
        self.dependencies
            .externals
            .push(FrameRuntimeCall::CloneTextSlice.declare(self.span));
        self.callback(callback)?;
        Ok(())
    }

    /// Admit the scalar callback and the numeric round-trip failure route when it narrows a value.
    fn scalar(&mut self, ty: &IncanType, native: &PlanType) -> Result<(), String> {
        let scalar = crate::stored_scalar::StoredScalar::select(ty, native)?;
        let restore = self.codec.protocol == slots::SOURCE;
        if scalar.decimal.is_some() {
            self.dependencies
                .externals
                .extend(crate::stored_decimals::stored_decimal_declarations(restore, self.span));
        }
        if restore || native == &PlanType::Unit || scalar.decimal.is_some() {
            self.callback(&scalar.callback)?;
        } else {
            self.callback_operands(&scalar.callback, &[Some(&scalar.native)])?;
        }
        if restore && let Some(range) = &scalar.range_error {
            self.callback(range)?;
        }
        Ok(())
    }

    /// Declare both directions from the same metadata and physical slots used by generated lowering.
    fn model(
        &mut self,
        receiver: &IncanType,
        nomination: &NominalDeclaration,
        restore: Option<(&PlanType, &str)>,
    ) -> Result<(), String> {
        let accessor = declare_shape_accessor(self.selection, receiver)?;
        let CalleeKind::ShapeMetadata(_, shape_index, metadata) = &accessor else {
            return Err("stored model lost its checked shape".into());
        };
        let model = StoredModel::new(metadata.clone(), nomination);
        self.callback(&model.begin)?;
        if !metadata.root.fields.is_empty() {
            let layout = &self.selection.program.nominals[table_position(*shape_index)];
            self.metadata_item(&PlanType::Model(*shape_index, layout.name.clone()), "fields")?;
        }
        for field in model.fields() {
            let field = field?;
            let slot = table_position(field.position);
            if let Some((_, native_owner)) = restore {
                self.callback(&field.callback)?;
                let read = field.restoration(Some(nomination));
                self.field_restoration(&read)?;
                if let Some(default) = read.fallback {
                    self.selection.declare_default_computation(
                        (default.frame, &[]),
                        default.position,
                        self.intrinsics,
                        self.span,
                        native_owner,
                        self.dependencies,
                    )?;
                }
            } else {
                let program = self.selection.program;
                let actual = crate::layout_types::stored_field_type(
                    &program.constructors,
                    &program.nominals,
                    &program.enums,
                    self.selection.unions,
                    nomination,
                    slot,
                    self.intrinsics,
                )?;
                self.callback_operands(&field.callback, &[None, Some(&actual)])?;
            }
        }
        self.callback(&model.end)?;
        if let Some((owner, _)) = restore {
            self.completion(&model.completion())?;
            if let Some((validator, rejection)) = model.validation() {
                self.callback(&rejection)?;
                if let Some(external) =
                    self.selection
                        .compiled_call(validator, Some(owner), self.intrinsics, self.span.clone())?
                {
                    self.dependencies.externals.push(external);
                }
            }
        }
        self.dependencies.calls.push(Callee {
            kind: accessor,
            span: self.span.clone(),
        });
        Ok(())
    }

    /// Record the slot and metadata argument obligations when there is no stored value input.
    fn callback(&mut self, callback: &StoredCallback<'_>) -> Result<(), String> {
        self.callback_operands(callback, &[])
    }

    /// Use the same input adjustment as emission, closing only conversions needed by the selected operands.
    fn callback_operands(
        &mut self,
        callback: &StoredCallback<'_>,
        actuals: &[Option<&PlanType>],
    ) -> Result<(), String> {
        let parameters = self.selection.declare_stored_callback(
            &self.codec,
            callback,
            self.intrinsics,
            self.span,
            self.dependencies,
        )?;
        for (index, expected) in parameters.iter().enumerate() {
            let actual = actuals.get(index).copied().flatten();
            match StoredInput::select(self.codec.protocol, callback.member, index, actual, expected) {
                StoredInput::MetadataCopy(owner, name) => self.dependencies.calls.push(Callee {
                    kind: CalleeKind::CloneModel(owner, name.to_owned()),
                    span: self.span.clone(),
                }),
                StoredInput::WalkerView(view) if let Some(actual) = actual => {
                    self.dependencies.externals.extend(view.slice(actual, self.span)?);
                    self.dependencies.externals.push(view.iteration(expected, self.span));
                }
                StoredInput::Slice if let (Some(actual), PlanType::SliceRef(elements)) = (actual, expected) => {
                    declare_callback_slice(actual, elements, self.span, self.dependencies)?;
                }
                StoredInput::WalkerView(_) | StoredInput::Slice | StoredInput::Direct => {}
            }
        }
        Ok(())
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
