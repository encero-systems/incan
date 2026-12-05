//! Borrowed dictionary probes whose checked values differ from their baked key storage.

use incan_mir_plan_native::{
    Constant, Function, Local, Operand, OperandKind, Parameter, Place, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::Operand as SourceOperand;

use crate::calls::instantiated_external_call;
use crate::carrier_operands::boundary_operand;
use crate::checked_values::scalar_place;
use crate::element_places::is_element_place;
use crate::frame::{Builder, dereferenced_place, literal, place_type, read_place, temporary, value_type};
use crate::frozen_plan::frozen_read_type;
use crate::generator_expressions::step_pointer;
use crate::layout_types::shared_receiver_type;
use crate::statements::finish_return;
use crate::static_observations::borrow_observed_place;
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::tuples::tuple_fields;

/// Whole text keys use the runtime's borrowed text lookup. Other differing layouts need a typed predicate.
pub(crate) fn needs_key_predicate(storage: &PlanType) -> bool {
    *storage != PlanType::StaticText && frozen_read_type(storage) != *storage
}

/// Evaluate the source probe once, and lend its checked carrier for the duration of a lookup.
pub(crate) fn borrow_key_probe(
    builder: &mut Builder,
    source: &SourceOperand,
    storage: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let observed = frozen_read_type(storage);
    if let SourceOperand::Place(read) = source
        && read.place.local_id().is_some()
        && !is_element_place(builder, &read.place)?
    {
        let place = scalar_place(builder, &read.place, span)?;
        if place_type(&builder.locals, &place) == observed {
            return borrow_observed_place(builder, place, span);
        }
    }
    let value = boundary_operand(builder, source, &observed, span)?;
    let place = match value.kind {
        OperandKind::Copy(place) | OperandKind::Move(place) => place,
        _ => {
            let place = temporary(builder, observed, span);
            builder.emit(plan_assign(place.clone(), RvalueKind::Use(value), span));
            place
        }
    };
    borrow_observed_place(builder, place, span)
}

/// Lend a frozen wrapper without adding a reference layer to an existing shared receiver.
pub(crate) fn borrow_frozen_receiver(
    builder: &mut Builder,
    place: Place,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if matches!(place_type(&builder.locals, &place), PlanType::FrozenCollectionRef(..)) {
        return Ok(read_place(place, false, span));
    }
    borrow_observed_place(builder, place, span)
}

/// Borrow the selected value using a predicate over the actual stored and observed key carriers.
pub(crate) fn borrow_dictionary_value(
    builder: &mut Builder,
    receiver: Operand,
    fields: &[PlanType],
    probe: Operand,
    span: &SourceSpan,
) -> Result<Place, String> {
    let value = &fields[1];
    let output = temporary(builder, shared_receiver_type(value.clone())?, span);
    run_probe(
        builder,
        "incan_native_runtime::borrow_frozen_dict_by",
        receiver,
        fields,
        probe,
        output.clone(),
        span,
    )?;
    dereferenced_place(&output, value.clone(), span)
}

/// Check membership with the same predicate as the corresponding lookup.
pub(crate) fn contains_dictionary_key(
    builder: &mut Builder,
    receiver: Operand,
    fields: &[PlanType],
    probe: Operand,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    run_probe(
        builder,
        "incan_native_runtime::frozen_dict_contains_by",
        receiver,
        fields,
        probe,
        output,
        span,
    )
}

/// Connect the native helper to a compiler-owned predicate over two borrowed values.
fn run_probe(
    builder: &mut Builder,
    helper: &str,
    receiver: Operand,
    fields: &[PlanType],
    probe: Operand,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let [storage, value] = fields else {
        return Err("invalid frozen dictionary probe layout".into());
    };
    let observed = frozen_read_type(storage);
    let signature = vec![
        shared_receiver_type(storage.clone())?,
        shared_receiver_type(observed.clone())?,
        PlanType::Bool,
    ];
    let predicate = predicate_function(builder, storage, &observed, &signature, span)?;
    let pointer = step_pointer(builder, &predicate, signature.clone(), span);
    let inputs = vec![
        value_type(builder, &receiver)?,
        signature[1].clone(),
        PlanType::FunctionPointer(signature),
    ];
    let result = place_type(&builder.locals, &output);
    instantiated_external_call(
        builder,
        helper,
        vec![storage.clone(), observed, value.clone()],
        inputs,
        result,
        vec![receiver, probe, pointer],
        output,
        span,
    )
}

/// Synthesize a predicate that short-circuits mismatches without materializing either key.
fn predicate_function(
    builder: &mut Builder,
    storage: &PlanType,
    observed: &PlanType,
    signature: &[PlanType],
    span: &SourceSpan,
) -> Result<String, String> {
    let name = format!("{}__incan_frozen_key_{}", builder.name, builder.synthesized.len());
    let parameters = ["stored", "probe"]
        .into_iter()
        .zip(signature)
        .map(|(name, ty)| Parameter {
            name: name.into(),
            ty: ty.clone(),
            span: span.clone(),
        })
        .collect();
    let locals = [&signature[2], &signature[0], &signature[1]]
        .into_iter()
        .map(|ty| Local {
            ty: ty.clone(),
            span: span.clone(),
        })
        .collect();
    let context = SyntheticFrame {
        locals,
        parameter_count: 2,
        file: builder.file.clone(),
        module_identity: builder.module_identity.clone(),
        unions: builder.unions.clone(),
        intrinsics: builder.intrinsics.clone(),
        name: name.clone(),
        owned: Vec::new(),
    };
    let mut frame = synthetic_builder(builder.program.clone(), context);
    frame.new_block(span);
    let mismatch = frame.new_block(span);
    let stored = dereferenced_place(&plan_place(1, span), storage.clone(), span)?;
    let probe = dereferenced_place(&plan_place(2, span), observed.clone(), span)?;
    compare_component(&mut frame, stored, probe, mismatch, span)?;
    finish_return(&mut frame, literal(Constant::Bool(true), span), span)?;
    frame.select(mismatch);
    finish_return(&mut frame, literal(Constant::Bool(false), span), span)?;
    builder.externals.append(&mut frame.externals);
    builder.synthesized.push(Function::new(
        name.clone(),
        parameters,
        PlanType::Bool,
        frame.locals,
        frame.blocks,
        span.clone(),
    ));
    Ok(name)
}

/// Compare one field through its ordinary shared equality, or descend into a tuple with differing storage.
fn compare_component(
    builder: &mut Builder,
    stored: Place,
    probe: Place,
    mismatch: i64,
    span: &SourceSpan,
) -> Result<(), String> {
    let storage = place_type(&builder.locals, &stored);
    let observed = place_type(&builder.locals, &probe);
    if matches!(storage, PlanType::Tuple(_)) && storage != observed {
        let fields = tuple_fields(&stored, &storage, span)?;
        let probes = tuple_fields(&probe, &observed, span)?;
        if fields.len() != probes.len() {
            return Err("invalid baked key tuple arity".into());
        }
        for (field, probe) in fields.into_iter().zip(probes) {
            compare_component(builder, field, probe, mismatch, span)?;
        }
        return Ok(());
    }
    let probe = borrow_observed_place(builder, probe, span)?;
    let (path, types, key) = match storage {
        PlanType::StaticText => (
            "incan_native_runtime::frozen_key_text_equal",
            Vec::new(),
            read_place(stored, false, span),
        ),
        PlanType::StaticBytes => (
            "incan_native_runtime::frozen_key_bytes_equal",
            Vec::new(),
            read_place(stored, false, span),
        ),
        ty if ty == observed => (
            "incan_native_runtime::equal_model",
            vec![ty],
            borrow_observed_place(builder, stored, span)?,
        ),
        _ => return Err("invalid baked key field layout".into()),
    };
    let output = temporary(builder, PlanType::Bool, span);
    let parameters = vec![value_type(builder, &key)?, value_type(builder, &probe)?];
    instantiated_external_call(
        builder,
        path,
        types,
        parameters,
        PlanType::Bool,
        vec![key, probe],
        output.clone(),
        span,
    )?;
    let next = builder.new_block(span);
    builder.finish(
        TerminatorKind::SwitchBool(read_place(output, false, span), mismatch, next),
        span,
    );
    builder.select(next);
    Ok(())
}
