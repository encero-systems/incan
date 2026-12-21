//! Fill a reached reconstruction through the selected source's typed slots.

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib::{self, stored_value as slots};
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{Constant, Operand, Place, PlanType, RvalueKind, SourceSpan, TerminatorKind, assign};
use incan_semantics_core::body_ir::{
    ArgumentElement, BinOp, BodyIrModule, Constant as SourceConstant, NamedCallableTarget, NewtypePredicate,
    NominalDeclaration, Place as SourcePlace, TypedNumericConstant,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin, generic};

use crate::callable_calls::checked_type_arguments;
use crate::calls::instantiated_external_call;
use crate::defaults::evaluate_default;
use crate::frame::{
    Builder, drop_owned, forget_owned, literal, place_type, read_place, temporary, variant_payload_place,
};
use crate::list_methods::call_destination;
use crate::options::{
    assign_carrier, carrier_layout, none_operand, replace_owned_destination, result_layout, variant_condition,
};
use crate::plan_indices::{plan_index, table_position};
use crate::stored_dispatch::{StoredDispatch, native_type};
use crate::stored_members::{
    closed_receiver, emit_shape, frozen_spelling, selected_shape, selects_generated_member, shape_carrier,
    union_members,
};
use crate::stored_model::{
    RestoreCompletion, RestoreField, StoredCallback, StoredEnumeration, StoredField, StoredModel,
};
use crate::stored_operation::{StoredOperation, invalid_value, malformed_value, metadata_comparison, union_member};
use crate::stored_scalar::StoredScalar;
use crate::stored_sequence::{StoredOptional, StoredSequenceKind};
use crate::stored_walking::{argument_place, frozen_item, metadata_field, sequence_kind};

/// Identify the primitive Loaf's checked associated reconstruction slot.
fn is_stored_reconstruction(identity: &CanonicalSymbolId) -> bool {
    identity.kind == SemanticSourceTargetKind::Method
        && identity.declaration_name == magic_methods::as_str(MagicMethodId::Reconstruct)
        && matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
            if library == stdlib::STDLIB_PRIMITIVES_LOAF
                && module_path.as_slice() == stdlib::PRIMITIVE_REFLECTION_MODULE)
}

/// Resolve the closed receiver and preserve written reconstructions before filling a source-owned slot.
pub(super) fn lower_stored_reconstruction(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &NamedCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let member = magic_methods::as_str(MagicMethodId::Reconstruct);
    let Some(identity) = target
        .canonical
        .as_ref()
        .filter(|identity| is_stored_reconstruction(identity))
    else {
        return Ok(false);
    };
    let Some(receiver) = &target.receiver_type else {
        return Ok(false);
    };
    let receiver = closed_receiver(builder, receiver)?;
    let owner = native_type(builder, &receiver)?;
    if !selects_generated_member(module, &owner, identity, member, target.trait_arguments.as_deref())? {
        return Ok(false);
    }
    let [source] = arguments else {
        return Err("stored reconstruction requires one source".into());
    };
    let types = checked_type_arguments(builder, &target.type_args)?;
    let [error, _] = types.as_slice() else {
        return Err("stored reconstruction lacks its checked error and codec type arguments".into());
    };
    let source = argument_place(builder, source, true, span)?;
    let dispatch = StoredDispatch::new(module, builder, source, error.clone(), slots::SOURCE)?;
    let result_ty = generic(
        collections::as_str(CollectionTypeId::Result).to_owned(),
        vec![receiver.clone(), error.clone()],
    );
    let result = native_type(builder, &result_ty)?;
    let (result_owner, _) = result_layout(builder, &result)?;
    let output = call_destination(builder, destination, result, span)?;
    drop_owned(builder, output.local, span);
    let owners = builder.owned.clone();
    let mut restore = Restore {
        dispatch,
        result_owner,
        output,
        done: builder.new_block(span),
        live: &owners,
        span,
    };
    let value = restore.value(builder, &receiver, &owner)?;
    restore.complete(builder, 0, read_place(value, true, span));
    builder.owned.clone_from(&owners);
    builder.select(restore.done);
    builder.owned.push(restore.output.local);
    Ok(true)
}

/// One source, one checked result type and one join for all successful and failing exits.
struct Restore<'a> {
    dispatch: StoredDispatch<'a>,
    result_owner: i64,
    output: Place,
    done: i64,
    live: &'a [i64],
    span: &'a SourceSpan,
}

impl Restore<'_> {
    /// Select the reconstruction protocol by the declared type's checked carrier.
    fn value(&mut self, builder: &mut Builder, declared: &IncanType, owner: &PlanType) -> Result<Place, String> {
        match StoredOperation::select(&builder.program, declared, owner) {
            StoredOperation::Newtype(index) => {
                let program = builder.program.clone();
                let nomination = &program.nominals[table_position(index)];
                let inner = nomination
                    .field_types
                    .first()
                    .ok_or("stored newtype has no underlying type")?;
                let inner_native = native_type(builder, inner)?;
                let predicates = nomination.newtype_predicates.as_deref().ok_or_else(|| {
                    let member = magic_methods::as_str(MagicMethodId::Reconstruct);
                    format!("Newtype '{}' needs a checked or written '{member}'", nomination.name)
                })?;
                let field = self.value(builder, inner, &inner_native)?;
                self.validate_newtype(builder, &nomination.name, predicates, &field, &inner_native)?;
                self.construct(
                    builder,
                    owner.clone(),
                    RvalueKind::Model(index, vec![read_place(field, true, self.span)]),
                )
            }
            StoredOperation::Model(index) => {
                let program = builder.program.clone();
                self.model(
                    builder,
                    declared,
                    index,
                    owner.clone(),
                    &program.nominals[table_position(index)],
                )
            }
            StoredOperation::Union(index) => self.union(builder, declared, index, owner.clone()),
            StoredOperation::Enumeration(index) => self.enumeration(builder, declared, index, owner.clone()),
            StoredOperation::Optional => {
                let selected = StoredOptional::select(declared)?;
                let result = self
                    .dispatch
                    .call_selected(builder, &selected.present, &[], self.span)?;
                self.require_success(builder, result)
            }
            StoredOperation::List if let PlanType::List(leaf, depth) = owner => {
                self.list(builder, declared, leaf, *depth, owner.clone())
            }
            StoredOperation::Tuple => self.tuple(builder, declared, owner.clone()),
            StoredOperation::Hashed => self.hashed(builder, declared, owner.clone()),
            StoredOperation::Frozen | StoredOperation::List => {
                Err(format!("stored reconstruction is unavailable for {declared}"))
            }
            StoredOperation::Scalar => self.scalar(builder, declared, owner),
        }
    }

    /// Check the restored primitive before constructing the newtype; a failed check uses the source's typed channel.
    fn validate_newtype(
        &mut self,
        builder: &mut Builder,
        name: &str,
        predicates: &[NewtypePredicate],
        value: &Place,
        carrier: &PlanType,
    ) -> Result<(), String> {
        if predicates.is_empty() {
            return Ok(());
        }
        let invalid = builder.new_block(self.span);
        for predicate in predicates {
            let passed = temporary(builder, PlanType::Bool, self.span);
            let limit = newtype_limit(predicate, carrier)?;
            builder.emit(assign(
                passed.clone(),
                RvalueKind::Binary(
                    crate::operators::binary_operator(predicate.operation)?,
                    read_place(value.clone(), false, self.span),
                    literal(limit, self.span),
                ),
                self.span,
            ));
            let next = builder.new_block(self.span);
            builder.finish(
                TerminatorKind::SwitchBool(read_place(passed, false, self.span), invalid, next),
                self.span,
            );
            builder.select(next);
        }
        let valid = plan_index(builder.current);
        let owners = builder.owned.clone();
        builder.select(invalid);
        let description = predicates
            .iter()
            .map(|predicate| predicate.description.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let message = crate::text_plan::owned_literal(
            builder,
            &format!("restored {name} violates constraint {description}"),
            self.span,
        )?;
        let error = temporary(builder, PlanType::ValidationError, self.span);
        instantiated_external_call(
            builder,
            "incan_native_runtime::make_validation_error",
            Vec::new(),
            vec![PlanType::String],
            PlanType::ValidationError,
            vec![read_place(message, true, self.span)],
            error.clone(),
            self.span,
        )?;
        builder.owned.push(error.local);
        let failure = self
            .dispatch
            .call_selected(builder, &invalid_value(), &[error], self.span)?;
        self.complete_error(builder, read_place(failure, true, self.span));
        builder.owned = owners;
        builder.select(valid);
        Ok(())
    }

    /// Restore the model's complete physical layout from the same identity-ordered fields as its walk.
    fn model(
        &mut self,
        builder: &mut Builder,
        declared: &IncanType,
        owner: i64,
        native: PlanType,
        nomination: &NominalDeclaration,
    ) -> Result<Place, String> {
        let data = selected_shape(self.dispatch.module, builder, declared)?;
        let model = StoredModel::new(data, nomination);
        let shape = self.shape(builder, declared)?;
        let fields = metadata_field(builder, &shape, "fields", self.span)?;
        let begin = self
            .dispatch
            .call_selected(builder, &model.begin, &[shape], self.span)?;
        self.require_success(builder, begin)?;
        let collected = temporary(builder, PlanType::Bool, self.span);
        builder.emit(assign(
            collected.clone(),
            RvalueKind::Use(literal(Constant::Bool(false), self.span)),
            self.span,
        ));
        let mut values = vec![None; nomination.field_types.len()];
        for field in model.fields() {
            let field = field?;
            let info = frozen_item(builder, &fields, field.metadata_index, self.span)?;
            let restoration = field.restoration(Some(nomination));
            let value = self.field(builder, &field, info, &collected, &restoration)?;
            values[table_position(field.position)] = Some(value);
        }
        let end = self.dispatch.call_selected(builder, &model.end, &[], self.span)?;
        self.require_success(builder, end)?;
        self.require_complete(builder, collected, &model.completion())?;
        let mut fields = Vec::with_capacity(values.len());
        for value in values {
            let value = value.ok_or("stored model field is missing from its checked shape")?;
            fields.push(self.take_payload(builder, value, 1)?);
        }
        let instance = self.construct(builder, native, RvalueKind::Model(owner, fields))?;
        if let Some((validator, rejection)) = model.validation() {
            self.validate(builder, owner, validator, &rejection, &instance)?;
        }
        Ok(instance)
    }

    /// Resolve an enum alternative by its reported identity, then read precisely its checked payload slots.
    fn enumeration(
        &mut self,
        builder: &mut Builder,
        declared: &IncanType,
        owner: i64,
        native: PlanType,
    ) -> Result<Place, String> {
        let data = selected_shape(self.dispatch.module, builder, declared)?;
        let program = builder.program.clone();
        let enumeration = StoredEnumeration::new(data, declared, &program.enums, owner);
        let shape = self.shape(builder, declared)?;
        let variants = metadata_field(builder, &shape, "variants", self.span)?;
        let begin = self
            .dispatch
            .call_selected(builder, &enumeration.begin, &[shape], self.span)?;
        let selected = self.require_success(builder, begin)?;
        let selected_id = metadata_field(builder, &selected, "identity", self.span)?;
        let destination = temporary(builder, native, self.span);
        let done = builder.new_block(self.span);
        for variant in enumeration.variants() {
            let variant = variant?;
            let info = frozen_item(builder, &variants, variant.metadata_index, self.span)?;
            let identity = metadata_field(builder, &info, "identity", self.span)?;
            let matches = self.metadata_matches(builder, &selected_id, &identity, PlanType::FrozenBytes)?;
            let next = builder.new_block(self.span);
            let found = builder.new_block(self.span);
            builder.finish(
                TerminatorKind::SwitchBool(read_place(matches, false, self.span), next, found),
                self.span,
            );
            let owners = builder.owned.clone();
            builder.select(found);
            let fields = metadata_field(builder, &info, "fields", self.span)?;
            let collected = temporary(builder, PlanType::Bool, self.span);
            builder.emit(assign(
                collected.clone(),
                RvalueKind::Use(literal(Constant::Bool(false), self.span)),
                self.span,
            ));
            let mut payloads = Vec::new();
            for field in variant.fields() {
                let info = frozen_item(builder, &fields, field.metadata_index, self.span)?;
                let restoration = field.restoration(None);
                payloads.push(self.field(builder, &field, info, &collected, &restoration)?);
            }
            let end = self.dispatch.call_selected(builder, &enumeration.end, &[], self.span)?;
            self.require_success(builder, end)?;
            self.require_complete(builder, collected, &RestoreCompletion::new())?;
            let payloads = payloads
                .into_iter()
                .map(|value| self.take_payload(builder, value, 1))
                .collect::<Result<Vec<_>, _>>()?;
            assign_carrier(
                builder,
                destination.clone(),
                owner,
                variant.position,
                payloads,
                self.span,
            );
            builder.finish(TerminatorKind::Goto(done), self.span);
            builder.owned = owners;
            builder.select(next);
        }
        self.malformed(builder, "source selected a variant outside the checked shape")?;
        builder.select(done);
        builder.owned.push(destination.local);
        Ok(destination)
    }

    /// Restore the exact declared member selected by the source and reject unrecognized spellings.
    fn union(
        &mut self,
        builder: &mut Builder,
        declared: &IncanType,
        owner: i64,
        native: PlanType,
    ) -> Result<Place, String> {
        let selected = self.dispatch.call_selected(builder, &union_member(), &[], self.span)?;
        let selected = self.require_success(builder, selected)?;
        let destination = temporary(builder, native, self.span);
        let done = builder.new_block(self.span);
        for member in union_members(
            self.dispatch.module,
            &builder.program,
            &builder.unions,
            &builder.intrinsics,
            declared,
            owner,
        )? {
            let spelling = frozen_spelling(builder, member.spelling, self.span);
            let matches = self.metadata_matches(builder, &selected, &spelling, PlanType::FrozenStr)?;
            let found = builder.new_block(self.span);
            let next = builder.new_block(self.span);
            builder.finish(
                TerminatorKind::SwitchBool(read_place(matches, false, self.span), next, found),
                self.span,
            );
            let owners = builder.owned.clone();
            builder.select(found);
            let value = self.value(builder, member.declared, &member.native)?;
            assign_carrier(
                builder,
                destination.clone(),
                owner,
                member.slot,
                vec![read_place(value, true, self.span)],
                self.span,
            );
            builder.finish(TerminatorKind::Goto(done), self.span);
            builder.owned = owners;
            builder.select(next);
        }
        self.malformed(builder, "source selected a member outside the checked union")?;
        builder.select(done);
        builder.owned.push(destination.local);
        Ok(destination)
    }

    /// Preserve the source's full Option[V] boundary. Only successful absence reaches the default policy.
    fn field(
        &mut self,
        builder: &mut Builder,
        field: &StoredField<'_>,
        info: Place,
        collected: &Place,
        restoration: &RestoreField<'_>,
    ) -> Result<Place, String> {
        let decoded = self
            .dispatch
            .call_selected(builder, &field.callback, &[info.clone()], self.span)?;
        let success = builder.new_block(self.span);
        let failure = builder.new_block(self.span);
        let done = builder.new_block(self.span);
        let condition = variant_condition(builder, &decoded, 0, self.span);
        builder.finish(TerminatorKind::SwitchBool(condition, failure, success), self.span);
        let owners = builder.owned.clone();
        let option = payload_type(builder, &decoded, 0)?;
        let (option_owner, _) = carrier_layout(builder, &option)?;
        let value = temporary(builder, option, self.span);

        builder.select(failure);
        let error = self.take_payload(builder, decoded.clone(), 1)?;
        self.field_error(
            builder,
            error,
            collected,
            &value,
            option_owner,
            done,
            &restoration.collect,
        )?;

        builder.owned = owners;
        builder.select(success);
        let present = self.take_payload(builder, decoded, 0)?;
        replace_owned_destination(builder, value.clone(), RvalueKind::Use(present), self.span);
        let present = builder.new_block(self.span);
        let absent = builder.new_block(self.span);
        let condition = variant_condition(builder, &value, 1, self.span);
        builder.finish(TerminatorKind::SwitchBool(condition, absent, present), self.span);
        builder.select(present);
        builder.finish(TerminatorKind::Goto(done), self.span);
        builder.select(absent);
        drop_owned(builder, value.local, self.span);
        self.absent(
            builder,
            field.declared,
            info,
            collected,
            &value,
            option_owner,
            restoration,
            done,
        )?;
        builder.select(done);
        if !builder.owned.contains(&value.local) {
            builder.owned.push(value.local);
        }
        Ok(value)
    }

    /// An absent optional becomes its own None; an absent required value needs explicit source approval.
    #[allow(clippy::too_many_arguments)]
    fn absent(
        &mut self,
        builder: &mut Builder,
        ty: &IncanType,
        info: Place,
        collected: &Place,
        value: &Place,
        option: i64,
        restoration: &RestoreField<'_>,
        done: i64,
    ) -> Result<(), String> {
        let stored = native_type(builder, ty)?;
        let Some(missing_callback) = &restoration.missing else {
            let empty = none_operand(builder, &stored, self.span)?;
            assign_carrier(builder, value.clone(), option, 1, vec![empty], self.span);
            builder.finish(TerminatorKind::Goto(done), self.span);
            return Ok(());
        };
        if let Some(default) = &restoration.fallback {
            let allowed = self
                .dispatch
                .call_selected(builder, &default.callback, &[info.clone()], self.span)?;
            let fallback = builder.new_block(self.span);
            let missing = builder.new_block(self.span);
            builder.finish(
                TerminatorKind::SwitchBool(read_place(allowed, false, self.span), missing, fallback),
                self.span,
            );
            let owners = builder.owned.clone();
            builder.select(fallback);
            let default = evaluate_default(
                self.dispatch.module,
                builder,
                default.frame,
                default.position,
                &stored,
                self.span,
                true,
            )?;
            assign_carrier(builder, value.clone(), option, 1, vec![default], self.span);
            builder.finish(TerminatorKind::Goto(done), self.span);
            builder.owned = owners;
            builder.select(missing);
        }
        let error = self
            .dispatch
            .call_selected(builder, missing_callback, &[info], self.span)?;
        self.field_error(
            builder,
            read_place(error, true, self.span),
            collected,
            value,
            option,
            done,
            &restoration.collect,
        )
    }

    /// Continue only if the selected source collects errors, leaving the field unavailable on that edge.
    fn field_error(
        &mut self,
        builder: &mut Builder,
        error: Operand,
        collected: &Place,
        value: &Place,
        option: i64,
        done: i64,
        collect: &StoredCallback<'_>,
    ) -> Result<(), String> {
        let error_ty = crate::frame::value_type(builder, &error)?;
        let error_place = temporary(builder, error_ty, self.span);
        replace_owned_destination(builder, error_place.clone(), RvalueKind::Use(error), self.span);
        let should_collect = self.dispatch.call_selected(builder, collect, &[], self.span)?;
        let stop = builder.new_block(self.span);
        let next = builder.new_block(self.span);
        builder.finish(
            TerminatorKind::SwitchBool(read_place(should_collect, false, self.span), stop, next),
            self.span,
        );
        let owners = builder.owned.clone();
        builder.select(stop);
        self.complete_error(builder, read_place(error_place.clone(), true, self.span));
        builder.owned = owners;
        builder.select(next);
        drop_owned(builder, error_place.local, self.span);
        builder.emit(assign(
            collected.clone(),
            RvalueKind::Use(literal(Constant::Bool(true), self.span)),
            self.span,
        ));
        assign_carrier(builder, value.clone(), option, 0, Vec::new(), self.span);
        builder.finish(TerminatorKind::Goto(done), self.span);
        Ok(())
    }

    /// The caller can construct the model only on the edge where every field became available.
    fn require_complete(
        &mut self,
        builder: &mut Builder,
        collected: Place,
        completion: &RestoreCompletion<'_>,
    ) -> Result<(), String> {
        let complete = builder.new_block(self.span);
        let incomplete = builder.new_block(self.span);
        builder.finish(
            TerminatorKind::SwitchBool(read_place(collected, false, self.span), complete, incomplete),
            self.span,
        );
        let owners = builder.owned.clone();
        builder.select(incomplete);
        let errors = self
            .dispatch
            .call_selected(builder, &completion.collected, &[], self.span)?;
        let reports = builder.new_block(self.span);
        let missing = builder.new_block(self.span);
        let condition = variant_condition(builder, &errors, 1, self.span);
        builder.finish(TerminatorKind::SwitchBool(condition, missing, reports), self.span);
        builder.select(reports);
        let error = self.take_payload(builder, errors, 1)?;
        self.complete_error(builder, error);
        builder.owned = owners.clone();
        builder.select(missing);
        self.selected_malformed(
            builder,
            &completion.malformed,
            "source could not report its collected field failures",
        )?;
        builder.owned = owners;
        builder.select(complete);
        Ok(())
    }

    /// Preserve the complete model's existing final-state validation and its original ValidationError.
    fn validate(
        &mut self,
        builder: &mut Builder,
        owner: i64,
        validator: &CanonicalSymbolId,
        rejection: &StoredCallback<'_>,
        instance: &Place,
    ) -> Result<(), String> {
        let validation = crate::validated_constructors::call_stored_validator(
            self.dispatch.module,
            builder,
            table_position(owner),
            validator,
            instance,
            self.span,
        )?;
        let valid = builder.new_block(self.span);
        let invalid = builder.new_block(self.span);
        let condition = variant_condition(builder, &validation, 0, self.span);
        builder.finish(TerminatorKind::SwitchBool(condition, invalid, valid), self.span);
        let owners = builder.owned.clone();
        builder.select(invalid);
        let error = self.take_payload(builder, validation.clone(), 1)?;
        let error_ty = crate::frame::value_type(builder, &error)?;
        let error_place = temporary(builder, error_ty, self.span);
        replace_owned_destination(builder, error_place.clone(), RvalueKind::Use(error), self.span);
        let invalid = self
            .dispatch
            .call_selected(builder, rejection, &[error_place], self.span)?;
        self.complete_error(builder, read_place(invalid, true, self.span));
        builder.owned = owners;
        builder.select(valid);
        drop_owned(builder, validation.local, self.span);
        Ok(())
    }

    /// Read sequence items until the source reports its exact end, consuming each item whole.
    fn list(
        &mut self,
        builder: &mut Builder,
        declared: &IncanType,
        leaf: &incan_mir_plan_native::ListLeaf,
        depth: i64,
        native: PlanType,
    ) -> Result<Place, String> {
        let IncanType::Generic { args, .. } = declared else {
            return Err("stored list has no checked element type".into());
        };
        let kind = StoredSequenceKind::List;
        let element = kind.entry(args)?;
        self.begin_sequence(builder, kind)?;
        let body = temporary(builder, native, self.span);
        crate::builtins::emit_list_declaration(
            builder,
            crate::stored_collection_abi::restore_list_start(leaf, depth, self.span),
            Vec::new(),
            body.clone(),
            self.span,
        )?;
        let read = builder.new_block(self.span);
        let append = builder.new_block(self.span);
        let end = builder.new_block(self.span);
        builder.finish(TerminatorKind::Goto(read), self.span);
        builder.select(read);
        let item = self.read_element(builder, &element)?;
        let condition = variant_condition(builder, &item, 1, self.span);
        builder.finish(TerminatorKind::SwitchBool(condition, end, append), self.span);
        let owners = builder.owned.clone();
        builder.select(append);
        let value = self.take_payload(builder, item.clone(), 1)?;
        crate::list_values::append_list_value(builder, &body, value, leaf, depth, self.span)?;
        builder.finish(TerminatorKind::Goto(read), self.span);
        builder.owned = owners;
        builder.select(end);
        drop_owned(builder, item.local, self.span);
        self.end_sequence(builder, kind)?;
        Ok(body)
    }

    /// Populate the requested hashed collection directly from typed source reads.
    fn hashed(&mut self, builder: &mut Builder, declared: &IncanType, native: PlanType) -> Result<Place, String> {
        let IncanType::Generic { base, args } = declared else {
            return Err("stored hashed collection has no checked arguments".into());
        };
        let id = collections::from_str(base).ok_or("stored hashed collection lost its checked kind")?;
        let kind = StoredSequenceKind::collection(id)?;
        let entry = kind.entry(args)?;
        self.begin_sequence(builder, kind)?;
        let destination = temporary(builder, native, self.span);
        let output = crate::collections::begin_collection(builder, &destination, self.span)?;
        let read = builder.new_block(self.span);
        let insert = builder.new_block(self.span);
        let done = builder.new_block(self.span);
        builder.finish(TerminatorKind::Goto(read), self.span);
        builder.select(read);
        let value = self.dispatch.call_selected(builder, &entry, &[], self.span)?;
        let item = self.require_success(builder, value)?;
        let condition = variant_condition(builder, &item, 1, self.span);
        builder.finish(TerminatorKind::SwitchBool(condition, done, insert), self.span);
        let owners = builder.owned.clone();
        builder.select(insert);
        let entry = if args.len() == 1 {
            vec![self.take_payload(builder, item.clone(), 1)?]
        } else {
            let tuple = payload_type(builder, &item, 1)?;
            let fields = self.take_payload(builder, item.clone(), 1)?;
            let pair = self.construct(builder, tuple.clone(), RvalueKind::Use(fields))?;
            let fields = crate::tuples::tuple_fields(&pair, &tuple, self.span)?;
            crate::frame::forget_owned(builder, pair.local);
            fields
                .into_iter()
                .map(|field| read_place(field, true, self.span))
                .collect()
        };
        crate::collections::insert_collection(builder, &output, entry, self.span)?;
        builder.finish(TerminatorKind::Goto(read), self.span);
        builder.owned = owners;
        builder.select(done);
        drop_owned(builder, item.local, self.span);
        self.end_sequence(builder, kind)?;
        Ok(output)
    }

    /// Read the tuple's declared arity and element types, refusing an early or malformed end.
    fn tuple(&mut self, builder: &mut Builder, declared: &IncanType, native: PlanType) -> Result<Place, String> {
        let IncanType::Tuple(types) = declared else {
            return Err("stored tuple has no checked element types".into());
        };
        let kind = StoredSequenceKind::Tuple;
        self.begin_sequence(builder, kind)?;
        let mut elements = Vec::with_capacity(types.len());
        for ty in types {
            let item = self.read_element(builder, &StoredSequenceKind::tuple_element(ty))?;
            let present = builder.new_block(self.span);
            let short = builder.new_block(self.span);
            let condition = variant_condition(builder, &item, 1, self.span);
            builder.finish(TerminatorKind::SwitchBool(condition, short, present), self.span);
            let owners = builder.owned.clone();
            builder.select(short);
            self.malformed(builder, "stored tuple has fewer values than its checked type")?;
            builder.owned = owners;
            builder.select(present);
            // Give each already read value an owned slot in case a later element fails.
            let element_type = payload_type(builder, &item, 1)?;
            let destination = temporary(builder, element_type, self.span);
            let value = self.take_payload(builder, item, 1)?;
            replace_owned_destination(builder, destination.clone(), RvalueKind::Use(value), self.span);
            elements.push(read_place(destination, true, self.span));
        }
        self.end_sequence(builder, kind)?;
        self.construct(builder, native, RvalueKind::Tuple(elements))
    }

    /// Begin the library-owned sequence and pass through any structural failure.
    fn begin_sequence(&mut self, builder: &mut Builder, kind: StoredSequenceKind) -> Result<(), String> {
        let callback = kind.begin();
        let begin = if kind == StoredSequenceKind::Dict {
            self.dispatch.call_selected(builder, &callback, &[], self.span)?
        } else {
            let tag = sequence_kind(builder, kind.tag(), self.span)?;
            self.dispatch.call_selected(builder, &callback, &[tag], self.span)?
        };
        self.require_success(builder, begin)?;
        Ok(())
    }

    /// Read the next element at its full type, preserving an absent end marker separately from errors.
    fn read_element(&mut self, builder: &mut Builder, callback: &StoredCallback<'_>) -> Result<Place, String> {
        let item = self.dispatch.call_selected(builder, callback, &[], self.span)?;
        self.require_success(builder, item)
    }

    /// End the library-owned sequence so the format can validate exact consumption.
    fn end_sequence(&mut self, builder: &mut Builder, kind: StoredSequenceKind) -> Result<(), String> {
        let end = self.dispatch.call_selected(builder, &kind.end(), &[], self.span)?;
        self.require_success(builder, end)?;
        Ok(())
    }

    /// Read primitives via the source's documented scalar methods, preserving the original failure.
    fn scalar(&mut self, builder: &mut Builder, ty: &IncanType, native: &PlanType) -> Result<Place, String> {
        if matches!(native, PlanType::FrozenStr | PlanType::FrozenBytes) {
            return Err(format!("stored scalar reconstruction is unavailable for {ty}"));
        }
        let scalar = StoredScalar::select(ty, native)?;
        if let Some((precision, scale)) = scalar.decimal {
            return self.decimal(builder, ty, precision, scale, &scalar);
        }
        let value = self.dispatch.call_selected(builder, &scalar.callback, &[], self.span)?;
        let value = self.require_success(builder, value)?;
        let from = place_type(&builder.locals, &value);
        if from == *native {
            return Ok(value);
        }
        let narrowed = temporary(builder, native.clone(), self.span);
        builder.emit(assign(
            narrowed.clone(),
            RvalueKind::NumericCast(
                read_place(value.clone(), false, self.span),
                from.clone(),
                native.clone(),
            ),
            self.span,
        ));
        let round_trip = temporary(builder, from.clone(), self.span);
        builder.emit(assign(
            round_trip.clone(),
            RvalueKind::NumericCast(read_place(narrowed.clone(), false, self.span), native.clone(), from),
            self.span,
        ));
        let equal = temporary(builder, PlanType::Bool, self.span);
        builder.emit(assign(
            equal.clone(),
            RvalueKind::Binary(
                incan_mir_plan_native::BinaryOp::Equal,
                read_place(value, false, self.span),
                read_place(round_trip, false, self.span),
            ),
            self.span,
        ));
        let success = builder.new_block(self.span);
        let failure = builder.new_block(self.span);
        builder.finish(
            TerminatorKind::SwitchBool(read_place(equal, false, self.span), failure, success),
            self.span,
        );
        let owners = builder.owned.clone();
        builder.select(failure);
        let range = scalar
            .range_error
            .as_ref()
            .ok_or("stored scalar changed its exact native type")?;
        self.numeric_range_error(builder, ty, range)?;
        builder.owned = owners;
        builder.select(success);
        Ok(narrowed)
    }

    /// Ask the source for exact decimal parts, then enforce the destination scale and precision.
    fn decimal(
        &mut self,
        builder: &mut Builder,
        ty: &IncanType,
        precision: u8,
        scale: u8,
        scalar: &StoredScalar,
    ) -> Result<Place, String> {
        let value = self.dispatch.call_selected(builder, &scalar.callback, &[], self.span)?;
        let value = self.require_success(builder, value)?;
        let failure = builder.new_block(self.span);
        let owners = builder.owned.clone();
        let decoded = crate::stored_decimals::restore_value(builder, &value, precision, scale, failure, self.span)?;
        let success = builder.new_block(self.span);
        builder.finish(TerminatorKind::Goto(success), self.span);
        builder.select(failure);
        let range = scalar
            .range_error
            .as_ref()
            .ok_or("stored decimal has no exact range check")?;
        self.numeric_range_error(builder, ty, range)?;
        builder.owned = owners;
        builder.select(success);
        drop_owned(builder, value.local, self.span);
        Ok(decoded)
    }

    /// A failed exact conversion leaves through the codec's requested-type error.
    fn numeric_range_error(
        &mut self,
        builder: &mut Builder,
        ty: &IncanType,
        callback: &StoredCallback<'_>,
    ) -> Result<(), String> {
        let requested = frozen_spelling(builder, ty.to_string(), self.span);
        let error = self
            .dispatch
            .call_selected(builder, callback, &[requested], self.span)?;
        self.complete_error(builder, read_place(error, true, self.span));
        Ok(())
    }

    /// Compare only the immutable identities or spellings the source and checked declaration supply.
    fn metadata_matches(
        &self,
        builder: &mut Builder,
        left: &Place,
        right: &Place,
        ty: PlanType,
    ) -> Result<Place, String> {
        let comparison = metadata_comparison(ty, self.span);
        let reference = &comparison.parameters[0];
        let operands = vec![
            crate::stored_dispatch::stored_argument(builder, left, reference, self.span)?,
            crate::stored_dispatch::stored_argument(builder, right, reference, self.span)?,
        ];
        let result = temporary(builder, PlanType::Bool, self.span);
        builder
            .claim_declared(comparison, self.span)?
            .emit_result(builder, operands, result.clone(), self.span)?;
        Ok(result)
    }

    /// Read the immutable shape once for begin and field lookup.
    fn shape(&self, builder: &mut Builder, declared: &IncanType) -> Result<Place, String> {
        let carrier = shape_carrier(builder)?;
        let place = temporary(builder, carrier.clone(), self.span);
        emit_shape(
            self.dispatch.module,
            builder,
            declared,
            place.clone(),
            carrier,
            self.span,
        )?;
        Ok(place)
    }

    /// Publish an initialized native aggregate only after all of its checked inputs exist.
    fn construct(&self, builder: &mut Builder, ty: PlanType, value: RvalueKind) -> Result<Place, String> {
        let output = temporary(builder, ty, self.span);
        replace_owned_destination(builder, output.clone(), value, self.span);
        Ok(output)
    }

    /// Propagate a structural source failure, keeping success available for an ordinary destination.
    fn require_success(&mut self, builder: &mut Builder, source: Place) -> Result<Place, String> {
        let success = builder.new_block(self.span);
        let failure = builder.new_block(self.span);
        let condition = variant_condition(builder, &source, 0, self.span);
        builder.finish(TerminatorKind::SwitchBool(condition, failure, success), self.span);
        let owners = builder.owned.clone();
        builder.select(failure);
        let error = self.take_payload(builder, source.clone(), 1)?;
        self.complete_error(builder, error);
        builder.owned = owners;
        builder.select(success);
        let ty = payload_type(builder, &source, 0)?;
        let payload = self.take_payload(builder, source, 0)?;
        let output = temporary(builder, ty, self.span);
        replace_owned_destination(builder, output.clone(), RvalueKind::Use(payload), self.span);
        Ok(output)
    }

    /// Move the single active payload, transferring the option or result's ownership exactly once.
    fn take_payload(&self, builder: &mut Builder, carrier: Place, branch: i64) -> Result<Operand, String> {
        let ty = payload_type(builder, &carrier, branch)?;
        let place = variant_payload_place(&carrier, branch, 0, ty, self.span)?;
        forget_owned(builder, carrier.local);
        Ok(read_place(place, true, self.span))
    }

    /// Ask the source to report a structurally invalid input.
    fn malformed(&mut self, builder: &mut Builder, reason: &str) -> Result<(), String> {
        self.selected_malformed(builder, &malformed_value(), reason)
    }

    /// Materialize the reason only on the edge that calls the selected malformed-input handler.
    fn selected_malformed(
        &mut self,
        builder: &mut Builder,
        callback: &StoredCallback<'_>,
        reason: &str,
    ) -> Result<(), String> {
        let reason = crate::text_plan::owned_literal(builder, reason, self.span)?;
        let error = self.dispatch.call_selected(builder, callback, &[reason], self.span)?;
        self.complete_error(builder, read_place(error, true, self.span));
        Ok(())
    }

    /// Transfer the typed error the source supplied without making a new codec error.
    fn complete_error(&mut self, builder: &mut Builder, error: Operand) {
        self.complete(builder, 1, error);
    }

    /// Keep the caller's initialized owners live while dropping all temporaries of this restoration.
    fn complete(&mut self, builder: &mut Builder, variant: i64, value: Operand) {
        assign_carrier(
            builder,
            self.output.clone(),
            self.result_owner,
            variant,
            vec![value],
            self.span,
        );
        let remaining = builder.owned.clone();
        for local in remaining.into_iter().rev() {
            if local != self.output.local && !self.live.contains(&local) {
                drop_owned(builder, local, self.span);
            }
        }
        builder.finish(TerminatorKind::Goto(self.done), self.span);
    }
}

/// Read the active carrier's sole payload type before transferring ownership.
fn payload_type(builder: &Builder, carrier: &Place, branch: i64) -> Result<PlanType, String> {
    let (_, layout) = carrier_layout(builder, &place_type(&builder.locals, carrier))?;
    let payload = layout
        .variants
        .get(table_position(branch))
        .and_then(|variant| variant.fields.first())
        .ok_or("stored codec result has no checked payload")?;
    Ok(payload.clone())
}

/// Admit only the primitive comparison and exact checked carrier stored in the nominal witness.
fn newtype_limit(predicate: &NewtypePredicate, carrier: &PlanType) -> Result<Constant, String> {
    if !matches!(predicate.operation, BinOp::Gt | BinOp::Ge | BinOp::Lt | BinOp::Le) {
        return Err("invalid stored newtype predicate".into());
    }
    match (&predicate.limit, carrier) {
        (SourceConstant::Int(value), PlanType::Int) => Ok(Constant::Int(*value)),
        (SourceConstant::TypedNumeric(TypedNumericConstant::F64 { bits }), PlanType::Float) => {
            Ok(Constant::Float(f64::from_bits(*bits)))
        }
        _ => Err("invalid stored newtype predicate carrier".into()),
    }
}
