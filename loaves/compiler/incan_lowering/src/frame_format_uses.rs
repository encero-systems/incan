//! Select injected formatting helpers from checked source storage.

use incan_lang::lang::derives::DeriveId;
use incan_mir_plan_native::{
    CalleeKind, Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan, carrier_position, is_carrier_index,
};
use incan_semantics_core::body_ir::{
    AssertionKind, Body, BuiltinFnId, CallableTarget, Callee, Constant, FormatPart, FormatStyle, Operand, PlaceElem,
    Rvalue, Statement, StatementKind,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType, SymbolOrigin};
use internal_models_native::namespace_nominal_records::FrameFormatFacts;

use crate::decls::{has_derive, library_enum_item, library_item};
use crate::frame_collection_uses::{checked_collection_fields, selected_field_type};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::layout_types::shared_receiver_type;
use crate::numerics::has_sized_numeric;

/// Retain the checked sites where the formatter can require a native trait operation.
pub(crate) fn visit_format_uses(body: &Body, statement: &Statement, mut retain: impl FnMut(FrameFormatFacts)) {
    let mut observe = |operand: &Operand, style| {
        let Operand::Place(read) = operand else { return };
        let Some(local) = read.place.local_id().map(|local| local.index()) else {
            return;
        };
        if style == FormatStyle::Display
            && read.place.projection.is_empty()
            && matches!(
                body.locals.get(local).map(|local| &local.ty),
                Some(IncanType::Primitive(_))
            )
        {
            return;
        }
        let fields = if style == FormatStyle::Display
            && matches!(read.place.projection.as_slice(), [PlaceElem::Deref])
            && body.locals.get(local).is_some_and(|local| {
                matches!(&local.ty, IncanType::Ref(inner) | IncanType::RefMut(inner)
                    if **inner == IncanType::Primitive(IncanPrimitiveType::Str))
            }) {
            Some(Vec::new())
        } else {
            checked_collection_fields(&read.place)
        };
        if let Some(fields) = fields {
            retain(FrameFormatFacts {
                local,
                fields,
                style,
                start: statement.span.start,
            });
        }
    };
    visit_format_operands(body, statement, &mut observe);
}

/// Visit checked display and debug operands in their native evaluation order.
pub(crate) fn visit_format_operands(
    body: &Body,
    statement: &Statement,
    mut observe: impl FnMut(&Operand, FormatStyle),
) {
    match &statement.kind {
        StatementKind::Assign {
            rvalue: Rvalue::Format(parts),
            ..
        } => {
            for part in parts {
                if let FormatPart::Expr { operand, style } = part {
                    observe(operand, *style);
                }
            }
        }
        StatementKind::Call {
            callee: Callee::Function(CallableTarget::Named(call)),
            args,
            ..
        } if matches!(call.builtin, Some(BuiltinFnId::Str | BuiltinFnId::Print)) => {
            for operand in args.iter().filter_map(|argument| argument.as_one()) {
                observe(operand, FormatStyle::Display);
            }
        }
        StatementKind::Return { value: Some(operand) }
            if body.return_type == IncanType::Primitive(IncanPrimitiveType::Str) && body.returned_view.is_none() =>
        {
            observe(operand, FormatStyle::Display);
        }
        StatementKind::Assert {
            kind: AssertionKind::Condition { cond },
            message: Some(operand),
            ..
        } if !matches!(cond, Operand::Constant(Constant::Bool(true))) => {
            observe(operand, FormatStyle::Display);
        }
        _ => {}
    }
}

/// Close the exact native formatting carrier from the same nominal or scalar storage the formatter reads.
pub(crate) fn declare_format_use(
    frame: &FrameSelection<'_>,
    usage: &FrameFormatFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<Option<CalleeKind>, String> {
    let ty = selected_field_type(frame, usage.local, &usage.fields, intrinsics)?;
    declare_format_carrier(
        frame,
        ty,
        !usage.fields.is_empty(),
        usage.style,
        intrinsics,
        span,
        externals,
    )
}

/// Use checked storage that has already been resolved at a native value boundary.
pub(crate) fn declare_format_carrier(
    frame: &FrameSelection<'_>,
    ty: PlanType,
    projected: bool,
    style: FormatStyle,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<Option<CalleeKind>, String> {
    let debug = style == FormatStyle::Debug;
    if !debug && let Some(borrow) = crate::formatting::projected_collection_display(&ty, projected) {
        let carrier = if borrow { shared_receiver_type(ty)? } else { ty };
        return Ok(Some(CalleeKind::FormatValue(carrier, true)));
    }
    if !debug && !projected {
        if crate::call_arguments::owned_collection(&ty) {
            return Ok(Some(CalleeKind::FormatValue(ty, true)));
        }
        if let Some(copy) = crate::frame_collection_uses::declare_collection_copy(&ty, span)? {
            let carrier = copy.return_type.clone();
            externals.push(copy);
            return Ok(Some(CalleeKind::FormatValue(carrier, true)));
        }
    }
    let native = match &ty {
        PlanType::ValidationError | PlanType::ValidationErrorRef if debug => Some(PlanType::ValidationErrorRef),
        PlanType::ValidationError | PlanType::ValidationErrorRef => {
            externals.push(FrameRuntimeCall::FormatValidationError.declare(span));
            None
        }
        PlanType::Model(owner, name) | PlanType::ModelRef(owner, name) => {
            let declaration = usize::try_from(*owner)
                .ok()
                .and_then(|owner| frame.module.nominal_declarations.get(owner))
                .ok_or("format declaration lost its checked model")?;
            if debug
                || declaration.display_method.is_none()
                    && (!library_item(declaration).is_empty() || has_derive(&declaration.derives, DeriveId::Display))
            {
                Some(PlanType::ModelRef(*owner, name.clone()))
            } else {
                None
            }
        }
        PlanType::Enum(owner, name) | PlanType::EnumRef(owner, name) => {
            if !debug
                && is_carrier_index(*owner)
                && let Some(carrier) = intrinsics.get(crate::plan_indices::table_position(carrier_position(*owner)))
                && carrier.carrier != Carrier::Declared
            {
                externals.push(carrier_display_declaration(*owner, &carrier.name, span));
                return Ok(None);
            }
            let declaration = usize::try_from(*owner)
                .ok()
                .and_then(|owner| frame.module.enum_declarations.get(owner));
            let derives_debug = debug && declaration.is_some_and(|item| has_derive(&item.derives, DeriveId::Debug));
            let native = declaration.is_some_and(|item| {
                !library_enum_item(item).is_empty() && matches!(item.canonical.origin, SymbolOrigin::RustCrate(_))
            });
            (native || derives_debug).then(|| PlanType::EnumRef(*owner, name.clone()))
        }
        PlanType::FrozenStr if !debug => {
            let formatter = crate::frame_runtime::ScalarFormatter::for_type(&ty)
                .ok_or("checked frozen text has no scalar formatter")?;
            externals.push(formatter.declare(span));
            None
        }
        PlanType::StringRef | PlanType::StringMutRef if !debug => {
            externals.push(FrameRuntimeCall::CloneText.declare(span));
            None
        }
        PlanType::StrRef if !debug => {
            externals.push(FrameRuntimeCall::ConcatText.declare(span));
            None
        }
        PlanType::Float if style == FormatStyle::TypeParameterDisplay => Some(ty),
        _ if style == FormatStyle::TypeParameterDisplay && has_sized_numeric(&ty) => Some(ty),
        _ if debug && has_sized_numeric(&ty) => Some(ty),
        PlanType::Int
        | PlanType::Float
        | PlanType::Bool
        | PlanType::Unit
        | PlanType::String
        | PlanType::StringRef
        | PlanType::StrRef
            if debug =>
        {
            Some(ty)
        }
        PlanType::StaticText => Some(ty),
        PlanType::FrozenCollectionRef(..) | PlanType::TupleRef(_) if debug => Some(ty),
        PlanType::List(..)
        | PlanType::Dict(..)
        | PlanType::Set(_)
        | PlanType::Tuple(_)
        | PlanType::FrozenCollection(..)
            if debug =>
        {
            Some(shared_receiver_type(ty)?)
        }
        _ => None,
    };
    Ok(native.map(|argument| CalleeKind::FormatValue(argument, debug)))
}

/// Declare the standard carrier display routine using the same shared enum loan as emission.
pub(crate) fn carrier_display_declaration(owner: i64, name: &str, span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "incan_native_runtime::format_carrier".into(),
        type_arguments: vec![PlanType::Enum(owner, name.to_owned())],
        parameters: vec![PlanType::EnumRef(owner, name.to_owned())],
        return_type: PlanType::String,
        span: span.clone(),
    }
}
