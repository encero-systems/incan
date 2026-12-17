//! Close checked generated type metadata against the same retained nominal declaration used for storage.

use incan_mir_plan_native::{Constant, Operand, PlanType, RvalueKind, SourceSpan, assign as plan_assign};
use incan_semantics_core::body_ir::{Place as SourcePlace, TypeMetadataOperation, TypeMetadataTarget};
use incan_semantics_core::{IncanPrimitiveType, IncanType, SemanticSourceTargetKind};

use crate::checked_values::scalar_place;
use crate::frame::{Builder, drop_owned, literal, place_type, read_place, text_literal, track_rvalue_moves};
use crate::models::model_type;
use crate::plan_indices::{plan_index, table_position};
use crate::reflection::emit_field_metadata;
use crate::text_plan::owned_literal;
use crate::type_parameters::substitute;

/// Resolve only a frontend-approved pure metadata operation; missing layouts or reflection policies refuse.
pub fn lower_type_metadata(
    builder: &mut Builder,
    target: &TypeMetadataTarget,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if target.operation == TypeMetadataOperation::SignatureTypeDisplay {
        return lower_signature_type_display(builder, target, destination, span);
    }
    if target.member.kind != SemanticSourceTargetKind::Method {
        return Err("unsupported Body IR type metadata without a generated method identity".into());
    }
    if !matches!(
        target.owner.kind,
        SemanticSourceTargetKind::GenericBinder
            | SemanticSourceTargetKind::Model
            | SemanticSourceTargetKind::Class
            | SemanticSourceTargetKind::Newtype
    ) {
        return Err("unsupported Body IR type metadata owner".into());
    }
    let projected =
        crate::argument_models::close_projected_type(&target.receiver_type, &builder.argument_model_bindings)?;
    let closed = substitute(&projected, &builder.type_parameters, &builder.type_arguments)?;
    if let Some(class_name) = primitive_class_name(target, &closed) {
        let name = owned_literal(builder, &class_name, span);
        return store_metadata(
            builder,
            read_place(name, true, span),
            PlanType::String,
            destination,
            span,
        );
    }
    let PlanType::Model(owner, _) = model_type(builder.constructors(), builder.nominals(), &closed, "")? else {
        return Err("unsupported Body IR type metadata without a retained nominal layout".into());
    };
    let declaration = &builder.nominals()[table_position(owner)];
    if !declaration.type_parameters.is_empty() {
        return Err("unsupported Body IR type metadata on an unclosed nominal layout".into());
    }
    let (value, result) = match target.operation {
        TypeMetadataOperation::Fields => {
            if target.member.declaration_name != "__fields__" {
                return Err("unsupported Body IR field metadata contract".into());
            }
            emit_field_metadata(builder, owner, destination, span)?;
            return Ok(());
        }
        TypeMetadataOperation::ClassName => {
            let class = matches!(
                declaration.canonical.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class
            );
            if target.member.declaration_name != "__class_name__" || !class {
                return Err("unsupported Body IR class-name metadata contract".into());
            }
            let class_name = declaration.canonical.declaration_name.to_string();
            let name = owned_literal(builder, &class_name, span);
            (read_place(name, true, span), PlanType::String)
        }
        TypeMetadataOperation::FieldCount => {
            if target.member.declaration_name != "__fields__" {
                return Err("unsupported Body IR field-count metadata contract".into());
            }
            let Some(fields) = &declaration.reflection_fields else {
                return Err("unsupported Body IR field-count metadata without checked visibility".into());
            };
            (literal(Constant::Int(plan_index(fields.len())), span), PlanType::Int)
        }
        TypeMetadataOperation::SignatureTypeDisplay => return Err("unsupported nominal metadata operation".into()),
    };
    store_metadata(builder, value, result, destination, span)
}

/// The source name `T.__class_name__()` reports for a primitive type argument: the spelling the program writes, the
/// same one the standard library's primitive reflection carriers return. Only the class-name contract applies.
fn primitive_class_name(target: &TypeMetadataTarget, closed: &IncanType) -> Option<String> {
    if !matches!(target.operation, TypeMetadataOperation::ClassName)
        || target.member.declaration_name != "__class_name__"
        || target.owner.kind != SemanticSourceTargetKind::GenericBinder
    {
        return None;
    }
    match closed {
        IncanType::Primitive(
            primitive @ (IncanPrimitiveType::Int
            | IncanPrimitiveType::Float
            | IncanPrimitiveType::Numeric(_)
            | IncanPrimitiveType::Bool
            | IncanPrimitiveType::Str),
        ) => Some(primitive.to_string()),
        _ => None,
    }
}

/// Write one metadata result into its checked destination carrier.
fn store_metadata(
    builder: &mut Builder,
    value: Operand,
    result: PlanType,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some(place) = destination else {
        return Err("unsupported Body IR discarded type metadata".into());
    };
    let output = scalar_place(builder, place, span)?;
    if place_type(&builder.locals, &output) != result {
        return Err("invalid Body IR type metadata result carrier".into());
    }
    let text = result == PlanType::String;
    if text {
        drop_owned(builder, output.local, span);
    }
    track_rvalue_moves(builder, &RvalueKind::Use(value.clone()));
    let local = output.local;
    builder.emit(plan_assign(output, RvalueKind::Use(value), span));
    if text {
        builder.owned.push(local);
    }
    Ok(())
}

/// Close the checked type and bake its display text into the concrete instance without observing a runtime value.
fn lower_signature_type_display(
    builder: &mut Builder,
    target: &TypeMetadataTarget,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if !target.is_signature_type_display() {
        return Err("unsupported Body IR signature type descriptor authority".into());
    }
    let closed = substitute(&target.receiver_type, &builder.type_parameters, &builder.type_arguments)?;
    let names = |name| {
        builder
            .nominals()
            .iter()
            .find(|nominal| nominal.name == name)
            .map_or(name, |nominal| nominal.canonical.declaration_name.as_str())
    };
    let name = closed.display_with_nominal_names(&names).to_string();
    let destination = destination
        .as_ref()
        .ok_or("discarded Body IR signature type descriptor")?;
    let output = scalar_place(builder, destination, span)?;
    if place_type(&builder.locals, &output) != PlanType::FrozenStr {
        return Err("invalid Body IR signature type descriptor carrier".into());
    }
    builder.emit(plan_assign(
        output,
        RvalueKind::FrozenText(text_literal(&name, span)),
        span,
    ));
    Ok(())
}
