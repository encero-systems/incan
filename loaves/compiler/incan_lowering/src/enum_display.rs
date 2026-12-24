//! Native Rust enum formatting and checked derived Display for source enums.

use incan_lang::lang::derives::DeriveId;
use incan_mir_plan_native::{Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign};
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::body_ir::Operand as SourceOperand;

use crate::checked_values::scalar_place;
use crate::decls::{has_derive, library_enum_item};
use crate::element_places::is_element_place;
use crate::formatting::{native_format_text, value_enum_owner};
use crate::frame::{Builder, place_type, read_place, temporary};
use crate::plan_indices::table_position;

/// Use native Display for a Rust enum and retained derived Display for source enum storage.
///
/// A source enum keeps its source Display contract wherever its layout was compiled: one declared in another Loaf has
/// a library item, but its carrier implements no native Display. A value enum displays its value, which its caller
/// selects, even when it also derives Display.
pub fn display_enum_place(
    builder: &mut Builder,
    place: &Place,
    owner: i64,
    name: &str,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let Some(declaration) = builder.enums().get(table_position(owner)) else {
        return Ok(None);
    };
    if native_enum_declaration(declaration) {
        let argument = enum_reference(builder, place.clone(), owner, name, span);
        return Ok(Some(native_format_text(builder, argument, false, span)?));
    }
    if !has_derive(&declaration.derives, DeriveId::Display) || value_enum_owner(builder, owner) >= 0 {
        return Ok(None);
    }
    Ok(Some(borrowed_enum_debug(builder, place.clone(), owner, name, span)?))
}

/// Borrow an exact native enum local or structural field for Rust Display or Debug; trait validation stays in rustc.
pub fn native_enum_text(
    builder: &mut Builder,
    value: &SourceOperand,
    debug: bool,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let SourceOperand::Place(read) = value else {
        return Ok(None);
    };
    if read.place.local_id().is_none() || is_element_place(builder, &read.place)? {
        return Ok(None);
    }
    let place = scalar_place(builder, &read.place, span)?;
    let argument = match place_type(&builder.locals, &place) {
        PlanType::Enum(owner, name) => {
            if !native_enum_owner(builder, owner) {
                return Ok(None);
            }
            enum_reference(builder, place, owner, &name, span)
        }
        PlanType::EnumRef(owner, _) => {
            if !native_enum_owner(builder, owner) {
                return Ok(None);
            }
            read_place(place, false, span)
        }
        _ => return Ok(None),
    };
    Ok(Some(native_format_text(builder, argument, debug, span)?))
}

/// Require an authenticated Rust enum layout, independently of compiled source enum aliases and their derives.
pub fn native_enum_owner(builder: &Builder, owner: i64) -> bool {
    let Some(declaration) = builder.enums().get(table_position(owner)) else {
        return false;
    };
    native_enum_declaration(declaration)
}

/// Whether retained metadata selects a Rust enum's physical layout and trait implementations.
pub(crate) fn native_enum_declaration(declaration: &incan_semantics_core::body_ir::EnumDeclaration) -> bool {
    !library_enum_item(declaration).is_empty() && matches!(declaration.canonical.origin, SymbolOrigin::RustCrate(_))
}

/// Format an enum through its retained Debug implementation without cloning or consuming its payload.
pub fn borrowed_enum_debug(
    builder: &mut Builder,
    value: Place,
    owner: i64,
    name: &str,
    span: &SourceSpan,
) -> Result<Place, String> {
    let argument = enum_reference(builder, value, owner, name, span);
    native_format_text(builder, argument, true, span)
}

/// Borrow the original enum storage for a native formatter without cloning or consuming its payload.
fn enum_reference(builder: &mut Builder, value: Place, owner: i64, name: &str, span: &SourceSpan) -> Operand {
    let reference = temporary(builder, PlanType::EnumRef(owner, name.to_owned()), span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(value), span));
    read_place(reference, false, span)
}
