//! Borrow diagnostic relationships from the case layout admitted by Body IR and native planning.

use crate::ast_build::{
    RUST_OPTION_NONE_SYMBOL, RUST_OPTION_SOME_SYMBOL, expression, global_path, ident, local, path_ty, self_value,
};
use crate::error::PlanError;
use crate::plan::{Carrier, ModelDeclaration, Plan, PlanType};
use incan_mir_plan_native::ErrorDiagnosticLayout;
use rustc_ast as ast;
use rustc_span::{Span, Symbol};
use thin_vec::{ThinVec, thin_vec};

const TRAIT: &[&str] = &["incan_native_runtime", "DiagnosticError"];
const NODE: &[&str] = &["incan_native_runtime", "DiagnosticNode"];

/// Implement the runtime interface on each source-owned case whose exact message and cause layout was checked.
pub(crate) fn items(plan: &Plan, span: Span) -> Result<Vec<Box<ast::Item>>, PlanError> {
    plan.models
        .iter()
        .enumerate()
        .filter_map(|(owner, model)| {
            model
                .error_diagnostic
                .as_ref()
                .map(|diagnostic| implementation(plan, owner, model, diagnostic, span))
        })
        .collect()
}

/// Connect one checked message frame and optional borrowed causes to their common runtime trait.
fn implementation(
    plan: &Plan,
    owner: usize,
    model: &ModelDeclaration,
    diagnostic: &ErrorDiagnosticLayout,
    span: Span,
) -> Result<Box<ast::Item>, PlanError> {
    let owner = i64::try_from(owner).map_err(|_| invalid(model, "owner index"))?;
    let mut frames = plan.functions.iter().filter(|frame| frame.name == diagnostic.message);
    let frame = frames.next().ok_or_else(|| invalid(model, "missing message frame"))?;
    if frames.next().is_some()
        || !model.library_item.is_empty()
        || frame.parameters.len() != 1
        || frame.return_type != PlanType::String
        || crate::native_trait_bridges::receiver_access(frame, model, owner)?
    {
        return Err(invalid(model, "message signature"));
    }
    let body = expression(
        ast::ExprKind::Call(local(&frame.name, span), thin_vec![self_value(span)]),
        span,
    );
    let mut methods = thin_vec![crate::fallible_bridges::method(
        "diagnostic_message",
        false,
        ThinVec::new(),
        ThinVec::new(),
        crate::declarations::ty(&frame.return_type, span),
        body,
        span,
    )];
    if !diagnostic.upstream_fields.is_empty() {
        let count = diagnostic.upstream_fields.len();
        methods.push(crate::fallible_bridges::method(
            "diagnostic_upstream_slots",
            false,
            ThinVec::new(),
            ThinVec::new(),
            path_ty(global_path(&["core", "primitive", "usize"], span), span),
            integer(count, span),
            span,
        ));
        methods.push(upstream_method(plan, model, diagnostic, span)?);
    }
    let self_ty = path_ty(ast::Path::from_ident(ident(&model.name, span)), span);
    Ok(crate::generic_layouts::trait_implementation(
        self_ty,
        ast::Generics::default(),
        TRAIT,
        methods,
        span,
    ))
}

/// Read a direct upstream slot without taking ownership or materializing a diagnostic list.
fn upstream_method(
    plan: &Plan,
    model: &ModelDeclaration,
    diagnostic: &ErrorDiagnosticLayout,
    span: Span,
) -> Result<Box<ast::AssocItem>, PlanError> {
    let mut arms = ThinVec::new();
    for (index, slot) in diagnostic.upstream_fields.iter().enumerate() {
        let field = usize::try_from(*slot)
            .ok()
            .and_then(|slot| model.fields.get(slot))
            .ok_or_else(|| invalid(model, "upstream slot outside the case"))?;
        let field_read = expression(ast::ExprKind::Field(self_value(span), ident(&field.name, span)), span);
        let borrowed = expression(
            ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, field_read),
            span,
        );
        let optional = matches!(&field.ty, PlanType::Enum(index, _) if usize::try_from(*index).ok()
            .and_then(|index| plan.enums.get(index)).is_some_and(|layout| layout.carrier == Carrier::Option));
        let node = if optional {
            call(&["incan_native_runtime", "optional_node"], borrowed, span)
        } else {
            let mut constructor = NODE.to_vec();
            constructor.push("from_error");
            let node = call(&constructor, borrowed, span);
            call(&["core", "option", "Option", RUST_OPTION_SOME_SYMBOL], node, span)
        };
        arms.push(arm(ast::PatKind::Expr(integer(index, span)), node, span));
    }
    let absent = expression(
        ast::ExprKind::Path(
            None,
            global_path(&["core", "option", "Option", RUST_OPTION_NONE_SYMBOL], span),
        ),
        span,
    );
    arms.push(arm(ast::PatKind::Wild, absent, span));
    let body = expression(
        ast::ExprKind::Match(local("index", span), arms, ast::MatchKind::Prefix),
        span,
    );
    let mut output = global_path(&["core", "option", "Option"], span);
    crate::shared_callables::type_arguments(&mut output, thin_vec![path_ty(global_path(NODE, span), span)], span);
    Ok(crate::fallible_bridges::method(
        "diagnostic_upstream",
        false,
        ThinVec::new(),
        thin_vec![(
            "index",
            path_ty(global_path(&["core", "primitive", "usize"], span), span)
        )],
        path_ty(output, span),
        body,
        span,
    ))
}

/// Construct an absolute runtime call without resolving it through source names.
fn call(path: &[&str], value: Box<ast::Expr>, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Call(
            expression(ast::ExprKind::Path(None, global_path(path, span)), span),
            thin_vec![value],
        ),
        span,
    )
}

/// Construct a native integer literal for a checked slot.
fn integer(value: usize, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Integer,
            Symbol::intern(&value.to_string()),
            None,
        )),
        span,
    )
}

/// Match a slot without binding or moving its payload.
fn arm(pattern: ast::PatKind, body: Box<ast::Expr>, span: Span) -> ast::Arm {
    ast::Arm {
        attrs: ThinVec::new(),
        pat: Box::new(ast::Pat {
            id: ast::DUMMY_NODE_ID,
            kind: pattern,
            span,
            tokens: None,
        }),
        guard: None,
        body: Some(body),
        span,
        id: ast::DUMMY_NODE_ID,
        is_placeholder: false,
    }
}

/// Refuse an inconsistent native diagnostic witness before emitting its trait implementation.
fn invalid(model: &ModelDeclaration, reason: &str) -> PlanError {
    PlanError::Invalid {
        function: model.name.clone(),
        reason: format!("invalid error diagnostic {reason}"),
    }
}
