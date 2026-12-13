//! Fill a reached walk with ordered, duckborrowed calls to its checked walker.

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib::stored_value as slots;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{
    BinaryOp, Constant, ExternalFunction, FieldProjection, OperandKind, Place, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, assign,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, MethodTarget, Operand as BodyOperand, Place as SourcePlace,
};
use incan_semantics_core::{IncanType, generic};

use crate::callable_calls::checked_type_arguments;
use crate::checked_values::scalar_place;
use crate::explicit_arguments::reference_contract;
use crate::frame::{
    Builder, appended_field, dereferenced_place, drop_owned, literal, place_type, read_place, temporary, value_type,
    variant_payload_place,
};
use crate::layout_types::{shared_receiver_type, stored_field_type};
use crate::list_methods::call_destination;
use crate::method_calls::nominal_owner;
use crate::options::{replace_owned_destination, variant_condition};
use crate::plan_indices::{plan_index, table_position};
use crate::slice_inputs::{shared_list_view, slice_element_place, slice_length};
use crate::stored_collection_abi::{FrozenStoredWalk, StoredHashWalk};
use crate::stored_dispatch::{StoredDispatch, native_type, stored_argument};
use crate::stored_members::{
    closed_receiver, emit_shape, frozen_spelling, metadata_slot, nominal_stored_type, primitive_reflection_identity,
    selected_shape, selects_generated_member, shape_carrier, union_members,
};
use crate::stored_model::{StoredCallback, StoredEnumeration, StoredModel};
use crate::stored_operation::{StoredOperation, union_member};
use crate::stored_scalar::StoredScalar;
use crate::stored_sequence::{StoredOptional, StoredSequenceKind};
use crate::tuples::tuple_fields;

/// Select a generated walk from the exact standard slot before attempting an ordinary receiver body.
pub(super) fn lower_stored_walk(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let member = magic_methods::as_str(MagicMethodId::Walk);
    let Some(identity) = target
        .canonical
        .as_ref()
        .filter(|identity| crate::stored_members::is_stored_walk(identity))
    else {
        return Ok(false);
    };
    let [value, walker] = arguments else {
        return Err("stored walk requires a value and a walker".into());
    };
    let value = argument_place(builder, value, false, span)?;
    let held = place_type(&builder.locals, &value);
    let (native, value) = match reference_contract(&held) {
        Ok((referent, _)) if !matches!(held, PlanType::SliceRef(_)) => {
            (referent.clone(), dereferenced_place(&value, referent, span)?)
        }
        _ => (held, value),
    };
    let owner = nominal_owner(module, &native).as_ref().unwrap_or(&native).clone();
    if !selects_generated_member(module, &owner, identity, member, target.trait_arguments.as_deref())? {
        return Ok(false);
    }
    let closed = checked_type_arguments(builder, &target.type_args)?;
    let [error, _] = closed.as_slice() else {
        return Err("stored walk lacks its checked error and codec type arguments".into());
    };
    let error = error.clone();
    let walker = argument_place(builder, walker, true, span)?;
    let dispatch = StoredDispatch::new(module, builder, walker, error.clone(), slots::WALKER)?;
    let result_ty = generic(
        collections::as_str(CollectionTypeId::Result).to_owned(),
        vec![
            IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Unit),
            error,
        ],
    );
    let result = native_type(builder, &result_ty)?;
    let output = call_destination(builder, destination, result.clone(), span)?;
    drop_owned(builder, output.local, span);
    let mut walk = WalkFrame {
        dispatch,
        result,
        output,
        done: builder.new_block(span),
        span,
    };
    let ty = receiver_type(module, builder, &owner, arguments.first())?;
    walk.value(builder, &ty, value)?;
    walk.finish(builder);
    Ok(true)
}

/// Recover the logical type from the declaration occupying the checked receiver carrier or from its local slot.
fn receiver_type(
    module: &BodyIrModule,
    builder: &Builder,
    owner: &PlanType,
    argument: Option<&ArgumentElement>,
) -> Result<IncanType, String> {
    if let Some(ty) = nominal_stored_type(module, &builder.program, owner)? {
        return Ok(ty);
    }
    if let Some(BodyOperand::Place(read)) = argument.and_then(ArgumentElement::as_one)
        && read.place.projection.is_empty()
    {
        let checked = read
            .place
            .global()
            .map(|global| &global.ty)
            .or_else(|| builder.checked_local_types.get(read.place.local_id()?.index()));
        if let Some(ty) = checked {
            let ty = match ty {
                IncanType::Ref(inner) | IncanType::RefMut(inner) => inner,
                _ => ty,
            };
            return closed_receiver(builder, ty);
        }
    }
    Err("stored walk needs the checked source type of the receiver".into())
}

/// Address a checked operand without copying its stored contents or acquiring an unproven exclusive loan.
pub(super) fn argument_place(
    builder: &mut Builder,
    argument: &ArgumentElement,
    exclusive: bool,
    span: &SourceSpan,
) -> Result<Place, String> {
    let Some(value) = argument.as_one() else {
        return Err("stored method refuses a spread argument".into());
    };
    if let BodyOperand::Place(read) = value
        && read.place.global().is_none()
    {
        if exclusive
            && !matches!(
                read.fact,
                incan_semantics_core::body_ir::OwnershipFact::Move
                    | incan_semantics_core::body_ir::OwnershipFact::MutBorrow
            )
        {
            return Err("stored codec requires exclusive caller access".into());
        }
        if crate::element_places::is_element_place(builder, &read.place)? {
            return if exclusive {
                crate::element_borrows::mutable_element_place(builder, &read.place, span)
            } else {
                crate::element_borrows::shared_element_place(builder, &read.place, span)?
                    .ok_or_else(|| "stored read has no element place".into())
            };
        }
        return scalar_place(builder, &read.place, span);
    }
    if exclusive {
        return Err("stored codec must have exclusive storage".into());
    }
    let operand = crate::list_values::value_operand(builder, value, span)?;
    if let OperandKind::Move(place) | OperandKind::Copy(place) = &operand.kind {
        return Ok(place.clone());
    }
    let ty = value_type(builder, &operand)?;
    let place = temporary(builder, ty, span);
    builder.emit(assign(place.clone(), RvalueKind::Use(operand), span));
    Ok(place)
}

/// The generated walk's selected codec, common result slot and source anchor.
struct WalkFrame<'a> {
    dispatch: StoredDispatch<'a>,
    result: PlanType,
    output: Place,
    done: i64,
    span: &'a SourceSpan,
}

impl WalkFrame<'_> {
    /// Walk a checked native value by its logical kind, including the underlying slot of a newtype.
    fn value(&mut self, builder: &mut Builder, ty: &IncanType, value: Place) -> Result<(), String> {
        let native = place_type(&builder.locals, &value);
        match StoredOperation::select(&builder.program, ty, &native) {
            StoredOperation::Newtype(owner) => {
                let program = builder.program.clone();
                let inner = program.nominals[table_position(owner)]
                    .field_types
                    .first()
                    .ok_or("stored newtype has no underlying type")?;
                let inner_native = native_type(builder, inner)?;
                let value = appended_field(&value, FieldProjection::new(0, inner_native), self.span)?;
                self.value(builder, inner, value)
            }
            StoredOperation::Model(owner) => self.model(builder, ty, owner, value),
            StoredOperation::Union(owner) => self.union(builder, ty, owner, value),
            StoredOperation::Enumeration(owner) => self.enumeration(builder, ty, owner, value),
            StoredOperation::Optional => self.intrinsic(builder, ty, value),
            StoredOperation::Tuple => self.tuple(builder, ty, &native, value),
            StoredOperation::List => self.list(builder, ty, value),
            StoredOperation::Hashed => self.hashed(builder, ty, value),
            StoredOperation::Frozen => self.frozen(builder, ty, value),
            StoredOperation::Scalar => self.scalar(builder, ty, native, value),
        }
    }

    /// Begin the actual shape, borrow every stored field in identity order, then finish the model.
    fn model(&mut self, builder: &mut Builder, ty: &IncanType, owner: i64, value: Place) -> Result<(), String> {
        let data = selected_shape(self.dispatch.module, builder, ty)?;
        let program = builder.program.clone();
        let declaration = &program.nominals[table_position(owner)];
        let model = StoredModel::new(data, declaration);
        let shape = self.shape(builder, ty)?;
        let fields = self.metadata_list(builder, &shape, "fields")?;
        self.step(builder, &model.begin, &[shape], true)?;
        for field in model.fields() {
            let field = field?;
            let native = stored_field_type(
                builder.constructors(),
                builder.nominals(),
                builder.enums(),
                &builder.unions,
                declaration,
                table_position(field.position),
                &builder.intrinsics,
            )?;
            let projected = appended_field(&value, FieldProjection::new(field.position, native), self.span)?;
            let info = frozen_item(builder, &fields, field.metadata_index, self.span)?;
            self.step(builder, &field.callback, &[info, projected], true)?;
        }
        self.step(builder, &model.end, &[], false)
    }

    /// Select precisely the occupied enum variant and borrow its payloads in declared positions.
    fn enumeration(&mut self, builder: &mut Builder, ty: &IncanType, owner: i64, value: Place) -> Result<(), String> {
        let data = selected_shape(self.dispatch.module, builder, ty)?;
        let program = builder.program.clone();
        let enumeration = StoredEnumeration::new(data, ty, &program.enums, owner);
        let shape = self.shape(builder, ty)?;
        let variants = self.metadata_list(builder, &shape, "variants")?;
        for variant in enumeration.variants() {
            let variant = variant?;
            let next = builder.new_block(self.span);
            let take = builder.new_block(self.span);
            let cond = variant_condition(builder, &value, variant.position, self.span);
            builder.finish(TerminatorKind::SwitchBool(cond, next, take), self.span);
            let owners = builder.owned.clone();
            builder.select(take);
            let info = frozen_item(builder, &variants, variant.metadata_index, self.span)?;
            let fields = self.metadata_list(builder, &info, "fields")?;
            self.step(builder, &enumeration.begin, &[info], true)?;
            for field in variant.fields() {
                let native = native_type(builder, field.declared)?;
                let payload = variant_payload_place(&value, variant.position, field.position, native, self.span)?;
                let info = frozen_item(builder, &fields, field.metadata_index, self.span)?;
                self.step(builder, &field.callback, &[info, payload], true)?;
            }
            self.step(builder, &enumeration.end, &[], false)?;
            builder.owned = owners;
            builder.select(next);
        }
        builder.finish(TerminatorKind::Unreachable, self.span);
        Ok(())
    }

    /// Name the occupied union member before handing its actual value to its own stored walk.
    fn union(&mut self, builder: &mut Builder, ty: &IncanType, owner: i64, value: Place) -> Result<(), String> {
        for member in union_members(
            self.dispatch.module,
            &builder.program,
            &builder.unions,
            &builder.intrinsics,
            ty,
            owner,
        )? {
            let next = builder.new_block(self.span);
            let selected = builder.new_block(self.span);
            let occupied = variant_condition(builder, &value, member.slot, self.span);
            builder.finish(TerminatorKind::SwitchBool(occupied, next, selected), self.span);
            let owners = builder.owned.clone();
            builder.select(selected);
            let spelling = frozen_spelling(builder, member.spelling, self.span);
            self.step(builder, &union_member(), &[spelling], true)?;
            let value = variant_payload_place(&value, member.slot, 0, member.native, self.span)?;
            self.value(builder, member.declared, value)?;
            builder.owned = owners;
            builder.select(next);
        }
        builder.finish(TerminatorKind::Unreachable, self.span);
        Ok(())
    }

    /// Follow the checked Option payload while keeping both optional layers and the original borrow.
    fn intrinsic(&mut self, builder: &mut Builder, ty: &IncanType, value: Place) -> Result<(), String> {
        let selected = StoredOptional::select(ty)?;
        let missing = builder.new_block(self.span);
        let present = builder.new_block(self.span);
        let cond = variant_condition(builder, &value, 1, self.span);
        builder.finish(TerminatorKind::SwitchBool(cond, missing, present), self.span);
        let owners = builder.owned.clone();
        builder.select(missing);
        self.step(builder, &selected.missing, &[], false)?;
        builder.owned = owners;
        builder.select(present);
        let ty = native_type(builder, &selected.present.arguments[0])?;
        let payload = variant_payload_place(&value, 1, 0, ty, self.span)?;
        self.step(builder, &selected.present, &[payload], false)
    }

    /// Visit each tuple member using its independently checked declared type.
    fn tuple(&mut self, builder: &mut Builder, ty: &IncanType, native: &PlanType, value: Place) -> Result<(), String> {
        let IncanType::Tuple(types) = ty else {
            return Err("stored tuple has no checked element types".into());
        };
        let length = integer_local(builder, plan_index(types.len()), self.span);
        let kind = StoredSequenceKind::Tuple;
        self.begin_sequence(builder, kind, length)?;
        for (item, ty) in tuple_fields(&value, native, self.span)?.into_iter().zip(types) {
            self.step(builder, &StoredSequenceKind::tuple_element(ty), &[item], true)?;
        }
        self.step(builder, &kind.end(), &[], false)
    }

    /// Lend the list's slice without making a snapshot, then pass each actual element to the typed slot.
    fn list(&mut self, builder: &mut Builder, ty: &IncanType, value: Place) -> Result<(), String> {
        let IncanType::Generic { args, .. } = ty else {
            return Err("stored list has no checked element type".into());
        };
        let (view, element) = shared_list_view(builder, value, self.span)?;
        self.slice(builder, StoredSequenceKind::List, args, view, element)
    }

    /// Use the frozen owner's baked slice of elements or key/value pairs without copying entries.
    fn frozen(&mut self, builder: &mut Builder, ty: &IncanType, value: Place) -> Result<(), String> {
        let native = place_type(&builder.locals, &value);
        let frozen = FrozenStoredWalk::select(ty, &native, self.span)?;
        let receiver = stored_argument(builder, &value, &frozen.view.parameters[0], self.span)?;
        let view = temporary(builder, frozen.view.return_type.clone(), self.span);
        crate::calls::emit_instantiated_external(builder, frozen.view, vec![receiver], view.clone())?;
        self.slice(
            builder,
            frozen.kind,
            frozen.arguments,
            read_place(view, false, self.span),
            frozen.element,
        )
    }

    /// Walk a slice lent by either the live list or the frozen owner's exact storage.
    fn slice(
        &mut self,
        builder: &mut Builder,
        kind: StoredSequenceKind,
        types: &[IncanType],
        view: incan_mir_plan_native::Operand,
        element: PlanType,
    ) -> Result<(), String> {
        let length = temporary(builder, PlanType::Int, self.span);
        slice_length(builder, view.clone(), &element, length.clone(), self.span)?;
        let index = integer_local(builder, 0, self.span);
        self.begin_sequence(builder, kind, length.clone())?;
        let entry_callback = kind.entry(types)?;
        let head = builder.new_block(self.span);
        let body = builder.new_block(self.span);
        let end = builder.new_block(self.span);
        builder.finish(TerminatorKind::Goto(head), self.span);
        builder.select(head);
        let more = temporary(builder, PlanType::Bool, self.span);
        builder.emit(assign(
            more.clone(),
            RvalueKind::Binary(
                BinaryOp::Less,
                read_place(index.clone(), false, self.span),
                read_place(length, false, self.span),
            ),
            self.span,
        ));
        builder.finish(
            TerminatorKind::SwitchBool(read_place(more, false, self.span), end, body),
            self.span,
        );
        builder.select(body);
        let item = slice_element_place(
            builder,
            view,
            &element,
            read_place(index.clone(), false, self.span),
            self.span,
        )?;
        if kind == StoredSequenceKind::Dict {
            let entry = tuple_fields(&item, &element, self.span)?;
            self.step(builder, &entry_callback, &entry, true)?;
        } else {
            self.step(builder, &entry_callback, &[item], true)?;
        }
        builder.emit(assign(
            index.clone(),
            RvalueKind::Binary(
                BinaryOp::Add,
                read_place(index, false, self.span),
                literal(Constant::Int(1), self.span),
            ),
            self.span,
        ));
        builder.finish(TerminatorKind::Goto(head), self.span);
        builder.select(end);
        self.step(builder, &kind.end(), &[], false)
    }

    /// Visit each occupied hash entry through the standard borrowed iterator, with no snapshot of its storage.
    fn hashed(&mut self, builder: &mut Builder, ty: &IncanType, value: Place) -> Result<(), String> {
        let IncanType::Generic { base, args } = ty else {
            return Err("stored hashed collection has no checked arguments".into());
        };
        let native = place_type(&builder.locals, &value);
        let id = collections::from_str(base).ok_or("stored hashed collection lost its checked kind")?;
        let kind = StoredSequenceKind::collection(id)?;
        let entry_callback = kind.entry(args)?;
        let (item, option) = StoredHashWalk::item(kind, args)?;
        let references = self.dispatch.result_type(builder, &item)?;
        let option = self.dispatch.result_type(builder, &option)?;
        let abi = StoredHashWalk::select(&native, option, self.span)?;
        let receiver = crate::collections::borrow_collection(builder, &value, false, self.span)?;
        let length = temporary(builder, PlanType::Int, self.span);
        crate::calls::emit_instantiated_external(builder, abi.length, vec![receiver.clone()], length.clone())?;
        let state = temporary(builder, abi.start.return_type.clone(), self.span);
        crate::calls::emit_instantiated_external(builder, abi.start, vec![receiver], state.clone())?;
        self.begin_sequence(builder, kind, length)?;

        let head = builder.new_block(self.span);
        let body = builder.new_block(self.span);
        let end = builder.new_block(self.span);
        builder.finish(TerminatorKind::Goto(head), self.span);
        builder.select(head);
        let view = temporary(builder, abi.next.parameters[0].clone(), self.span);
        builder.emit(assign(view.clone(), RvalueKind::MutBorrow(state), self.span));
        let polled = temporary(builder, abi.next.return_type.clone(), self.span);
        crate::calls::emit_instantiated_external(
            builder,
            abi.next,
            vec![read_place(view, true, self.span)],
            polled.clone(),
        )?;
        let present = variant_condition(builder, &polled, 1, self.span);
        builder.finish(TerminatorKind::SwitchBool(present, end, body), self.span);
        let owners = builder.owned.clone();
        builder.select(body);
        let payload = variant_payload_place(&polled, 1, 0, references.clone(), self.span)?;
        if kind == StoredSequenceKind::Dict {
            let entry = tuple_fields(&payload, &references, self.span)?;
            self.step(builder, &entry_callback, &entry, true)?;
        } else {
            self.step(builder, &entry_callback, &[payload], true)?;
        }
        drop_owned(builder, polled.local, self.span);
        builder.finish(TerminatorKind::Goto(head), self.span);
        builder.owned = owners;
        builder.select(end);
        drop_owned(builder, polled.local, self.span);
        self.step(builder, &kind.end(), &[], false)
    }

    /// Convert scalars to the exact protocol carrier, propagating the callback result unchanged.
    fn scalar(&mut self, builder: &mut Builder, ty: &IncanType, native: PlanType, value: Place) -> Result<(), String> {
        let scalar = StoredScalar::select(ty, &native)?;
        if let Some((precision, scale)) = scalar.decimal {
            let value = crate::stored_decimals::walk_value(builder, &value, precision, scale, self.span)?;
            return self.step(builder, &scalar.callback, &[value], false);
        }
        if native == PlanType::Unit {
            return self.step(builder, &scalar.callback, &[], false);
        }
        let requested = scalar.native;
        let argument = if native == requested {
            value
        } else {
            let cast = temporary(builder, requested.clone(), self.span);
            builder.emit(assign(
                cast.clone(),
                RvalueKind::NumericCast(read_place(value, false, self.span), native, requested),
                self.span,
            ));
            cast
        };
        self.step(builder, &scalar.callback, &[argument], false)
    }

    /// Read the complete shape through the same accessor that an associated shape call uses.
    fn shape(&self, builder: &mut Builder, ty: &IncanType) -> Result<Place, String> {
        let carrier = shape_carrier(builder)?;
        let output = temporary(builder, carrier.clone(), self.span);
        emit_shape(self.dispatch.module, builder, ty, output.clone(), carrier, self.span)?;
        Ok(output)
    }

    /// Lend the checked sequence-kind value to the begin event.
    fn begin_sequence(&mut self, builder: &mut Builder, kind: StoredSequenceKind, length: Place) -> Result<(), String> {
        let callback = kind.begin();
        if kind == StoredSequenceKind::Dict {
            self.step(builder, &callback, &[length], true)
        } else {
            let tag = sequence_kind(builder, kind.tag(), self.span)?;
            self.step(builder, &callback, &[tag, length], true)
        }
    }

    /// Read a frozen table field using its retained place and declaration coordinate.
    fn metadata_list(&self, builder: &Builder, owner: &Place, name: &str) -> Result<Place, String> {
        metadata_field(builder, owner, name, self.span)
    }

    /// Route failed callbacks straight to the common result. Only success reaches the next callback.
    fn step(
        &mut self,
        builder: &mut Builder,
        callback: &StoredCallback<'_>,
        arguments: &[Place],
        continues: bool,
    ) -> Result<(), String> {
        let call = self.dispatch.call_selected(builder, callback, arguments, self.span)?;
        if place_type(&builder.locals, &call) != self.result {
            return Err("stored walker callback changed its checked failure type".into());
        }
        replace_owned_destination(
            builder,
            self.output.clone(),
            RvalueKind::Use(read_place(call, true, self.span)),
            self.span,
        );
        if continues {
            let next = builder.new_block(self.span);
            let condition = variant_condition(builder, &self.output, 0, self.span);
            builder.finish(TerminatorKind::SwitchBool(condition, self.done, next), self.span);
            builder.select(next);
        } else {
            builder.finish(TerminatorKind::Goto(self.done), self.span);
        }
        if continues {
            drop_owned(builder, self.output.local, self.span);
        }
        Ok(())
    }

    /// Every predecessor has initialized the result exactly once.
    fn finish(self, builder: &mut Builder) {
        builder.select(self.done);
        if !builder.owned.contains(&self.output.local) {
            builder.owned.push(self.output.local);
        }
    }
}

/// Construct one exact SequenceKind from the primitive reflection declaration.
pub(super) fn sequence_kind(builder: &mut Builder, name: &str, span: &SourceSpan) -> Result<Place, String> {
    let (owner, declaration) = builder
        .enums()
        .iter()
        .enumerate()
        .find(|(_, declaration)| {
            declaration.canonical.declaration_name == "SequenceKind"
                && primitive_reflection_identity(&declaration.canonical)
        })
        .ok_or("stored sequence has no checked SequenceKind")?;
    let variant = declaration
        .variants
        .iter()
        .position(|variant| variant.name == name)
        .ok_or("stored sequence has no checked kind")?;
    let owner = plan_index(owner);
    let native = PlanType::Enum(owner, declaration.name.clone());
    let kind = temporary(builder, native, span);
    replace_owned_destination(
        builder,
        kind.clone(),
        RvalueKind::Enum(owner, plan_index(variant), Vec::new()),
        span,
    );
    Ok(kind)
}

/// Follow a member of an authenticated metadata carrier without copying its frozen contents.
pub(super) fn metadata_field(builder: &Builder, place: &Place, name: &str, span: &SourceSpan) -> Result<Place, String> {
    let held = place_type(&builder.locals, place);
    let (native, place) = if let Ok((referent, _)) = reference_contract(&held) {
        (referent.clone(), dereferenced_place(place, referent, span)?)
    } else {
        (held, place.clone())
    };
    let (slot, ty) = metadata_slot(builder.nominals(), &native, name)?;
    let ty = native_type(builder, ty)?;
    appended_field(&place, FieldProjection::new(plan_index(slot), ty), span)
}

/// Borrow an entry in the shared static table by checked ordinal.
pub(super) fn frozen_item(
    builder: &mut Builder,
    fields: &Place,
    index: i64,
    span: &SourceSpan,
) -> Result<Place, String> {
    let declaration = frozen_item_declaration(&place_type(&builder.locals, fields), span)?;
    let argument = stored_argument(builder, fields, &declaration.parameters[0], span)?;
    let output = temporary(builder, declaration.return_type.clone(), span);
    crate::calls::emit_instantiated_external(
        builder,
        declaration,
        vec![argument, literal(Constant::Int(index), span)],
        output.clone(),
    )?;
    Ok(output)
}

/// Borrow an immutable metadata table entry under the same ABI at declaration and at its indexed read.
pub(super) fn frozen_item_declaration(ty: &PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let PlanType::FrozenCollection(_, elements) = ty else {
        return Err("stored metadata table is not frozen".into());
    };
    let [element] = elements.as_slice() else {
        return Err("stored metadata table has no checked element type".into());
    };
    Ok(ExternalFunction {
        path: "incan_native_runtime::borrow_frozen_list".into(),
        type_arguments: vec![element.clone()],
        parameters: vec![shared_receiver_type(ty.clone())?, PlanType::Int],
        return_type: shared_receiver_type(element.clone())?,
        span: span.clone(),
    })
}

/// Retain an exact loop length or constant payload count as an Incan int.
fn integer_local(builder: &mut Builder, value: i64, span: &SourceSpan) -> Place {
    let local = temporary(builder, PlanType::Int, span);
    builder.emit(assign(
        local.clone(),
        RvalueKind::Use(literal(Constant::Int(value), span)),
        span,
    ));
    local
}
