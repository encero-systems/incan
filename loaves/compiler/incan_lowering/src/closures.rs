//! Callable signature admission from checked frontend representation facts.

use incan_mir_plan_native::{
    Callee, CalleeKind, Function, ListLeaf, Local, Operand, OperandKind, Parameter, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, TupleElement, Unwind, assign, block as plan_block, place as plan_place,
};
use incan_semantics_core::body_ir::Body;
use incan_semantics_core::{IncanCallableParam, IncanCallableParamKind, IncanInputAccess, IncanType};

use crate::collections::{is_collection, is_owned_collection};
use crate::explicit_arguments::direct_view_access;
use crate::generators::{generator_type, is_generator_type};
use crate::layout_types::{
    callable_parameter_type, collection_leaf, context_free_type, mutable_receiver_type, shared_receiver_type,
};
use crate::lists::{is_exclusive_borrow, is_list, parameter_storage_type};
use crate::native_type_identity::constructor_index;
use crate::numerics::numeric_carrier;
use crate::plan_indices::plan_index;
use crate::types::primitive_type;

/// The native signature: checked input order and loans, then the owned return contract.
pub fn function_pointer_type(parameters: &[IncanCallableParam], result: &IncanType) -> Result<PlanType, String> {
    let constructors = constructor_index(&[]);
    let mut signature = Vec::with_capacity(parameters.len() + 1);
    for parameter in parameters {
        let input = if parameter.kind == IncanCallableParamKind::Normal {
            callable_input(&parameter.ty)?
        } else {
            callable_parameter_type(&constructors, &[], &[], &[], parameter, &[])?
        };
        signature.push(packed_input(
            input,
            parameter.kind,
            parameter.is_mut,
            parameter.native_owned,
            parameter.input_access,
        )?);
    }
    signature.push(callable_result(result)?);
    Ok(PlanType::FunctionPointer(signature))
}

/// Explicit native input loans; returned values still follow the owned callable component contract.
fn callable_input(ty: &IncanType) -> Result<PlanType, String> {
    match ty {
        IncanType::Ref(_) | IncanType::RefMut(_) => context_free_type(ty),
        _ => callable_component(ty),
    }
}

/// A callable's result: any admitted component, or a lazy generator, such as a `flat_map` expansion.
fn callable_result(ty: &IncanType) -> Result<PlanType, String> {
    if let Some(Ok(result)) = generator_type(ty)
        && is_generator_type(&result)
    {
        return Ok(result);
    }
    callable_component(ty)
}

/// A callable's input as its declaration's frame receives it.
///
/// Checked access selects an owned value or a true shared/exclusive reference before ordinary defaults. Binding
/// mutability does not change that access. A checked native collection consumes its outer value; references inside
/// its elements keep their own ABI.
pub fn signature_input(
    ty: PlanType,
    mutable: bool,
    native_owned: bool,
    input_access: IncanInputAccess,
) -> Result<PlanType, String> {
    if input_access != IncanInputAccess::Inferred {
        if native_owned {
            return Err("invalid Body IR simultaneous native and explicit input ownership".into());
        }
        return match input_access {
            IncanInputAccess::Owned => Ok(ty),
            IncanInputAccess::Shared | IncanInputAccess::InferredShared => shared_receiver_type(ty),
            IncanInputAccess::Exclusive => mutable_receiver_type(ty),
            IncanInputAccess::Inferred => Err("invalid Body IR explicit input access".into()),
        };
    }
    if native_owned {
        if !is_owned_collection(&ty) {
            return Err("invalid Body IR owned native collection parameter".into());
        }
        return Ok(ty);
    }
    Ok(parameter_storage_type(&ty, mutable))
}

/// Project a checked callable element onto its parameter ABI.
pub fn semantic_input(
    ty: PlanType,
    kind: IncanCallableParamKind,
    mutable: bool,
    native_owned: bool,
    input_access: IncanInputAccess,
) -> Result<PlanType, String> {
    if kind == IncanCallableParamKind::Normal {
        return signature_input(ty, mutable, native_owned, input_access);
    }
    if input_access != IncanInputAccess::Inferred {
        return Err("unsupported Body IR explicit rest input access".into());
    }
    if mutable {
        return Err("unsupported Body IR mutable rest parameter".into());
    }
    match kind {
        IncanCallableParamKind::RestPositional => {
            if let PlanType::List(leaf, depth) = &ty {
                return Ok(PlanType::List(leaf.clone(), depth + 1));
            }
            Ok(PlanType::List(collection_leaf(&ty)?, 1))
        }
        IncanCallableParamKind::RestKeyword => Ok(PlanType::Dict(ListLeaf::Str, collection_leaf(&ty)?)),
        IncanCallableParamKind::Normal => Err("unsupported Body IR callable parameter role".into()),
    }
}

/// Consume a checked frame pack as owned storage.
pub fn packed_input(
    ty: PlanType,
    kind: IncanCallableParamKind,
    mutable: bool,
    native_owned: bool,
    input_access: IncanInputAccess,
) -> Result<PlanType, String> {
    if kind == IncanCallableParamKind::Normal {
        return signature_input(ty, mutable, native_owned, input_access);
    }
    if input_access != IncanInputAccess::Inferred {
        return Err("unsupported Body IR explicit rest input access".into());
    }
    if mutable {
        return Err("unsupported Body IR mutable rest parameter".into());
    }
    match &ty {
        PlanType::List(_, depth) => {
            if kind == IncanCallableParamKind::RestPositional && *depth > 0 {
                return Ok(ty);
            }
        }
        PlanType::Dict(key, _) => {
            if kind == IncanCallableParamKind::RestKeyword && *key == ListLeaf::Str {
                return Ok(ty);
            }
        }
        _ => {}
    }
    Err("unsupported Body IR checked rest pack representation".into())
}

/// Admit scalar, list, collection, native validation error and recursively callable signature components.
pub fn callable_component(ty: &IncanType) -> Result<PlanType, String> {
    match ty {
        IncanType::Primitive(primitive) => return primitive_type(primitive),
        IncanType::Function { params, return_type } => return function_pointer_type(params, return_type),
        _ => {}
    }
    if let Ok(component) = context_free_type(ty)
        && (is_list(&component) || is_collection(&component) || component == PlanType::ValidationError)
    {
        return Ok(component);
    }
    Err(format!("unsupported Body IR callable signature type {ty}"))
}

/// The return slot and explicit function annotations keep pointer storage; inferred item locals keep their type.
pub fn function_pointer_storage(body: &Body) -> Vec<i64> {
    let mut locals = Vec::new();
    match &body.callable_representation {
        Some(representation) => {
            if !representation.closure_holding_return {
                locals.push(0);
            }
            for local in &representation.function_pointer_locals {
                locals.push(i64::from(local.0) + 1);
            }
        }
        None => locals.push(0),
    }
    for parameter in &body.params {
        if let IncanType::Function { .. } = parameter.ty {
            match &body.callable_representation {
                Some(representation) => {
                    if !representation.closure_holding_locals.contains(&parameter.local) {
                        locals.push(i64::from(parameter.local.0) + 1);
                    }
                }
                None => locals.push(i64::from(parameter.local.0) + 1),
            }
        }
    }
    locals
}

/// Whether checked storage fixes a callable local's pointer ABI before any specialized result can change it.
pub(crate) fn declared_pointer_slot(body: &Body, slot: usize) -> bool {
    let representation = body.callable_representation.as_ref();
    representation.is_some_and(|checked| {
        checked
            .function_pointer_locals
            .iter()
            .any(|local| local.index() == slot)
    }) || body.params.iter().any(|parameter| {
        parameter.local.index() == slot
            && matches!(parameter.ty, IncanType::Function { .. })
            && representation.is_none_or(|checked| !checked.closure_holding_locals.contains(&parameter.local))
    })
}

/// Whether the checker stored an explicit callable object rather than an inferred callable result.
pub(crate) fn checked_callable_object(ty: &IncanType) -> bool {
    matches!(ty, IncanType::Generic { base, .. }
        if matches!(base.as_str(),
            incan_semantics_core::OWNED_CALLABLE_STORAGE
                | incan_semantics_core::BORROWING_CALLABLE_STORAGE
                | incan_semantics_core::MUTABLE_CALLABLE_STORAGE))
}

/// Refuse callable signatures whose closure-holding contract the checker did not record.
pub fn validate_callable_representation(body: &Body) -> Result<(), String> {
    if body.callable_representation.is_some() {
        return Ok(());
    }
    if let IncanType::Function { .. } = body.return_type {
        return Err(format!(
            "unsupported Body IR unproven callable return representation in {}",
            body.name
        ));
    }
    for parameter in &body.params {
        if let IncanType::Function { .. } = parameter.ty {
            return Err(format!(
                "unsupported Body IR unproven callable parameter representation in {}",
                body.name
            ));
        }
    }
    Ok(())
}

/// A selected generic value owns its environment; a call-only parameter owns one temporary lending envelope.
pub fn parameter_representation(body: &Body, local: usize, ty: PlanType) -> Result<PlanType, String> {
    if let PlanType::Closure(signature) = &ty
        && body.callable_representation.as_ref().is_some_and(|representation| {
            representation
                .closure_holding_parameters
                .iter()
                .any(|held| held.index() == local)
        })
    {
        closure_arguments(signature)?;
        return Ok(PlanType::LendingClosure(signature.clone()));
    }
    if let PlanType::FunctionPointer(signature) = &ty
        && let Some(representation) = &body.callable_representation
    {
        if representation
            .closure_holding_locals
            .iter()
            .any(|held| held.index() == local)
        {
            return Ok(PlanType::Closure(signature.clone()));
        }
        if representation
            .closure_holding_parameters
            .iter()
            .any(|held| held.index() == local)
        {
            closure_arguments(signature)?;
            return Ok(PlanType::LendingClosure(signature.clone()));
        }
    }
    Ok(ty)
}

/// Retain an instance's owned generic aliases at their checked environment-carrying ABI.
pub fn local_representation(body: &Body, local: usize, ty: PlanType) -> PlanType {
    if let PlanType::FunctionPointer(signature) = &ty
        && let Some(representation) = &body.callable_representation
        && representation
            .closure_holding_locals
            .iter()
            .any(|held| held.index() == local)
    {
        return PlanType::Closure(signature.clone());
    }
    ty
}

/// A function whose one returned closure captures returns that closure's owned callable object. A direct returned
/// view is a shared or exclusive reference to its source place, with the view's access; a carried view's carrier is
/// an owned result.
pub fn return_representation(body: &Body, ty: PlanType) -> Result<PlanType, String> {
    if let Some(access) = direct_view_access(body) {
        return signature_input(ty, false, false, access);
    }
    if let PlanType::FunctionPointer(signature) = &ty
        && let Some(representation) = &body.callable_representation
        && representation.closure_holding_return
    {
        closure_arguments(signature)?;
        return Ok(PlanType::Closure(signature.clone()));
    }
    Ok(ty)
}

/// Validate retained input and result storage, including native validation errors, loans and reusable callables.
///
/// 1. Validate scalar/text inputs, owned nominal values, shared views, and exclusive `mut` borrows.
/// 2. Validate the result's scalar or owned transfer carrier.
/// 3. Return input types in their checked call order.
pub fn closure_arguments(signature: &[PlanType]) -> Result<Vec<PlanType>, String> {
    // 1. Validate each retained input representation.
    let Some((result, inputs)) = signature.split_last() else {
        return Err("invalid Body IR callable signature without return type".into());
    };
    for input in inputs {
        if !closure_value_type(input) && !owned_nominal_value(input) && !borrowed_capture(input) {
            match input {
                PlanType::List(..)
                | PlanType::Dict(..)
                | PlanType::ListRef(..)
                | PlanType::SetRef(_)
                | PlanType::DictRef(..)
                | PlanType::ListMutRef(..)
                | PlanType::SetMutRef(_)
                | PlanType::DictMutRef(..)
                | PlanType::StringMutRef
                | PlanType::Model(..)
                | PlanType::ModelMutRef(..)
                | PlanType::ModelRef(..)
                | PlanType::EnumMutRef(..)
                | PlanType::Parameter(..)
                | PlanType::Closure(_) => {}
                _ => {
                    return Err(
                        "unsupported Body IR closure input outside scalars, text, nominal values, collection views and borrows"
                            .into(),
                    );
                }
            }
        }
    }
    // 2. Validate the result's owned transfer representation.
    if !closure_value_type(result)
        && !is_owned_collection(result)
        && !is_generator_type(result)
        && !owned_nominal_value(result)
        && !matches!(result, PlanType::Closure(_) | PlanType::Parameter(..))
    {
        return Err(
            "unsupported Body IR closure result outside scalars, owned text, collections and retained nominal values"
                .into(),
        );
    }
    // 3. Keep the checked input order.
    Ok(inputs.to_vec())
}

/// Recognize a retained nominal value that can move across either side of a callable boundary.
fn owned_nominal_value(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Model(..) | PlanType::Enum(..) | PlanType::ValidationError)
}

/// Admit numeric carriers, bool, unit, text and uninhabited slots at a boxed closure's by-value boundary.
pub fn closure_value_type(ty: &PlanType) -> bool {
    numeric_carrier(ty) || matches!(ty, PlanType::Bool | PlanType::Unit | PlanType::String | PlanType::Never)
}

/// Admit captures according to the retained reusable or consuming environment contract.
///
/// Reusable environments copy scalars and function pointers, and clone owned text, collection, tuple, model, and enum
/// snapshots for every call.
/// A reusable environment can also hold checked loans. Each invocation copies a shared reference or reborrows an
/// exclusive reference for the duration of the call.
/// A proven consuming environment transfers its captured owners into the lifted body once.
pub fn closure_capture_type(ty: &PlanType, consumes_environment: bool) -> bool {
    match ty {
        PlanType::ZipIterator(..) => consumes_environment,
        _ => {
            owned_capture(ty)
                || matches!(ty, PlanType::FunctionPointer(_))
                || (closure_value_type(ty) && *ty != PlanType::Unit)
                || (!consumes_environment && (reference_capture(ty) || exclusive_capture(ty)))
        }
    }
}

/// Recognize shared capture loans, including references to native validation errors.
pub fn reference_capture(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::StringRef
            | PlanType::StrRef
            | PlanType::ListRef(..)
            | PlanType::SliceRef(_)
            | PlanType::SetRef(_)
            | PlanType::DictRef(..)
            | PlanType::ModelRef(..)
            | PlanType::EnumRef(..)
            | PlanType::ValidationErrorRef
            | PlanType::TupleRef(_)
            | PlanType::ZipIteratorRef(..)
            | PlanType::ScalarRef(_)
            | PlanType::BorrowingClosureRef(_)
    )
}

/// A checked reference carrier an exclusive closure can retain and reborrow.
pub fn exclusive_capture(ty: &PlanType) -> bool {
    matches!(ty, PlanType::ExclusiveClosureRef(_) | PlanType::LendingClosureRef(_))
        || crate::explicit_arguments::reference_contract(ty).is_ok_and(|(_, exclusive)| exclusive)
}

/// Identify capture fields that borrow storage retained outside a reusable closure's environment.
pub fn borrowed_capture(ty: &PlanType) -> bool {
    reference_capture(ty)
        || exclusive_capture(ty)
        || matches!(ty, PlanType::ClosureRef(_) | PlanType::BorrowingClosure(_))
}

/// Select owned snapshots for construction, validation and invocation. Reusable calls clone these snapshots.
pub fn owned_capture(ty: &PlanType) -> bool {
    match ty {
        PlanType::Tuple(elements) => elements.iter().all(owned_tuple_element),
        PlanType::String
        | PlanType::List(..)
        | PlanType::Set(_)
        | PlanType::Dict(..)
        | PlanType::Closure(_)
        | PlanType::BorrowingClosure(_)
        | PlanType::NativeClosure(..)
        | PlanType::ZipIterator(..) => true,
        _ => owned_nominal_value(ty),
    }
}

/// Whether a tuple holding this element is one snapshot an environment can clone for every call. A loan would tie the
/// environment to its source, an exclusive callable has no clone, and an open element proves none.
fn owned_tuple_element(element: &TupleElement) -> bool {
    match element {
        TupleElement::Tuple(elements) => elements.iter().all(owned_tuple_element),
        TupleElement::Int
        | TupleElement::Float
        | TupleElement::Numeric(_)
        | TupleElement::Bool
        | TupleElement::Unit
        | TupleElement::Never
        | TupleElement::String
        | TupleElement::List(..)
        | TupleElement::Dict(..)
        | TupleElement::Set(_)
        | TupleElement::Model(..)
        | TupleElement::Enum(..)
        | TupleElement::FunctionPointer(_)
        | TupleElement::Closure(_)
        | TupleElement::FrozenStr
        | TupleElement::FrozenBytes
        | TupleElement::FrozenCollection(..)
        | TupleElement::StaticText
        | TupleElement::StaticBytes => true,
        TupleElement::Reference(..)
        | TupleElement::ModelRef(..)
        | TupleElement::ModelMutRef(..)
        | TupleElement::SliceRef(_)
        | TupleElement::SliceMutRef(_)
        | TupleElement::ExclusiveClosure(_)
        | TupleElement::Parameter(..)
        | TupleElement::Applied(..) => false,
    }
}

/// Function items and function pointers have no environment owner and are native Copy values.
pub fn callable_copy_type(ty: &PlanType) -> bool {
    matches!(ty, PlanType::FunctionPointer(_) | PlanType::FunctionItem(..))
}

/// Declare the constructor whose native body boxes one environment holding the captures in order.
///
/// Its plan body returns the boxed callable required by the captures. A call-only lending envelope uses the exclusive
/// callable carrier with either shared or exclusive captures. The driver forwards each capture with its own access,
/// then passes the call inputs to `lifted`.
#[allow(clippy::too_many_arguments)] // The Incan constructor's names, captures, signature and four object choices.
pub fn closure_constructor(
    name: &str,
    lifted: &str,
    captures: &[PlanType],
    signature: &[PlanType],
    consumes_environment: bool,
    span: &SourceSpan,
    native_send: bool,
    native_sync: bool,
    lending: bool,
) -> Function {
    crate::ClosureConstructor::new(
        name,
        lifted,
        captures,
        signature,
        consumes_environment,
        span,
        native_send,
        native_sync,
        lending,
    )
    .lower()
}

/// Read a retained function or callable-object signature; inputs come first and the result is last.
pub fn callable_signature(ty: &PlanType) -> Result<Vec<PlanType>, String> {
    match ty {
        PlanType::FunctionPointer(signature)
        | PlanType::FunctionItem(_, signature)
        | PlanType::Closure(signature)
        | PlanType::NativeClosure(signature, ..)
        | PlanType::ClosureOnce(signature)
        | PlanType::ClosureRef(signature)
        | PlanType::BorrowingClosure(signature)
        | PlanType::BorrowingClosureRef(signature)
        | PlanType::ExclusiveClosure(signature)
        | PlanType::ExclusiveClosureRef(signature)
        | PlanType::LendingClosure(signature)
        | PlanType::LendingClosureRef(signature) => Ok(signature.clone()),
        _ => Err(format!("unsupported Body IR local callable representation {ty:?}")),
    }
}

/// Preserve exact item, pointer, or shared closure signatures; reify only a proven function-pointer destination.
pub fn function_assignment(
    destination: &PlanType,
    source: &PlanType,
    value: Operand,
    pointer_storage: bool,
    context: &str,
) -> Result<(PlanType, RvalueKind), String> {
    match source {
        PlanType::FunctionItem(_, signature) => {
            if pointer_storage {
                if *destination != PlanType::FunctionPointer(signature.clone()) {
                    return Err("invalid Body IR function-pointer assignment signature".into());
                }
                return Ok((destination.clone(), RvalueKind::ReifyFunction(value)));
            }
            if let PlanType::FunctionItem(..) = destination
                && destination != source
            {
                return Err("unsupported Body IR function-item reassignment".into());
            }
            Ok((source.clone(), RvalueKind::Use(value)))
        }
        PlanType::FunctionPointer(_) => {
            if destination != source {
                return Err("invalid Body IR callable assignment signature".into());
            }
            Ok((destination.clone(), RvalueKind::Use(value)))
        }
        PlanType::ClosureRef(signature) => {
            if pointer_storage {
                return Err("unsupported Body IR shared closure stored as a function pointer".into());
            }
            if callable_signature(destination)? != *signature {
                return Err("invalid Body IR shared closure assignment signature".into());
            }
            Ok((source.clone(), RvalueKind::Use(value)))
        }
        _ => Err(format!(
            "unsupported Body IR noncallable assignment to function value from {source:?} into {destination:?} at {context}"
        )),
    }
}

/// Pass owned text, nominal values and exclusive borrows by move. Copy the remaining inputs.
fn forwarded_input(ty: &PlanType, local: i64, span: &SourceSpan) -> Operand {
    let place = plan_place(local, span);
    let kind = if *ty == PlanType::String || is_exclusive_borrow(ty) || owned_nominal_value(ty) {
        OperandKind::Move(place)
    } else {
        OperandKind::Copy(place)
    };
    Operand {
        kind,
        span: span.clone(),
    }
}

/// Declaration of a boxed callable evaluator that forwards through a copied function pointer.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct PointerForwarder {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    callee: Callee,
}

impl PointerForwarder {
    /// Select the pointer ABI and the packed inputs without emitting a body.
    pub(crate) fn declare(name: String, signature: &[PlanType], span: &SourceSpan) -> Result<Self, String> {
        let (result, inputs) = signature
            .split_last()
            .ok_or("invalid pointer callback without result")?;
        let mut parameters = Vec::with_capacity(signature.len());
        parameters.push(Parameter {
            name: "__incan_pointer".into(),
            ty: PlanType::FunctionPointer(signature.to_vec()),
            span: span.clone(),
        });
        parameters.extend(inputs.iter().enumerate().map(|(index, ty)| Parameter {
            name: format!("__incan_argument_{index}"),
            ty: ty.clone(),
            span: span.clone(),
        }));
        let callee = Callee {
            kind: CalleeKind::Value(Operand {
                kind: OperandKind::Copy(plan_place(1, span)),
                span: span.clone(),
            }),
            span: span.clone(),
        };
        Ok(Self {
            name,
            parameters,
            result: result.clone(),
            callee,
        })
    }

    /// Lend the pointer evaluator’s native parameters and result before the function value is lowered.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.callee.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::default(),
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Materialize the native evaluator body from the ABI shared with its pending declaration.
    pub(crate) fn lower_borrowed(&self) -> Function {
        Self {
            name: self.name.clone(),
            parameters: self.parameters.clone(),
            result: self.result.clone(),
            callee: self.callee.clone(),
        }
        .lower()
    }

    /// Emit the forwarding evaluator when the owning checked body reaches its callable argument.
    pub(crate) fn lower(self) -> Function {
        let Self {
            name,
            parameters,
            result,
            callee,
        } = self;
        let span = callee.span.clone();
        let mut locals = Vec::with_capacity(parameters.len() + 1);
        locals.push(Local {
            ty: result.clone(),
            span: span.clone(),
        });
        locals.extend(parameters.iter().map(|parameter| Local {
            ty: parameter.ty.clone(),
            span: span.clone(),
        }));
        let operands = parameters[1..]
            .iter()
            .enumerate()
            .map(|(index, parameter)| forwarded_input(&parameter.ty, plan_index(index) + 2, &span))
            .collect();
        let call = TerminatorKind::Call(callee, operands, plan_place(0, &span), 1, Unwind::Continue);
        Function::new(
            name,
            parameters,
            result,
            locals,
            vec![
                plan_block(Vec::new(), call, &span),
                plan_block(Vec::new(), TerminatorKind::Return, &span),
            ],
            span,
        )
    }
}

/// The synchronous evaluator of a call-owned envelope that lends a checked callable input.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct BorrowedCallableForwarder {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    packed_type: PlanType,
    callee: Callee,
}

impl BorrowedCallableForwarder {
    /// Resolve the shared or exclusive invocation using only the source view and the expected input signature.
    pub(crate) fn declare(
        name: &str,
        signature: &[PlanType],
        source: PlanType,
        span: &SourceSpan,
    ) -> Result<Self, String> {
        let kind = match &source {
            PlanType::ClosureRef(signature) => CalleeKind::CallClosure(signature.clone()),
            PlanType::BorrowingClosureRef(signature) => CalleeKind::CallBorrowingClosure(signature.clone()),
            PlanType::ExclusiveClosureRef(signature) => CalleeKind::CallExclusiveClosure(signature.clone()),
            PlanType::LendingClosureRef(signature) => CalleeKind::CallLendingClosure(signature.clone()),
            _ => return Err("unsupported Body IR borrowing callable argument".into()),
        };
        let (result, inputs) = signature
            .split_last()
            .ok_or("invalid Body IR callable signature without result")?;
        let mut parameters = Vec::with_capacity(signature.len());
        parameters.push(Parameter {
            name: "__incan_callable".into(),
            ty: source,
            span: span.clone(),
        });
        parameters.extend(inputs.iter().enumerate().map(|(index, ty)| Parameter {
            name: format!("__incan_argument_{index}"),
            ty: ty.clone(),
            span: span.clone(),
        }));
        Ok(Self {
            name: name.into(),
            parameters,
            result: result.clone(),
            packed_type: PlanType::CallableArguments(closure_arguments(signature)?),
            callee: Callee {
                kind,
                span: span.clone(),
            },
        })
    }

    /// Lend the generated evaluator's exact native callable declaration.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.callee.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::independent(std::slice::from_ref(&self.callee)),
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Forward the declared inputs in their packed order without changing the source view's access.
    pub(crate) fn lower(self) -> Function {
        let Self {
            name,
            parameters,
            result,
            packed_type,
            callee,
        } = self;
        let span = callee.span.clone();
        let mut locals = Vec::with_capacity(parameters.len() + 2);
        locals.push(Local {
            ty: result.clone(),
            span: span.clone(),
        });
        locals.extend(parameters.iter().map(|parameter| Local {
            ty: parameter.ty.clone(),
            span: span.clone(),
        }));
        let operands = parameters[1..]
            .iter()
            .enumerate()
            .map(|(index, parameter)| forwarded_input(&parameter.ty, plan_index(index) + 2, &span))
            .collect();
        let packed = plan_index(locals.len());
        locals.push(Local {
            ty: packed_type,
            span: span.clone(),
        });
        let pack = assign(plan_place(packed, &span), RvalueKind::Tuple(operands), &span);
        let source = plan_place(1, &span);
        let receiver = if exclusive_capture(&parameters[0].ty) {
            OperandKind::Move(source)
        } else {
            OperandKind::Copy(source)
        };
        let arguments = vec![
            Operand {
                kind: receiver,
                span: span.clone(),
            },
            Operand {
                kind: OperandKind::Move(plan_place(packed, &span)),
                span: span.clone(),
            },
        ];
        let call = TerminatorKind::Call(callee, arguments, plan_place(0, &span), 1, Unwind::Continue);
        Function::new(
            name,
            parameters,
            result,
            locals,
            vec![
                plan_block(vec![pack], call, &span),
                plan_block(Vec::new(), TerminatorKind::Return, &span),
            ],
            span,
        )
    }
}
