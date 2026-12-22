//! Native boxing glue for a checked function-pointer panic callback; reporting policy remains in Incan.

use crate::ast_build::{block, expression, expression_statement, global_path, inherited, local};
use crate::error::PlanError;
use crate::native_declarations::{CallableDeclaration, DeclarationInputs};
use crate::plan::{Parameter, PlanType};
use rustc_ast as ast;
use rustc_span::Span;
use thin_vec::{ThinVec, thin_vec};

/// Name one native callback signature without depending on its source function's spelling.
pub(crate) fn name(signature: &[PlanType]) -> String {
    format!("__incan_panic_hook_{}", crate::shared_callables::name(signature))
}

/// Let rustc own the allocation, unsizing, auto-trait obligations and hook API signature. The callback's executable
/// body is an ordinary Incan-planned function; this bridge adds no reporting or payload semantics.
pub(crate) fn items(
    declarations: &DeclarationInputs<'_>,
    signatures: &[Vec<PlanType>],
    span: Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    signatures
        .iter()
        .map(|signature| declaration(declarations, signature, span))
        .collect()
}

/// Inject a native `set_hook(Box::new(callback))` boundary with the exact checked function-pointer carrier.
fn declaration(
    declarations: &DeclarationInputs<'_>,
    signature: &[PlanType],
    span: Span,
) -> Result<Box<ast::Item>, PlanError> {
    let name = name(signature);
    let parameters = [Parameter {
        name: "callback".into(),
        ty: PlanType::FunctionPointer(signature.to_vec()),
        span: declarations.span.clone(),
    }];
    let function = CallableDeclaration {
        name: &name,
        parameters: &parameters,
        return_type: &PlanType::Unit,
        span: declarations.span,
        is_async: false,
        future_callee: None,
        signature_lifetimes: &[],
        generic_loans: &[],
        retained_result_source: -1,
        attributes: &[],
        open_parameters: &[],
        open_owner: None,
        leading_slots: [None, None],
    };
    let mut item = crate::declarations::function(declarations, &function, None, span)?;
    item.vis = inherited(span);
    let ast::ItemKind::Fn(declaration) = &mut item.kind else {
        return Err(PlanError::Invalid {
            function: name,
            reason: "missing native hook declaration".into(),
        });
    };
    let boxed = call(
        &["std", "boxed", "Box", "new"],
        thin_vec![local("callback", span)],
        span,
    );
    let install = call(&["std", "panic", "set_hook"], thin_vec![boxed], span);
    declaration.body = Some(block(thin_vec![expression_statement(install, span)], span));
    Ok(item)
}

/// Build a rooted native call so a same-spelled source declaration cannot capture the boxing or hook operation.
fn call(path: &[&str], arguments: ThinVec<Box<ast::Expr>>, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Call(
            expression(ast::ExprKind::Path(None, global_path(path, span)), span),
            arguments,
        ),
        span,
    )
}
