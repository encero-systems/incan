//! Borrow diagnostic relationships from the case layout admitted by Body IR and native planning.

use crate::ast_build::{
    RUST_OPTION_NONE_SYMBOL, RUST_OPTION_SOME_SYMBOL, binding, expression, global_path, ident, local, path_ty,
    self_value,
};
use crate::collecting_json::JsonErrorBridge;
use crate::error::PlanError;
use crate::plan::{Carrier, EnumDeclaration, ModelDeclaration, Plan, PlanType};
use incan_mir_plan_native::ErrorDiagnosticLayout;
use incan_semantics_core::body_ir::ERROR_CASE_STORAGE_PREFIX;
use rustc_ast as ast;
use rustc_span::{Ident, Span, Symbol, kw};
use thin_vec::{ThinVec, thin_vec};

const TRAIT: &[&str] = &["incan_native_runtime", "DiagnosticError"];
const NODE: &[&str] = &["incan_native_runtime", "DiagnosticNode"];

/// Implement diagnostic readers on checked cases. A specialized aggregate lends private storage from its layout owner.
pub(crate) fn items(
    plan: &Plan,
    json_error: Option<&JsonErrorBridge<'_>>,
    declarations: &mut ThinVec<Box<ast::Item>>,
    span: Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut items = Vec::new();
    for (owner, model) in plan.models.iter().enumerate() {
        let Some(diagnostic) = &model.error_diagnostic else {
            continue;
        };
        let registration = json_error
            .filter(|json_error| json_error.aggregate == owner)
            .map(|entry| entry.aggregate_field);
        let inside_layout = registration.is_some() && crate::declarations::specialized_model(model);
        let name = if inside_layout { &model.source_name } else { &model.name };
        let item = implementation(plan, owner, model, diagnostic, registration, name, span)?;
        if inside_layout {
            attach_to_layout(declarations, model, item)?;
        } else {
            items.push(item);
        }
    }
    items.extend(
        plan.enums
            .iter()
            .filter(|layout| owned_error_union(plan, layout))
            .map(|layout| union_implementation(layout, span)),
    );
    Ok(items)
}

/// Give the aggregate reader the same Rust visibility as the physical case without widening its field.
fn attach_to_layout(
    declarations: &mut ThinVec<Box<ast::Item>>,
    model: &ModelDeclaration,
    implementation: Box<ast::Item>,
) -> Result<(), PlanError> {
    let name = crate::declarations::model_module_name(model);
    let items = declarations
        .iter_mut()
        .find_map(|declaration| match &mut declaration.kind {
            ast::ItemKind::Mod(_, ident, ast::ModKind::Loaded(items, ..)) if ident.name.as_str() == name => Some(items),
            _ => None,
        });
    items
        .ok_or_else(|| invalid(model, "missing private registration layout"))?
        .push(implementation);
    Ok(())
}

/// Emit forwarding only on the owned closed layout whose active alternatives all lend original cases.
fn owned_error_union(plan: &Plan, layout: &EnumDeclaration) -> bool {
    layout.carrier == Carrier::Declared
        && layout.view_lifetime_count == 0
        && layout.semantic_key.is_some()
        && layout.library_item.is_empty()
        && !layout.variants.is_empty()
        && layout.variants.iter().all(|variant| {
            let [PlanType::Model(owner, _)] = variant.fields.as_slice() else {
                return false;
            };
            usize::try_from(*owner)
                .ok()
                .and_then(|owner| plan.models.get(owner))
                .is_some_and(|model| {
                    model.error_diagnostic.is_some()
                        || !model.library_item.is_empty() && model.source_name.starts_with(ERROR_CASE_STORAGE_PREFIX)
                })
        })
}

/// Connect one checked message frame and optional borrowed causes to their common runtime trait.
fn implementation(
    plan: &Plan,
    owner: usize,
    model: &ModelDeclaration,
    diagnostic: &ErrorDiagnosticLayout,
    registration: Option<&str>,
    name: &str,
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
    let mut message = ast::Path::from_ident(Ident::new(kw::Crate, span));
    message
        .segments
        .push(ast::PathSegment::from_ident(ident(&frame.name, span)));
    let message = expression(ast::ExprKind::Path(None, message), span);
    let body = expression(ast::ExprKind::Call(message, thin_vec![self_value(span)]), span);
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
    if let Some(field) = registration {
        methods.push(registered_members(field, span));
    }
    let self_ty = path_ty(ast::Path::from_ident(ident(name, span)), span);
    Ok(crate::generic_layouts::trait_implementation(
        self_ty,
        ast::Generics::default(),
        TRAIT,
        methods,
        span,
    ))
}

/// A checked union forwards diagnostic reads to its borrowed active payload, preserving that case's relationships.
fn union_implementation(layout: &EnumDeclaration, span: Span) -> Box<ast::Item> {
    let node = call(
        &["incan_native_runtime", "DiagnosticNode", "from_error"],
        self_value(span),
        span,
    );
    let message = crate::generic_layouts::method_call(node, "message", ThinVec::new(), span);
    let mut arms = ThinVec::new();
    for variant in &layout.variants {
        let mut path = ast::Path::from_ident(Ident::new(kw::SelfUpper, span));
        path.segments
            .push(ast::PathSegment::from_ident(ident(&variant.name, span)));
        let node = call(
            &["incan_native_runtime", "DiagnosticNode", "from_error"],
            local("case", span),
            span,
        );
        arms.push(arm(
            ast::PatKind::TupleStruct(None, path, thin_vec![*binding("case", span)]),
            call(&["core", "option", "Option", RUST_OPTION_SOME_SYMBOL], node, span),
            span,
        ));
    }
    let node = expression(
        ast::ExprKind::Match(self_value(span), arms, ast::MatchKind::Prefix),
        span,
    );
    let methods = thin_vec![
        crate::fallible_bridges::method(
            "diagnostic_message",
            false,
            ThinVec::new(),
            ThinVec::new(),
            crate::declarations::ty(&PlanType::String, span),
            message,
            span,
        ),
        crate::fallible_bridges::method(
            "active_diagnostic_case",
            false,
            ThinVec::new(),
            ThinVec::new(),
            optional_node_type(span),
            node,
            span,
        ),
    ];
    let owner = path_ty(ast::Path::from_ident(ident(&layout.name, span)), span);
    crate::generic_layouts::trait_implementation(owner, ast::Generics::default(), TRAIT, methods, span)
}

/// Lend each registered member through the verified standard aggregate storage selected by the driver.
fn registered_members(field: &str, span: Span) -> Box<ast::AssocItem> {
    let owner = expression(ast::ExprKind::Field(self_value(span), ident(field, span)), span);
    let owner = expression(
        ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, owner),
        span,
    );
    let callee = global_path(&["incan_native_runtime", "registered_diagnostic_member"], span);
    let body = expression(
        ast::ExprKind::Call(
            expression(ast::ExprKind::Path(None, callee), span),
            thin_vec![owner, local("index", span)],
        ),
        span,
    );
    crate::fallible_bridges::method(
        "diagnostic_member",
        false,
        ThinVec::new(),
        thin_vec![(
            "index",
            path_ty(global_path(&["core", "primitive", "usize"], span), span)
        )],
        optional_node_type(span),
        body,
        span,
    )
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
    Ok(crate::fallible_bridges::method(
        "diagnostic_upstream",
        false,
        ThinVec::new(),
        thin_vec![(
            "index",
            path_ty(global_path(&["core", "primitive", "usize"], span), span)
        )],
        optional_node_type(span),
        body,
        span,
    ))
}

/// The runtime borrows a node from the receiver even when an indexed relationship is absent.
fn optional_node_type(span: Span) -> Box<ast::Ty> {
    let mut output = global_path(&["core", "option", "Option"], span);
    crate::shared_callables::type_arguments(&mut output, thin_vec![path_ty(global_path(NODE, span), span)], span);
    path_ty(output, span)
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
