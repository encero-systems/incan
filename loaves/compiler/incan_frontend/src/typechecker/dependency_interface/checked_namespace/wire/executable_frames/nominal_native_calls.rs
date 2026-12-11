//! Native and source boundary selectors in independently positioned nominal frames.

use incan_semantics_core::{IncanType, encode_incan_symbol_identity};
use internal_models_native::namespace_nominal_records::{
    CheckedTextInput, NativeCallFacts, NativeOperandFacts, NominalFrameVersion,
};

use super::{Cell, Project, collections, restore_identity};

/// Retain all checked inputs that select a metadata-derived native callable without opening its body.
pub(super) fn project_native_call(call: &NativeCallFacts, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![
        encode_incan_symbol_identity(&call.target).project(),
        IncanType::project_list(&call.arguments),
        call.result.project(),
        call.start.project(),
    ];
    if version.has_compiled_methods() {
        fields.push(call.receiver.project());
    }
    if version.has_native_operands() {
        fields.push(Cell::List(call.operands.iter().map(project_native_operand).collect()));
    }
    Cell::Tuple(fields)
}

/// Restore the checked native identity before a consumer uses its signature.
pub(super) fn restore_native_call(value: Cell, version: NominalFrameVersion) -> Result<NativeCallFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace native call".into());
    };
    let operands = if version.has_native_operands() {
        let Some(Cell::List(operands)) = fields.pop() else {
            return Err("invalid namespace native call operands".into());
        };
        operands
            .into_iter()
            .map(restore_native_operand)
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
        result: Option::<usize>::restore(result)?,
        operands,
        start: usize::restore(start)?,
    };
    if version.has_source_boundaries() && call.uses_source_boundary() {
        return Ok(call);
    }
    if !(matches!(call.target.origin, incan_semantics_core::SymbolOrigin::RustCrate(_))
        || version.has_compiled_calls()
            && matches!(call.target.origin, incan_semantics_core::SymbolOrigin::Package { .. }))
    {
        return Err("namespace native call must select an admitted native item".into());
    }
    if call.receiver.is_some() && !matches!(call.target.origin, incan_semantics_core::SymbolOrigin::Package { .. }) {
        return Err("namespace native receiver must select a compiled Loaf method".into());
    }
    if !call.operands.is_empty() && !matches!(call.target.origin, incan_semantics_core::SymbolOrigin::RustCrate(_)) {
        return Err("namespace native operand must select a Rust item".into());
    }
    Ok(call)
}

/// Write a selected Rust argument without serializing its executable expression.
fn project_native_operand(operand: &NativeOperandFacts) -> Cell {
    Cell::Tuple(vec![
        operand.parameter.project(),
        collections::project_text_input(operand.value),
        collections::project_fields(&operand.fields),
    ])
}

/// Read a Rust argument's retained slot, ownership and canonical storage path.
fn restore_native_operand(value: Cell) -> Result<NativeOperandFacts, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace native operand".into());
    };
    let [parameter, value, fields] = fields
        .try_into()
        .map_err(|_| "invalid namespace native operand fields")?;
    let value = collections::restore_text_input(value)?;
    let fields = collections::restore_fields(fields)?;
    if !fields.is_empty() && !matches!(value, CheckedTextInput::Local { .. }) {
        return Err("native operand field path has no checked local".into());
    }
    Ok(NativeOperandFacts {
        parameter: usize::restore(parameter)?,
        value,
        fields,
    })
}
