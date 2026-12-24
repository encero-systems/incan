//! Inject an inherent Rust declaration whose executable body comes from the same native plan as free functions.

use incan_mir_plan_native::OpenForwarder;
use rustc_ast as ast;
use rustc_span::{Span, kw};
use thin_vec::{ThinVec, thin_vec};

use crate::ast_build::{block, expression, expression_statement, ident, inherited, path_ty};
use crate::error::PlanError;
use crate::native_declarations::CallableDeclaration;

/// Attach the planned method to the declaring library's actual generic nominal, preserving static method slots. A body
/// that borrows an input its Rust callers give away gets a public method beside it that takes the input by value.
pub(crate) fn declaration(
    mut item: Box<ast::Item>,
    function: &CallableDeclaration<'_>,
    span: Span,
) -> Result<Box<ast::Item>, PlanError> {
    let invalid = |reason: &str| PlanError::Invalid {
        function: function.name.to_owned(),
        reason: reason.to_owned(),
    };
    let owner = function
        .open_owner
        .ok_or_else(|| invalid("open method has no native nominal"))?;
    let ast::ItemKind::Fn(mut native) = item.kind else {
        return Err(invalid("open method has no native function signature"));
    };
    let own_binders = native
        .generics
        .params
        .len()
        .checked_sub(function.open_parameters.len())
        .ok_or_else(|| invalid("open method lost checked type binders"))?;
    let owner_binders = own_binders + owner.binders;
    if owner_binders > native.generics.params.len() {
        return Err(invalid("open method has too many owner binders"));
    }
    let parameters = native.generics.params.drain(own_binders..owner_binders).collect();
    let path = format!("crate::{}", owner.item);
    let arguments = function.open_parameters[..owner.binders]
        .iter()
        .map(|parameter| path_ty(ast::Path::from_ident(ident(&parameter.name, span)), span));
    let self_ty = path_ty(crate::generic_layouts::applied_path(&path, arguments, span), span);
    native.ident = ident(&owner.method, span);
    if owner.receiver {
        let Some(parameter) = native.sig.decl.inputs.first_mut() else {
            return Err(invalid("open method lost its checked receiver"));
        };
        let ast::PatKind::Ident(_, ref mut receiver, _) = parameter.pat.kind else {
            return Err(invalid("open method has an invalid receiver binding"));
        };
        receiver.name = kw::SelfLower;
    }
    let mut items = ThinVec::new();
    if let Some(forwarder) = &owner.forwarder {
        // The defaults are documented on the method that Rust callers see.
        let docs = item.attrs.split_off(item.attrs.len() - owner.default_docs.len());
        let public = forwarding(&native, forwarder, span)
            .ok_or_else(|| invalid("open method forwards an input that its body does not borrow"))?;
        items.push(method(public, docs, item.vis.clone(), span));
    }
    let visibility = if owner.public { item.vis } else { inherited(span) };
    items.push(method(native, item.attrs, visibility, span));
    let mut implementation = crate::declarations::item(
        ast::ItemKind::Impl(ast::Impl {
            generics: ast::Generics {
                params: parameters,
                span,
                ..Default::default()
            },
            constness: ast::Const::No,
            of_trait: None,
            self_ty,
            items,
        }),
        span,
    );
    implementation.vis = inherited(span);
    Ok(implementation)
}

/// One method of an inherent implementation.
fn method(native: Box<ast::Fn>, attrs: ast::AttrVec, vis: ast::Visibility, span: Span) -> Box<ast::AssocItem> {
    Box::new(ast::AssocItem {
        attrs,
        id: ast::DUMMY_NODE_ID,
        span,
        vis,
        kind: ast::AssocItemKind::Fn(native),
        tokens: None,
    })
}

/// The method that takes each input of `forwarder.owned` by value, lends it to `body` and passes the others on. Returns
/// nothing when the body does not take such an input by reference.
fn forwarding(body: &ast::Fn, forwarder: &OpenForwarder, span: Span) -> Option<Box<ast::Fn>> {
    let mut method = body.clone();
    method.ident = ident(&forwarder.method, span);
    for &position in &forwarder.owned {
        let input = method.sig.decl.inputs.get_mut(position)?;
        let ast::TyKind::Ref(_, referent) = &input.ty.kind else {
            return None;
        };
        input.ty = referent.ty.clone();
    }
    let arguments = method
        .sig
        .decl
        .inputs
        .iter()
        .enumerate()
        .map(|(position, input)| {
            let ast::PatKind::Ident(_, name, _) = input.pat.kind else {
                return None;
            };
            let value = expression(ast::ExprKind::Path(None, ast::Path::from_ident(name)), span);
            Some(if forwarder.owned.contains(&position) {
                expression(
                    ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, value),
                    span,
                )
            } else {
                value
            })
        })
        .collect::<Option<ThinVec<_>>>()?;
    let mut target = ast::Path::from_ident(ident("Self", span));
    target.segments.push(ast::PathSegment::from_ident(body.ident));
    let call = expression(
        ast::ExprKind::Call(expression(ast::ExprKind::Path(None, target), span), arguments),
        span,
    );
    method.body = Some(block(thin_vec![expression_statement(call, span)], span));
    Some(Box::new(method))
}
