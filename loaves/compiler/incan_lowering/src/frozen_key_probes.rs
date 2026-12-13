//! Borrowed membership and dictionary probes over baked collection storage.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::frozen_keys::key_is_indexed;
use incan_mir_plan_native::{
    Constant, EnumDeclaration, ExternalFunction, Function, Local, Operand, OperandKind, Parameter, Place, PlanType,
    RvalueKind, SourceSpan, TerminatorKind, UnaryOp, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, Callee, Constant as SourceConstant, HelperOp, Operand as SourceOperand, Place as SourcePlace,
};
use incan_semantics_core::{IncanType, SymbolOrigin};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use crate::calls::instantiated_external_call;
use crate::carrier_operands::boundary_operand;
use crate::checked_values::scalar_place;
use crate::element_places::is_element_place;
use crate::frame::{Builder, dereferenced_place, literal, place_type, read_place, temporary, value_type};
use crate::frozen_plan::frozen_read_type;
use crate::function_frames::FrameSelection;
use crate::generator_expressions::step_pointer;
use crate::layout_types::shared_receiver_type;
use crate::list_methods::{argument_value, call_destination};
use crate::list_values::collection_read_storage;
use crate::operand_borrows::{borrow_str_operand, borrow_text_operand};
use crate::sequence_builtins::argument_type;
use crate::statements::finish_return;
use crate::static_observations::borrow_observed_place;
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::tuples::tuple_fields;

/// Select the canonical borrowed text lookup for a baked sequence or set.
fn frozen_text_probe_path(kind: CollectionTypeId) -> Option<&'static str> {
    match kind {
        CollectionTypeId::FrozenList => Some("incan_std_primitives::frozen::frozen_list_contains_text"),
        CollectionTypeId::FrozenSet => Some("incan_std_primitives::frozen::frozen_set_contains_text"),
        CollectionTypeId::FrozenDict => Some("incan_native_runtime::frozen_dict_str_contains"),
        _ => None,
    }
}

/// Retain a baked container's checked carrier and needle before opening its executable value.
pub(crate) fn checked_frozen_text_probe(
    body: &Body,
    callee: &Callee,
    args: &[ArgumentElement],
    start: usize,
) -> Option<NativeCallFacts> {
    use incan_lang::lang::surface::{
        frozen_dict_methods::FrozenDictMethodId, frozen_set_methods::FrozenSetMethodId, list_methods::ListMethodId,
        set_methods::SetMethodId,
    };

    match callee {
        Callee::Helper(
            HelperOp::ListContains
            | HelperOp::ListNotContains
            | HelperOp::SetContains
            | HelperOp::SetNotContains
            | HelperOp::DictContainsKey
            | HelperOp::DictNotContainsKey,
        ) => {}
        Callee::Method(target)
            if target.builtin_list() == Some(ListMethodId::Contains)
                || target.builtin_set() == Some(SetMethodId::Contains)
                || target.builtin_frozen_dict() == Some(FrozenDictMethodId::ContainsKey)
                || target.builtin_frozen_set() == Some(FrozenSetMethodId::Contains) => {}
        _ => return None,
    }
    let [container, needle] = args else { return None };
    let carrier = match container.as_one()? {
        SourceOperand::Constant(SourceConstant::FrozenAggregate(ty, ..)) => ty,
        SourceOperand::Place(read) if read.place.projection.is_empty() => {
            if let Some(global) = read.place.global() {
                &global.ty
            } else {
                &body.locals.get(read.place.local_id()?.index())?.ty
            }
        }
        _ => return None,
    };
    let source = match carrier {
        IncanType::Ref(inner) => inner.as_ref(),
        carrier => carrier,
    };
    let IncanType::Generic { base, .. } = source else {
        return None;
    };
    let kind = collections::from_str(base.strip_prefix('$').unwrap_or(base.as_str()))?;
    let path = frozen_text_probe_path(kind)?;
    Some(NativeCallFacts {
        target: incan_semantics_core::body_ir::rust_item_identity(path)?,
        arguments: vec![source.clone()],
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: None,
        operands: crate::frame_native_operands::checked_operand(1, needle.as_one()?)
            .into_iter()
            .collect(),
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Close the retained baked carrier before declaring the same native search used by emission.
pub(crate) fn declare_checked_frozen_text_probe(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let (SymbolOrigin::RustCrate(path), [source @ IncanType::Generic { base, .. }]) =
        (&call.target.origin, call.arguments.as_slice())
    else {
        return Ok(None);
    };
    let Some(kind) = collections::from_str(base.strip_prefix('$').unwrap_or(base.as_str())) else {
        return Ok(None);
    };
    let Some(probe) = frozen_text_probe_path(kind) else {
        return Ok(None);
    };
    if !path.iter().map(String::as_str).eq(probe.split("::")) {
        return Ok(None);
    }
    let source = crate::type_parameters::substitute(source, &frame.body.type_parameters, frame.type_arguments)?;
    let carrier = crate::layout_types::native_source_type(
        &frame.program.constructors,
        &frame.module.nominal_declarations,
        &frame.module.enum_declarations,
        frame.unions,
        &source,
        intrinsics,
        frame.file,
    )?;
    if kind == CollectionTypeId::FrozenDict {
        return Ok(frozen_dictionary_declaration(
            &carrier,
            FrozenDictionaryProbe::Membership,
            span,
        ));
    }
    let PlanType::FrozenCollection(name, fields) = carrier else {
        return Ok(None);
    };
    Ok(frozen_text_probe_declaration(kind, name, &fields, span))
}

/// The two direct runtime read operations on an immutable dictionary.
#[derive(Clone, Copy)]
pub(crate) enum FrozenDictionaryProbe {
    Entry,
    Membership,
}

/// Select the direct dictionary ABI from checked storage. Converted composite keys use the predicate route.
pub(crate) fn frozen_dictionary_declaration(
    carrier: &PlanType,
    operation: FrozenDictionaryProbe,
    span: &SourceSpan,
) -> Option<ExternalFunction> {
    let (PlanType::FrozenCollection(name, fields) | PlanType::FrozenCollectionRef(name, fields)) = carrier else {
        return None;
    };
    let [key, value] = fields.as_slice() else { return None };
    if collections::from_str(name) != Some(CollectionTypeId::FrozenDict) || needs_key_predicate(key) {
        return None;
    }
    let text = frozen_dictionary_text_key(key);
    let indexed = key_is_indexed(key);
    let (path, result) = match operation {
        FrozenDictionaryProbe::Entry if text => ("incan_native_runtime::frozen_dict_str_get", value.clone()),
        FrozenDictionaryProbe::Entry if indexed => ("incan_native_runtime::frozen_dict_indexed_get", value.clone()),
        FrozenDictionaryProbe::Entry => ("incan_native_runtime::frozen_dict_get", value.clone()),
        FrozenDictionaryProbe::Membership if text => {
            (frozen_text_probe_path(CollectionTypeId::FrozenDict)?, PlanType::Bool)
        }
        FrozenDictionaryProbe::Membership if indexed => {
            ("incan_native_runtime::frozen_dict_indexed_contains", PlanType::Bool)
        }
        FrozenDictionaryProbe::Membership => ("incan_native_runtime::frozen_dict_contains", PlanType::Bool),
    };
    Some(ExternalFunction {
        path: path.into(),
        type_arguments: fields.clone(),
        parameters: vec![
            PlanType::FrozenCollection(name.clone(), fields.clone()),
            if text { PlanType::StrRef } else { key.clone() },
        ],
        return_type: result,
        span: span.clone(),
    })
}

/// Both baked text carriers accept the runtime's borrowed string probe.
pub(crate) fn frozen_dictionary_text_key(key: &PlanType) -> bool {
    matches!(key, PlanType::StaticText | PlanType::FrozenStr)
}

/// Lend the actual frozen payload to the borrowed-string search without allocating a list or set.
fn frozen_text_probe_declaration(
    kind: CollectionTypeId,
    name: String,
    fields: &[PlanType],
    span: &SourceSpan,
) -> Option<ExternalFunction> {
    if !matches!(fields, [PlanType::StaticText | PlanType::FrozenStr]) {
        return None;
    }
    Some(ExternalFunction {
        path: frozen_text_probe_path(kind)?.into(),
        type_arguments: fields.to_vec(),
        parameters: vec![PlanType::FrozenCollection(name, fields.to_vec()), PlanType::StringRef],
        return_type: PlanType::Bool,
        span: span.clone(),
    })
}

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
        let carrier = place_type(&builder.locals, &place);
        if carrier == observed {
            return borrow_observed_place(builder, place, span);
        }
        if let Ok((referent, false)) = crate::explicit_arguments::reference_contract(&carrier)
            && referent == observed
        {
            return Ok(read_place(place, false, span));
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

/// Test membership against the frozen wrapper's stored elements. Cross-layout probes compare borrowed components,
/// while same-layout and whole-text probes call their native equality operations directly.
pub(crate) fn frozen_sequence_contains(
    builder: &mut Builder,
    negated: bool,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let (PlanType::FrozenCollection(name, fields) | PlanType::FrozenCollectionRef(name, fields)) =
        argument_type(builder, arguments, 0, span)?
    else {
        return Ok(false);
    };
    let Some(kind) = collections::from_str(&name) else {
        return Ok(false);
    };
    let ([storage], Some(source)) = (fields.as_slice(), arguments.get(1).and_then(ArgumentElement::as_one)) else {
        return Err("unsupported Body IR frozen membership shape".into());
    };
    let (exact, different) = match kind {
        CollectionTypeId::FrozenList => (
            "incan_native_runtime::frozen_list_contains",
            "incan_native_runtime::frozen_list_contains_by",
        ),
        CollectionTypeId::FrozenSet if key_is_indexed(storage) => (
            "incan_native_runtime::frozen_set_indexed_contains",
            "incan_native_runtime::frozen_set_indexed_contains_by",
        ),
        CollectionTypeId::FrozenSet => (
            "incan_native_runtime::frozen_set_contains",
            "incan_native_runtime::frozen_set_contains_by",
        ),
        _ => return Err("unsupported Body IR frozen membership kind".into()),
    };
    let (OperandKind::Copy(receiver) | OperandKind::Move(receiver)) = argument_value(builder, arguments, 0, span)?.kind
    else {
        return Err("invalid frozen membership receiver storage".into());
    };
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    if let Some(declaration) = frozen_text_probe_declaration(kind, name, &fields, span) {
        let receiver = collection_read_storage(builder, receiver, span)?;
        let probe = borrow_text_operand(builder, source, span)?;
        crate::calls::emit_instantiated_external(
            builder,
            declaration,
            vec![read_place(receiver, false, span), probe],
            output.clone(),
        )?;
    } else {
        let receiver = borrow_frozen_receiver(builder, receiver, span)?;
        let probe = borrow_key_probe(builder, source, storage, span)?;
        if needs_key_predicate(storage) {
            run_probe(builder, different, receiver, &fields, probe, output.clone(), span)?;
        } else {
            let parameters = vec![value_type(builder, &receiver)?, value_type(builder, &probe)?];
            instantiated_external_call(
                builder,
                exact,
                fields,
                parameters,
                PlanType::Bool,
                vec![receiver, probe],
                output.clone(),
                span,
            )?;
        }
    }
    if negated {
        let result = read_place(output.clone(), false, span);
        builder.emit(plan_assign(output, RvalueKind::Unary(UnaryOp::Not, result), span));
    }
    Ok(true)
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
    let path = if key_is_indexed(&fields[0]) {
        "incan_native_runtime::borrow_indexed_frozen_dict_by"
    } else {
        "incan_native_runtime::borrow_frozen_dict_by"
    };
    run_probe(builder, path, receiver, fields, probe, output.clone(), span)?;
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
    let path = if key_is_indexed(&fields[0]) {
        "incan_native_runtime::frozen_dict_indexed_contains_by"
    } else {
        "incan_native_runtime::frozen_dict_contains_by"
    };
    run_probe(builder, path, receiver, fields, probe, output, span)
}

/// Connect a borrowed lookup to a predicate over the baked and observed layouts.
fn run_probe(
    builder: &mut Builder,
    helper: &str,
    receiver: Operand,
    fields: &[PlanType],
    probe: Operand,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some((storage, values)) = fields.split_first() else {
        return Err("invalid frozen probe layout".into());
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
        std::iter::once(storage.clone())
            .chain(std::iter::once(observed))
            .chain(values.iter().cloned())
            .collect(),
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
    let name = format!("{}__incan_frozen_key{}", builder.name, builder.helper_site_suffix());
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
