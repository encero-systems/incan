//! Rust invocation traits for compiler-owned bridges at the standard callable ABI.

use crate::ast_build::{binding, block, expression, expression_statement, global_path, ident, inherited, local};
use crate::declarations;
use crate::native_declarations::DeclarationInputs;
use crate::plan::PlanType;
use rustc_ast as ast;
use rustc_span::{Ident, Span, Symbol, kw, respan};
use thin_vec::{ThinVec, thin_vec};

/// Rust features needed by the generated `extern "rust-call"` implementations.
pub const FEATURES: &[&str] = &["fn_traits", "unboxed_closures"];

/// Determine whether the checked plan asks for a native callable bridge.
pub fn needed(plan: &DeclarationInputs<'_>) -> bool {
    plan.models.iter().any(|model| !model.callable_method.is_empty())
        || plan
            .functions()
            .any(|function| matches!(function.return_type, PlanType::SharedCallable(_)))
}

/// Build a read-only native callable bound, using Rust's unbounded input tuple ABI.
pub fn read_only_bound(inputs: Vec<Box<ast::Ty>>, output: Box<ast::Ty>, span: Span) -> ast::GenericBound {
    let mut path = global_path(&["core", "ops", "Fn"], span);
    if let Some(segment) = path.segments.last_mut() {
        segment.args = Some(Box::new(ast::GenericArgs::Parenthesized(ast::ParenthesizedArgs {
            span,
            inputs: inputs.into_iter().collect(),
            inputs_span: span,
            output: ast::FnRetTy::Ty(output),
        })));
    }
    crate::ast_build::trait_bound(path, span)
}

/// How the native shim passes its receiver to its checked implementation.
#[derive(Clone, Copy)]
pub enum Access {
    Read,
    Mutate,
    Consume,
    ConsumeMut,
}

impl Access {
    /// Identify the host trait, slot, and exact Rust receiver accepted by this invocation mode.
    fn declaration(self) -> (&'static str, &'static str, ast::SelfKind) {
        match self {
            Self::Read => ("Fn", "call", ast::SelfKind::Region(None, ast::Mutability::Not)),
            Self::Mutate => ("FnMut", "call_mut", ast::SelfKind::Region(None, ast::Mutability::Mut)),
            Self::Consume => ("FnOnce", "call_once", ast::SelfKind::Value(ast::Mutability::Not)),
            Self::ConsumeMut => ("FnOnce", "call_once", ast::SelfKind::Value(ast::Mutability::Mut)),
        }
    }
}

/// Implement one native invocation mode for a receiver whose checked signature is already known.
pub fn implementation(
    receiver: Box<ast::Ty>,
    inputs: &[PlanType],
    output: &PlanType,
    access: Access,
    invoke: impl FnOnce(ThinVec<Box<ast::Expr>>) -> Box<ast::Expr>,
    span: Span,
) -> Box<ast::Item> {
    let (trait_name, method_name, self_kind) = access.declaration();
    let tuple = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Tup(inputs.iter().map(|input| declarations::ty(input, span)).collect()),
        span,
        tokens: None,
    });
    let mut path = global_path(&["core", "ops", trait_name], span);
    crate::shared_callables::type_arguments(&mut path, thin_vec![tuple.clone()], span);

    let names = (0..inputs.len())
        .map(|index| format!("argument_{index}"))
        .collect::<Vec<_>>();
    let values = names.iter().map(|name| local(name, span)).collect();
    let bindings = names.iter().map(|name| *binding(name, span)).collect();
    let output = declarations::ty(output, span);
    let method = method(
        method_name,
        self_kind,
        tuple,
        bindings,
        output.clone(),
        invoke(values),
        span,
    );
    let mut methods = ThinVec::new();
    if matches!(access, Access::Consume | Access::ConsumeMut) {
        methods.push(output_type(output, span));
    }
    methods.push(method);

    let mut item = declarations::item(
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
            self_ty: receiver,
            items: methods,
        }),
        span,
    );
    item.vis = inherited(span);
    item
}

/// Declare the result associated with the consuming invocation, which the other modes inherit.
fn output_type(ty: Box<ast::Ty>, span: Span) -> Box<ast::AssocItem> {
    Box::new(ast::AssocItem {
        attrs: ThinVec::new(),
        id: ast::DUMMY_NODE_ID,
        span,
        vis: inherited(span),
        tokens: None,
        kind: ast::AssocItemKind::Type(Box::new(ast::TyAlias {
            defaultness: ast::Defaultness::Implicit,
            ident: ident("Output", span),
            generics: ast::Generics::default(),
            after_where_clause: ast::WhereClause::default(),
            bounds: Vec::new(),
            ty: Some(ty),
        })),
    })
}

/// Bind the tuple structurally so invocation never requires Clone, Debug, or another tuple trait.
fn method(
    name: &str,
    receiver: ast::SelfKind,
    tuple: Box<ast::Ty>,
    bindings: ThinVec<ast::Pat>,
    output: Box<ast::Ty>,
    body: Box<ast::Expr>,
    span: Span,
) -> Box<ast::AssocItem> {
    let tuple_param = ast::Param {
        attrs: ThinVec::new(),
        ty: tuple,
        pat: Box::new(ast::Pat {
            id: ast::DUMMY_NODE_ID,
            kind: ast::PatKind::Tuple(bindings),
            span,
            tokens: None,
        }),
        id: ast::DUMMY_NODE_ID,
        span,
        is_placeholder: false,
    };
    let receiver = ast::Param::from_self(ThinVec::new(), respan(span, receiver), Ident::new(kw::SelfLower, span));
    let abi = Symbol::intern("rust-call");
    Box::new(ast::AssocItem {
        attrs: ThinVec::new(),
        id: ast::DUMMY_NODE_ID,
        span,
        vis: inherited(span),
        tokens: None,
        kind: ast::AssocItemKind::Fn(Box::new(ast::Fn {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(name, span),
            generics: ast::Generics::default(),
            sig: ast::FnSig {
                header: ast::FnHeader {
                    ext: ast::Extern::Explicit(
                        ast::StrLit {
                            symbol: abi,
                            suffix: None,
                            symbol_unescaped: abi,
                            style: ast::StrStyle::Cooked,
                            span,
                        },
                        span,
                    ),
                    ..ast::FnHeader::default()
                },
                decl: Box::new(ast::FnDecl {
                    inputs: thin_vec![receiver, tuple_param],
                    output: ast::FnRetTy::Ty(output),
                }),
                span,
            },
            contract: None,
            define_opaque: None,
            body: Some(block(thin_vec![expression_statement(body, span)], span)),
            eii_impls: ThinVec::new(),
        })),
    })
}

/// Borrow the consumed owner with the access used by its checked method.
pub fn borrow_receiver(receiver: Box<ast::Expr>, access: Access, span: Span) -> Box<ast::Expr> {
    if matches!(access, Access::Consume | Access::ConsumeMut) {
        let mutable = if matches!(access, Access::ConsumeMut) {
            ast::Mutability::Mut
        } else {
            ast::Mutability::Not
        };
        expression(ast::ExprKind::AddrOf(ast::BorrowKind::Ref, mutable, receiver), span)
    } else {
        receiver
    }
}
