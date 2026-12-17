//! Rust AST adapters for a checked source trait's owned box and dynamic method slots.

use incan_mir_plan_native::{
    GenericLayoutType, OpenTrait, OpenTraitImplementation, OpenTraitMethod, PlanType, stored_trait_symbols,
};
use rustc_ast as ast;
use rustc_span::Span;
use thin_vec::{ThinVec, thin_vec};

use crate::ast_build::{block, expression, expression_statement, global_path, ident, local, path_ty, trait_bound};
use crate::declarations::item;
use crate::error::PlanError;
use crate::generic_layouts::{applied_path, layout_type};
use crate::open_traits::{parameter, type_parameters};

/// Emit one erased box alias, one converter per admitted adoption, and one dispatcher per checked slot.
pub(crate) fn items(definition: &OpenTrait, storage: &str, span: Span) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut items = vec![storage_alias(definition, storage, span)];
    for adoption in &definition.implementations {
        items.push(constructor(definition, adoption, storage, span)?);
    }
    for method in &definition.methods {
        items.push(dispatcher(definition, method, storage, span)?);
    }
    Ok(items)
}

/// Bind the canonical trait's parameters in the trait object and its owned storage alias.
fn storage_alias(definition: &OpenTrait, storage: &str, span: Span) -> Box<ast::Item> {
    let parameters = definition.parameters.iter().map(|name| named_type(name, span));
    let trait_path = applied_path(&format!("crate::{}", definition.name), parameters, span);
    let object = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::TraitObject(vec![trait_bound(trait_path, span)], ast::TraitObjectSyntax::Dyn),
        span,
        tokens: None,
    });
    let mut box_path = global_path(&["std", "boxed", "Box"], span);
    crate::shared_callables::type_arguments(&mut box_path, thin_vec![object], span);
    item(
        ast::ItemKind::TyAlias(Box::new(ast::TyAlias {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(storage, span),
            generics: ast::Generics {
                params: type_parameters(&definition.parameters, span),
                span,
                ..Default::default()
            },
            after_where_clause: ast::WhereClause::default(),
            bounds: Vec::new(),
            ty: Some(path_ty(box_path, span)),
        })),
        span,
    )
}

/// Give Rust the exact concrete adopter and target so it can prove the box's unsizing and retain its drop glue.
fn constructor(
    definition: &OpenTrait,
    adoption: &OpenTraitImplementation,
    storage: &str,
    span: Span,
) -> Result<Box<ast::Item>, PlanError> {
    let name = stored_trait_symbols::constructor_name(&definition.name, &adoption.owner).ok_or_else(|| {
        PlanError::Invalid {
            function: definition.name.clone(),
            reason: "stored trait adopter has no named layout".into(),
        }
    })?;
    let arguments = adoption.arguments.iter().map(|ty| layout_type(ty, span));
    let output = path_ty(applied_path(&format!("crate::{storage}"), arguments, span), span);
    let boxed = expression(
        ast::ExprKind::Path(None, global_path(&["std", "boxed", "Box", "new"], span)),
        span,
    );
    let body = expression(ast::ExprKind::Call(boxed, thin_vec![local("adopter", span)]), span);
    Ok(function(
        &name,
        &[],
        thin_vec![parameter("adopter", layout_type(&adoption.owner, span), span)],
        output,
        body,
        span,
    ))
}

/// Dispatch only through the named slot on a borrowed box, retaining the slot's shared or exclusive receiver.
fn dispatcher(
    definition: &OpenTrait,
    method: &OpenTraitMethod,
    storage: &str,
    span: Span,
) -> Result<Box<ast::Item>, PlanError> {
    let mutable = method.receiver.ok_or_else(|| PlanError::Invalid {
        function: method.name.clone(),
        reason: "stored trait dispatch requires an instance receiver".into(),
    })?;
    let arguments = definition.parameters.iter().map(|name| named_type(name, span));
    let storage = path_ty(applied_path(&format!("crate::{storage}"), arguments, span), span);
    let receiver = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Ref(
            None,
            ast::MutTy {
                ty: storage,
                mutbl: if mutable {
                    ast::Mutability::Mut
                } else {
                    ast::Mutability::Not
                },
            },
        ),
        span,
        tokens: None,
    });
    let mut inputs = thin_vec![parameter("owner", receiver, span)];
    let mut operands = ThinVec::new();
    for (index, ty) in method.inputs.iter().enumerate() {
        let name = format!("arg{index}");
        inputs.push(parameter(&name, layout_type(ty, span), span));
        operands.push(local(&name, span));
    }
    let body = expression(
        ast::ExprKind::MethodCall(Box::new(ast::MethodCall {
            seg: ast::PathSegment::from_ident(ident(&method.name, span)),
            receiver: local("owner", span),
            args: operands,
            span,
        })),
        span,
    );
    Ok(function(
        &stored_trait_symbols::dispatch_name(&definition.name, &method.name),
        &definition.parameters,
        inputs,
        slot_result(&method.output, span).unwrap_or_else(|| layout_type(&method.output, span)),
        body,
        span,
    ))
}

/// Declare one generated ABI function whose body Rust checks as an ordinary typed call.
fn function(
    name: &str,
    parameters: &[String],
    inputs: ThinVec<ast::Param>,
    output: Box<ast::Ty>,
    body: Box<ast::Expr>,
    span: Span,
) -> Box<ast::Item> {
    item(
        ast::ItemKind::Fn(Box::new(ast::Fn {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(name, span),
            generics: ast::Generics {
                params: type_parameters(parameters, span),
                span,
                ..Default::default()
            },
            sig: ast::FnSig {
                header: ast::FnHeader::default(),
                decl: Box::new(ast::FnDecl {
                    inputs,
                    output: ast::FnRetTy::Ty(output),
                }),
                span,
            },
            contract: None,
            define_opaque: None,
            body: Some(block(thin_vec![expression_statement(body, span)], span)),
            eii_impls: ThinVec::new(),
        })),
        span,
    )
}

/// Reference a type parameter already present in the enclosing ABI declaration.
fn named_type(name: &str, span: Span) -> Box<ast::Ty> {
    path_ty(ast::Path::from_ident(ident(name, span)), span)
}

/// Give an async slot's future the lifetime of the receiver borrow used for its invocation.
pub(crate) fn slot_result(ty: &GenericLayoutType, span: Span) -> Option<Box<ast::Ty>> {
    let output = future_output(ty)?;
    let name = format!("{}_borrowed", crate::futures::alias_name(output));
    let mut path = ast::Path::from_ident(ident(&name, span));
    path.segments[0].args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
        span,
        args: thin_vec![ast::AngleBracketedArg::Arg(ast::GenericArg::Lifetime(ast::Lifetime {
            id: ast::DUMMY_NODE_ID,
            ident: ident("'_", span),
        }))],
    })));
    Some(path_ty(path, span))
}

/// Identify a dynamic slot that returns the native pinned Send future.
pub(crate) fn future_output(ty: &GenericLayoutType) -> Option<&PlanType> {
    let GenericLayoutType::Concrete(PlanType::Future(outputs)) = ty else {
        return None;
    };
    let [output] = outputs.as_slice() else {
        return None;
    };
    Some(output)
}
