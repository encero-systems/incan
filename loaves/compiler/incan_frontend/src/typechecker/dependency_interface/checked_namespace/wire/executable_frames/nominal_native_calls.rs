//! Native and source boundary selectors in independently positioned nominal frames.

use incan_semantics_core::{IncanType, encode_checked_declaration_identity};
use internal_models_native::namespace_nominal_records::{
    CheckedFutureSite, CheckedOperandAccess, CheckedPayloadStep, CheckedTextInput, NativeCallFacts, NativeOperandFacts,
    NominalFrameVersion, is_stored_reconstruction,
};

use super::{Cell, Project, clone_calls, collections, restore_identity};

/// Retain all checked inputs that select a metadata-derived native callable without opening its body.
pub(super) fn project_native_call(call: &NativeCallFacts, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![
        encode_checked_declaration_identity(&call.target).project(),
        IncanType::project_list(&call.arguments),
        call.result.project(),
        call.start.project(),
    ];
    if version.has_compiled_methods() {
        fields.push(call.receiver.project());
    }
    if version.has_native_operands() {
        fields.push(Cell::List(
            call.operands
                .iter()
                .map(|operand| project_native_operand(operand, version))
                .collect(),
        ));
    }
    if version.has_constructor_defaults() {
        fields.push(usize::project_list(&call.defaults));
    }
    if version.has_selected_methods() {
        fields.push(match &call.trait_arguments {
            Some(arguments) => Cell::Some(Box::new(IncanType::project_list(arguments))),
            None => Cell::None,
        });
    }
    if version.has_future_sites() {
        fields.push(call.future_site.as_ref().map_or(Cell::None, |site| {
            let path = site
                .branches
                .iter()
                .map(|branch| super::closure_sites::project_closure_branch(branch, version))
                .collect();
            Cell::Some(Box::new(Cell::Tuple(vec![site.statement.project(), Cell::List(path)])))
        }));
    }
    if version.has_native_record_constructors() {
        fields.push(call.native_constructor.project());
    }
    Cell::Tuple(fields)
}

/// Restore the checked native identity before a consumer uses its signature.
pub(super) fn restore_native_call(value: Cell, version: NominalFrameVersion) -> Result<NativeCallFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace native call".into());
    };
    let native_constructor = if version.has_native_record_constructors() {
        bool::restore(
            fields
                .pop()
                .ok_or("missing namespace native record construction flag")?,
        )?
    } else {
        false
    };
    let future_site = if version.has_future_sites() {
        match fields.pop().ok_or("missing namespace future site")? {
            Cell::None => None,
            Cell::Some(site) => {
                let Cell::Tuple(parts) = *site else {
                    return Err("invalid namespace future site".into());
                };
                let [statement, branches]: [Cell; 2] =
                    parts.try_into().map_err(|_| "invalid namespace future site fields")?;
                let Cell::List(branches) = branches else {
                    return Err("invalid namespace future site path".into());
                };
                Some(CheckedFutureSite {
                    statement: usize::restore(statement)?,
                    branches: branches
                        .into_iter()
                        .map(|value| super::closure_sites::restore_closure_branch(value, version))
                        .collect::<Result<_, _>>()?,
                })
            }
            _ => return Err("invalid namespace future site option".into()),
        }
    } else {
        None
    };
    let trait_arguments = if version.has_selected_methods() {
        match fields.pop().ok_or("missing namespace trait selection")? {
            Cell::None => None,
            Cell::Some(arguments) => Some(IncanType::restore_list(*arguments)?),
            _ => return Err("invalid namespace trait selection".into()),
        }
    } else {
        None
    };
    let defaults = if version.has_constructor_defaults() {
        usize::restore_list(fields.pop().ok_or("missing namespace constructor omissions")?)?
    } else {
        Vec::new()
    };
    let operands = if version.has_native_operands() {
        let Some(Cell::List(operands)) = fields.pop() else {
            return Err("invalid namespace native call operands".into());
        };
        operands
            .into_iter()
            .map(|operand| restore_native_operand(operand, version))
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let receiver = if version.has_compiled_methods() {
        Option::<usize>::restore(fields.pop().ok_or("missing namespace native receiver")?)?
    } else {
        None
    };
    let [target, arguments, result, start] = fields.try_into().map_err(|_| "invalid namespace native call fields")?;
    let call = NativeCallFacts {
        target: restore_identity(&String::restore(target)?)?,
        arguments: IncanType::restore_list(arguments)?,
        receiver,
        trait_arguments,
        future_site,
        result: Option::<usize>::restore(result)?,
        operands,
        defaults,
        native_constructor,
        start: usize::restore(start)?,
    };
    validate_native_call(call, version)
}

/// Admit the decoded native selector only at the ownership and operand boundary its wire version supports.
fn validate_native_call(call: NativeCallFacts, version: NominalFrameVersion) -> Result<NativeCallFacts, String> {
    if is_stored_reconstruction(&call.target) {
        return if version.has_stored_operations() && call.stored_reconstruction_arguments().is_some() {
            Ok(call)
        } else {
            Err("invalid namespace stored reconstruction selection".into())
        };
    }
    if call.native_constructor {
        if !matches!(call.target.origin, incan_semantics_core::SymbolOrigin::RustCrate(_))
            || incan_semantics_core::body_ir::native_nominal_item(&call.target).is_none()
            || !call.arguments.is_empty()
            || call.receiver.is_some()
            || call.trait_arguments.is_some()
            || call.future_site.is_some()
            || call.result.is_none()
            || !call.defaults.is_empty()
            || call.operands.is_empty()
            || !call
                .operands
                .windows(2)
                .all(|pair| pair[0].parameter < pair[1].parameter)
        {
            return Err("invalid namespace native record constructor".into());
        }
        return Ok(call);
    }
    if call.string_conversion_receiver().is_some() && version.has_string_conversion_inputs() {
        return Ok(call);
    }
    if call.future_site.is_some()
        && (call.result.is_none()
            || !matches!(
                call.target.kind,
                incan_semantics_core::SemanticSourceTargetKind::Function
                    | incan_semantics_core::SemanticSourceTargetKind::Method
                    | incan_semantics_core::SemanticSourceTargetKind::RustItem
            ))
    {
        return Err("namespace future site has no checked call result".into());
    }
    if call.static_trait_receiver().is_some() {
        return Ok(call);
    }
    if call.trait_arguments.is_some() && !call.uses_method_arguments() {
        return Err("namespace trait selection has no checked instance receiver".into());
    }
    if !call.defaults.is_empty()
        && (!(call.uses_constructor_defaults() || version.has_ordinary_defaults() && call.uses_ordinary_defaults())
            || call.defaults.iter().enumerate().any(|(index, slot)| {
                call.defaults[..index].contains(slot) || call.operands.iter().any(|operand| operand.parameter == *slot)
            }))
    {
        return Err("invalid namespace checked default omissions".into());
    }
    if call.uses_operand_projection() && !version.has_operand_projections() {
        return Err("native operand boundary requires a projection record".into());
    }
    if version.has_scalar_selections() && call.numeric_resize().is_some() {
        return Ok(call);
    }
    if version.has_sequence_observations() && call.nonlocal_sequence_input().is_some() {
        return Ok(call);
    }
    if version.has_indexed_list_lengths()
        && (call.indexed_list_length().is_some() || call.indexed_observation().is_some())
    {
        if call.uses_indexed_sequence_operation() && version < NominalFrameVersion::IndexedSequenceOperations {
            return Err("indexed sequence operation requires its checked record version".into());
        }
        return Ok(call);
    }
    if call.uses_method_arguments() {
        validate_native_method_operands(&call, version)?;
        return Ok(call);
    }
    if call.uses_callable_parameter() {
        if !version.has_callable_inputs() {
            return Err("callable parameter operands require the callable input record".into());
        }
        return Ok(call);
    }
    if call.uses_associated_call() {
        if !version.has_aggregate_operands()
            || call.uses_associated_application() && !version.has_associated_applications()
        {
            return Err("associated callable operands require the typed boundary record".into());
        }
        return Ok(call);
    }
    if call.uses_variant_operands() {
        if !version.has_aggregate_operands()
            || !call
                .operands
                .windows(2)
                .all(|pair| pair[0].parameter < pair[1].parameter)
        {
            return Err("invalid namespace checked variant operands".into());
        }
        return Ok(call);
    }
    if version.has_source_boundaries() && call.uses_source_boundary() {
        return Ok(call);
    }
    if !(matches!(call.target.origin, incan_semantics_core::SymbolOrigin::RustCrate(_))
        || version.has_compiled_calls()
            && matches!(call.target.origin, incan_semantics_core::SymbolOrigin::Package { .. }))
    {
        return Err(format!(
            "namespace native call must select an admitted native item: {call:?}"
        ));
    }
    if call.receiver.is_some() && !matches!(call.target.origin, incan_semantics_core::SymbolOrigin::Package { .. }) {
        return Err("namespace native receiver must select a compiled Loaf method".into());
    }
    if !call.operands.is_empty() && !matches!(call.target.origin, incan_semantics_core::SymbolOrigin::RustCrate(_)) {
        return Err("namespace native operand must select a Rust item".into());
    }
    Ok(call)
}

/// Check the exact receiver operand and any selected method arguments before native call admission.
fn validate_native_method_operands(call: &NativeCallFacts, version: NominalFrameVersion) -> Result<(), String> {
    let invalid_receiver = call.receiver_operand().is_some_and(|operand| {
        if !matches!(operand.value, CheckedTextInput::Local { slot, .. } if Some(slot) == call.receiver) {
            return true;
        }
        match operand.access {
            CheckedOperandAccess::Direct if operand.fields.is_empty() => !call.uses_positioned_receiver_abi(),
            CheckedOperandAccess::Direct => !version.has_checked_payloads(),
            CheckedOperandAccess::Payload => !version.has_checked_payloads() || operand.payload_steps.is_empty(),
            CheckedOperandAccess::Index { .. } => !version.has_indexed_receivers(),
            CheckedOperandAccess::IndexedField { borrowed } => {
                !version.has_nested_assignments() || !borrowed || !operand.fields.is_empty()
            }
            _ => true,
        }
    });
    if !version.has_method_arguments()
        || call.has_method_selection() && !version.has_selected_methods()
        || invalid_receiver
        || call.ordinary_operands().iter().any(|operand| operand.parameter == 0)
    {
        return Err("invalid namespace checked method operand boundary".into());
    }
    Ok(())
}

/// Write a checked boundary operand without serializing its executable expression.
pub(super) fn project_native_operand(operand: &NativeOperandFacts, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![
        operand.parameter.project(),
        collections::project_text_input(operand.value),
        collections::project_fields(&operand.fields),
    ];
    if version.has_operand_projections() {
        let (tag, key, flag) = match operand.access {
            CheckedOperandAccess::Direct => (0usize, None, false),
            CheckedOperandAccess::Index { key, borrowed } => (1, Some(collections::project_text_input(key)), borrowed),
            CheckedOperandAccess::Slice => (2, None, false),
            CheckedOperandAccess::BytesLiteral { nonempty } => (3, None, nonempty),
            CheckedOperandAccess::IndexedField { borrowed } => (4, None, borrowed),
            CheckedOperandAccess::Payload => (5, None, false),
        };
        let key = key.map_or(Cell::None, |key| Cell::Some(Box::new(key)));
        fields.push(Cell::Tuple(vec![tag.project(), key, flag.project()]));
    }
    if version.has_indexed_fields() {
        fields.push(clone_calls::project_place_steps(&operand.indexed_field, version));
    }
    if version.has_checked_payloads() {
        fields.push(Cell::List(
            operand.payload_steps.iter().map(project_payload_step).collect(),
        ));
    }
    Cell::Tuple(fields)
}

/// Read a checked boundary operand's slot, ownership, and canonical storage path.
pub(super) fn restore_native_operand(value: Cell, version: NominalFrameVersion) -> Result<NativeOperandFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace native operand".into());
    };
    let payload_steps = if version.has_checked_payloads() {
        let Some(Cell::List(steps)) = fields.pop() else {
            return Err("invalid namespace checked payload path".into());
        };
        steps
            .into_iter()
            .map(restore_payload_step)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    let indexed_field = if version.has_indexed_fields() {
        clone_calls::restore_place_steps(
            fields.pop().ok_or("missing namespace indexed field selection")?,
            version,
        )?
    } else {
        Vec::new()
    };
    let access = if version.has_operand_projections() {
        restore_operand_access(
            fields.pop().ok_or("missing namespace native operand selection")?,
            version,
        )?
    } else {
        CheckedOperandAccess::Direct
    };
    let [parameter, value, fields] = fields
        .try_into()
        .map_err(|_| "invalid namespace native operand fields")?;
    let value = collections::restore_argument_input(value, version)?;
    let fields = collections::restore_fields(fields)?;
    let is_local = matches!(value, CheckedTextInput::Local { .. });
    if (!fields.is_empty() || matches!(access, CheckedOperandAccess::Index { .. } | CheckedOperandAccess::Slice))
        && !is_local
    {
        return Err("native operand projection has no checked local".into());
    }
    if matches!(access, CheckedOperandAccess::BytesLiteral { .. }) && value != CheckedTextInput::Other {
        return Err("byte literal native operand carries another source".into());
    }
    if matches!(access, CheckedOperandAccess::IndexedField { .. }) {
        use internal_models_native::namespace_nominal_records::CloneReceiverStep;
        let index_depth = indexed_field.iter().filter(|step| step.index_input().is_some()).count();
        let supported = match indexed_field.last() {
            Some(CloneReceiverStep::Field(_) | CloneReceiverStep::TupleField(_)) => index_depth > 0,
            Some(CloneReceiverStep::Index(_) | CloneReceiverStep::LiteralIndex(_)) => {
                version.has_nested_assignments() || version.has_indexed_value_operands() && index_depth > 1
            }
            None => false,
        };
        if !is_local || !fields.is_empty() || !supported {
            return Err("invalid namespace indexed field operand".into());
        }
    } else if access == CheckedOperandAccess::Slice && !indexed_field.is_empty() {
        // A slice of a stored entry carries the indexed path it copies from.
        if !is_local || !fields.is_empty() || !indexed_field.iter().any(|step| step.index_input().is_some()) {
            return Err("invalid namespace sliced entry operand".into());
        }
    } else if !indexed_field.is_empty() {
        return Err("unexpected namespace indexed field projection".into());
    }
    if (access == CheckedOperandAccess::Payload) != !payload_steps.is_empty() || !payload_steps.is_empty() && !is_local
    {
        return Err("invalid namespace checked payload operand".into());
    }
    Ok(NativeOperandFacts {
        parameter: usize::restore(parameter)?,
        value,
        fields,
        access,
        indexed_field,
        payload_steps,
    })
}

/// Verify the typed selection before turning it into an independent argument fact.
fn restore_operand_access(value: Cell, version: NominalFrameVersion) -> Result<CheckedOperandAccess, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace operand selection".into());
    };
    let [tag, key, flag] = fields
        .try_into()
        .map_err(|_| "invalid namespace operand selection arity")?;
    let key = match key {
        Cell::None => None,
        Cell::Some(key) => Some(collections::restore_text_input(*key)?),
        _ => return Err("invalid namespace operand index key".into()),
    };
    let flag = bool::restore(flag)?;
    match (usize::restore(tag)?, key, flag) {
        (0, None, false) => Ok(CheckedOperandAccess::Direct),
        (1, Some(key), borrowed) => Ok(CheckedOperandAccess::Index { key, borrowed }),
        (2, None, false) => Ok(CheckedOperandAccess::Slice),
        (3, None, nonempty) => Ok(CheckedOperandAccess::BytesLiteral { nonempty }),
        (4, None, borrowed) if version.has_indexed_fields() => Ok(CheckedOperandAccess::IndexedField { borrowed }),
        (5, None, false) if version.has_checked_payloads() => Ok(CheckedOperandAccess::Payload),
        _ => Err("invalid namespace operand selection tag".into()),
    }
}

/// Retain the checked member type, with the original carrier present only for Some payloads.
fn project_payload_step(step: &CheckedPayloadStep) -> Cell {
    let (payload, option) = match step {
        CheckedPayloadStep::Union(ty) => (ty, None),
        CheckedPayloadStep::Option {
            option_type,
            payload_type,
        } => (payload_type, Some(option_type)),
    };
    let option = option.map_or(Cell::None, |ty| Cell::Some(Box::new(ty.project())));
    Cell::Tuple(vec![payload.project(), option])
}

/// Restore the checked payload types before the frame verifies their concrete layout.
fn restore_payload_step(value: Cell) -> Result<CheckedPayloadStep, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace checked payload step".into());
    };
    let [payload, option] = fields
        .try_into()
        .map_err(|_| "invalid namespace checked payload field count")?;
    let payload_type = IncanType::restore(payload)?;
    Ok(match option {
        Cell::None => CheckedPayloadStep::Union(payload_type),
        Cell::Some(option) => CheckedPayloadStep::Option {
            option_type: IncanType::restore(*option)?,
            payload_type,
        },
        _ => return Err("invalid namespace checked Option payload".into()),
    })
}
