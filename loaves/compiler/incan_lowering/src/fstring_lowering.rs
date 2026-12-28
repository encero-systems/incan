//! Append interpolation inputs through short text loans into one independently owned result.

use incan_mir_plan_native::{
    Constant, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
    place as plan_place,
};
use incan_semantics_core::body_ir::{
    Constant as SourceConstant, FormatPart, FormatStyle, Operand as SourceOperand, OwnershipFact,
};

use crate::checked_values::scalar_place;
use crate::display_projections::SharedDisplayPath;
use crate::formatting::{debug_operand, display_operand, display_value_operand};
use crate::frame::{
    Builder, dereferenced_place, drop_owned, forget_owned, literal, place_type, read_place, temporary, text_literal,
};
use crate::operand_borrows::{borrow_str_operand, frozen_text_slice, static_text_slice, string_reference_slice};
use crate::sequence_builtins::source_operand_type;
use crate::static_observations::StaticObservation;
use crate::text_plan::owned_literal;

/// Build one owned answer in source order. Each input loan ends before the next interpolation is evaluated;
/// generated display strings are dropped after their append, and existing text owners remain with their frame.
pub(crate) fn lower_format(
    builder: &mut Builder,
    destination: Place,
    retained: &[FormatPart],
    span: &SourceSpan,
) -> Result<(), String> {
    let (result, retained) = continued_result(builder, retained, span)?;
    for part in retained {
        match part {
            FormatPart::Literal(text) => {
                if !text.is_empty() {
                    append(builder, &result, text_literal(text, span), span)?;
                }
            }
            FormatPart::Expr { operand, style } => {
                if !matches!(style, FormatStyle::Debug) && append_lent(builder, &result, operand, span)? {
                    continue;
                }
                let text = match style {
                    FormatStyle::Display => display_operand(builder, operand, span)?,
                    FormatStyle::Debug => debug_operand(builder, operand, span)?,
                    FormatStyle::TypeParameterDisplay => display_value_operand(builder, operand, span, true)?,
                };
                let slice = storage_slice(builder, text.clone(), span)?;
                append(builder, &result, slice, span)?;
                if !builder.owned.contains(&text.local) {
                    builder.owned.push(text.local);
                }
                drop_owned(builder, text.local, span);
            }
        }
    }
    forget_owned(builder, result.local);
    builder.emit(plan_assign(
        destination,
        RvalueKind::Use(read_place(result, true, span)),
        span,
    ));
    Ok(())
}

/// Consume the checker's preceding Format result when its value is moved into this continuation. An ordinary
/// borrowed interpolation retains its owner; only a whole owned String with a checked move can become the result.
fn continued_result<'a>(
    builder: &mut Builder,
    parts: &'a [FormatPart],
    span: &SourceSpan,
) -> Result<(Place, &'a [FormatPart]), String> {
    if let Some((
        FormatPart::Expr {
            operand,
            style: FormatStyle::Display,
        },
        rest,
    )) = parts.split_first()
        && let SourceOperand::Place(read) = operand.as_ref()
        && read.fact == OwnershipFact::Move
        && read.place.global().is_none()
        && read.place.projection.is_empty()
        && source_operand_type(builder, operand, span)? == PlanType::String
    {
        let owner = scalar_place(builder, &read.place, span)?;
        if builder.owned.contains(&owner.local) {
            return Ok((owner, rest));
        }
    }
    let result = owned_literal(builder, "", span)?;
    builder.owned.push(result.local);
    Ok((result, parts))
}

/// Append text without materializing another owner, including a guarded static's selected text field or element.
fn append_lent(
    builder: &mut Builder,
    result: &Place,
    value: &SourceOperand,
    span: &SourceSpan,
) -> Result<bool, String> {
    let SourceOperand::Place(read) = value else {
        if let SourceOperand::Constant(SourceConstant::Str(text) | SourceConstant::FrozenStr(text)) = value {
            append(builder, result, text_literal(text, span), span)?;
            return Ok(true);
        }
        return Ok(false);
    };
    if read.place.global().is_some() {
        if let Some(observation) = StaticObservation::for_place(builder, &read.place, span)? {
            if !lent_text_type(&observation.selected) {
                return Ok(false);
            }
            let receiver = result_reference(builder, result, span);
            observation.emit(
                builder,
                PlanType::Unit,
                vec![(PlanType::StringMutRef, receiver)],
                span,
                |frame, source| {
                    let slice = storage_slice(frame, source, span)?;
                    append_reference(frame, read_place(plan_place(2, span), true, span), slice, span)?;
                    Ok(literal(Constant::Unit, span))
                },
            )?;
            return Ok(true);
        }
        let receiver = result_reference(builder, result, span);
        return Ok(SharedDisplayPath::with_static_action(
            builder,
            &read.place,
            span,
            PlanType::Unit,
            vec![(PlanType::StringMutRef, receiver)],
            lent_text_type,
            |frame, source, inputs| {
                let receiver = inputs.into_iter().next().ok_or("missing interpolation result loan")?;
                let slice = storage_slice(frame, source, span)?;
                append_reference(frame, receiver, slice, span)?;
                Ok(literal(Constant::Unit, span))
            },
        )?
        .is_some());
    }
    let ty = source_operand_type(builder, value, span)?;
    if !lent_text_type(&ty) {
        return Ok(false);
    }
    let slice = if let Some(selected) = SharedDisplayPath::local(builder, &read.place, span)? {
        storage_slice(builder, selected, span)?
    } else if matches!(ty, PlanType::StringMutRef | PlanType::StaticText | PlanType::FrozenStr) {
        let selected = scalar_place(builder, &read.place, span)?;
        storage_slice(builder, selected, span)?
    } else {
        borrow_str_operand(builder, value, span)?
    };
    append(builder, result, slice, span)?;
    if read.fact == OwnershipFact::Move && read.place.projection.is_empty() {
        let owner = scalar_place(builder, &read.place, span)?;
        drop_owned(builder, owner.local, span);
    }
    Ok(true)
}

/// Text carriers that can be viewed without constructing another string owner, including baked static text and a
/// frozen text wrapper such as an element of a const collection.
fn lent_text_type(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::String
            | PlanType::StringRef
            | PlanType::StringMutRef
            | PlanType::StrRef
            | PlanType::StaticText
            | PlanType::FrozenStr
    )
}

/// Expose selected text storage as a slice for a call that completes before the storage loan ends. Baked static text
/// and a frozen wrapper lend their text in place.
fn storage_slice(builder: &mut Builder, mut source: Place, span: &SourceSpan) -> Result<Operand, String> {
    match place_type(&builder.locals, &source) {
        PlanType::StrRef => return Ok(read_place(source, false, span)),
        PlanType::StaticText => return static_text_slice(builder, read_place(source, false, span), span),
        PlanType::StringRef => return string_reference_slice(builder, read_place(source, false, span), span),
        PlanType::FrozenStr => return frozen_text_slice(builder, source, span),
        PlanType::StringMutRef => source = dereferenced_place(&source, PlanType::String, span)?,
        PlanType::String => {}
        _ => return Err("unsupported interpolation text storage".into()),
    }
    let reference = temporary(builder, PlanType::StringRef, span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(source), span));
    string_reference_slice(builder, read_place(reference, false, span), span)
}

/// Lend the independently owned result exclusively for one append call.
fn result_reference(builder: &mut Builder, result: &Place, span: &SourceSpan) -> Operand {
    let receiver = temporary(builder, PlanType::StringMutRef, span);
    builder.emit(plan_assign(
        receiver.clone(),
        RvalueKind::MutBorrow(result.clone()),
        span,
    ));
    read_place(receiver, true, span)
}

/// Append a borrowed slice without transferring either input's storage ownership.
fn append(builder: &mut Builder, result: &Place, text: Operand, span: &SourceSpan) -> Result<(), String> {
    let receiver = result_reference(builder, result, span);
    append_reference(builder, receiver, text, span)
}

/// Invoke the existing native String append method; it copies only the input bytes into the result's allocation.
fn append_reference(builder: &mut Builder, receiver: Operand, text: Operand, span: &SourceSpan) -> Result<(), String> {
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: "alloc::string::String::push_str".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::StringMutRef, PlanType::StrRef],
        return_type: PlanType::Unit,
        span: span.clone(),
    };
    let output = temporary(builder, PlanType::Unit, span);
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![receiver, text], output, span)
}
