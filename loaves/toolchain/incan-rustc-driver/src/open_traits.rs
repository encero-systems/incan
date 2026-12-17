//! Declare checked source traits in their defining native Loaf, using Rust for conformance and dispatch.

use std::collections::BTreeMap;

use incan_mir_plan_native::{
    Function, GenericLayoutType, OpenBound, OpenTrait, OpenTraitField, OpenTraitImplementation, OpenTraitMethod, Plan,
};
use rustc_ast as ast;
use rustc_span::{Span, kw};
use thin_vec::ThinVec;

use crate::ast_build::{expression, ident, inherited, local, path_ty, self_value, trait_bound};
use crate::error::PlanError;
use crate::generic_layouts::{applied_path, layout_type};

/// Declare the selected traits and implementations once. Their bodies are the checked plan's existing functions.
pub(crate) fn items(plan: &Plan, span: Span) -> Result<Vec<Box<ast::Item>>, PlanError> {
    if plan.open_traits.is_empty() {
        return Ok(Vec::new());
    }
    let functions: BTreeMap<&str, &Function> = plan
        .functions
        .iter()
        .map(|frame| (frame.name.as_str(), &**frame))
        .collect();
    let mut items = Vec::new();
    for definition in &plan.open_traits {
        items.push(declaration(definition, &functions, span));
        if let Some(storage) = incan_mir_plan_native::stored_trait_symbols::storage_name(&definition.name) {
            items.extend(crate::stored_trait_items::items(definition, &storage, span)?);
        }
        for implementation in &definition.implementations {
            items.push(adoption(definition, implementation, span)?);
        }
    }
    Ok(items)
}

/// Make the trait visible to Rust metadata, including required slots and the checked default call targets.
fn declaration(definition: &OpenTrait, functions: &BTreeMap<&str, &Function>, span: Span) -> Box<ast::Item> {
    let parameters = type_parameters(&definition.parameters, span);
    let mut bounds = Vec::new();
    if incan_mir_plan_native::stored_trait_symbols::storage_name(&definition.name).is_none() {
        bounds.push(trait_bound(
            applied_path("core::marker::Sized", std::iter::empty(), span),
            span,
        ));
    } else if definition
        .methods
        .iter()
        .any(|method| crate::stored_trait_items::future_output(&method.output).is_some())
    {
        for marker in ["core::marker::Send", "core::marker::Sync"] {
            bounds.push(trait_bound(applied_path(marker, std::iter::empty(), span), span));
        }
    }
    bounds.extend(definition.supertraits.iter().map(|bound| bound_ast(bound, span)));
    let mut items: ThinVec<_> = definition
        .methods
        .iter()
        .map(|method| {
            let body = method.default_body.as_ref().map(|body| {
                let types = std::iter::once("Self").chain(definition.parameters.iter().map(String::as_str));
                let types = types.map(|name| path_ty(ast::Path::from_ident(ident(name, span)), span));
                forward(method, body, types, span)
            });
            let generics = method
                .default_body
                .as_deref()
                .and_then(|name| functions.get(name))
                .map_or_else(ast::Generics::default, |frame| default_bounds(definition, frame, span));
            member(method, body, generics, |ty| layout_type(ty, span), span)
        })
        .collect();
    for field in &definition.fields {
        for mutable in [false, true] {
            items.push(field_member(field, mutable, None, &[], &[], span));
        }
    }
    crate::declarations::item(
        ast::ItemKind::Trait(Box::new(ast::Trait {
            ident: ident(&definition.name, span),
            bounds,
            constness: ast::Const::No,
            generics: ast::Generics {
                params: parameters,
                span,
                ..Default::default()
            },
            items,
            is_auto: ast::IsAuto::No,
            safety: ast::Safety::Default,
            impl_restriction: ast::ImplRestriction {
                kind: ast::RestrictionKind::Unrestricted,
                span,
                tokens: None,
            },
        })),
        span,
    )
}

/// Declare Rust type parameters for the checked source trait binders.
pub(crate) fn type_parameters(names: &[String], span: Span) -> ThinVec<ast::GenericParam> {
    names
        .iter()
        .map(|name| ast::GenericParam {
            id: ast::DUMMY_NODE_ID,
            ident: ident(name, span),
            attrs: ThinVec::new(),
            bounds: Vec::new(),
            is_placeholder: false,
            kind: ast::GenericParamKind::Type { default: None },
            colon_span: None,
        })
        .collect()
}

/// Put inferred default-body predicates on the method that needs them, in its trait's binder scope.
fn default_bounds(definition: &OpenTrait, frame: &Function, span: Span) -> ast::Generics {
    let Some(receiver) = frame.open_parameters.first() else {
        return ast::Generics::default();
    };
    let names = std::slice::from_ref(&receiver.name);
    let replacement = [GenericLayoutType::Parameter("Self".into())];
    let mut predicates = ThinVec::new();
    for (position, parameter) in frame.open_parameters.iter().enumerate() {
        let bounds = parameter
            .bounds
            .iter()
            .filter(|bound| position != 0 || bound.path.strip_prefix("crate::") != Some(definition.name.as_str()))
            .map(|bound| {
                let arguments = bound
                    .arguments
                    .iter()
                    .map(|ty| substitute(ty, names, &replacement))
                    .collect();
                bound_ast(
                    &OpenBound {
                        path: bound.path.clone(),
                        arguments,
                    },
                    span,
                )
            })
            .collect::<Vec<_>>();
        if bounds.is_empty() {
            continue;
        }
        let name = if position == 0 { "Self" } else { parameter.name.as_str() };
        predicates.push(ast::WherePredicate {
            attrs: ThinVec::new(),
            kind: ast::WherePredicateKind::BoundPredicate(ast::WhereBoundPredicate {
                bound_generic_params: ThinVec::new(),
                bounded_ty: path_ty(ast::Path::from_ident(ident(name, span)), span),
                bounds,
            }),
            id: ast::DUMMY_NODE_ID,
            span,
            is_placeholder: false,
        });
    }
    ast::Generics {
        where_clause: ast::WhereClause {
            has_where_token: !predicates.is_empty(),
            predicates,
            span,
        },
        span,
        ..Default::default()
    }
}

/// Render a checked predicate from its exact trait and typed arguments.
pub(crate) fn bound_ast(bound: &OpenBound, span: Span) -> ast::GenericBound {
    let types = bound.arguments.iter().map(|ty| layout_type(ty, span));
    let path = if bound.path.starts_with("crate::") {
        applied_path(&bound.path, types, span)
    } else {
        let mut path = crate::ast_build::global_path(&bound.path.split("::").collect::<Vec<_>>(), span);
        if !bound.arguments.is_empty() {
            crate::shared_callables::type_arguments(&mut path, types.collect(), span);
        }
        path
    };
    trait_bound(path, span)
}

/// Let rustc verify that the checked implementation matches its trait's receiver and complete signature.
fn adoption(
    definition: &OpenTrait,
    implementation: &OpenTraitImplementation,
    span: Span,
) -> Result<Box<ast::Item>, PlanError> {
    let path = applied_path(
        &format!("crate::{}", definition.name),
        implementation.arguments.iter().map(|ty| layout_type(ty, span)),
        span,
    );
    let mut items = ThinVec::new();
    if definition.fields.len() != implementation.fields.len() {
        return Err(PlanError::Invalid {
            function: definition.name.clone(),
            reason: "trait implementation has incomplete checked field bindings".into(),
        });
    }
    for (field, stored) in definition.fields.iter().zip(&implementation.fields) {
        for mutable in [false, true] {
            items.push(field_member(
                field,
                mutable,
                Some(stored.as_str()),
                &definition.parameters,
                &implementation.arguments,
                span,
            ));
        }
    }
    for (name, body) in &implementation.methods {
        let checked = definition
            .methods
            .iter()
            .find(|method| method.name == *name)
            .ok_or_else(|| PlanError::Invalid {
                function: definition.name.clone(),
                reason: format!("unknown trait implementation slot `{name}`"),
            })?;
        let member_body = Some(forward(checked, body, std::iter::empty(), span));
        let layout = |layout: &GenericLayoutType| {
            let ty = substitute(layout, &definition.parameters, &implementation.arguments);
            layout_type(&ty, span)
        };
        items.push(member(checked, member_body, ast::Generics::default(), layout, span));
    }
    let mut item = crate::declarations::item(
        ast::ItemKind::Impl(ast::Impl {
            generics: ast::Generics::default(),
            constness: ast::Const::No,
            of_trait: Some(Box::new(ast::TraitImplHeader {
                defaultness: ast::Defaultness::Implicit,
                safety: ast::Safety::Default,
                polarity: ast::ImplPolarity::Positive,
                trait_ref: ast::TraitRef {
                    path,
                    ref_id: ast::DUMMY_NODE_ID,
                },
            })),
            self_ty: layout_type(&implementation.owner, span),
            items,
        }),
        span,
    );
    item.vis = inherited(span);
    Ok(item)
}

/// Lend the adopted field directly. The checked default's native MIR calls this same trait slot.
fn field_member(
    field: &OpenTraitField,
    mutable: bool,
    stored: Option<&str>,
    parameters: &[String],
    arguments: &[GenericLayoutType],
    span: Span,
) -> Box<ast::AssocItem> {
    let mode = if mutable {
        ast::Mutability::Mut
    } else {
        ast::Mutability::Not
    };
    let body = stored.map(|name| {
        let read = expression(ast::ExprKind::Field(self_value(span), ident(name, span)), span);
        let borrow = expression(ast::ExprKind::AddrOf(ast::BorrowKind::Ref, mode, read), span);
        crate::ast_build::block(
            thin_vec::thin_vec![crate::ast_build::expression_statement(borrow, span)],
            span,
        )
    });
    let method = OpenTraitMethod {
        name: OpenTraitField::accessor(&field.name, mutable),
        receiver: Some(mutable),
        inputs: Vec::new(),
        output: field.ty.clone(),
        default_body: None,
    };
    member(
        &method,
        body,
        ast::Generics::default(),
        |ty| {
            Box::new(ast::Ty {
                id: ast::DUMMY_NODE_ID,
                kind: ast::TyKind::Ref(
                    None,
                    ast::MutTy {
                        ty: layout_type(&substitute(ty, parameters, arguments), span),
                        mutbl: mode,
                    },
                ),
                span,
                tokens: None,
            })
        },
        span,
    )
}

/// Materialize the declaration's signature with Rust's receiver syntax and no source-body translation.
fn member(
    method: &OpenTraitMethod,
    body: Option<Box<ast::Block>>,
    generics: ast::Generics,
    layout: impl Fn(&GenericLayoutType) -> Box<ast::Ty>,
    span: Span,
) -> Box<ast::AssocItem> {
    let mut inputs = ThinVec::new();
    if let Some(mutable) = method.receiver {
        let owner = path_ty(ast::Path::from_ident(ident("Self", span)), span);
        let receiver = Box::new(ast::Ty {
            id: ast::DUMMY_NODE_ID,
            kind: ast::TyKind::Ref(
                None,
                ast::MutTy {
                    ty: owner,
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
        inputs.push(parameter(kw::SelfLower.as_str(), receiver, span));
    }
    for (index, ty) in method.inputs.iter().enumerate() {
        inputs.push(parameter(&format!("arg{index}"), layout(ty), span));
    }
    Box::new(ast::AssocItem {
        attrs: ThinVec::new(),
        id: ast::DUMMY_NODE_ID,
        span,
        vis: inherited(span),
        kind: ast::AssocItemKind::Fn(Box::new(ast::Fn {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(&method.name, span),
            generics,
            sig: ast::FnSig {
                header: ast::FnHeader::default(),
                decl: Box::new(ast::FnDecl {
                    inputs,
                    output: ast::FnRetTy::Ty(
                        crate::stored_trait_items::slot_result(&method.output, span)
                            .unwrap_or_else(|| layout(&method.output)),
                    ),
                }),
                span,
            },
            contract: None,
            define_opaque: None,
            body,
            eii_impls: ThinVec::new(),
        })),
        tokens: None,
    })
}

/// Bind one native parameter in a source-trait shim. The checked body defines the behavior.
pub(crate) fn parameter(name: &str, ty: Box<ast::Ty>, span: Span) -> ast::Param {
    ast::Param {
        attrs: ThinVec::new(),
        ty,
        pat: Box::new(ast::Pat {
            id: ast::DUMMY_NODE_ID,
            kind: ast::PatKind::Ident(ast::BindingMode::NONE, ident(name, span), None),
            span,
            tokens: None,
        }),
        id: ast::DUMMY_NODE_ID,
        span,
        is_placeholder: false,
    }
}

/// Supply Rust a checked forwarding call. The actual trait behavior remains in the defining native frame.
fn forward(
    method: &OpenTraitMethod,
    target: &str,
    types: impl Iterator<Item = Box<ast::Ty>>,
    span: Span,
) -> Box<ast::Block> {
    let mut arguments = ThinVec::new();
    if method.receiver.is_some() {
        arguments.push(self_value(span));
    }
    for index in 0..method.inputs.len() {
        arguments.push(local(&format!("arg{index}"), span));
    }
    let local;
    let target = if target.contains("::") {
        target
    } else {
        local = format!("crate::{target}");
        local.as_str()
    };
    let path = applied_path(target, types, span);
    let call = expression(
        ast::ExprKind::Call(expression(ast::ExprKind::Path(None, path), span), arguments),
        span,
    );
    Box::new(ast::Block {
        stmts: thin_vec::thin_vec![ast::Stmt {
            id: ast::DUMMY_NODE_ID,
            span,
            kind: ast::StmtKind::Expr(call)
        }],
        id: ast::DUMMY_NODE_ID,
        rules: ast::BlockCheckMode::Default,
        span,
        tokens: None,
    })
}

/// Apply the checked trait arguments without changing the implementation's own Self type.
fn substitute(ty: &GenericLayoutType, names: &[String], arguments: &[GenericLayoutType]) -> GenericLayoutType {
    let many = |types: &[GenericLayoutType]| types.iter().map(|ty| substitute(ty, names, arguments)).collect();
    match ty {
        GenericLayoutType::Parameter(name) => names
            .iter()
            .position(|binder| binder == name)
            .and_then(|slot| arguments.get(slot))
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        GenericLayoutType::Applied(path, types) => GenericLayoutType::Applied(path.clone(), many(types)),
        GenericLayoutType::Tuple(types) => GenericLayoutType::Tuple(many(types)),
        GenericLayoutType::FunctionPointer(types) => GenericLayoutType::FunctionPointer(many(types)),
        GenericLayoutType::SharedReference(inner) => {
            GenericLayoutType::SharedReference(Box::new(substitute(inner, names, arguments)))
        }
        GenericLayoutType::CallableView(types, mutable) => GenericLayoutType::CallableView(many(types), *mutable),
        GenericLayoutType::Concrete(_) => ty.clone(),
    }
}
