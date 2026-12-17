//! Declaration-owned proofs for direct callable results, available before checking their callers.

use incan_lang::lang::callables;
use incan_semantics_core::body_ir::CallableResultDependency;

use crate::ast::{BindingKind, Expr, FunctionDecl, Spanned, Statement};
use crate::ast_walk::any_expr_in_expr;
use crate::body_ir::free_vars::free_vars_in_closure_body;
use crate::symbols::{CallableParam, ResolvedType};

/// Classify a direct result under the collected signature. Only a straight-line result is eligible, and
/// an opaque call, projection, or capture of another local cannot prove independence.
pub(super) fn callable_result_dependency(
    function: &FunctionDecl,
    params: &[CallableParam],
    result: &ResolvedType,
) -> CallableResultDependency {
    if function.type_params.is_empty()
        || function.is_async()
        || function.result_source.is_some()
        || !function.decorators.is_empty()
        || !has_callable_result_shape(result)
    {
        return CallableResultDependency::Unknown;
    }
    let Some((last, prefix)) = function.body.split_last() else {
        return CallableResultDependency::Unknown;
    };
    let Statement::Return(Some(value)) = &last.node else {
        return CallableResultDependency::Unknown;
    };
    if !prefix.iter().all(straight_line_statement) {
        return CallableResultDependency::Unknown;
    }
    classify_result(value, prefix, params)
}

/// A checked signature projection remains a callable result while its signature binder is open.
fn has_callable_result_shape(result: &ResolvedType) -> bool {
    match result.stored_callable_signature().unwrap_or(result) {
        ResolvedType::Function(..) => true,
        ResolvedType::Generic(base, generics) => base == callables::SIGNATURE_PROJECTION && generics.len() == 1,
        _ => false,
    }
}

/// Reject control flow that could bypass the final return or rebind a selected local through another route.
fn straight_line_statement(statement: &Spanned<Statement>) -> bool {
    let value = match &statement.node {
        Statement::Assignment(assignment) => &assignment.value,
        Statement::Expr(value) => value,
        Statement::Pass => return true,
        _ => return false,
    };
    !any_expr_in_expr(&value.node, |expr| {
        matches!(
            expr,
            Expr::Match(..) | Expr::If(_) | Expr::Loop(_) | Expr::Surface(_) | Expr::VocabBlock(_) | Expr::Embedded(_)
        )
    })
}

/// Follow whole-value return bindings back to a closure or an input. Inspect the closure where it was built,
/// so a later binding cannot change which names the environment captures.
fn classify_result<'a>(
    mut result: &'a Spanned<Expr>,
    mut prefix: &'a [Spanned<Statement>],
    inputs: &[CallableParam],
) -> CallableResultDependency {
    loop {
        match &result.node {
            Expr::Paren(inner) => result = inner,
            Expr::Ident(name) => {
                let Some((index, assignment)) =
                    prefix
                        .iter()
                        .enumerate()
                        .rev()
                        .find_map(|(index, statement)| match &statement.node {
                            Statement::Assignment(assignment) if assignment.name == *name => Some((index, assignment)),
                            _ => None,
                        })
                else {
                    return retained_input(inputs, name);
                };
                if !matches!(assignment.binding, BindingKind::Inferred | BindingKind::Let) {
                    return CallableResultDependency::Unknown;
                }
                result = &assignment.value;
                prefix = &prefix[..index];
            }
            Expr::Closure(parameters, body) => {
                let names = free_vars_in_closure_body(parameters, body, None);
                if names.is_empty() {
                    return CallableResultDependency::Independent;
                }
                let mut retained = names.iter().filter_map(|name| {
                    let shadowed = prefix.iter().any(|statement| {
                        matches!(
                            &statement.node,
                            Statement::Assignment(assignment) if assignment.name == *name
                        )
                    });
                    (!shadowed)
                        .then(|| retained_input(inputs, name).retained_slot())
                        .flatten()
                });
                let Some(slot) = retained.next() else {
                    return CallableResultDependency::Unknown;
                };
                return if retained.next().is_none() {
                    CallableResultDependency::Retains(slot)
                } else {
                    CallableResultDependency::Unknown
                };
            }
            _ => return CallableResultDependency::Unknown,
        }
    }
}

/// Name an immutable generic parameter with the same slot used by the native frame.
fn retained_input(inputs: &[CallableParam], name: &str) -> CallableResultDependency {
    inputs
        .iter()
        .position(|input| input.name() == Some(name) && !input.is_mut && matches!(input.ty, ResolvedType::TypeVar(_)))
        .map_or(CallableResultDependency::Unknown, CallableResultDependency::Retains)
}
