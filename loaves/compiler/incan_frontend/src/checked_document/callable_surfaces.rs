//! Editor locations for rendered caller-facing types already selected by the checker.

use incan_syntax::editor_document::CallableSurface;
use incan_syntax::source_tokens::first_identifier_span_named;

use crate::ast::{Expr, ParamKind, Span, Spanned};
use crate::parsed_module::ParsedModule;
use crate::symbols::{CallableParam, ResolvedType, render_callable_parameters};
use crate::typechecker::TypeCheckInfo;

/// Project the checked shape of a rich call or callable read onto its source token. The AST supplies locations
/// and spelling for that token. Parameter and result facts come from the same checker record used by lowering.
pub(super) fn checked_callable_surfaces(module: &ParsedModule, types: &TypeCheckInfo) -> Vec<CallableSurface> {
    let mut surfaces = Vec::new();
    crate::ast_walk::any_spanned_expr_in_program(&module.ast, |expression, span| {
        if let Some(surface) = call_surface(expression, span, &module.source, types)
            .or_else(|| value_surface(expression, span, &module.source, types))
        {
            surfaces.push(surface);
        }
        false
    });
    surfaces.sort_unstable();
    surfaces.dedup();
    surfaces
}

/// Render a call from its selected parameters, or from the checked callee value when that already holds the
/// complete signature. Source brackets and parentheses delimit the cursor range and contribute no type facts.
fn call_surface(expression: &Expr, span: Span, source: &str, types: &TypeCheckInfo) -> Option<CallableSurface> {
    let site = match expression {
        Expr::Call(callee, type_arguments, _) => (
            value_token(&callee.node, callee.span, source)?,
            callee.span.end,
            type_arguments.last(),
            Some(callee.span),
        ),
        Expr::MethodCall(receiver, method, type_arguments, _) => (
            first_identifier_span_named(
                source,
                Span {
                    start: receiver.span.end,
                    ..span
                },
                method,
            )?,
            receiver.span.end,
            type_arguments.last(),
            None,
        ),
        _ => return None,
    };
    let (token, callee_end, last_type_argument, callee_span) = site;
    let parameters = types.call_site_callable_params(span).or_else(|| {
        let ty = types.expr_type(callee_span?)?;
        let ResolvedType::Function(parameters, _) = ty.stored_callable_signature().unwrap_or(ty) else {
            return None;
        };
        Some(parameters.as_slice())
    })?;
    let erase = callee_span
        .and_then(|callee| types.expr_type(callee))
        .is_some_and(|ty| ty.stored_callable_signature().is_some());
    if !erase && !has_rich_parameters(parameters) {
        return None;
    }
    let start = last_type_argument
        .map_or(callee_end, |parameter| parameter.span.end)
        .max(token.end);
    let start = start + source.get(start..span.end)?.find('(')? + 1;
    let end = span.start + source.get(span.start..span.end)?.rfind(')')?;
    let arguments = (start <= end).then_some(Span { start, end, ..span })?;
    let result = types.expr_type(span)?;
    let (label, parameters) = signature_label(parameters, result, types);
    let name = source.get(token.start..token.end)?;
    Some(CallableSurface {
        token,
        arguments: Some(arguments),
        label: format!("{name}{label}"),
        parameters,
    })
}

/// Render a checked callable value at its use site, including the wrapper when the source type is erased.
fn value_surface(expression: &Expr, span: Span, source: &str, types: &TypeCheckInfo) -> Option<CallableSurface> {
    let token = value_token(expression, span, source)?;
    let ty = types.expr_type(span)?;
    let stored = ty.stored_callable_signature();
    let ResolvedType::Function(parameters, result) = stored.unwrap_or(ty) else {
        return None;
    };
    if stored.is_none() && !has_rich_parameters(parameters) {
        return None;
    }
    let (signature, parameters) = signature_label(parameters, result, types);
    let label = if stored.is_some() {
        format!("{}[{signature}]", incan_lang::lang::callables::NAME)
    } else {
        signature
    };
    Some(CallableSurface {
        token,
        arguments: None,
        label,
        parameters,
    })
}

/// Identify the token that names a value or field. Compound expressions without such a token have no hover site.
fn value_token(expression: &Expr, span: Span, source: &str) -> Option<Span> {
    match expression {
        Expr::Ident(_) => Some(span),
        Expr::Field(receiver, field) => first_identifier_span_named(
            source,
            Span {
                start: receiver.span.end,
                ..span
            },
            field,
        ),
        _ => None,
    }
}

/// Decide whether the checked shape carries restricted binding or omission information for the editor.
fn has_rich_parameters(parameters: &[CallableParam]) -> bool {
    parameters
        .iter()
        .any(|slot| slot.kind != ParamKind::Normal || slot.has_default)
}

/// Render names and omission from the checked parameter model, using source spellings for resolved types.
fn signature_label(
    parameters: &[CallableParam],
    result: &ResolvedType,
    types: &TypeCheckInfo,
) -> (String, Vec<String>) {
    let identities = &types.declarations.named_type_identities;
    let type_name = |ty: &ResolvedType| ty.for_source_diagnostic(identities, None).to_string();
    let (list, labels) = render_callable_parameters(parameters, type_name);
    (format!("({list}) -> {}", type_name(result)), labels)
}
