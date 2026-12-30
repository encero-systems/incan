//! Authenticate the ordinary input contract of selected builtin methods for source analysis and proof replay.

use crate::ast::{Expr, Spanned};
use crate::symbols::ResolvedType;
use crate::typechecker::TypeCheckInfo;
use incan_lang::lang::builtins::{BuiltinMethodId, method_from_parts};
use incan_lang::lang::surface::{
    dict_methods::DictMethodId, option_methods::OptionMethodId, result_methods::ResultMethodId,
};

/// The selected operation, canonical member identity and source receiver must agree before builtin input authority
/// can replace an ordinary callable contract. Every result still needs its separate dependency proof.
pub(super) fn selects_inputs(facts: &TypeCheckInfo, expression: &Spanned<Expr>) -> bool {
    let (receiver, method, arguments) = match &expression.node {
        Expr::MethodCall(receiver, method, _, arguments) => (receiver.as_ref(), method.as_str(), arguments.as_slice()),
        Expr::Call(callee, _, arguments) => match facts.checked_call_target(callee) {
            crate::typechecker::CheckedCallTarget::Method(receiver, method) => (receiver, method, arguments.as_slice()),
            _ => return false,
        },
        _ => return false,
    };
    if selects_list_repeat(facts, expression.span) {
        return matches!(&expression.node, Expr::MethodCall(_, _, types, _) if types.is_empty())
            && facts.expressions.ident_kinds.get(&receiver.span) == Some(&crate::typechecker::IdentKind::TypeName)
            && method
                == incan_lang::lang::surface::collection_helpers::member(
                    incan_lang::lang::surface::collection_helpers::BuiltinCollectionHelperId::ListRepeat,
                )
            && arguments.len() == 2
            && arguments.iter().all(|argument| {
                matches!(
                    argument,
                    crate::ast::CallArg::Positional(_) | crate::ast::CallArg::Named(_, _)
                )
            });
    }
    let Some(operation) = facts.resolved_builtin_method_call(expression.span) else {
        return false;
    };
    if method_from_parts(operation.owner(), method) != Some(operation)
        || facts.resolved_identity(expression.span)
            != Some(&crate::symbols::canonical_builtin_member_identity(
                operation.owner(),
                operation.member(),
            ))
    {
        return false;
    }
    if operation == BuiltinMethodId::Result(ResultMethodId::MapErr) {
        let returned_view = facts
            .protocols
            .explicit_input_calls
            .get(&receiver.span)
            .and_then(|call| facts.selected_input_contract(call).ok().flatten())
            .is_some_and(|contract| {
                crate::ownership_metadata::returned_view(Some(contract)).is_ok_and(|view| view.is_some())
            });
        if returned_view {
            return false;
        }
        // Authenticate the specialized producer contract rather than treating every fresh call as that surface.
        let selected_producer = facts
            .protocols
            .explicit_input_calls
            .get(&expression.span)
            .and_then(|call| call.owner.as_ref())
            .is_some_and(|owner| {
                super::source::call_results::selected_result_map_err_surface(
                    facts,
                    owner,
                    receiver,
                    expression.span,
                    arguments,
                )
                .is_some()
            });
        if selected_producer {
            return false;
        }
    }
    let expected = match operation {
        BuiltinMethodId::Str(_) => Some(ResolvedType::Str),
        BuiltinMethodId::FrozenStr(_) => Some(ResolvedType::FrozenStr),
        _ => None,
    };
    if let Some(expected) = expected {
        let actual = facts.expr_type(receiver.span).map(value_type);
        if actual != Some(&expected) {
            return false;
        }
        if let Some(declared) = facts.resolved_identity(receiver.span).and_then(|identity| {
            facts
                .expressions
                .body_ir_binding_types
                .get(identity)
                .or_else(|| facts.resolved_write_type(identity.declaration_span, &identity.declaration_name))
        }) && value_type(declared) != &expected
        {
            return false;
        }
    }
    let selected_result = match operation {
        BuiltinMethodId::Str(_) => crate::typechecker::helpers::runtime_string_method_identity_and_return(method),
        BuiltinMethodId::FrozenStr(_) => crate::typechecker::helpers::string_method_identity_and_return(method, true),
        _ => None,
    };
    if matches!(operation, BuiltinMethodId::Str(_) | BuiltinMethodId::FrozenStr(_))
        && !selected_result.is_some_and(|(_, result)| facts.expr_type(expression.span) == Some(&result))
    {
        return false;
    }
    if arguments.iter().any(|argument| {
        !matches!(
            argument,
            crate::ast::CallArg::Positional(_) | crate::ast::CallArg::Named(_, _)
        )
    }) {
        return false;
    }
    super::builtins::observes_inputs(operation, arguments)
        || super::builtins::extracts_carrier_payload(operation)
        || super::builtins::transforms_result(operation)
        || operation == BuiltinMethodId::Dict(DictMethodId::Get)
        || (operation == BuiltinMethodId::Option(OptionMethodId::Clone)
            && !facts.protocols.explicit_input_calls.contains_key(&expression.span))
}

/// Static repetition is a checked collection helper, not a call to a source declaration. Its selected registry
/// identity authenticates the read policy; the `list` type receiver is never evaluated as a runtime value.
fn selects_list_repeat(facts: &TypeCheckInfo, span: crate::ast::Span) -> bool {
    use incan_lang::lang::surface::collection_helpers::{self, BuiltinCollectionHelperId};
    use incan_lang::lang::types::collections::{self, CollectionTypeId};
    facts.resolved_identity(span)
        == Some(&crate::symbols::canonical_builtin_member_identity(
            collections::as_str(CollectionTypeId::List),
            collection_helpers::member(BuiltinCollectionHelperId::ListRepeat),
        ))
}

/// A read observes the underlying value through either kind of checked reference.
fn value_type(mut ty: &ResolvedType) -> &ResolvedType {
    while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
        ty = inner;
    }
    ty
}

/// Borrowed builtin operands in their observable evaluation order. Encoding validates its label before evaluating
/// the receiver; static repetition evaluates only its written arguments. Every other admitted read evaluates its
/// receiver before its written arguments.
pub(super) fn inputs<'a>(
    facts: &TypeCheckInfo,
    receiver: &'a Spanned<Expr>,
    arguments: &'a [crate::ast::CallArg],
    span: crate::ast::Span,
) -> impl Iterator<Item = &'a Spanned<Expr>> + use<'a> {
    use incan_lang::lang::surface::string_methods::StringMethodId;
    let label_first = matches!(
        facts.resolved_builtin_method_call(span),
        Some(BuiltinMethodId::Str(StringMethodId::Encode) | BuiltinMethodId::FrozenStr(StringMethodId::Encode))
    );
    (!label_first && !selects_list_repeat(facts, span))
        .then_some(receiver)
        .into_iter()
        .chain(arguments.iter().filter_map(|argument| match argument {
            crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value) => Some(value),
            _ => None,
        }))
        .chain(label_first.then_some(receiver))
}

/// Preserve ordinary value inputs: carrier extraction and transformation take their operands by value, and a
/// dictionary lookup takes only its default by value. Source analysis and replay use this same selected policy.
pub(super) fn takes_value(facts: &TypeCheckInfo, span: crate::ast::Span, input: usize) -> bool {
    facts.resolved_builtin_method_call(span).is_some_and(|operation| {
        super::builtins::extracts_carrier_payload(operation)
            || super::builtins::transforms_result(operation)
            || (operation == BuiltinMethodId::Dict(DictMethodId::Get) && input == 2)
    })
}

/// A method-shaped source expression constructs the exact nominal type selected by its complete field binding.
pub(super) fn projected_constructor(facts: &TypeCheckInfo, span: crate::ast::Span) -> bool {
    facts.body_ir_constructor_field_binding(span).is_some()
        && facts.resolved_identity(span).is_some_and(|identity| {
            matches!(
                identity.kind,
                incan_semantics_core::SemanticSourceTargetKind::Model
                    | incan_semantics_core::SemanticSourceTargetKind::Class
                    | incan_semantics_core::SemanticSourceTargetKind::Newtype
            )
        })
}
