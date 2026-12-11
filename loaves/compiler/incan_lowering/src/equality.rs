//! Borrowed collection equality uses the same PartialEq operations as legacy emission.

use incan_mir_plan_native::{ExternalFunction, Operand, PlanType, SourceSpan};

use crate::builtins::list_declaration;
use crate::calls::emit_instantiated_external;
use crate::collections::{collection_declaration, collection_owned, collection_reference, is_collection};
use crate::frame::{Builder, read_place, temporary};
use crate::lists::{list_element, list_shape};
use crate::slice_inputs::viewed_list_shape;

/// Normalize shared collection parameters, lent slices among them, to the same owned layout as literal operands.
pub fn equality_shape(ty: &PlanType) -> Option<PlanType> {
    if let Some((leaf, depth)) = viewed_list_shape(ty) {
        return Some(PlanType::List(leaf, depth));
    }
    if is_collection(ty) {
        return Some(collection_owned(ty));
    }
    None
}

/// Instantiate an exact checked collection shape without cloning either operand or its elements.
pub fn emit_collection_equality(
    builder: &mut Builder,
    ty: &PlanType,
    references: Vec<Operand>,
    unequal: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let output = temporary(builder, PlanType::Bool, span);
    let declaration = collection_equality_declaration(ty, unequal, span)?;
    emit_instantiated_external(builder, declaration, references, output.clone())?;
    Ok(read_place(output, false, span))
}

/// Declare equality or inequality for the collection layout both operands lend.
pub(crate) fn collection_equality_declaration(
    ty: &PlanType,
    unequal: bool,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let operation = if unequal { "unequal" } else { "equal" };
    match list_shape(ty) {
        Some((leaf, depth)) => {
            let reference = PlanType::ListRef(leaf.clone(), depth);
            Ok(list_declaration(
                &format!("{operation}_list"),
                list_element(&leaf, depth),
                vec![reference.clone(), reference],
                PlanType::Bool,
                span,
            ))
        }
        None => {
            let reference = collection_reference(ty, false);
            collection_declaration(ty, operation, vec![reference.clone(), reference], PlanType::Bool, span)
        }
    }
}
