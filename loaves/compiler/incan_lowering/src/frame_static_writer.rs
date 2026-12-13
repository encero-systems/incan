//! Prepare the exclusive guard, ABI and replacement operands for a checked static field write.

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{GlobalWritePolicy, Rvalue, Statement, StatementKind, StaticDeclaration};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{
    ClosureBranch, StaticAccessFacts, StaticFieldWriteFacts, StaticReceiverProjection,
};

use crate::computed_statics::{declared_static_guard, is_computed_static, static_binding_suffix};
use crate::frame_collection_uses::{checked_collection_fields, close_field_path};
use crate::frame_native_operands::{checked_operand, declare_retained_operand};
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::layout_types::native_source_type;
use crate::static_field_writer::StaticFieldWriter;

/// Retain a structural checked write and the statement site that names its helper.
pub(crate) fn checked_field_write(
    statement: &Statement,
    statics: &[StaticDeclaration],
    position: usize,
    branches: &[ClosureBranch],
) -> Option<StaticFieldWriteFacts> {
    let StatementKind::Assign { place, rvalue } = &statement.kind else {
        return None;
    };
    let cell = place.global()?;
    if cell.write_policy == GlobalWritePolicy::ReadOnly
        || cell.identity.kind != SemanticSourceTargetKind::Static
        || !matches!(
            cell.identity.origin,
            SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
        )
        || place.projection.is_empty()
    {
        return None;
    }
    let slot = crate::decls::static_slot(statics, cell).ok()?;
    if !is_computed_static(&statics[slot]) {
        return None;
    }
    Some(StaticFieldWriteFacts {
        storage: StaticAccessFacts {
            storage: cell.identity.clone(),
            storage_type: cell.ty.clone(),
            start: statement.span.start,
        },
        field: StaticReceiverProjection {
            fields: checked_collection_fields(place)?,
            statement: position,
            branches: branches.to_vec(),
        },
        operand: match rvalue {
            Rvalue::Use(input) => checked_operand(0, input),
            _ => None,
        },
    })
}

/// Close the same structural field layout and exclusive cell guard as the write's eventual native body.
pub(crate) fn declare_field_write(
    frame: &FrameSelection<'_>,
    write: &StaticFieldWriteFacts,
    native_owner: &str,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<Option<(StaticFieldWriter, CalleeKind)>, String> {
    let access = &write.storage;
    let slot = crate::decls::static_slot_for(&frame.program.statics, &access.storage, &access.storage_type)?;
    let storage = &frame.program.statics[slot];
    if !is_computed_static(storage) {
        return Ok(None);
    }
    let root = native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        &access.storage_type,
        intrinsics,
        frame.file,
    )?;
    if !matches!(root, PlanType::Model(..)) {
        return Ok(None);
    }
    let field = close_field_path(frame, root.clone(), &write.field.fields, intrinsics)?;
    if let Some(operand) = &write.operand {
        declare_retained_operand(frame, operand, &field, intrinsics, span, externals, effects)?;
    }
    let binding = static_binding_suffix(storage, &frame.program.decorated_bindings);
    let lexical = HelperSite::closure_suffix(&write.field.branches, write.field.statement);
    let name = StaticFieldWriter::name(native_owner, &format!("{binding}{lexical}"));
    let guard = declared_static_guard(storage, slot, name.clone(), true)?;
    let writer = StaticFieldWriter::new(name, root, field, span)?;
    externals.push(writer.replacement());
    Ok(Some((writer, guard)))
}
