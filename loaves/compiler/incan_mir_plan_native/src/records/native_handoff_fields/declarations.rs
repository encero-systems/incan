//! Exhaustive adapters for declared native declarations facts; no serialized value crosses this boundary.

use crate::plan::{
    AttributeArgument, AttributeValue, ExternalFunction, ExternalLoanContract, Function, GenericLayoutType,
    GenericLoan, NativeAttribute, OpenBound, OpenForwarder, OpenOwner, OpenParameter,
};

use super::{
    capture_native_callee, capture_native_local, capture_native_parameter, capture_native_source_span,
    restore_native_callee, restore_native_local, restore_native_parameter, restore_native_source_span,
};

/// Require the sole recursive referent represented by a declared one-element list.
fn one<T>(values: Vec<T>) -> Result<T, String> {
    let [value] = <[T; 1]>::try_from(values)
        .map_err(|_| "native generic reference requires one referent; rebuild the native request")?;
    Ok(value)
}

/// Borrow each Function fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_function(value: &Function) -> Result<internal_models::NativeFunction, String> {
    capture_native_function_with_callees(value, &mut capture_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub fn capture_native_function_with_callees(
    value: &Function,
    callees: &mut impl FnMut(&crate::body::Callee) -> Result<internal_models::NativeCallee, String>,
) -> Result<internal_models::NativeFunction, String> {
    let Function {
        name,
        parameters,
        return_type,
        locals,
        blocks,
        span,
        is_async,
        future_callee,
        attributes,
        signature_lifetimes,
        generic_loans,
        retained_result_source,
        open_parameters,
        open_owner,
    } = value;
    Ok(internal_models::NativeFunction {
        name: name.clone(),
        parameters: parameters
            .iter()
            .map(capture_native_parameter)
            .collect::<Result<_, String>>()?,
        return_type: crate::capture_native_type(return_type)?,
        locals: locals.iter().map(capture_native_local).collect::<Result<_, String>>()?,
        blocks: blocks
            .iter()
            .map(|value| super::calls::capture_native_basic_block_with_callees(value, callees))
            .collect::<Result<_, String>>()?,
        span: capture_native_source_span(span)?,
        is_async: *is_async,
        future_callee: future_callee.as_ref().map(&mut *callees).transpose()?,
        attributes: attributes
            .iter()
            .map(capture_native_native_attribute)
            .collect::<Result<_, String>>()?,
        signature_lifetimes: signature_lifetimes.clone(),
        generic_loans: generic_loans
            .iter()
            .map(capture_native_generic_loan)
            .collect::<Result<_, String>>()?,
        retained_result_source: *retained_result_source,
        open_parameters: open_parameters
            .iter()
            .map(capture_native_open_parameter)
            .collect::<Result<_, String>>()?,
        open_owner: open_owner.as_ref().map(capture_native_open_owner).transpose()?,
    })
}

/// Move admitted Function facts into the native owner without parsing or retaining a second document.
pub fn restore_native_function(value: internal_models::NativeFunction) -> Result<Function, String> {
    restore_native_function_with_callees(value, &mut restore_native_callee)
}

/// Transfer the same complete facts while the owning file supplies each shape-bearing callee boundary.
pub fn restore_native_function_with_callees(
    value: internal_models::NativeFunction,
    callees: &mut impl FnMut(internal_models::NativeCallee) -> Result<crate::body::Callee, String>,
) -> Result<Function, String> {
    Ok(Function {
        name: value.name,
        parameters: value
            .parameters
            .into_iter()
            .map(restore_native_parameter)
            .collect::<Result<_, String>>()?,
        return_type: crate::restore_native_type(value.return_type)?,
        locals: value
            .locals
            .into_iter()
            .map(restore_native_local)
            .collect::<Result<_, String>>()?,
        blocks: value
            .blocks
            .into_iter()
            .map(|value| super::calls::restore_native_basic_block_with_callees(value, callees))
            .collect::<Result<_, String>>()?,
        span: restore_native_source_span(value.span)?,
        is_async: value.is_async,
        future_callee: value.future_callee.map(&mut *callees).transpose()?,
        attributes: value
            .attributes
            .into_iter()
            .map(restore_native_native_attribute)
            .collect::<Result<_, String>>()?,
        signature_lifetimes: value.signature_lifetimes,
        generic_loans: value
            .generic_loans
            .into_iter()
            .map(restore_native_generic_loan)
            .collect::<Result<_, String>>()?,
        retained_result_source: value.retained_result_source,
        open_parameters: value
            .open_parameters
            .into_iter()
            .map(restore_native_open_parameter)
            .collect::<Result<_, String>>()?,
        open_owner: value.open_owner.map(restore_native_open_owner).transpose()?,
    })
}

/// Borrow each NativeAttribute fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_native_attribute(
    value: &NativeAttribute,
) -> Result<internal_models::NativeAttributeRecord, String> {
    let NativeAttribute { path, arguments } = value;
    Ok(internal_models::NativeAttributeRecord {
        path: path.clone(),
        arguments: arguments
            .iter()
            .map(capture_native_attribute_argument)
            .collect::<Result<_, String>>()?,
    })
}

/// Move admitted NativeAttribute facts into the native owner without parsing or retaining a second document.
pub fn restore_native_native_attribute(
    value: internal_models::NativeAttributeRecord,
) -> Result<NativeAttribute, String> {
    Ok(NativeAttribute {
        path: value.path,
        arguments: value
            .arguments
            .into_iter()
            .map(restore_native_attribute_argument)
            .collect::<Result<_, String>>()?,
    })
}

/// Borrow each AttributeArgument fact once into its declared model; owned text is copied only at this transfer
/// boundary.
pub fn capture_native_attribute_argument(
    value: &AttributeArgument,
) -> Result<internal_models::NativeAttributeArgument, String> {
    let AttributeArgument { name, value } = value;
    Ok(internal_models::NativeAttributeArgument {
        name: name.clone(),
        value: capture_native_attribute_value(value)?,
    })
}

/// Move admitted AttributeArgument facts into the native owner without parsing or retaining a second document.
pub fn restore_native_attribute_argument(
    value: internal_models::NativeAttributeArgument,
) -> Result<AttributeArgument, String> {
    Ok(AttributeArgument {
        name: value.name,
        value: restore_native_attribute_value(value.value)?,
    })
}

/// Borrow each AttributeValue fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_attribute_value(value: &AttributeValue) -> Result<internal_models::NativeAttributeValue, String> {
    Ok(match value {
        AttributeValue::Text(field0) => internal_models::NativeAttributeValue::Text(field0.clone()),
        AttributeValue::Int(field0) => internal_models::NativeAttributeValue::Int(*field0),
        AttributeValue::Float(field0) => internal_models::NativeAttributeValue::Float(*field0),
        AttributeValue::Bool(field0) => internal_models::NativeAttributeValue::Bool(*field0),
        AttributeValue::List(field0) => internal_models::NativeAttributeValue::List(
            field0
                .iter()
                .map(capture_native_attribute_value)
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Move admitted AttributeValue facts into the native owner without parsing or retaining a second document.
pub fn restore_native_attribute_value(value: internal_models::NativeAttributeValue) -> Result<AttributeValue, String> {
    Ok(match value {
        internal_models::NativeAttributeValue::Text(field0) => AttributeValue::Text(field0),
        internal_models::NativeAttributeValue::Int(field0) => AttributeValue::Int(field0),
        internal_models::NativeAttributeValue::Float(field0) => AttributeValue::Float(field0),
        internal_models::NativeAttributeValue::Bool(field0) => AttributeValue::Bool(field0),
        internal_models::NativeAttributeValue::List(field0) => AttributeValue::List(
            field0
                .into_iter()
                .map(restore_native_attribute_value)
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Borrow each GenericLoan fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_generic_loan(value: &GenericLoan) -> Result<internal_models::NativeGenericLoan, String> {
    let GenericLoan {
        slot,
        path,
        parameter,
        ty,
    } = value;
    Ok(internal_models::NativeGenericLoan {
        slot: *slot,
        path: path.clone(),
        parameter: *parameter,
        ty: crate::capture_native_type(ty)?,
    })
}

/// Move admitted GenericLoan facts into the native owner without parsing or retaining a second document.
pub fn restore_native_generic_loan(value: internal_models::NativeGenericLoan) -> Result<GenericLoan, String> {
    Ok(GenericLoan {
        slot: value.slot,
        path: value.path,
        parameter: value.parameter,
        ty: crate::restore_native_type(value.ty)?,
    })
}

/// Borrow each OpenParameter fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_open_parameter(value: &OpenParameter) -> Result<internal_models::NativeOpenParameter, String> {
    let OpenParameter { name, bounds } = value;
    Ok(internal_models::NativeOpenParameter {
        name: name.clone(),
        bounds: bounds
            .iter()
            .map(capture_native_open_bound)
            .collect::<Result<_, String>>()?,
    })
}

/// Move admitted OpenParameter facts into the native owner without parsing or retaining a second document.
pub fn restore_native_open_parameter(value: internal_models::NativeOpenParameter) -> Result<OpenParameter, String> {
    Ok(OpenParameter {
        name: value.name,
        bounds: value
            .bounds
            .into_iter()
            .map(restore_native_open_bound)
            .collect::<Result<_, String>>()?,
    })
}

/// Borrow each OpenBound fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_open_bound(value: &OpenBound) -> Result<internal_models::NativeOpenBound, String> {
    let OpenBound { path, arguments } = value;
    Ok(internal_models::NativeOpenBound {
        path: path.clone(),
        arguments: arguments
            .iter()
            .map(capture_native_generic_layout_type)
            .collect::<Result<_, String>>()?,
    })
}

/// Move admitted OpenBound facts into the native owner without parsing or retaining a second document.
pub fn restore_native_open_bound(value: internal_models::NativeOpenBound) -> Result<OpenBound, String> {
    Ok(OpenBound {
        path: value.path,
        arguments: value
            .arguments
            .into_iter()
            .map(restore_native_generic_layout_type)
            .collect::<Result<_, String>>()?,
    })
}

/// Borrow each GenericLayoutType fact once into its declared model; owned text is copied only at this transfer
/// boundary.
pub fn capture_native_generic_layout_type(
    value: &GenericLayoutType,
) -> Result<internal_models::NativeGenericLayoutType, String> {
    Ok(match value {
        GenericLayoutType::Parameter(field0) => internal_models::NativeGenericLayoutType::Parameter(field0.clone()),
        GenericLayoutType::Concrete(field0) => {
            internal_models::NativeGenericLayoutType::Concrete(crate::capture_native_type(field0)?)
        }
        GenericLayoutType::Applied(field0, field1) => internal_models::NativeGenericLayoutType::Applied(
            field0.clone(),
            field1
                .iter()
                .map(capture_native_generic_layout_type)
                .collect::<Result<_, String>>()?,
        ),
        GenericLayoutType::Tuple(field0) => internal_models::NativeGenericLayoutType::Tuple(
            field0
                .iter()
                .map(capture_native_generic_layout_type)
                .collect::<Result<_, String>>()?,
        ),
        GenericLayoutType::FunctionPointer(field0) => internal_models::NativeGenericLayoutType::FunctionPointer(
            field0
                .iter()
                .map(capture_native_generic_layout_type)
                .collect::<Result<_, String>>()?,
        ),
        GenericLayoutType::SharedReference(field0) => {
            internal_models::NativeGenericLayoutType::SharedReference(vec![capture_native_generic_layout_type(
                field0.as_ref(),
            )?])
        }
        GenericLayoutType::CallableView(field0, field1) => internal_models::NativeGenericLayoutType::CallableView(
            field0
                .iter()
                .map(capture_native_generic_layout_type)
                .collect::<Result<_, String>>()?,
            *field1,
        ),
    })
}

/// Move admitted GenericLayoutType facts into the native owner without parsing or retaining a second document.
pub fn restore_native_generic_layout_type(
    value: internal_models::NativeGenericLayoutType,
) -> Result<GenericLayoutType, String> {
    Ok(match value {
        internal_models::NativeGenericLayoutType::Parameter(field0) => GenericLayoutType::Parameter(field0),
        internal_models::NativeGenericLayoutType::Concrete(field0) => {
            GenericLayoutType::Concrete(crate::restore_native_type(field0)?)
        }
        internal_models::NativeGenericLayoutType::Applied(field0, field1) => GenericLayoutType::Applied(
            field0,
            field1
                .into_iter()
                .map(restore_native_generic_layout_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeGenericLayoutType::Tuple(field0) => GenericLayoutType::Tuple(
            field0
                .into_iter()
                .map(restore_native_generic_layout_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeGenericLayoutType::FunctionPointer(field0) => GenericLayoutType::FunctionPointer(
            field0
                .into_iter()
                .map(restore_native_generic_layout_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeGenericLayoutType::SharedReference(field0) => {
            GenericLayoutType::SharedReference(Box::new(restore_native_generic_layout_type(one(field0)?)?))
        }
        internal_models::NativeGenericLayoutType::CallableView(field0, field1) => GenericLayoutType::CallableView(
            field0
                .into_iter()
                .map(restore_native_generic_layout_type)
                .collect::<Result<_, String>>()?,
            field1,
        ),
    })
}

/// Borrow each OpenOwner fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_open_owner(value: &OpenOwner) -> Result<internal_models::NativeOpenOwner, String> {
    let OpenOwner {
        item,
        method,
        binders,
        receiver,
        public,
        default_docs,
        forwarder,
    } = value;
    Ok(internal_models::NativeOpenOwner {
        item: item.clone(),
        method: method.clone(),
        binders: u64::try_from(*binders).map_err(|why| {
            format!("native callable owner binder count cannot fit its record: {why}; rebuild the native request")
        })?,
        receiver: *receiver,
        public: *public,
        default_docs: default_docs.clone(),
        forwarder: forwarder.as_ref().map(capture_native_open_forwarder).transpose()?,
    })
}

/// Move admitted OpenOwner facts into the native owner without parsing or retaining a second document.
pub fn restore_native_open_owner(value: internal_models::NativeOpenOwner) -> Result<OpenOwner, String> {
    Ok(OpenOwner {
        item: value.item,
        method: value.method,
        binders: usize::try_from(value.binders).map_err(|why| {
            format!("native callable owner binder count exceeds this platform: {why}; rebuild the native request")
        })?,
        receiver: value.receiver,
        public: value.public,
        default_docs: value.default_docs,
        forwarder: value.forwarder.map(restore_native_open_forwarder).transpose()?,
    })
}

/// Borrow each OpenForwarder fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_open_forwarder(value: &OpenForwarder) -> Result<internal_models::NativeOpenForwarder, String> {
    let OpenForwarder { method, owned } = value;
    Ok(internal_models::NativeOpenForwarder {
        method: method.clone(),
        owned: owned
            .iter()
            .map(|item| {
                Ok(u64::try_from(*item).map_err(|why| {
                    format!("native callable forwarder input cannot fit its record: {why}; rebuild the native request")
                })?)
            })
            .collect::<Result<_, String>>()?,
    })
}

/// Move admitted OpenForwarder facts into the native owner without parsing or retaining a second document.
pub fn restore_native_open_forwarder(value: internal_models::NativeOpenForwarder) -> Result<OpenForwarder, String> {
    Ok(OpenForwarder {
        method: value.method,
        owned: value
            .owned
            .into_iter()
            .map(|item| {
                Ok(usize::try_from(item).map_err(|why| {
                    format!("native callable forwarder input exceeds this platform: {why}; rebuild the native request")
                })?)
            })
            .collect::<Result<_, String>>()?,
    })
}

/// Borrow each ExternalFunction fact once into its declared model; owned text is copied only at this transfer boundary.
pub fn capture_native_external_function(
    value: &ExternalFunction,
) -> Result<internal_models::NativeExternalFunction, String> {
    let ExternalFunction {
        loan_contract,
        path,
        type_arguments,
        parameters,
        return_type,
        span,
    } = value;
    Ok(internal_models::NativeExternalFunction {
        loan_contract: capture_native_external_loan_contract(loan_contract)?,
        path: path.clone(),
        type_arguments: type_arguments
            .iter()
            .map(crate::capture_native_type)
            .collect::<Result<_, String>>()?,
        parameters: parameters
            .iter()
            .map(crate::capture_native_type)
            .collect::<Result<_, String>>()?,
        return_type: crate::capture_native_type(return_type)?,
        span: capture_native_source_span(span)?,
    })
}

/// Move admitted ExternalFunction facts into the native owner without parsing or retaining a second document.
pub fn restore_native_external_function(
    value: internal_models::NativeExternalFunction,
) -> Result<ExternalFunction, String> {
    Ok(ExternalFunction {
        loan_contract: restore_native_external_loan_contract(value.loan_contract)?,
        path: value.path,
        type_arguments: value
            .type_arguments
            .into_iter()
            .map(crate::restore_native_type)
            .collect::<Result<_, String>>()?,
        parameters: value
            .parameters
            .into_iter()
            .map(crate::restore_native_type)
            .collect::<Result<_, String>>()?,
        return_type: crate::restore_native_type(value.return_type)?,
        span: restore_native_source_span(value.span)?,
    })
}

/// Borrow each ExternalLoanContract fact once into its declared model; owned text is copied only at this transfer
/// boundary.
pub fn capture_native_external_loan_contract(
    value: &ExternalLoanContract,
) -> Result<internal_models::NativeExternalLoanContract, String> {
    let ExternalLoanContract {
        container_payloads,
        result_source,
    } = value;
    Ok(internal_models::NativeExternalLoanContract {
        container_payloads: container_payloads.clone(),
        result_source: *result_source,
    })
}

/// Move admitted ExternalLoanContract facts into the native owner without parsing or retaining a second document.
pub fn restore_native_external_loan_contract(
    value: internal_models::NativeExternalLoanContract,
) -> Result<ExternalLoanContract, String> {
    Ok(ExternalLoanContract {
        container_payloads: value.container_payloads,
        result_source: value.result_source,
    })
}
