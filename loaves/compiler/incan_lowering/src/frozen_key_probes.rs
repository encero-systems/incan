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
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::{IncanType, SymbolOrigin};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use crate::carrier_operands::boundary_operand;
use crate::checked_values::scalar_place;
use crate::closure_evaluator::LiftedDeclaration;
use crate::element_places::is_element_place;
use crate::frame::{Builder, dereferenced_place, literal, place_type, read_place, temporary, value_type};
use crate::frozen_plan::frozen_read_type;
use crate::function_frames::FrameSelection;
use crate::generator_expressions::step_pointer;
use crate::layout_types::shared_receiver_type;
use crate::list_methods::{argument_value, call_destination};
use crate::list_values::collection_read_storage;
use crate::operand_borrows::borrow_text_operand;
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
pub(crate) fn checked_frozen_probe(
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
    let (source, receiver) = checked_probe_source(body, container.as_one()?)?;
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
        operands: receiver
            .into_iter()
            .chain(crate::frame_native_operands::checked_operand(1, needle.as_one()?))
            .collect(),
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Retain the checked index of a frozen list receiver along with the nested collection it produces.
fn checked_probe_source<'a>(
    body: &'a Body,
    container: &'a SourceOperand,
) -> Option<(
    &'a IncanType,
    Option<internal_models_native::namespace_nominal_records::NativeOperandFacts>,
)> {
    let (carrier, projection) = match container {
        SourceOperand::Constant(SourceConstant::FrozenAggregate(ty, ..)) => (ty, &[][..]),
        SourceOperand::Place(read) => {
            let carrier = match read.place.global() {
                Some(global) => &global.ty,
                None => &body.locals.get(read.place.local_id()?.index())?.ty,
            };
            (carrier, read.place.projection.as_slice())
        }
        _ => return None,
    };
    let carrier = match carrier {
        IncanType::Ref(inner) => inner.as_ref(),
        other => other,
    };
    match projection {
        [] => Some((carrier, None)),
        [incan_semantics_core::body_ir::PlaceElem::Index(_)] => {
            let [element] = carrier.collection_arguments(CollectionTypeId::FrozenList)? else {
                return None;
            };
            let receiver = crate::frame_native_operands::checked_operand(0, container)
                .or_else(|| crate::frame_indexed_fields::checked_indexed_method_receiver(container))?;
            Some((element, Some(receiver)))
        }
        _ => None,
    }
}

/// Close the retained baked carrier before declaring the same native search used by emission.
pub(crate) fn declare_checked_frozen_probe(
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
        return match frozen_dictionary_declaration(&carrier, FrozenDictionaryProbe::Membership, span) {
            Some(declaration) => Ok(Some(declaration)),
            None => frozen_dictionary_predicate_declaration(&carrier, FrozenDictionaryProbe::Membership, span),
        };
    }
    frozen_sequence_probe_declaration(&carrier, span).map(Some)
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

/// Declare the borrowed predicate operation selected when baked and source keys have different carriers.
pub(crate) fn frozen_dictionary_predicate_declaration(
    carrier: &PlanType,
    operation: FrozenDictionaryProbe,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let (PlanType::FrozenCollection(name, fields) | PlanType::FrozenCollectionRef(name, fields)) = carrier else {
        return Ok(None);
    };
    let [key, value] = fields.as_slice() else {
        return Ok(None);
    };
    if collections::from_str(name) != Some(CollectionTypeId::FrozenDict) || !needs_key_predicate(key) {
        return Ok(None);
    }
    let (path, result) = match (operation, key_is_indexed(key)) {
        (FrozenDictionaryProbe::Entry, false) => (
            "incan_native_runtime::borrow_frozen_dict_by",
            shared_receiver_type(value.clone())?,
        ),
        (FrozenDictionaryProbe::Entry, true) => (
            "incan_native_runtime::borrow_indexed_frozen_dict_by",
            shared_receiver_type(value.clone())?,
        ),
        (FrozenDictionaryProbe::Membership, false) => ("incan_native_runtime::frozen_dict_contains_by", PlanType::Bool),
        (FrozenDictionaryProbe::Membership, true) => {
            ("incan_native_runtime::frozen_dict_indexed_contains_by", PlanType::Bool)
        }
    };
    probe_declaration(
        path,
        PlanType::FrozenCollectionRef(name.clone(), fields.clone()),
        fields,
        result,
        span,
    )
    .map(Some)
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
    let carrier = argument_type(builder, arguments, 0, span)?;
    let (PlanType::FrozenCollection(_, fields) | PlanType::FrozenCollectionRef(_, fields)) = &carrier else {
        return Ok(false);
    };
    let ([storage], Some(source)) = (fields.as_slice(), arguments.get(1).and_then(ArgumentElement::as_one)) else {
        return Err("unsupported Body IR frozen membership shape".into());
    };
    let declaration = frozen_sequence_probe_declaration(&carrier, span)?;
    let (OperandKind::Copy(receiver) | OperandKind::Move(receiver)) = argument_value(builder, arguments, 0, span)?.kind
    else {
        return Err("invalid frozen membership receiver storage".into());
    };
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    if matches!(declaration.parameters.first(), Some(PlanType::FrozenCollection(..))) {
        let receiver = collection_read_storage(builder, receiver, span)?;
        let probe = borrow_text_operand(builder, source, span)?;
        builder.claim_declared(declaration, span)?.emit_result(
            builder,
            vec![read_place(receiver, false, span), probe],
            output.clone(),
            span,
        )?;
    } else {
        let receiver = borrow_frozen_receiver(builder, receiver, span)?;
        let probe = borrow_key_probe(builder, source, storage, span)?;
        if declaration.parameters.len() == 3 {
            run_probe(builder, declaration, receiver, probe, output.clone())?;
        } else {
            builder.claim_declared(declaration, span)?.emit_result(
                builder,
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

/// Select the same text view, equal-carrier comparison, or borrowed comparator for declaration and execution.
fn frozen_sequence_probe_declaration(carrier: &PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let (PlanType::FrozenCollection(name, fields) | PlanType::FrozenCollectionRef(name, fields)) = carrier else {
        return Err("unsupported Body IR frozen membership carrier".into());
    };
    let [storage] = fields.as_slice() else {
        return Err("unsupported Body IR frozen membership shape".into());
    };
    let kind = collections::from_str(name).ok_or("unsupported Body IR frozen membership kind")?;
    if let Some(declaration) = frozen_text_probe_declaration(kind, name.clone(), fields, span) {
        return Ok(declaration);
    }
    let predicate = needs_key_predicate(storage);
    let path = match (kind, key_is_indexed(storage), predicate) {
        (CollectionTypeId::FrozenList, _, false) => "incan_native_runtime::frozen_list_contains",
        (CollectionTypeId::FrozenList, _, true) => "incan_native_runtime::frozen_list_contains_by",
        (CollectionTypeId::FrozenSet, true, false) => "incan_native_runtime::frozen_set_indexed_contains",
        (CollectionTypeId::FrozenSet, true, true) => "incan_native_runtime::frozen_set_indexed_contains_by",
        (CollectionTypeId::FrozenSet, false, false) => "incan_native_runtime::frozen_set_contains",
        (CollectionTypeId::FrozenSet, false, true) => "incan_native_runtime::frozen_set_contains_by",
        _ => return Err("unsupported Body IR frozen membership kind".into()),
    };
    let receiver = PlanType::FrozenCollectionRef(name.clone(), fields.clone());
    if predicate {
        return probe_declaration(path, receiver, fields, PlanType::Bool, span);
    }
    Ok(ExternalFunction {
        path: path.into(),
        type_arguments: fields.clone(),
        parameters: vec![receiver, shared_receiver_type(storage.clone())?],
        return_type: PlanType::Bool,
        span: span.clone(),
    })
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
    let declaration =
        frozen_dictionary_predicate_declaration(&value_type(builder, &receiver)?, FrozenDictionaryProbe::Entry, span)?
            .ok_or("invalid borrowed frozen dictionary lookup")?;
    let output = temporary(builder, declaration.return_type.clone(), span);
    run_probe(builder, declaration, receiver, probe, output.clone())?;
    dereferenced_place(&output, value.clone(), span)
}

/// Check membership with the same predicate as the corresponding lookup.
pub(crate) fn contains_dictionary_key(
    builder: &mut Builder,
    receiver: Operand,
    probe: Operand,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let declaration = frozen_dictionary_predicate_declaration(
        &value_type(builder, &receiver)?,
        FrozenDictionaryProbe::Membership,
        span,
    )?
    .ok_or("invalid frozen dictionary membership predicate")?;
    run_probe(builder, declaration, receiver, probe, output)
}

/// Connect a borrowed lookup to a predicate over the baked and observed layouts.
fn run_probe(
    builder: &mut Builder,
    declaration: ExternalFunction,
    receiver: Operand,
    probe: Operand,
    output: Place,
) -> Result<(), String> {
    let [_, _, PlanType::FunctionPointer(signature)] = declaration.parameters.as_slice() else {
        return Err("invalid frozen probe signature".into());
    };
    let [storage, observed, ..] = declaration.type_arguments.as_slice() else {
        return Err("invalid frozen probe layout".into());
    };
    let span = declaration.span.clone();
    let predicate = predicate_function(builder, storage, observed, signature, &span)?;
    let pointer = step_pointer(builder, &predicate, signature.clone(), &span);
    builder
        .claim_declared(declaration, &span)?
        .emit_result(builder, vec![receiver, probe, pointer], output, &span)
}

/// Close the runtime predicate ABI so declaration and emission use the same pair of key loans.
fn probe_declaration(
    helper: &str,
    receiver: PlanType,
    fields: &[PlanType],
    result: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let Some((storage, values)) = fields.split_first() else {
        return Err("invalid frozen probe layout".into());
    };
    let observed = frozen_read_type(storage);
    let signature = vec![
        shared_receiver_type(storage.clone())?,
        shared_receiver_type(observed.clone())?,
        PlanType::Bool,
    ];
    Ok(ExternalFunction {
        path: helper.into(),
        type_arguments: std::iter::once(storage.clone())
            .chain(std::iter::once(observed))
            .chain(values.iter().cloned())
            .collect(),
        parameters: vec![receiver, signature[1].clone(), PlanType::FunctionPointer(signature)],
        return_type: result,
        span: span.clone(),
    })
}

/// Retain a comparison callback's exact key loans in the ordinary checked helper roster.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct FrozenKeyPredicate {
    name: String,
    parameters: [Parameter; 2],
    span: SourceSpan,
}

impl FrozenKeyPredicate {
    /// Close both reference parameters at the checked probe's first source use.
    fn new(owner: &str, signature: &[PlanType], span: &SourceSpan) -> Result<Self, String> {
        let [left, right, PlanType::Bool] = signature else {
            return Err("invalid frozen key comparison signature".into());
        };
        let digest = semantic_digest(&signature).map_err(|why| why.to_string())?;
        let name = format!("{owner}__incan_frozen_key_{}", digest.trim_start_matches("sha256:"));
        let parameters = [("stored", left), ("probe", right)].map(|(name, ty)| Parameter {
            name: name.into(),
            ty: ty.clone(),
            span: span.clone(),
        });
        Ok(Self {
            name,
            parameters,
            span: span.clone(),
        })
    }

    /// Expose the key callback before opening the checked body that requests it.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &PlanType::Bool,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
            future_callee: None,
        }
    }
}

/// Identify a comparison helper emitted alongside the lifted frame that requested it.
pub(crate) fn is_frozen_key_predicate(owner: &str, function: &Function) -> bool {
    function
        .name
        .strip_prefix(owner)
        .is_some_and(|suffix| suffix.starts_with("__incan_frozen_key_"))
}

/// Admit the same typed comparator for all probes of a given pair of key representations in this body.
pub(crate) fn declare_key_predicates(
    owner: &str,
    externals: &mut Vec<ExternalFunction>,
    helpers: &mut Vec<LiftedDeclaration>,
) -> Result<(), String> {
    let mut additional = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    for lookup in externals.iter() {
        if !matches!(
            lookup.path.as_str(),
            "incan_native_runtime::borrow_frozen_dict_by"
                | "incan_native_runtime::borrow_indexed_frozen_dict_by"
                | "incan_native_runtime::frozen_dict_contains_by"
                | "incan_native_runtime::frozen_dict_indexed_contains_by"
                | "incan_native_runtime::frozen_list_contains_by"
                | "incan_native_runtime::frozen_set_contains_by"
                | "incan_native_runtime::frozen_set_indexed_contains_by"
        ) {
            continue;
        }
        let ([storage, observed, ..], [_, _, PlanType::FunctionPointer(signature)]) =
            (lookup.type_arguments.as_slice(), lookup.parameters.as_slice())
        else {
            return Err("checked frozen lookup has no key predicate ABI".into());
        };
        let predicate = FrozenKeyPredicate::new(owner, signature, &lookup.span)?;
        if names.insert(predicate.name.clone()) {
            declare_comparison_components(storage, observed, &lookup.span, &mut additional)?;
            helpers.push(LiftedDeclaration::FrozenKey(predicate));
        }
    }
    externals.extend(additional);
    Ok(())
}

/// Synthesize a predicate that short-circuits mismatches without materializing either key.
fn predicate_function(
    builder: &mut Builder,
    storage: &PlanType,
    observed: &PlanType,
    signature: &[PlanType],
    span: &SourceSpan,
) -> Result<String, String> {
    let predicate = FrozenKeyPredicate::new(&builder.name, signature, span)?;
    let name = predicate.name;
    if builder.synthesized.iter().any(|function| function.name == name) {
        return Ok(name);
    }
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
    frame.native_claims = builder.lend_claims();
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
        Vec::from(predicate.parameters),
        PlanType::Bool,
        frame.locals,
        frame.blocks,
        span.clone(),
    ));
    Ok(name)
}

/// Declare the scalar comparisons used to short-circuit a composite borrowed key probe.
fn declare_comparison_components(
    storage: &PlanType,
    observed: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    if let (PlanType::Tuple(fields), PlanType::Tuple(probes)) = (storage, observed)
        && storage != observed
    {
        if fields.len() != probes.len() {
            return Err("invalid baked key tuple arity".into());
        }
        for (field, probe) in fields.iter().zip(probes) {
            declare_comparison_components(
                &incan_mir_plan_native::tuple_element_type(field),
                &incan_mir_plan_native::tuple_element_type(probe),
                span,
                externals,
            )?;
        }
    } else {
        externals.push(component_declaration(storage, observed, span)?);
    }
    Ok(())
}

/// Close the exact native comparison shared by the helper declaration and the predicate body.
fn component_declaration(
    storage: &PlanType,
    observed: &PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let (path, type_arguments, stored) = match storage {
        PlanType::StaticText => (
            "incan_native_runtime::frozen_key_text_equal",
            Vec::new(),
            PlanType::StaticText,
        ),
        PlanType::StaticBytes => (
            "incan_native_runtime::frozen_key_bytes_equal",
            Vec::new(),
            PlanType::StaticBytes,
        ),
        ty if ty == observed => (
            "incan_native_runtime::equal_model",
            vec![ty.clone()],
            shared_receiver_type(ty.clone())?,
        ),
        _ => return Err("invalid baked key field layout".into()),
    };
    Ok(ExternalFunction {
        path: path.into(),
        type_arguments,
        parameters: vec![stored, shared_receiver_type(observed.clone())?],
        return_type: PlanType::Bool,
        span: span.clone(),
    })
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
    let declaration = component_declaration(&storage, &observed, span)?;
    let key = if matches!(storage, PlanType::StaticText | PlanType::StaticBytes) {
        read_place(stored, false, span)
    } else {
        borrow_observed_place(builder, stored, span)?
    };
    let output = temporary(builder, PlanType::Bool, span);
    builder
        .claim_declared(declaration, span)?
        .emit_result(builder, vec![key, probe], output.clone(), span)?;
    let next = builder.new_block(span);
    builder.finish(
        TerminatorKind::SwitchBool(read_place(output, false, span), mismatch, next),
        span,
    );
    builder.select(next);
    Ok(())
}
