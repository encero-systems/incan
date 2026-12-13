//! Fill a reached walk with ordered, duckborrowed calls to its checked walker.

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib::stored_value as slots;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{
    BinaryOp, Constant, ExternalFunction, FieldProjection, OperandKind, Place, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, assign,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, MethodTarget, Operand as BodyOperand, Place as SourcePlace, nominal_carrier_key,
};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind, generic};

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
use crate::numerics::numeric_carrier;
use crate::options::{replace_owned_destination, variant_condition};
use crate::plan_indices::{plan_index, table_position};
use crate::slice_inputs::{shared_list_view, slice_element_place, slice_length};
use crate::stored_dispatch::{StoredDispatch, native_type, stored_argument};
use crate::stored_members::{
    closed_receiver, emit_shape, frozen_spelling, primitive_reflection_identity, selected_shape,
    selects_generated_member, shape_carrier, union_members,
};
use crate::stored_types::{result_variants, stored_variant_payload};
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
    let Some(identity) = target.canonical.as_ref().filter(|identity| {
        identity.kind == SemanticSourceTargetKind::Method
            && identity.declaration_name == member
            && primitive_reflection_identity(identity)
    }) else {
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
    if let Some(owner) = nominal_owner(module, owner) {
        let identity = crate::method_calls::owner_identity(module, &owner)?;
        let base = nominal_carrier_key(&identity).ok_or("stored value has no checked nominal key")?;
        let args = match owner {
            PlanType::Model(index, _) => &builder.nominals()[table_position(index)].native_type_arguments,
            PlanType::Enum(index, _) => &builder.enums()[table_position(index)].native_type_arguments,
            _ => return Err("invalid stored nominal carrier".into()),
        };
        return Ok(if args.is_empty() {
            IncanType::Named(base)
        } else {
            generic(base, args.to_vec())
        });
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
        match native {
            PlanType::Model(owner, _) => {
                let declaration = &builder.nominals()[table_position(owner)];
                if declaration.canonical.kind == SemanticSourceTargetKind::Newtype {
                    let inner = declaration
                        .field_types
                        .first()
                        .ok_or("stored newtype has no underlying type")?
                        .clone();
                    let inner_native = native_type(builder, &inner)?;
                    let value = appended_field(&value, FieldProjection::new(0, inner_native), self.span)?;
                    self.value(builder, &inner, value)
                } else {
                    self.model(builder, ty, owner, value)
                }
            }
            PlanType::Enum(owner, _) if ty.is_union() => self.union(builder, ty, owner, value),
            PlanType::Enum(owner, _)
                if table_position(owner) < builder.enums().len() || result_variants(ty).is_some() =>
            {
                self.enumeration(builder, ty, owner, value)
            }
            PlanType::Enum(..) => self.intrinsic(builder, ty, value),
            PlanType::Tuple(_) => self.tuple(builder, ty, &native, value),
            PlanType::List(..) | PlanType::SliceRef(_) if collection(ty, CollectionTypeId::List) => {
                self.list(builder, ty, value)
            }
            PlanType::Set(..) | PlanType::SetRef(..) | PlanType::Dict(..) | PlanType::DictRef(..) => {
                self.hashed(builder, ty, value)
            }
            PlanType::FrozenCollection(..) => self.frozen(builder, ty, value),
            _ => self.scalar(builder, ty, native, value),
        }
    }

    /// Begin the actual shape, borrow every stored field in identity order, then finish the model.
    fn model(&mut self, builder: &mut Builder, ty: &IncanType, owner: i64, value: Place) -> Result<(), String> {
        let data = selected_shape(self.dispatch.module, builder, ty)?;
        let shape = self.shape(builder, ty)?;
        let fields = self.metadata_list(builder, &shape, "fields")?;
        self.step(builder, slots::BEGIN_MODEL, &[], &[shape], true)?;
        for (index, metadata) in data.root.fields.iter().enumerate() {
            let slot = table_position(metadata.position);
            let declared = builder.nominals()[table_position(owner)]
                .field_types
                .get(slot)
                .ok_or("stored model field is outside the checked layout")?
                .clone();
            let native = stored_field_type(
                builder.constructors(),
                builder.nominals(),
                builder.enums(),
                &builder.unions,
                &builder.nominals()[table_position(owner)],
                slot,
                &builder.intrinsics,
            )?;
            let projected = appended_field(&value, FieldProjection::new(metadata.position, native), self.span)?;
            let info = frozen_item(builder, &fields, plan_index(index), self.span)?;
            self.step(builder, slots::FIELD, &[declared], &[info, projected], true)?;
        }
        self.step(builder, slots::END_MODEL, &[], &[], false)
    }

    /// Select precisely the occupied enum variant and borrow its payloads in declared positions.
    fn enumeration(&mut self, builder: &mut Builder, ty: &IncanType, owner: i64, value: Place) -> Result<(), String> {
        let data = selected_shape(self.dispatch.module, builder, ty)?;
        let shape = self.shape(builder, ty)?;
        let variants = self.metadata_list(builder, &shape, "variants")?;
        for (variant, metadata) in data.root.variants.iter().enumerate() {
            let (slot, field_types) = stored_variant_payload(ty, builder.enums(), owner, &metadata.name)?;
            let next = builder.new_block(self.span);
            let take = builder.new_block(self.span);
            let cond = variant_condition(builder, &value, slot, self.span);
            builder.finish(TerminatorKind::SwitchBool(cond, next, take), self.span);
            let owners = builder.owned.clone();
            builder.select(take);
            let info = frozen_item(builder, &variants, plan_index(variant), self.span)?;
            let fields = self.metadata_list(builder, &info, "fields")?;
            self.step(builder, slots::BEGIN_VARIANT, &[], &[info], true)?;
            for (position, declared) in field_types.into_iter().enumerate() {
                let native = native_type(builder, &declared)?;
                let position = plan_index(position);
                let payload = variant_payload_place(&value, slot, position, native, self.span)?;
                let info = frozen_item(builder, &fields, position, self.span)?;
                self.step(builder, slots::FIELD, &[declared], &[info, payload], true)?;
            }
            self.step(builder, slots::END_VARIANT, &[], &[], false)?;
            builder.owned = owners;
            builder.select(next);
        }
        builder.finish(TerminatorKind::Unreachable, self.span);
        Ok(())
    }

    /// Name the occupied union member before handing its actual value to its own stored walk.
    fn union(&mut self, builder: &mut Builder, ty: &IncanType, owner: i64, value: Place) -> Result<(), String> {
        for member in union_members(self.dispatch.module, builder, ty, owner)? {
            let next = builder.new_block(self.span);
            let selected = builder.new_block(self.span);
            let occupied = variant_condition(builder, &value, member.slot, self.span);
            builder.finish(TerminatorKind::SwitchBool(occupied, next, selected), self.span);
            let owners = builder.owned.clone();
            builder.select(selected);
            let spelling = frozen_spelling(builder, member.spelling, self.span);
            self.step(builder, slots::MEMBER, &[], &[spelling], true)?;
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
        let IncanType::Generic { base, args } = ty else {
            return Err("stored intrinsic receiver has no checked arguments".into());
        };
        let [inner] = args.as_slice() else {
            return Err("stored walk of this intrinsic carrier is unavailable".into());
        };
        if collections::from_str(base) != Some(CollectionTypeId::Option) {
            return Err("stored walk of this intrinsic carrier is unavailable".into());
        }
        let missing = builder.new_block(self.span);
        let present = builder.new_block(self.span);
        let cond = variant_condition(builder, &value, 1, self.span);
        builder.finish(TerminatorKind::SwitchBool(cond, missing, present), self.span);
        let owners = builder.owned.clone();
        builder.select(missing);
        self.step(builder, slots::NONE, &[], &[], false)?;
        builder.owned = owners;
        builder.select(present);
        let ty = native_type(builder, inner)?;
        let payload = variant_payload_place(&value, 1, 0, ty, self.span)?;
        self.step(builder, slots::SOME, std::slice::from_ref(inner), &[payload], false)
    }

    /// Visit each tuple member using its independently checked declared type.
    fn tuple(&mut self, builder: &mut Builder, ty: &IncanType, native: &PlanType, value: Place) -> Result<(), String> {
        let IncanType::Tuple(types) = ty else {
            return Err("stored tuple has no checked element types".into());
        };
        let length = integer_local(builder, plan_index(types.len()), self.span);
        self.begin_sequence(builder, "Tuple", length)?;
        for (item, ty) in tuple_fields(&value, native, self.span)?.into_iter().zip(types) {
            self.step(builder, slots::ELEMENT, std::slice::from_ref(ty), &[item], true)?;
        }
        self.step(builder, slots::END_SEQUENCE, &[], &[], false)
    }

    /// Lend the list's slice without making a snapshot, then pass each actual element to the typed slot.
    fn list(&mut self, builder: &mut Builder, ty: &IncanType, value: Place) -> Result<(), String> {
        let IncanType::Generic { args, .. } = ty else {
            return Err("stored list has no checked element type".into());
        };
        let [element_type] = args.as_slice() else {
            return Err("stored list has invalid type arity".into());
        };
        let (view, element) = shared_list_view(builder, value, self.span)?;
        self.slice(builder, "List", [element_type].as_slice(), view, element)
    }

    /// Use the frozen owner's baked slice of elements or key/value pairs without copying entries.
    fn frozen(&mut self, builder: &mut Builder, ty: &IncanType, value: Place) -> Result<(), String> {
        let IncanType::Generic { base, args } = ty else {
            return Err("stored frozen collection has no checked type arguments".into());
        };
        let native = place_type(&builder.locals, &value);
        let PlanType::FrozenCollection(_, elements) = &native else {
            return Err("stored frozen collection lost its native layout".into());
        };
        let (kind, path, element) = match (collections::from_str(base), args.as_slice(), elements.as_slice()) {
            (Some(CollectionTypeId::FrozenList), [_], [element]) => (
                "List",
                "incan_std_primitives::frozen::FrozenList::as_slice",
                element.clone(),
            ),
            (Some(CollectionTypeId::FrozenSet), [_], [element]) => (
                "Set",
                "incan_std_primitives::frozen::FrozenSet::as_slice",
                element.clone(),
            ),
            (Some(CollectionTypeId::FrozenDict), [key, value], [key_type, value_type]) => (
                "Dict",
                "incan_std_primitives::frozen::FrozenDict::as_slice",
                PlanType::Tuple(vec![
                    crate::tuples::tuple_element(key_type, key)?,
                    crate::tuples::tuple_element(value_type, value)?,
                ]),
            ),
            _ => return Err("stored frozen collection has invalid kind or arity".into()),
        };
        let reference = shared_receiver_type(native.clone())?;
        let receiver = stored_argument(builder, &value, &reference, self.span)?;
        let slice = PlanType::SliceRef(vec![element.clone()]);
        let view = temporary(builder, slice.clone(), self.span);
        crate::calls::instantiated_external_call(
            builder,
            path,
            elements.clone(),
            vec![reference],
            slice,
            vec![receiver],
            view.clone(),
            self.span,
        )?;
        let args = args.iter().collect::<Vec<_>>();
        self.slice(builder, kind, &args, read_place(view, false, self.span), element)
    }

    /// Walk a slice lent by either the live list or the frozen owner's exact storage.
    fn slice(
        &mut self,
        builder: &mut Builder,
        kind: &str,
        types: &[&IncanType],
        view: incan_mir_plan_native::Operand,
        element: PlanType,
    ) -> Result<(), String> {
        let length = temporary(builder, PlanType::Int, self.span);
        slice_length(builder, view.clone(), &element, length.clone(), self.span)?;
        let index = integer_local(builder, 0, self.span);
        if kind == "Dict" {
            self.step(builder, slots::BEGIN_DICT, &[], &[length.clone()], true)?;
        } else {
            self.begin_sequence(builder, kind, length.clone())?;
        }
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
        if let [element_type] = types {
            self.step(
                builder,
                slots::ELEMENT,
                std::slice::from_ref(*element_type),
                &[item],
                true,
            )?;
        } else if let [key, value] = types {
            let entry = tuple_fields(&item, &element, self.span)?;
            self.step(builder, slots::ENTRY, &[(*key).clone(), (*value).clone()], &entry, true)?;
        } else {
            return Err("stored sequence item has invalid type arity".into());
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
        let end = if kind == "Dict" {
            slots::END_DICT
        } else {
            slots::END_SEQUENCE
        };
        self.step(builder, end, &[], &[], false)
    }

    /// Visit each occupied hash entry through the standard borrowed iterator, with no snapshot of its storage.
    fn hashed(&mut self, builder: &mut Builder, ty: &IncanType, value: Place) -> Result<(), String> {
        use crate::collections::{borrow_collection, collection_arguments, collection_call, collection_reference};

        let IncanType::Generic { args, .. } = ty else {
            return Err("stored hashed collection has no checked arguments".into());
        };
        let native = place_type(&builder.locals, &value);
        let reference = collection_reference(&native, false);
        let receiver = borrow_collection(builder, &value, false, self.span)?;
        let length = temporary(builder, PlanType::Int, self.span);
        collection_call(
            builder,
            &native,
            "length",
            vec![reference.clone()],
            PlanType::Int,
            vec![receiver.clone()],
            length.clone(),
            self.span,
        )?;
        let iterator_type = PlanType::HashedIterator(collection_arguments(&native));
        let state = temporary(builder, iterator_type.clone(), self.span);
        crate::calls::instantiated_external_call(
            builder,
            "core::iter::IntoIterator::into_iter",
            vec![reference.clone()],
            vec![reference],
            iterator_type.clone(),
            vec![receiver],
            state.clone(),
            self.span,
        )?;

        let mut elements = args.iter().map(|ty| IncanType::Ref(Box::new(ty.clone())));
        let item = match args.as_slice() {
            [_] => {
                self.begin_sequence(builder, "Set", length)?;
                elements.next().ok_or("stored set iterator lacks its element")?
            }
            [_, _] => {
                self.step(builder, slots::BEGIN_DICT, &[], &[length], true)?;
                IncanType::Tuple(elements.collect())
            }
            _ => return Err("stored hashed collection has invalid arity".into()),
        };
        let references = self.dispatch.result_type(builder, &item)?;
        let option = generic(collections::as_str(CollectionTypeId::Option).into(), vec![item]);
        let option = self.dispatch.result_type(builder, &option)?;

        let head = builder.new_block(self.span);
        let body = builder.new_block(self.span);
        let end = builder.new_block(self.span);
        builder.finish(TerminatorKind::Goto(head), self.span);
        builder.select(head);
        let view_type = PlanType::ScalarMutRef(vec![iterator_type.clone()]);
        let view = temporary(builder, view_type.clone(), self.span);
        builder.emit(assign(view.clone(), RvalueKind::MutBorrow(state), self.span));
        let polled = temporary(builder, option.clone(), self.span);
        crate::calls::instantiated_external_call(
            builder,
            "core::iter::Iterator::next",
            vec![iterator_type],
            vec![view_type],
            option,
            vec![read_place(view, true, self.span)],
            polled.clone(),
            self.span,
        )?;
        let present = variant_condition(builder, &polled, 1, self.span);
        builder.finish(TerminatorKind::SwitchBool(present, end, body), self.span);
        let owners = builder.owned.clone();
        builder.select(body);
        let payload = variant_payload_place(&polled, 1, 0, references.clone(), self.span)?;
        if args.len() == 1 {
            self.step(builder, slots::ELEMENT, args, &[payload], true)?;
        } else {
            let entry = tuple_fields(&payload, &references, self.span)?;
            self.step(builder, slots::ENTRY, args, &entry, true)?;
        }
        drop_owned(builder, polled.local, self.span);
        builder.finish(TerminatorKind::Goto(head), self.span);
        builder.owned = owners;
        builder.select(end);
        drop_owned(builder, polled.local, self.span);
        let slot = if args.len() == 1 {
            slots::END_SEQUENCE
        } else {
            slots::END_DICT
        };
        self.step(builder, slot, &[], &[], false)
    }

    /// Convert scalars to the exact protocol carrier, propagating the callback result unchanged.
    fn scalar(&mut self, builder: &mut Builder, ty: &IncanType, native: PlanType, value: Place) -> Result<(), String> {
        if let IncanType::Decimal { precision, scale } = ty {
            let value = crate::stored_decimals::walk_value(builder, &value, *precision, *scale, self.span)?;
            return self.step(builder, slots::DECIMAL, &[], &[value], false);
        }
        if native == PlanType::Unit {
            return self.step(builder, slots::NONE, &[], &[], false);
        }
        let (slot, requested) = match native {
            PlanType::Bool => (slots::BOOL, PlanType::Bool),
            PlanType::String | PlanType::FrozenStr => (slots::STR, native.clone()),
            PlanType::List(incan_mir_plan_native::ListLeaf::U8, 1) | PlanType::FrozenBytes => {
                (slots::BYTES, native.clone())
            }
            PlanType::U128 => (slots::UNSIGNED, native.clone()),
            PlanType::Float | PlanType::F32 | PlanType::F64 => (slots::FLOAT, PlanType::F64),
            ref native if numeric_carrier(native) => (slots::INTEGER, PlanType::I128),
            _ => return Err(format!("stored scalar walk is unavailable for {ty}")),
        };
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
        self.step(builder, slot, &[], &[argument], false)
    }

    /// Read the complete shape through the same accessor that an associated shape call uses.
    fn shape(&self, builder: &mut Builder, ty: &IncanType) -> Result<Place, String> {
        let carrier = shape_carrier(builder)?;
        let output = temporary(builder, carrier.clone(), self.span);
        emit_shape(self.dispatch.module, builder, ty, output.clone(), carrier, self.span)?;
        Ok(output)
    }

    /// Lend the checked sequence-kind value to the begin event.
    fn begin_sequence(&mut self, builder: &mut Builder, name: &str, length: Place) -> Result<(), String> {
        let kind = sequence_kind(builder, name, self.span)?;
        self.step(builder, slots::BEGIN_SEQUENCE, &[], &[kind, length], true)
    }

    /// Read a frozen table field using its retained place and declaration coordinate.
    fn metadata_list(&self, builder: &Builder, owner: &Place, name: &str) -> Result<Place, String> {
        metadata_field(builder, owner, name, self.span)
    }

    /// Route failed callbacks straight to the common result. Only success reaches the next callback.
    fn step(
        &mut self,
        builder: &mut Builder,
        member: &str,
        types: &[IncanType],
        arguments: &[Place],
        continues: bool,
    ) -> Result<(), String> {
        let call = self.dispatch.call(builder, member, types, arguments, self.span)?;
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
    let PlanType::Model(owner, _) = native else {
        return Err("stored metadata projection needs a model layout".into());
    };
    let declaration = &builder.nominals()[table_position(owner)];
    let slot = declaration
        .fields
        .iter()
        .position(|field| field == name)
        .ok_or_else(|| format!("stored metadata lacks the {name} field"))?;
    let ty = native_type(builder, &declaration.field_types[slot])?;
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

/// Distinguish declared collection kinds that share a native sequence layout, including bytes.
fn collection(ty: &IncanType, expected: CollectionTypeId) -> bool {
    matches!(ty, IncanType::Generic { base, .. } if collections::from_str(base) == Some(expected))
}
