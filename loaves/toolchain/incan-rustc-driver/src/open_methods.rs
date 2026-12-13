//! Inject an inherent Rust declaration whose executable body comes from the same native plan as free functions.

use rustc_ast as ast;
use rustc_span::{Span, kw};
use thin_vec::thin_vec;

use crate::ast_build::{ident, inherited, path_ty};
use crate::error::PlanError;
use crate::native_declarations::CallableDeclaration;

/// Attach the planned method to the declaring library's actual generic nominal, preserving static method slots.
pub(crate) fn declaration(
    item: Box<ast::Item>,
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
    let method = Box::new(ast::AssocItem {
        attrs: item.attrs,
        id: ast::DUMMY_NODE_ID,
        span,
        vis: if owner.public { item.vis } else { inherited(span) },
        kind: ast::AssocItemKind::Fn(native),
        tokens: None,
    });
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
            items: thin_vec![method],
        }),
        span,
    );
    implementation.vis = inherited(span);
    Ok(implementation)
}
