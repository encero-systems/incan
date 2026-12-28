//! Lend element storage to display, including when a static guard owns the collection.

use incan_lang::lang::types::collections::{self as collection_types, CollectionTypeId};
use incan_mir_plan_native::{
    ExternalFunction, FieldProjection, Operand, OperandKind, Place, PlanType, SourceSpan, place as plan_place,
};
use incan_semantics_core::body_ir::{
    Constant as SourceConstant, Operand as SourceOperand, Place as SourcePlace, PlaceElem,
};

use crate::checked_values::scalar_operand;
use crate::collections::{borrow_collection, collection_arguments, is_collection};
use crate::dictionary_key_text::dictionary_key_text;
use crate::element_borrows::shared_list_element;
use crate::explicit_arguments::reference_contract;
use crate::frame::{Builder, appended_field, dereferenced_place, place_type, read_place, temporary, value_type};
use crate::frozen_key_probes::{borrow_dictionary_value, borrow_frozen_receiver, needs_key_predicate};
use crate::hashed_lookups::KeyProbe;
use crate::layout_types::shared_receiver_type;
use crate::lists::{is_list, list_element, require_list_shape};
use crate::models::field_steps;
use crate::operand_borrows::{borrow_str_operand, borrow_text_operand, string_reference_slice};
use crate::plan_indices::plan_index;
use crate::slice_inputs::slice_element;
use crate::static_observations::StaticObservation;

/// One storage step, with its source index preserved until the caller evaluates the lookup arguments.
enum SharedStep<'a> {
    Field(FieldProjection),
    Deref(PlanType),
    List(&'a SourceOperand),
    Dictionary(&'a SourceOperand, PlanType),
}

/// A checked path that can be observed through shared storage. No lookup is evaluated until the full path is known.
pub(crate) struct SharedDisplayPath<'a> {
    steps: Vec<SharedStep<'a>>,
    selected: PlanType,
}

impl<'a> SharedDisplayPath<'a> {
    /// Select a local's indexed storage, leaving value-producing projections such as slices to their ordinary read.
    pub(crate) fn local(
        builder: &mut Builder,
        source: &'a SourcePlace,
        span: &SourceSpan,
    ) -> Result<Option<Place>, String> {
        let Some(local) = source.local_id() else {
            return Ok(None);
        };
        let root = plan_place(builder.plan_local(local), span);
        let Some(path) = Self::select(builder, place_type(&builder.locals, &root), &source.projection)? else {
            return Ok(None);
        };
        let inputs = path.inputs(builder, false, span)?;
        path.project(builder, root, inputs.into_iter().map(|(_, operand)| operand), span)
            .map(Some)
    }

    /// Prepare lookup operands in the caller, then borrow indexed static storage and return only the formatted text.
    pub(crate) fn with_static(
        builder: &mut Builder,
        source: &'a SourcePlace,
        span: &SourceSpan,
        display: impl FnOnce(&mut Builder, Place) -> Result<Place, String>,
    ) -> Result<Option<Place>, String> {
        Self::with_static_action(
            builder,
            source,
            span,
            PlanType::String,
            Vec::new(),
            structured_display_type,
            |frame, selected, _| {
                let text = display(frame, selected)?;
                Ok(read_place(text, true, span))
            },
        )
    }

    /// Observe indexed static storage under its guard, passing caller-evaluated inputs to the action and returning
    /// only its declared result. Input loans end with this call; a reference into the guarded storage cannot escape.
    pub(crate) fn with_static_action(
        builder: &mut Builder,
        source: &'a SourcePlace,
        span: &SourceSpan,
        result: PlanType,
        inputs: Vec<(PlanType, Operand)>,
        accepts: impl FnOnce(&PlanType) -> bool,
        action: impl FnOnce(&mut Builder, Place, Vec<Operand>) -> Result<Operand, String>,
    ) -> Result<Option<Place>, String> {
        if source.global().is_none() || !source.projection.iter().any(|step| matches!(step, PlaceElem::Index(_))) {
            return Ok(None);
        }
        let Some(observation) = StaticObservation::for_root(builder, source, span)? else {
            return Ok(None);
        };
        let Some(path) = Self::select(builder, observation.selected.clone(), &source.projection)? else {
            return Ok(None);
        };
        if !accepts(&path.selected) {
            return Ok(None);
        }
        let mut parameters = Vec::new();
        let mut arguments = Vec::new();
        for (ty, value) in path.inputs(builder, true, span)? {
            if matches!(value.kind, OperandKind::Literal(_)) {
                arguments.push(value);
            } else {
                arguments.push(read_place(
                    plan_place(plan_index(parameters.len()) + 2, span),
                    false,
                    span,
                ));
                parameters.push((ty, value));
            }
        }
        let mut action_inputs = Vec::with_capacity(inputs.len());
        for (ty, value) in inputs {
            action_inputs.push(read_place(
                plan_place(plan_index(parameters.len()) + 2, span),
                true,
                span,
            ));
            parameters.push((ty, value));
        }
        let output = observation.emit(builder, result, parameters, span, |frame, root| {
            let selected = path.project(frame, root, arguments.into_iter(), span)?;
            action(frame, selected, action_inputs)
        })?;
        Ok(Some(output))
    }

    /// Resolve the complete path using the same structural layout and list shapes as the ordinary lowering.
    fn select(builder: &Builder, mut ty: PlanType, projection: &'a [PlaceElem]) -> Result<Option<Self>, String> {
        let mut steps = Vec::new();
        for step in projection {
            match step {
                PlaceElem::Index(index) if is_list(&ty) || slice_element(&ty).is_some() => {
                    ty = if let Some(element) = slice_element(&ty) {
                        element
                    } else {
                        let (leaf, depth) = require_list_shape(&ty, "invalid display list projection")?;
                        list_element(&leaf, depth)
                    };
                    steps.push(SharedStep::List(index));
                }
                PlaceElem::Index(index) if let Some([element]) = frozen_elements(&ty, CollectionTypeId::FrozenList) => {
                    ty = element.clone();
                    steps.push(SharedStep::List(index));
                }
                PlaceElem::Index(index) if is_dictionary(&ty) => {
                    let [key, value] = dictionary_types(&ty)?;
                    steps.push(SharedStep::Dictionary(index, key));
                    ty = value;
                }
                PlaceElem::Index(_)
                    if !matches!(
                        ty,
                        PlanType::Tuple(_) | PlanType::TupleRef(_) | PlanType::TupleMutRef(_)
                    ) =>
                {
                    return Ok(None);
                }
                PlaceElem::Slice { .. } => return Ok(None),
                PlaceElem::Deref => {
                    if let Ok((referent, _)) = reference_contract(&ty) {
                        ty = referent;
                        steps.push(SharedStep::Deref(ty.clone()));
                    }
                }
                _ => {
                    for field in field_steps(builder.tables(), &ty, step)? {
                        ty = field.ty.clone();
                        steps.push(SharedStep::Field(field));
                    }
                }
            }
        }
        Ok(Some(Self { steps, selected: ty }))
    }

    /// Evaluate indices and borrow key probes once, before traversing collection storage.
    fn inputs(
        &self,
        builder: &mut Builder,
        across_guard: bool,
        span: &SourceSpan,
    ) -> Result<Vec<(PlanType, Operand)>, String> {
        self.steps
            .iter()
            .filter_map(|step| match step {
                SharedStep::List(index) => {
                    Some(scalar_operand(builder, index, span).map(|operand| (PlanType::Int, operand)))
                }
                SharedStep::Dictionary(index, key) => Some(dictionary_probe(builder, index, key, across_guard, span)),
                _ => None,
            })
            .collect()
    }

    /// Traverse the original storage. The prepared lookup operands belong to the frame that owns this traversal.
    fn project(
        self,
        builder: &mut Builder,
        mut place: Place,
        mut inputs: impl Iterator<Item = Operand>,
        span: &SourceSpan,
    ) -> Result<Place, String> {
        for step in self.steps {
            place = match step {
                SharedStep::Field(field) => appended_field(&place, field, span)?,
                SharedStep::Deref(ty) if place_type(&builder.locals, &place) != ty => {
                    dereferenced_place(&place, ty, span)?
                }
                SharedStep::Deref(_) => place,
                SharedStep::List(_) => {
                    let index = inputs.next().ok_or("missing checked display index")?;
                    list_element_place(builder, place, index, span)?
                }
                SharedStep::Dictionary(..) => {
                    let key = inputs.next().ok_or("missing checked display key")?;
                    dictionary_element(builder, place, key, span)?
                }
            };
        }
        Ok(place)
    }
}

/// Identify storage that displays as a structure or through its checked nominal contract.
pub(crate) fn structured_display_type(ty: &PlanType) -> bool {
    is_list(ty)
        || is_collection(ty)
        || matches!(
            ty,
            PlanType::Tuple(_)
                | PlanType::TupleRef(_)
                | PlanType::TupleMutRef(_)
                | PlanType::FrozenCollection(..)
                | PlanType::FrozenCollectionRef(..)
                | PlanType::Model(..)
                | PlanType::Enum(..)
                | PlanType::EnumRef(..)
        )
}

/// Return the checked element types of the chosen frozen wrapper, for owned storage or a shared view.
fn frozen_elements(ty: &PlanType, expected: CollectionTypeId) -> Option<&[PlanType]> {
    match ty {
        PlanType::FrozenCollection(name, elements) | PlanType::FrozenCollectionRef(name, elements)
            if collection_types::from_str(name) == Some(expected) =>
        {
            Some(elements)
        }
        _ => None,
    }
}

/// Recognize a dictionary owner or receiver without admitting a set.
fn is_dictionary(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::Dict(..) | PlanType::DictRef(..) | PlanType::DictMutRef(..)
    ) || frozen_elements(ty, CollectionTypeId::FrozenDict).is_some()
}

/// Extract the checked key and value carriers for a borrowed dictionary lookup.
fn dictionary_types(ty: &PlanType) -> Result<[PlanType; 2], String> {
    if let Some([key, value]) = frozen_elements(ty, CollectionTypeId::FrozenDict) {
        return Ok([key.clone(), value.clone()]);
    }
    collection_arguments(ty)
        .try_into()
        .map_err(|_| "invalid display dictionary projection".into())
}

/// A literal can use a string slice in either frame. An evaluated key crossing a guard's signature uses a checked
/// String borrow, since an internal string slice cannot be a source-frame parameter.
fn dictionary_probe(
    builder: &mut Builder,
    index: &SourceOperand,
    key: &PlanType,
    across_guard: bool,
    span: &SourceSpan,
) -> Result<(PlanType, Operand), String> {
    if matches!(key, PlanType::String | PlanType::StaticText | PlanType::FrozenStr) {
        if across_guard && !matches!(index, SourceOperand::Constant(SourceConstant::Str(_))) {
            return Ok((PlanType::StringRef, borrow_text_operand(builder, index, span)?));
        }
        return Ok((PlanType::StrRef, borrow_str_operand(builder, index, span)?));
    }
    let probe = KeyProbe::stored(key)?;
    let operand = probe.lend(builder, index, span)?;
    Ok((probe.reference, operand))
}

/// Select a borrowed list element through the existing signed-index behavior, including baked lists.
pub(crate) fn list_element_place(
    builder: &mut Builder,
    container: Place,
    index: Operand,
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &container);
    let Some(declaration) = frozen_list_borrow_declaration(&ty, span)? else {
        return shared_list_element(builder, container, index, span);
    };
    let [element] = declaration.type_arguments.as_slice() else {
        return Err("invalid frozen list borrowed element signature".into());
    };
    let element = element.clone();
    let output = temporary(builder, declaration.return_type.clone(), span);
    let receiver = borrow_frozen_receiver(builder, container, span)?;
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![receiver, index], output.clone(), span)?;
    dereferenced_place(&output, element, span)
}

/// Declare the bounds-checked native borrow for the exact element and frozen collection layout.
pub(crate) fn frozen_list_borrow_declaration(
    storage: &PlanType,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let Some([element]) = frozen_elements(storage, CollectionTypeId::FrozenList) else {
        return Ok(None);
    };
    let reference = if matches!(storage, PlanType::FrozenCollectionRef(..)) {
        storage.clone()
    } else {
        crate::frozen_equality::frozen_reference_type(storage)?
    };
    Ok(Some(ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::borrow_frozen_list".into(),
        type_arguments: vec![element.clone()],
        parameters: vec![reference, PlanType::Int],
        return_type: shared_receiver_type(element.clone())?,
        span: span.clone(),
    }))
}

/// Evaluate the key once and borrow the corresponding value in an indexed source place.
pub(crate) fn shared_dictionary_element(
    builder: &mut Builder,
    container: Place,
    index: &SourceOperand,
    span: &SourceSpan,
) -> Result<Place, String> {
    if let Some(value) = crate::hashed_walks::walked_value(builder, &container, index, false, span)? {
        return Ok(value);
    }
    let [key, _] = dictionary_types(&place_type(&builder.locals, &container))?;
    let (_, probe) = dictionary_probe(builder, index, &key, false, span)?;
    dictionary_element(builder, container, probe, span)
}

/// Borrow the stored value through the standard lookup, retaining its missing-key behavior without cloning the value.
fn dictionary_element(
    builder: &mut Builder,
    container: Place,
    mut probe: Operand,
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &container);
    let [key, value] = dictionary_types(&ty)?;
    let frozen = frozen_elements(&ty, CollectionTypeId::FrozenDict).is_some();
    if frozen && needs_key_predicate(&key) {
        let receiver = borrow_frozen_receiver(builder, container, span)?;
        return borrow_dictionary_value(builder, receiver, &[key, value], probe, span);
    }
    if frozen && value_type(builder, &probe)? == PlanType::StringRef {
        probe = string_reference_slice(builder, probe, span)?;
    }
    let probe_reference = value_type(builder, &probe)?;
    let probe_type = if probe_reference == PlanType::StrRef {
        PlanType::NativeStr
    } else {
        key.clone()
    };
    let reference = shared_receiver_type(value.clone())?;
    let output = temporary(builder, reference.clone(), span);
    let receiver = if frozen {
        borrow_frozen_receiver(builder, container, span)?
    } else {
        borrow_collection(builder, &container, false, span)?
    };
    let receiver_type = value_type(builder, &receiver)?;
    let declaration = dictionary_element_declaration(
        receiver_type,
        key,
        probe_type,
        probe_reference,
        value.clone(),
        frozen,
        span,
    )?;
    let mut operands = vec![receiver, probe];
    operands.extend(dictionary_key_text(builder, &declaration, span)?);
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, operands, output.clone(), span)?;
    dereferenced_place(&output, value, span)
}

/// Declare the selected stored-value loan with the probe and result kept at their checked carriers.
pub(crate) fn dictionary_element_declaration(
    receiver: PlanType,
    key: PlanType,
    probe_type: PlanType,
    probe: PlanType,
    value: PlanType,
    frozen: bool,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let path = if frozen && incan_mir_plan_native::frozen_keys::key_is_indexed(&key) {
        "incan_native_runtime::borrow_indexed_frozen_dict"
    } else if frozen {
        "incan_native_runtime::borrow_frozen_dict"
    } else {
        crate::hashed_lookups::DICTIONARY_ENTRY
    };
    let mut parameters = vec![receiver, probe.clone()];
    if !frozen {
        parameters.push(crate::dictionary_key_text::formatter_pointer(probe));
    }
    Ok(ExternalFunction {
        loan_contract: incan_mir_plan_native::ExternalLoanContract {
            container_payloads: vec![0, 2],
            result_source: Some(0),
        },
        path: path.into(),
        type_arguments: vec![key, probe_type, value.clone()],
        parameters,
        return_type: shared_receiver_type(value)?,
        span: span.clone(),
    })
}
