//! The runtime entry points that key a process-wide static cell by its compiled unit and its unit-local slot.
//!
//! Every unit (a Loaf, or the program) numbers its statics from 0, so the runtime keys each cell by unit and slot. A
//! plan names the slot as the call's second argument, a literal. That slot is a position in the unit's static table,
//! which an added or removed static in another module moves, so a stored product names the cell by its static and
//! binds it to the current slot when it is restored.

use crate::body::{CalleeKind, Constant, Operand, OperandKind, TerminatorKind};
use crate::nominal::{NominalKind, NominalRemap};
use crate::plan::Function;

/// Claim a module's computed initialization, keyed by the module's first computed cell.
pub const BEGIN_MODULE_INITIALIZATION: &str = "incan_native_runtime::begin_unit_module_initialization";
/// Settle a module's computed initialization.
pub const END_MODULE_INITIALIZATION: &str = "incan_native_runtime::end_unit_module_initialization";
/// Release a module's failed computed initialization.
pub const FAIL_MODULE_INITIALIZATION: &str = "incan_native_runtime::fail_unit_module_initialization";

/// Whether a runtime call keys a process-wide cell by its first argument, the unit, and its second, a unit-local
/// static slot or module key.
pub fn is_unit_keyed_runtime_call(path: &str) -> bool {
    matches!(
        path,
        BEGIN_MODULE_INITIALIZATION
            | END_MODULE_INITIALIZATION
            | FAIL_MODULE_INITIALIZATION
            | "incan_native_runtime::read_static_bool_in_unit"
            | "incan_native_runtime::write_static_bool_in_unit"
            | "incan_native_runtime::read_static_float_in_unit"
            | "incan_native_runtime::write_static_float_in_unit"
            | "incan_native_runtime::read_static_int_in_unit"
            | "incan_native_runtime::write_static_int_in_unit"
            | "incan_native_runtime::read_static_int_set_in_unit"
            | "incan_native_runtime::write_static_int_set_in_unit"
            | "incan_native_runtime::read_static_text_in_unit"
            | "incan_native_runtime::write_static_text_in_unit"
            | "incan_native_runtime::read_static_text_int_dict_in_unit"
            | "incan_native_runtime::write_static_text_int_dict_in_unit"
    )
}

/// Translate the cell argument of a unit-keyed call through the static table: a unit slot becomes the product's
/// ordinal for that static when a product is stored, and the ordinal becomes the static's current slot when it is
/// restored. A negative key is a callable registration's cell, a digest of its module and item that no declaration
/// moves, and stays as it is; any other call keeps its arguments too.
pub(crate) fn rebind_cell_argument(
    path: &str,
    arguments: &mut [Operand],
    remap: &mut NominalRemap,
) -> Result<(), String> {
    if !is_unit_keyed_runtime_call(path) {
        return Ok(());
    }
    let Some(Operand {
        kind: OperandKind::Literal(Constant::Int(position)),
        ..
    }) = arguments.get_mut(1)
    else {
        return Err(format!(
            "unit-keyed runtime call `{path}` names its cell without a literal slot"
        ));
    };
    if *position >= 0 {
        *position = remap.slot(NominalKind::Static, *position, "")?.index;
    }
    Ok(())
}

/// The unit slots of the static cells a function's calls name, in call order. Native code spells each as a literal, so
/// what native reuse keys a function's code by must carry them: an edit elsewhere moves a slot without changing the
/// function's own checked meaning.
pub fn named_cells(function: &Function) -> Vec<i64> {
    let mut cells = Vec::new();
    for block in &function.blocks {
        let TerminatorKind::Call(callee, arguments, ..) = &block.terminator.kind else {
            continue;
        };
        match &callee.kind {
            CalleeKind::StaticLoad(slot)
            | CalleeKind::StaticStore(slot)
            | CalleeKind::StaticForce(slot)
            | CalleeKind::StaticMethod(slot, _)
            | CalleeKind::ModuleInitialized(slot)
            | CalleeKind::ModuleComplete(slot) => cells.push(*slot),
            CalleeKind::External(path) if is_unit_keyed_runtime_call(path) => {
                if let Some(Operand {
                    kind: OperandKind::Literal(Constant::Int(slot)),
                    ..
                }) = arguments.get(1)
                    && *slot >= 0
                {
                    cells.push(*slot);
                }
            }
            _ => {}
        }
    }
    cells
}
