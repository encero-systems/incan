//! Operands lowered for their effects or as borrows: discarded values, text views and shared slices.

use incan_mir_plan_native::{
    ExternalFunction, Operand, OperandKind, Place, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::SemanticSourceTargetKind;
use incan_semantics_core::body_ir::{
    ArgumentElement, Constant as SourceConstant, Operand as SourceOperand, OwnershipFact, Place as SourcePlace,
    PlaceOperand,
};

use crate::array_views::borrow_array_slice;
use crate::builtin_calls::assign_text_result;
use crate::bytes_plan::bytes_literal;
use crate::callable_values::owned_callable_value;
use crate::checked_values::{reference_value_read, scalar_operand, scalar_place};
use crate::element_borrows::{mutable_element_place, shared_element_place};
use crate::element_places::is_element_place;
use crate::explicit_arguments::reference_contract;
use crate::formatting::{display_operand, display_plan_operand};
use crate::frame::{
    Builder, dereferenced_place, drop_owned, forget_owned, place_type, read_place, temporary, text_literal, value_type,
};
use crate::frame_runtime::ScalarFormatter;
use crate::layout_types::{mutable_receiver_type, shared_receiver_type};
use crate::list_values::value_operand;
use crate::list_values::{checked_list_argument, has_slice_projection, list_borrow};
use crate::lists::is_list;
use crate::lists::{list_element, require_list_shape};
use crate::numerics::numeric_carrier;
use crate::static_observations::StaticObservation;
use crate::static_storage::{read_static, snapshot_owns, static_carrier};
use crate::strings::CheckedTextHelper;
use crate::text_ownership::drop_borrowed_text_temporaries;
use crate::text_plan::{owned_literal, owned_slice_text};

/// Evaluate discarded text through retained ownership facts and drop its materialized owner.
pub fn lower_discarded_operand(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<(), String> {
    let is_text = match value {
        // A discarded string constant, such as a docstring, has no effect: materializing it would allocate and free
        // its text on every call.
        SourceOperand::Constant(SourceConstant::Str(_)) => return Ok(()),
        SourceOperand::Constant(_) => false,
        SourceOperand::Place(read) => {
            let place = scalar_place(builder, &read.place, span)?;
            place_type(&builder.locals, &place) == PlanType::String
        }
    };
    if is_text {
        let text = display_operand(builder, value, span)?;
        drop_owned(builder, text.local, span);
    } else {
        value_operand(builder, value, span)?;
    }
    Ok(())
}

/// Pass baked text and existing slices directly, or borrow an owned string through its native view.
pub fn borrow_str_operand(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Operand, String> {
    match value {
        SourceOperand::Constant(SourceConstant::Str(text) | SourceConstant::FrozenStr(text)) => {
            return Ok(text_literal(text, span));
        }
        SourceOperand::Place(read) if read.place.global().is_none() && !is_element_place(builder, &read.place)? => {
            let place = scalar_place(builder, &read.place, span)?;
            match place_type(&builder.locals, &place) {
                PlanType::StrRef => return Ok(read_place(place, false, span)),
                PlanType::StaticText => return static_text_slice(builder, read_place(place, false, span), span),
                PlanType::FrozenStr => return frozen_text_slice(builder, place, span),
                _ => {}
            }
        }
        _ => {}
    }
    let reference = borrow_text_operand(builder, value, span)?;
    string_reference_slice(builder, reference, span)
}

/// Whether a native nominal carrier is one of the Rust types `str` implements `AsRef` of, such as `Path`.
pub(crate) fn is_text_view_referent(carrier: &str) -> bool {
    incan_lang::interop::TEXT_VIEW_REFERENTS
        .iter()
        .any(|path| crate::symbols::model_symbol(path) == carrier)
}

/// Whether a checked carrier holds text that [`borrow_str_operand`] views as a string slice.
pub(crate) fn is_text(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::String | PlanType::StringRef | PlanType::StrRef | PlanType::StaticText | PlanType::FrozenStr
    )
}

/// Borrow text as a shared reference to a Rust type `str` implements `AsRef` of, such as `&Path` for a text argument
/// the checker admitted for a Rust `&Path` parameter. The text is viewed in place and never copied.
pub(crate) fn text_view_argument(
    builder: &mut Builder,
    value: &SourceOperand,
    referent: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let PlanType::ModelRef(owner, carrier) = referent else {
        return Err("invalid text view of a non-nominal referent".into());
    };
    let slice = borrow_str_operand(builder, value, span)?;
    let declaration = ExternalFunction {
        path: "core::convert::AsRef::as_ref".into(),
        type_arguments: vec![PlanType::NativeStr, PlanType::Model(*owner, carrier.clone())],
        parameters: vec![PlanType::StrRef],
        return_type: referent.clone(),
        span: span.clone(),
    };
    let output = temporary(builder, referent.clone(), span);
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![slice], output.clone(), span)?;
    Ok(read_place(output, false, span))
}

/// Narrow a checked shared String to its native string slice without copying its text.
pub fn string_reference_slice(builder: &mut Builder, reference: Operand, span: &SourceSpan) -> Result<Operand, String> {
    let output = temporary(builder, PlanType::StrRef, span);
    builder.claim_declared(string_slice_declaration(span), span)?.emit(
        builder,
        vec![reference],
        output.clone(),
        span,
    )?;
    Ok(read_place(output, false, span))
}

/// Declare the native loan that exposes a checked String's contents as a string slice.
pub(crate) fn string_slice_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "alloc::string::String::as_str".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::StringRef],
        return_type: PlanType::StrRef,
        span: span.clone(),
    }
}

/// View baked static text as an ordinary string slice without copying it; only the loan's lifetime narrows.
pub(crate) fn static_text_slice(builder: &mut Builder, text: Operand, span: &SourceSpan) -> Result<Operand, String> {
    let declaration = ExternalFunction {
        path: "core::convert::AsRef::as_ref".into(),
        type_arguments: vec![PlanType::NativeStr, PlanType::NativeStr],
        parameters: vec![PlanType::StaticText],
        return_type: PlanType::StrRef,
        span: span.clone(),
    };
    let output = temporary(builder, PlanType::StrRef, span);
    builder
        .claim_declared(declaration, span)?
        .emit(builder, vec![text], output.clone(), span)?;
    Ok(read_place(output, false, span))
}

/// Borrow a frozen text wrapper in place and narrow it to its native slice.
pub(crate) fn frozen_text_slice(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<Operand, String> {
    let reference = crate::static_observations::borrow_observed_place(builder, place, span)?;
    let output = temporary(builder, PlanType::StrRef, span);
    builder
        .claim_declared(frozen_string_slice_declaration(span), span)?
        .emit(builder, vec![reference], output.clone(), span)?;
    Ok(read_place(output, false, span))
}

/// Declare the native slice that borrows a frozen text wrapper in place.
pub(crate) fn frozen_string_slice_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: "incan_std_primitives::frozen::FrozenStr::as_str".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::ScalarRef(vec![PlanType::FrozenStr])],
        return_type: PlanType::StrRef,
        span: span.clone(),
    }
}

/// Borrow owned text or reuse a checked shared String reference without transferring its owner or adding a reference
/// layer.
pub fn borrow_text_operand(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Operand, String> {
    let read = match value {
        SourceOperand::Place(read) => read,
        SourceOperand::Constant(constant) => {
            let text = match constant {
                SourceConstant::Str(text) | SourceConstant::FrozenStr(text) => text,
                _ => return Err("unsupported Body IR non-string text constant".into()),
            };
            let owner = owned_literal(builder, text, span)?;
            return Ok(borrow_string(builder, owner, span));
        }
    };
    if let Some(global) = read.place.global() {
        let owner = read_static(builder, &read.place, global, read.fact, span)?;
        let (OperandKind::Move(place) | OperandKind::Copy(place)) = owner.kind else {
            return Err("unsupported Body IR non-string static text operand".into());
        };
        return borrow_text_storage(builder, place, span);
    }
    if is_element_place(builder, &read.place)? {
        return borrow_element_text(builder, value, read.fact, span);
    }
    let place = scalar_place(builder, &read.place, span)?;
    match read.fact {
        OwnershipFact::MutBorrow => return Err("unsupported Body IR mutable String borrow".into()),
        OwnershipFact::Unknown => return Err("unsupported Body IR unknown String ownership".into()),
        _ => {}
    }
    borrow_text_storage(builder, place, span)
}

/// A checked text carrier that needs an owner before a native operation can borrow its `String`.
pub(crate) enum TextBorrowConversion {
    Slice,
    Frozen(ScalarFormatter),
}

impl TextBorrowConversion {
    /// Select only the carriers that materialize an owned string to provide the required loan.
    pub(crate) fn for_storage(storage: &PlanType) -> Option<Self> {
        match storage {
            PlanType::StrRef => Some(Self::Slice),
            PlanType::FrozenStr => ScalarFormatter::for_type(storage).map(Self::Frozen),
            _ => None,
        }
    }

    /// Materialize the precise selected owner while preserving the existing temporary lifetime.
    fn materialize(self, builder: &mut Builder, value: Operand, span: &SourceSpan) -> Result<Place, String> {
        match self {
            Self::Slice => {
                let owner = owned_slice_text(builder, value, span)?;
                builder.owned.push(owner.local);
                Ok(owner)
            }
            Self::Frozen(formatter) => formatter.emit(builder, value, span),
        }
    }
}

/// Lend a local or a static snapshot as text using the same conversion for its checked carrier.
fn borrow_text_storage(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<Operand, String> {
    let storage = place_type(&builder.locals, &place);
    if let Some(conversion) = TextBorrowConversion::for_storage(&storage) {
        let owner = conversion.materialize(builder, read_place(place, false, span), span)?;
        return Ok(borrow_string(builder, owner, span));
    }
    match storage {
        PlanType::StringRef => Ok(read_place(place, false, span)),
        PlanType::String => Ok(borrow_string(builder, place, span)),
        ty => Err(unsupported_text_operand(builder, &ty, span)),
    }
}

/// Identify the checked text boundary's actual carrier and source site when it cannot be borrowed as text.
fn unsupported_text_operand(builder: &Builder, ty: &PlanType, span: &SourceSpan) -> String {
    let site = format!("{}:{}:{} in {}", builder.file, span.line, span.column, builder.name);
    format!("unsupported Body IR non-string text operand at {site}; type {ty:?}")
}

/// Borrow indexed text in place for a shared read; owned reads retain their independent materialization.
fn borrow_element_text(
    builder: &mut Builder,
    value: &SourceOperand,
    fact: OwnershipFact,
    span: &SourceSpan,
) -> Result<Operand, String> {
    match fact {
        OwnershipFact::MutBorrow => return Err("unsupported Body IR mutable String borrow".into()),
        OwnershipFact::Unknown => return Err("unsupported Body IR unknown String ownership".into()),
        _ => {}
    }
    if fact == OwnershipFact::Borrow
        && let SourceOperand::Place(read) = value
        && let Some(owner) = shared_element_place(builder, &read.place, span)?
        && place_type(&builder.locals, &owner) == PlanType::String
    {
        return Ok(borrow_string(builder, owner, span));
    }
    let operand = value_operand(builder, value, span)?;
    if let Some(conversion @ TextBorrowConversion::Frozen(_)) =
        TextBorrowConversion::for_storage(&value_type(builder, &operand)?)
    {
        let owner = conversion.materialize(builder, operand, span)?;
        return Ok(borrow_string(builder, owner, span));
    }
    if let OperandKind::Move(owner) = &operand.kind {
        let ty = place_type(&builder.locals, owner);
        if ty != PlanType::String {
            return Err(unsupported_text_operand(builder, &ty, span));
        }
        return Ok(borrow_string(builder, owner.clone(), span));
    }
    let ty = value_type(builder, &operand)?;
    Err(unsupported_text_operand(builder, &ty, span))
}

/// A shared reference to one owned string place.
fn borrow_string(builder: &mut Builder, owner: incan_mir_plan_native::Place, span: &SourceSpan) -> Operand {
    let reference = temporary(builder, PlanType::StringRef, span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(owner), span));
    read_place(reference, false, span)
}

/// Bind the retained string-helper identity and reuse a loop's scalar count when it already indexes this receiver.
pub(crate) fn lower_text_helper(
    builder: &mut Builder,
    helper: &CheckedTextHelper,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != helper.arity() {
        return Err("invalid Body IR string helper arity".into());
    }
    if let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one)
        && arguments.iter().skip(1).all(|argument| match argument.as_one() {
            Some(SourceOperand::Constant(_)) => true,
            Some(SourceOperand::Place(read)) => {
                read.place.local_id().is_some()
                    && !read.place.projection.iter().any(|step| {
                        matches!(
                            step,
                            incan_semantics_core::body_ir::PlaceElem::Index(_)
                                | incan_semantics_core::body_ir::PlaceElem::Slice { .. }
                        )
                    })
            }
            None => false,
        })
        && read.fact == OwnershipFact::Borrow
        && let Some(observation) = StaticObservation::for_place(builder, &read.place, span)?
        && observation.selected == PlanType::String
    {
        let incoming = builder.owned.clone();
        let mut inputs = Vec::new();
        for argument in arguments.iter().skip(1) {
            let value = argument.as_one().ok_or("static text helper lost its ordinary input")?;
            inputs.push((PlanType::StringRef, borrow_text_operand(builder, value, span)?));
        }
        let count = inputs.len();
        let text = observation.emit(builder, helper.result().clone(), inputs, span, |frame, source| {
            let mut inputs = vec![borrow_string(frame, source, span)];
            for index in 0..count {
                let slot = i64::try_from(index).map_err(|_| "static text helper input index exceeds native limits")?;
                let slot = slot
                    .checked_add(2)
                    .ok_or("static text helper input index exceeds native limits")?;
                inputs.push(read_place(incan_mir_plan_native::place(slot, span), false, span));
            }
            let answer = helper.emit(frame, inputs, span)?;
            Ok(read_place(answer, snapshot_owns(helper.result()), span))
        })?;
        drop_borrowed_text_temporaries(builder, &incoming, text.local, span);
        return assign_text_helper_result(builder, helper.result(), text, destination, span);
    }
    let incoming = builder.owned.clone();
    let mut operands = Vec::with_capacity(arguments.len());
    for argument in arguments {
        match argument.as_one() {
            Some(value) => operands.push(borrow_text_operand(builder, value, span)?),
            None => return Err("unsupported Body IR spread string helper argument".into()),
        }
    }
    let mut cached = false;
    if helper.measures_length()
        && let Some(receiver) = arguments.first().and_then(ArgumentElement::as_one)
        && let Some(positions) = crate::text_positions::borrow_source(builder, receiver, span)
    {
        operands.push(positions);
        cached = true;
    }
    let text = if cached {
        crate::text_reads::emit_text_read(
            builder,
            crate::text_reads::TextRead::Length.declare(true, span),
            operands,
            span,
        )?
    } else {
        helper.emit(builder, operands, span)?
    };
    // Literal arguments belong to this call, including when its source branch is skipped elsewhere.
    drop_borrowed_text_temporaries(builder, &incoming, text.local, span);
    assign_text_helper_result(builder, helper.result(), text, destination, span)
}

/// Transfer one checked text helper's owned or scalar answer to its source destination, or drop a discarded owner.
fn assign_text_helper_result(
    builder: &mut Builder,
    result: &PlanType,
    text: Place,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    match destination {
        Some(place) => {
            let output = scalar_place(builder, place, span)?;
            forget_owned(builder, text.local);
            drop_owned(builder, output.local, span);
            let owns_result = *result == PlanType::String || is_list(result);
            let local = output.local;
            builder.emit(plan_assign(
                output,
                RvalueKind::Use(read_place(text, owns_result, span)),
                span,
            ));
            if owns_result {
                builder.owned.push(local);
            }
        }
        None => drop_owned(builder, text.local, span),
    }
    Ok(())
}

/// Lend exact vector storage through its native slice conversion.
///
/// Nested element layouts and checked exclusive-access authority remain unchanged. A sliced sequence, `raw[start:end]`,
/// is the fresh owner slicing makes, lent as that owner's slice; an exclusive loan of one is refused, since a change to
/// it could never reach the sliced sequence (#3036).
pub fn borrow_slice_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    elements: &[PlanType],
    mutable: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if elements.len() != 1 {
        return Err("invalid Body IR native slice element arity".into());
    }
    let reference_type = if mutable {
        PlanType::SliceMutRef(elements.to_vec())
    } else {
        PlanType::SliceRef(elements.to_vec())
    };
    if let SourceOperand::Place(read) = value {
        if has_slice_projection(&read.place) {
            if mutable {
                return Err("unsupported Body IR mutable borrow through a list slice".into());
            }
            let sliced = checked_list_argument(builder, value, false, span)?;
            return list_slice_view(builder, sliced, elements, false, span);
        }
        // A static list is lent through the loan of its storage that the vector route takes.
        if read.place.global().is_some() {
            let reference = checked_list_argument(builder, value, mutable, span)?;
            return list_slice_view(builder, reference, elements, mutable, span);
        }
        // A list stored as an element is lent in place under a shared read; any other element read lends the copy
        // the vector route reads.
        if is_element_place(builder, &read.place)? {
            let stored = if read.fact == OwnershipFact::Borrow && !mutable {
                shared_element_place(builder, &read.place, span)?
            } else {
                None
            };
            let reference = match stored {
                Some(element) => list_borrow(builder, element, false, span)?,
                None => checked_list_argument(builder, value, mutable, span)?,
            };
            return list_slice_view(builder, reference, elements, mutable, span);
        }
        let place = scalar_place(builder, &read.place, span)?;
        let actual = place_type(&builder.locals, &place);
        if let Some(view) = borrow_array_slice(builder, &place, elements, mutable, &read.fact, span)? {
            return Ok(view);
        }
        if actual == PlanType::SliceRef(elements.to_vec()) && !mutable {
            return Ok(read_place(place, false, span));
        }
        if actual == PlanType::SliceMutRef(elements.to_vec()) {
            if mutable && read.fact != OwnershipFact::MutBorrow {
                return Err("unsupported Body IR mutable slice without exclusive authority".into());
            }
            let slice = PlanType::NativeSlice(elements.to_vec());
            let referent = Place {
                local: place.local,
                projection: Projection::Deref(slice),
                span: span.clone(),
            };
            let output = temporary(builder, reference_type, span);
            let operation = if mutable {
                RvalueKind::MutBorrow(referent)
            } else {
                RvalueKind::Borrow(referent)
            };
            builder.emit(plan_assign(output.clone(), operation, span));
            return Ok(read_place(output, mutable, span));
        }
    }
    let reference = match value {
        SourceOperand::Constant(constant) => {
            if mutable {
                return Err("unsupported Body IR mutable slice literal".into());
            }
            let owner = bytes_literal(builder, constant, span)?;
            list_borrow(builder, owner, false, span)?
        }
        SourceOperand::Place(_) => checked_list_argument(builder, value, mutable, span)?,
    };
    list_slice_view(builder, reference, elements, mutable, span)
}

/// Convert an already selected vector loan to its exact slice view without reading or copying its elements. A shared
/// slice view of the same elements, a lent slice input, already is that view.
pub fn list_slice_view(
    builder: &mut Builder,
    reference: Operand,
    elements: &[PlanType],
    mutable: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if elements.len() != 1 {
        return Err("invalid Body IR native slice element arity".into());
    }
    let parameter = value_type(builder, &reference)?;
    if matches!(&parameter, PlanType::SliceRef(held) if held == elements) && !mutable {
        return Ok(reference);
    }
    let declared = list_slice_declaration(parameter, elements, mutable, span)?;
    emit_declared_slice_view(builder, reference, declared, mutable, span)
}

/// Emit the selected conversion of an existing vector loan to its declared slice view.
pub(crate) fn emit_declared_slice_view(
    builder: &mut Builder,
    reference: Operand,
    declared: ExternalFunction,
    mutable: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let output = temporary(builder, declared.return_type.clone(), span);
    builder
        .claim_declared(declared, span)?
        .emit_unowned(builder, vec![reference], output.clone(), span)?;
    Ok(read_place(output, mutable, span))
}

/// Declare the slice loan of a vector from its checked reference and exact element storage.
pub(crate) fn list_slice_declaration(
    parameter: PlanType,
    elements: &[PlanType],
    mutable: bool,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let [item] = elements else {
        return Err("invalid Body IR native slice element arity".into());
    };
    let (element, depth) = require_list_shape(&parameter, "unsupported Body IR native slice owner")?;
    if depth < 1 || list_element(&element, depth) != *item {
        return Err("unsupported Body IR native slice element mismatch".into());
    }
    let (return_type, path) = if mutable {
        (PlanType::SliceMutRef(elements.to_vec()), "core::convert::AsMut::as_mut")
    } else {
        (PlanType::SliceRef(elements.to_vec()), "core::convert::AsRef::as_ref")
    };
    Ok(ExternalFunction {
        path: path.to_owned(),
        type_arguments: vec![PlanType::List(element, depth), PlanType::NativeSlice(elements.to_vec())],
        parameters: vec![parameter],
        return_type,
        span: span.clone(),
    })
}

/// Whether `referent` is the shared nominal reference to a value of type `actual`.
fn lends_shared_referent(actual: &PlanType, referent: &PlanType) -> bool {
    matches!(actual, PlanType::Model(..) | PlanType::Enum(..))
        && shared_receiver_type(actual.clone()).is_ok_and(|reference| reference == *referent)
}

/// Borrow checked scalar or reference-value storage in place. Shared loans can also use literal or const storage.
pub fn borrow_scalar_operand(
    builder: &mut Builder,
    value: &SourceOperand,
    elements: &[PlanType],
    mutable: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if elements.len() != 1 {
        return Err("invalid Body IR scalar reference arity".into());
    }
    let referent = &elements[0];
    let owner = match value {
        SourceOperand::Place(read) => {
            if mutable && read.fact != OwnershipFact::MutBorrow {
                return Err("unsupported Body IR scalar reference without an exclusive borrow fact".into());
            }
            let mut owner = scalar_borrow_owner(builder, read, referent, mutable, span)?;
            // A shared reference read through its referent, as a receiver is, is lent as a fresh loan of that referent:
            // `Read for &UnixStream` takes `&mut &UnixStream`, and the loan's own identity is unobservable.
            if mutable && lends_shared_referent(&place_type(&builder.locals, &owner), referent) {
                let loan = temporary(builder, referent.clone(), span);
                builder.emit(plan_assign(loan.clone(), RvalueKind::Borrow(owner), span));
                owner = loan;
            }
            let mut actual = place_type(&builder.locals, &owner);
            // A function, or a closure held as a function pointer, is lent to a borrowed Callable as the owned
            // Callable it becomes; the borrow then lends that temporary.
            if let PlanType::Closure(signature) = referent
                && matches!(actual, PlanType::FunctionItem(..) | PlanType::FunctionPointer(_))
            {
                let value = owned_callable_value(builder, read_place(owner, false, span), signature, span)?;
                let held = temporary(builder, referent.clone(), span);
                builder.emit(plan_assign(held.clone(), RvalueKind::Use(value), span));
                owner = held;
                actual = referent.clone();
            }
            if let PlanType::NativeTraitObject(..) = referent
                && actual != *referent
            {
                return borrow_as_trait_object(builder, owner, &actual, referent, mutable, span);
            }
            // An exact reference-valued referent needs another loan; an additional existing loan is reborrowed.
            if actual != *referent {
                match &actual {
                    PlanType::ScalarRef(inner) => {
                        if mutable || inner.as_slice() != elements {
                            return Err("unsupported Body IR scalar reborrow contract".into());
                        }
                        return Ok(read_place(owner, false, span));
                    }
                    PlanType::ScalarMutRef(inner) => {
                        if inner.as_slice() != elements {
                            return Err("unsupported Body IR scalar reborrow referent".into());
                        }
                        owner = Place {
                            local: owner.local,
                            projection: Projection::Deref(referent.clone()),
                            span: span.clone(),
                        };
                    }
                    // A function item read for the call reaches pointer storage through its reified value.
                    PlanType::FunctionItem(_, signature)
                        if *referent == PlanType::FunctionPointer(signature.clone()) =>
                    {
                        let pointer = temporary(builder, referent.clone(), span);
                        let item = read_place(owner, false, span);
                        builder.emit(plan_assign(pointer.clone(), RvalueKind::ReifyFunction(item), span));
                        owner = pointer;
                    }
                    _ => {
                        return Err(format!(
                            "unsupported Body IR scalar borrow of another type: {actual:?} for a {referent:?} referent"
                        ));
                    }
                }
            }
            owner
        }
        SourceOperand::Constant(_) => {
            if mutable {
                return Err("unsupported Body IR mutable scalar constant borrow".into());
            }
            let operand = scalar_operand(builder, value, span)?;
            if value_type(builder, &operand)? != *referent {
                return Err("unsupported Body IR scalar literal borrow of another type".into());
            }
            let owner = temporary(builder, referent.clone(), span);
            builder.emit(plan_assign(owner.clone(), RvalueKind::Use(operand), span));
            owner
        }
    };
    let (reference, operation) = if mutable {
        (PlanType::ScalarMutRef(elements.to_vec()), RvalueKind::MutBorrow(owner))
    } else {
        (PlanType::ScalarRef(elements.to_vec()), RvalueKind::Borrow(owner))
    };
    let output = temporary(builder, reference, span);
    builder.emit(plan_assign(output.clone(), operation, span));
    Ok(read_place(output, mutable, span))
}

/// Lend a concrete value as a Rust trait object, keeping the value in place for the loan.
///
/// The loan borrows the value as its own type first, then converts that reference to the object reference. rustc
/// proves the value implements every bound of the object before it builds the conversion.
fn borrow_as_trait_object(
    builder: &mut Builder,
    owner: Place,
    actual: &PlanType,
    referent: &PlanType,
    mutable: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let (source, target, operation) = if mutable {
        (
            mutable_receiver_type(actual.clone())?,
            PlanType::ScalarMutRef(vec![referent.clone()]),
            RvalueKind::MutBorrow(owner),
        )
    } else {
        (
            shared_receiver_type(actual.clone())?,
            PlanType::ScalarRef(vec![referent.clone()]),
            RvalueKind::Borrow(owner),
        )
    };
    let loan = temporary(builder, source.clone(), span);
    builder.emit(plan_assign(loan.clone(), operation, span));
    let output = temporary(builder, target.clone(), span);
    let unsized_loan = RvalueKind::UnsizeTraitObject(read_place(loan, mutable, span), source, target);
    builder.emit(plan_assign(output.clone(), unsized_loan, span));
    Ok(read_place(output, mutable, span))
}

/// Retain a checked shared reference as the borrowed value when the native parameter expects that reference.
/// A computed const of the exact copyable carrier lends its existing static load result. Indexed storage uses the
/// existing checked accessors and reborrows their referent, so native generic loans reach the stored value without
/// copying it or asking structural field projection to interpret a list index.
fn scalar_borrow_owner(
    builder: &mut Builder,
    read: &PlaceOperand,
    referent: &PlanType,
    mutable: bool,
    span: &SourceSpan,
) -> Result<Place, String> {
    if !mutable
        && !snapshot_owns(referent)
        && read.place.projection.is_empty()
        && let Some(global) = read.place.global()
        && global.identity.kind == SemanticSourceTargetKind::Const
        && static_carrier(builder, global)? == *referent
    {
        let value = read_static(builder, &read.place, global, OwnershipFact::Copy, span)?;
        return match value.kind {
            OperandKind::Copy(place) => Ok(place),
            _ => Err("invalid Body IR const copy without a place".into()),
        };
    }
    if mutable && let Some(place) = crate::open_trait_fields::project(builder, &read.place, true, span)? {
        return Ok(place);
    }
    if is_element_place(builder, &read.place)? {
        let place = if mutable {
            mutable_element_place(builder, &read.place, span)?
        } else {
            shared_element_place(builder, &read.place, span)?
                .ok_or("unsupported Body IR scalar borrow without retained indexed storage")?
        };
        let actual = place_type(&builder.locals, &place);
        if actual != *referent
            && let Ok((held, writable)) = reference_contract(&actual)
            && held == *referent
            && (!mutable || writable)
        {
            return dereferenced_place(&place, held, span);
        }
        return Ok(place);
    }
    if !mutable && let Some(value) = reference_value_read(builder, &read.place, read.fact, span)? {
        match value.kind {
            OperandKind::Copy(place) | OperandKind::Move(place) => {
                if place_type(&builder.locals, &place) == *referent {
                    return Ok(place);
                }
            }
            _ => return Err("invalid Body IR reference read without a place".into()),
        }
    }
    scalar_place(builder, &read.place, span)
}

/// Render the receiver's Display form, as a derived or builtin Display's `__str__` does.
///
/// A number or a bool is copied, though the method call borrows it; any other receiver, a model with a checked derived
/// Display included, displays as `str()` displays it.
pub fn lower_display_str(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 1 {
        return Err("invalid Body IR Display __str__ arguments".into());
    }
    let Some(value) = arguments[0].as_one() else {
        return Err("unsupported Body IR Display __str__ spread receiver".into());
    };
    let text = display_receiver(builder, value, span)?;
    assign_text_result(builder, text, destination, span)
}

/// Select the display rendering for one borrowed receiver.
fn display_receiver(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Place, String> {
    if let SourceOperand::Place(read) = value
        && read.place.global().is_none()
        && !is_element_place(builder, &read.place)?
    {
        let place = scalar_place(builder, &read.place, span)?;
        let ty = place_type(&builder.locals, &place);
        if numeric_carrier(&ty) || ty == PlanType::Bool {
            let copied = Operand {
                kind: OperandKind::Copy(place),
                span: span.clone(),
            };
            return display_plan_operand(builder, copied, span);
        }
    }
    display_operand(builder, value, span)
}
