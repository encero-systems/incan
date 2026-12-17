//! Reconstruct each checked enum payload from the same shape that Serde writes.

use super::{RUNTIME, bind, call, runtime_call, self_path, string_literal};
use crate::ast_build::{RUST_OPTION_SOME_SYMBOL, block, expression, expression_statement, global_path, ident, local};
use crate::generic_layouts::method_call;
use crate::plan::EnumDeclaration;
use incan_mir_plan_native::EnumVariant;
use rustc_ast as ast;
use rustc_span::Span;
use thin_vec::{ThinVec, thin_vec};

/// Select the input tag once, then reconstruct the original payload through the selected variant's field types.
pub(super) fn tagged_fields(value: &EnumDeclaration, span: Span) -> ThinVec<ast::Stmt> {
    let tagged = runtime_call(
        &["tagged_input"],
        thin_vec![local("input", span), local("path", span), local("failures", span)],
        span,
    );
    let entered = bind("tagged", expression(ast::ExprKind::Try(tagged), span), false, span);
    let tag = method_call(tuple_field("tagged", 0, span), "as_str", ThinVec::new(), span);
    let mut arms = value
        .variants
        .iter()
        .map(|variant| {
            let pattern = ast::PatKind::Expr(string_literal(&variant.name, span));
            match_arm(pattern, reconstruct(variant, span), span)
        })
        .collect::<ThinVec<_>>();
    let unknown = runtime_call(
        &["unknown_tag"],
        thin_vec![local("path", span), local("failures", span)],
        span,
    );
    arms.push(match_arm(ast::PatKind::Wild, unknown, span));
    let selected = expression(ast::ExprKind::Match(tag, arms, ast::MatchKind::Prefix), span);
    thin_vec![entered, expression_statement(selected, span)]
}

/// Move the selected payload into one defining alternative after its independent fields have been checked.
fn reconstruct(variant: &EnumVariant, span: Span) -> Box<ast::Expr> {
    let payload = thin_vec![
        tuple_field("tagged", 1, span),
        string_literal(&variant.name, span),
        local("path", span),
        local("failures", span)
    ];
    let mut constructor = self_path(span);
    constructor
        .segments
        .push(ast::PathSegment::from_ident(ident(&variant.name, span)));
    let (checked, fields) = match variant.fields.as_slice() {
        [] => (runtime_call(&["tagged_unit"], payload, span), ThinVec::new()),
        [field] => (
            payload_call(crate::declarations::ty(field, span), payload, span),
            thin_vec![local("checked", span)],
        ),
        fields => {
            let contents = fields
                .iter()
                .map(|field| crate::declarations::ty(field, span))
                .collect();
            let tuple = Box::new(ast::Ty {
                id: ast::DUMMY_NODE_ID,
                kind: ast::TyKind::Tup(contents),
                span,
                tokens: None,
            });
            let reads = (0..fields.len())
                .map(|index| tuple_field("checked", index, span))
                .collect();
            (payload_call(tuple, payload, span), reads)
        }
    };
    let selected = if fields.is_empty() {
        expression(ast::ExprKind::Path(None, constructor), span)
    } else {
        call(constructor, fields, None, span)
    };
    let result = call(
        global_path(&["core", "option", "Option", RUST_OPTION_SOME_SYMBOL], span),
        thin_vec![selected],
        None,
        span,
    );
    let checked = expression(ast::ExprKind::Try(checked), span);
    let statement = if variant.fields.is_empty() {
        ast::Stmt {
            id: ast::DUMMY_NODE_ID,
            kind: ast::StmtKind::Semi(checked),
            span,
        }
    } else {
        bind("checked", checked, false, span)
    };
    expression(
        ast::ExprKind::Block(
            block(thin_vec![statement, expression_statement(result, span)], span),
            None,
        ),
        span,
    )
}

/// Name the exact payload type supplied by the checked enum layout, including tuple arity.
fn payload_call(ty: Box<ast::Ty>, operands: ThinVec<Box<ast::Expr>>, span: Span) -> Box<ast::Expr> {
    let mut path = global_path(RUNTIME, span);
    path.segments
        .push(ast::PathSegment::from_ident(ident("tagged_payload", span)));
    crate::shared_callables::type_arguments(&mut path, thin_vec![ty], span);
    call(path, operands, None, span)
}

/// Read one exact positional field from a tuple returned by the input adapter.
fn tuple_field(owner: &str, position: usize, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Field(local(owner, span), ident(&position.to_string(), span)),
        span,
    )
}

/// Associate a checked tag test with its one native constructor.
fn match_arm(kind: ast::PatKind, body: Box<ast::Expr>, span: Span) -> ast::Arm {
    ast::Arm {
        attrs: ThinVec::new(),
        pat: Box::new(ast::Pat {
            id: ast::DUMMY_NODE_ID,
            kind,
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
