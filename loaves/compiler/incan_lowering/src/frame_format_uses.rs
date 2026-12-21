//! Select injected formatting helpers from checked source storage.

use incan_lang::lang::derives::DeriveId;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::operation_recipe::OperandAccess;
use incan_mir_plan_native::{
    CalleeKind, Carrier, EnumDeclaration, ExternalFunction, PlanType, SourceSpan, carrier_position, is_carrier_index,
};
use incan_semantics_core::body_ir::{
    AssertionKind, Body, BuiltinFnId, CallableTarget, Callee, Constant, FormatPart, FormatStyle, Operand, PlaceElem,
    Rvalue, Statement, StatementKind,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType, SymbolOrigin};
use internal_models_native::namespace_nominal_records::{CloneReceiverStep, FrameFormatFacts};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::decls::{has_derive, library_enum_item, library_item};
use crate::frame_collection_uses::{checked_collection_fields, selected_field_type};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::layout_types::shared_receiver_type;
use crate::numerics::has_sized_numeric;

/// Retain the checked sites where the formatter can require a native trait operation.
pub(crate) enum FormatInput {
    /// A literal at its original interpolation index.
    Text(usize),
    /// A selected value whose native formatter may require an effect.
    Value(OperationInput, FrameFormatFacts),
}

/// Project format parts and selected value observations in source order.
pub(crate) fn visit_format_uses(body: &Body, statement: &Statement, mut retain: impl FnMut(FormatInput)) {
    walk_format_inputs(body, statement, |input| {
        let (input, operand, style) = match input {
            FormatOperand::Text(part) => {
                retain(FormatInput::Text(part));
                return;
            }
            FormatOperand::Value(input, operand, style) => (input, operand, style),
        };
        let Operand::Place(read) = operand else { return };
        let Some(local) = read.place.local_id().map(|local| local.index()) else {
            return;
        };
        if let Some(indexed) = checked_shared_format_path(body, operand) {
            retain(FormatInput::Value(
                input,
                FrameFormatFacts {
                    local,
                    fields: Vec::new(),
                    indexed,
                    style,
                    start: statement.span.start,
                },
            ));
            return;
        }
        if style == FormatStyle::Display
            && read.place.projection.is_empty()
            && body.locals.get(local).is_some_and(|local| {
                matches!(&local.ty, IncanType::Primitive(_))
                    || matches!(&local.ty, IncanType::Ref(inner)
                        if **inner == IncanType::Primitive(IncanPrimitiveType::Str))
            })
        {
            // The direct runtime producer owns primitive display and shared string copying.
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
            retain(FormatInput::Value(
                input,
                FrameFormatFacts {
                    local,
                    fields,
                    indexed: Vec::new(),
                    style,
                    start: statement.span.start,
                },
            ));
        }
    });
}

/// Retain the checked indexes and fields of a format operand that lowering displays through a loan of the stored
/// value: any read into immutable collection storage, and a list or dictionary element that is itself a collection.
pub(crate) fn checked_shared_format_path(body: &Body, operand: &Operand) -> Option<Vec<CloneReceiverStep>> {
    let Operand::Place(read) = operand else { return None };
    if !read
        .place
        .projection
        .iter()
        .any(|step| matches!(step, PlaceElem::Index(_)))
    {
        return None;
    }
    let source = &body.locals.get(read.place.local_id()?.index())?.ty;
    let source = match source {
        IncanType::Ref(inner) | IncanType::RefMut(inner) => inner.as_ref(),
        source => source,
    };
    let frozen = [CollectionTypeId::FrozenList, CollectionTypeId::FrozenDict]
        .into_iter()
        .any(|id| source.collection_arguments(id).is_some());
    (frozen || displays_collection_element(source, &read.place.projection))
        .then(|| crate::frame_clone_receiver::checked_projection(&read.place))
        .flatten()
}

/// One index into a list, or into a dictionary's values, whose element is a list, dictionary or set.
fn displays_collection_element(source: &IncanType, projection: &[PlaceElem]) -> bool {
    let ([PlaceElem::Index(_)] | [PlaceElem::Deref, PlaceElem::Index(_)]) = projection else {
        return false;
    };
    let element = match source.collection_arguments(CollectionTypeId::List) {
        Some([element]) => element,
        _ => match source.collection_arguments(CollectionTypeId::Dict) {
            Some([_, value]) => value,
            _ => return false,
        },
    };
    [CollectionTypeId::List, CollectionTypeId::Dict, CollectionTypeId::Set]
        .into_iter()
        .any(|id| element.collection_arguments(id).is_some())
}

/// Visit checked display and debug operands in their native evaluation order.
pub(crate) fn visit_format_operands(
    body: &Body,
    statement: &Statement,
    mut observe: impl FnMut(OperationInput, &Operand, FormatStyle),
) {
    walk_format_inputs(body, statement, |input| {
        if let FormatOperand::Value(input, operand, style) = input {
            observe(input, operand, style);
        }
    });
}

/// Whether a call displays each argument through its formatter instead of reading it by value.
pub(crate) fn displays_arguments(callee: &Callee) -> bool {
    matches!(
        callee,
        Callee::Function(CallableTarget::Named(call))
            if matches!(call.builtin, Some(BuiltinFnId::Str | BuiltinFnId::Print))
    )
}

/// Raw parts of the existing checked format-input walk.
enum FormatOperand<'a> {
    Text(usize),
    Value(OperationInput, &'a Operand, FormatStyle),
}

/// Walk original format parts or builtin operands without allocating a new input list.
fn walk_format_inputs<'a>(body: &Body, statement: &'a Statement, mut observe: impl FnMut(FormatOperand<'a>)) {
    match &statement.kind {
        StatementKind::Assign {
            rvalue: Rvalue::Format(parts),
            ..
        } => {
            for (position, part) in parts.iter().enumerate() {
                match part {
                    FormatPart::Literal(_) => observe(FormatOperand::Text(position)),
                    FormatPart::Expr { operand, style } => {
                        observe(FormatOperand::Value(
                            OperationInput::FormatPart(position),
                            operand,
                            *style,
                        ));
                    }
                }
            }
        }
        StatementKind::Call { callee, args, .. } if displays_arguments(callee) => {
            for (position, argument) in args.iter().enumerate() {
                if let Some(operand) = argument.as_one() {
                    observe(FormatOperand::Value(
                        OperationInput::WrittenArgument(position),
                        operand,
                        FormatStyle::Display,
                    ));
                }
            }
        }
        StatementKind::Return { value: Some(operand) }
            if body.return_type == IncanType::Primitive(IncanPrimitiveType::Str) && body.returned_view.is_none() =>
        {
            observe(FormatOperand::Value(
                OperationInput::Result,
                operand,
                FormatStyle::Display,
            ));
        }
        StatementKind::Assert {
            kind: AssertionKind::Condition { cond },
            message: Some(operand),
            ..
        } if !matches!(cond, Operand::Constant(Constant::Bool(true))) => {
            observe(FormatOperand::Value(
                OperationInput::WrittenArgument(1),
                operand,
                FormatStyle::Display,
            ));
        }
        _ => {}
    }
}

/// The selected formatter and any direct operand instruction issued by the same storage query.
pub(crate) struct SelectedFormatter {
    /// Exact trait target for the placed native effect.
    pub(crate) kind: CalleeKind,
    /// Direct access to the admitted local or its canonical fields.
    pub(crate) access: Option<OperandAccess>,
}

/// Close the exact native formatting carrier from the same nominal or scalar storage the formatter reads.
pub(crate) fn declare_format_use(
    frame: &FrameSelection<'_>,
    usage: &FrameFormatFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<incan_mir_plan_native::Callee>,
) -> Result<Option<SelectedFormatter>, String> {
    let ty = if usage.indexed.is_empty() {
        selected_field_type(frame, usage.local, &usage.fields, intrinsics)?
    } else {
        crate::frame_indexed_fields::declare_indexed_format(frame, usage, intrinsics, span, externals, effects)?
    };
    let projected = !usage.fields.is_empty() || !usage.indexed.is_empty();
    let access = usage
        .indexed
        .is_empty()
        .then(|| crate::formatting::direct_trait_format_access(&ty, usage.style, !projected))
        .flatten();
    Ok(
        declare_format_carrier(frame, ty, projected, usage.style, intrinsics, span, externals)?
            .map(|kind| SelectedFormatter { kind, access }),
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
    if debug && crate::formatting::structural_debug_type(&ty) {
        return crate::formatting::borrowed_format_type(ty).map(|view| Some(CalleeKind::FormatValue(view, true)));
    }
    if projected && matches!(ty, PlanType::FrozenCollection(..) | PlanType::FrozenCollectionRef(..)) {
        return crate::formatting::borrowed_format_type(ty).map(|view| Some(CalleeKind::FormatValue(view, true)));
    }
    // A tuple displays with its debug spelling: a flat tuple element by element, any other through a shared loan.
    if !debug {
        match &ty {
            PlanType::Tuple(_) if crate::tuples::flat_tuple_display(&ty) => {
                externals.extend(crate::tuples::declare_tuple_display(&ty, span)?);
                return Ok(None);
            }
            PlanType::Tuple(elements) | PlanType::TupleRef(elements) | PlanType::TupleMutRef(elements) => {
                return Ok(Some(CalleeKind::FormatValue(
                    PlanType::TupleRef(elements.clone()),
                    true,
                )));
            }
            _ => {}
        }
    }
    if !debug && let Some(borrow) = crate::formatting::borrowed_collection_display(&ty) {
        let carrier = if borrow { shared_receiver_type(ty)? } else { ty };
        return Ok(Some(CalleeKind::FormatValue(carrier, true)));
    }
    if !debug && !projected {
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
        PlanType::Model(owner, name) | PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => {
            // The executable reads the program's nominal table, which also carries other Loaves' checked display.
            let declaration = usize::try_from(*owner)
                .ok()
                .and_then(|owner| frame.program.nominals.get(owner))
                .ok_or("format declaration lost its checked model")?;
            if !debug && declaration.display_method.is_some() {
                if let Some(crate::program_context::DisplaySelection::Native(path)) =
                    crate::model_values::checked_model_display(frame.program, *owner)
                {
                    externals.push(crate::model_values::model_display_declaration(
                        path.clone(),
                        *owner,
                        name,
                        span,
                    ));
                }
                None
            } else if debug
                || !library_item(declaration).is_empty()
                || has_derive(&declaration.derives, DeriveId::Display)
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
            externals.push(FrameRuntimeCall::CloneTextSlice.declare(span));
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
