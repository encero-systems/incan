//! KeyError formatting for dictionary lookups. The lookup borrows the key and calls its formatter only on a miss.

use incan_lang::lang::derives::DeriveId;
use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, Function, Local, Operand, Parameter, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, Unwind, assign, block, is_carrier_index, list_leaf_type, place, tuple_element_type,
};

use crate::decls::has_derive;
use crate::frame::{Builder, read_place, temporary, text_literal};
use crate::plan_indices::table_position;

/// Identify formatter functions when adopting the compiler-generated helpers from a lifted frame.
pub(crate) fn is_dictionary_key_formatter(frame: &str, function: &Function) -> bool {
    function
        .name
        .strip_prefix(frame)
        .is_some_and(|suffix| suffix.starts_with("__incan_dictionary_key_text_"))
}

/// Reuse one formatter per probe representation in this frame. Its signature is independent of the value type.
pub(crate) fn dictionary_key_text(
    builder: &mut Builder,
    key: &PlanType,
    reference: PlanType,
    span: &SourceSpan,
) -> (PlanType, Operand) {
    let text_formatter = match reference {
        PlanType::StrRef => Some("incan_native_runtime::clone_text_slice"),
        PlanType::StringRef => Some("incan_native_runtime::clone_text"),
        _ => None,
    };
    let (name, callee) = if let Some(path) = text_formatter {
        declare_text_formatter(builder, &reference, path, span);
        (path.to_owned(), CalleeKind::External(path.to_owned()))
    } else {
        let name = retain_formatter(builder, key, &reference, span);
        (name.clone(), CalleeKind::Planned(name))
    };
    let signature = vec![reference, PlanType::String];
    let item = temporary(builder, PlanType::FunctionItem(name, signature.clone()), span);
    builder.emit(assign(
        item.clone(),
        RvalueKind::FunctionItem(Callee {
            kind: callee,
            span: span.clone(),
        }),
        span,
    ));
    let pointer_type = PlanType::FunctionPointer(signature);
    let pointer = temporary(builder, pointer_type.clone(), span);
    builder.emit(assign(
        pointer.clone(),
        RvalueKind::ReifyFunction(read_place(item, false, span)),
        span,
    ));
    (pointer_type, read_place(pointer, false, span))
}

/// Keep borrowed text on its existing Rust ABI, including unsized str probes that cannot occupy a source parameter.
fn declare_text_formatter(builder: &mut Builder, reference: &PlanType, path: &str, span: &SourceSpan) {
    builder.externals.push(ExternalFunction {
        path: path.into(),
        type_arguments: Vec::new(),
        parameters: vec![reference.clone()],
        return_type: PlanType::String,
        span: span.clone(),
    });
}

/// Reuse the native formatter for this probe's layout and lifetime across lookups in the same frame.
fn retain_formatter(builder: &mut Builder, key: &PlanType, reference: &PlanType, span: &SourceSpan) -> String {
    let prefix = format!("{}__incan_dictionary_key_text_", builder.name);
    match builder.synthesized.iter().find(|function| {
        is_dictionary_key_formatter(&builder.name, function)
            && function.parameters.first().is_some_and(|p| p.ty == *reference)
    }) {
        Some(function) => function.name.clone(),
        None => {
            let name = format!("{prefix}{}", builder.synthesized.len());
            let format = key_format(builder, key);
            builder.synthesized.push(formatter(&name, reference, format, span));
            name
        }
    }
}

/// Preserve Display spellings where available, use structural Debug for tuples, and label keys with neither trait.
fn key_format(builder: &Builder, key: &PlanType) -> Option<bool> {
    match key {
        PlanType::Model(index, _) => {
            let derives = &builder.nominals()[table_position(*index)].derives;
            if has_derive(derives, DeriveId::Display) {
                Some(false)
            } else {
                has_derive(derives, DeriveId::Debug).then_some(true)
            }
        }
        PlanType::Enum(index, _) if !is_carrier_index(*index) => {
            has_derive(&builder.enums()[table_position(*index)].derives, DeriveId::Debug).then_some(true)
        }
        PlanType::String | PlanType::NativeStr | PlanType::FrozenStr | PlanType::Decimal => Some(false),
        PlanType::Tuple(elements) => elements
            .iter()
            .all(|element| key_format(builder, &tuple_element_type(element)).is_some())
            .then_some(true),
        PlanType::List(leaf, _) => key_format(builder, &list_leaf_type(leaf)).is_some().then_some(true),
        PlanType::Unit | PlanType::FrozenBytes => Some(true),
        _ if crate::numerics::numeric_carrier(key) || *key == PlanType::Bool => Some(false),
        _ => None,
    }
}

/// Format the selected key through rustc's standard formatter. An opaque key can still be hashed and compared.
fn formatter(name: &str, reference: &PlanType, format: Option<bool>, span: &SourceSpan) -> Function {
    let (ty, debug, operand) = match format {
        Some(debug) => (reference.clone(), debug, read_place(place(1, span), false, span)),
        None => (PlanType::StrRef, false, text_literal("<key>", span)),
    };
    let call = TerminatorKind::Call(
        Callee {
            kind: CalleeKind::FormatValue(ty, debug),
            span: span.clone(),
        },
        vec![operand],
        place(0, span),
        1,
        Unwind::Continue,
    );
    let locals = [PlanType::String, reference.clone()]
        .into_iter()
        .map(|ty| Local { ty, span: span.clone() })
        .collect();
    let parameter = Parameter {
        name: "__incan_key".into(),
        ty: reference.clone(),
        span: span.clone(),
    };
    Function::new(
        name.into(),
        vec![parameter],
        PlanType::String,
        locals,
        vec![
            block(Vec::new(), call, span),
            block(Vec::new(), TerminatorKind::Return, span),
        ],
        span.clone(),
    )
}
