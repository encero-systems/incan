//! Generic ADT declarations from the native plan. The provider declares storage once; concrete plan layouts and
//! consumers alias its instantiations. A private zero-sized marker retains unused source type parameters.

use crate::ast_build::{
    RUST_CLONE_SYMBOL, RUST_FMT_DEBUG_SYMBOL, block, expression, expression_statement, global_path, ident, inherited,
    local, path_ty, self_value, trait_bound,
};
use crate::declarations;
use crate::plan::{GenericLayoutType, GenericModelDeclaration};
use incan_lang::lang::conventions::NEWTYPE_TUPLE_FIELD;
use incan_lang::lang::derives::{self, DeriveId};
use incan_mir_plan_native::GenericLayoutField;
use rustc_ast as ast;
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::{Ident, Span, Symbol, kw, respan};
use thin_vec::{ThinVec, thin_vec};

/// Name prefix of the private zero-sized marker field; the declaration and the layout reader must agree on it.
const MARKER_PREFIX: &str = "__incan_phantom";

/// Declare the generic ADT and its checked derived implementations, excluding its private marker from output.
/// Derive choices use the shared registry, while native trait bounds name their physical owners. The compiled ABI
/// exposes every retained layout; the checked manifest governs source visibility separately.
pub(crate) fn items(
    model: &GenericModelDeclaration,
    generator: &ast::attr::AttrIdGenerator,
    span: Span,
) -> Vec<Box<ast::Item>> {
    if let [field] = model.fields.as_slice()
        && field.name == NEWTYPE_TUPLE_FIELD
    {
        return tuple_items(model, field, generator, span);
    }
    let mut fields: ThinVec<_> = model
        .fields
        .iter()
        .map(|field| field_definition(&field.name, layout_type(&field.ty, span), field.public, span))
        .collect();
    let marker = marker_name(model);
    let parameters = model
        .parameters
        .iter()
        .map(|name| GenericLayoutType::Parameter(name.clone()))
        .collect();
    let marker_type = GenericLayoutType::Applied(
        "core::marker::PhantomData".into(),
        vec![GenericLayoutType::Tuple(parameters)],
    );
    let marker_ty = layout_type(&marker_type, span);
    let tokens = model
        .derives
        .iter()
        .any(|derive| matches!(derive.as_str(), "serde::Serialize" | "serde::Deserialize"))
        .then(|| generic_model_tokens(model, Some((&marker, &marker_ty)), span));
    fields.push(field_definition(&marker, marker_ty, false, span));
    let mut declaration = declarations::item(
        ast::ItemKind::Struct(
            ident(&model.name, span),
            parameters_of(model, None, span),
            ast::VariantData::Struct {
                fields,
                recovered: ast::Recovered::No,
            },
        ),
        span,
    );
    for derive in model.derives.iter().filter(|derive| {
        !matches!(
            derives::from_str(derive),
            Some(DeriveId::Debug | DeriveId::Clone | DeriveId::Display)
        )
    }) {
        declaration
            .attrs
            .push(declarations::derive_attribute(generator, derive, span));
    }
    declaration.tokens = tokens;
    let mut items = vec![declaration];
    if model
        .derives
        .iter()
        .any(|derive| derives::from_str(derive) == Some(DeriveId::Debug))
    {
        items.push(crate::model_debug::implementation(
            &model.source_name,
            model.fields.iter().map(|field| field.name.as_str()),
            applied_type(&model.name, &model.parameters, span),
            parameters_of(model, Some(&["core", "fmt", RUST_FMT_DEBUG_SYMBOL]), span),
            span,
        ));
    }
    if model
        .derives
        .iter()
        .any(|derive| derives::from_str(derive) == Some(DeriveId::Clone))
    {
        items.push(clone_impl(model, span));
    }
    if model
        .derives
        .iter()
        .any(|derive| derives::from_str(derive) == Some(DeriveId::Display))
    {
        items.push(crate::derived_display::implementation(
            applied_type(&model.name, &model.parameters, span),
            parameters_of(model, Some(&["core", "fmt", RUST_FMT_DEBUG_SYMBOL]), span),
            span,
        ));
    }
    items
}

/// Inject the checked one-field tuple under the exact item path the native plan and linked consumers resolve.
/// The tuple's Debug and serde keep the source name independently of that path.
fn tuple_items(
    model: &GenericModelDeclaration,
    field: &GenericLayoutField,
    generator: &ast::attr::AttrIdGenerator,
    span: Span,
) -> Vec<Box<ast::Item>> {
    let mut field = field_definition(&field.name, layout_type(&field.ty, span), field.public, span);
    field.ident = None;
    let mut declaration = declarations::item(
        ast::ItemKind::Struct(
            ident(&model.name, span),
            parameters_of(model, None, span),
            ast::VariantData::Tuple(thin_vec![field], ast::DUMMY_NODE_ID),
        ),
        span,
    );
    if model
        .derives
        .iter()
        .any(|derive| matches!(derive.as_str(), "serde::Serialize" | "serde::Deserialize"))
    {
        declaration.tokens = Some(generic_model_tokens(model, None, span));
    }
    let mut items = Vec::new();
    for derive in &model.derives {
        match derives::from_str(derive) {
            Some(DeriveId::Debug) => items.push(tuple_debug(model, span)),
            Some(DeriveId::Display) => items.push(crate::derived_display::implementation(
                applied_type(&model.name, &model.parameters, span),
                parameters_of(model, Some(&["core", "fmt", RUST_FMT_DEBUG_SYMBOL]), span),
                span,
            )),
            _ => declaration
                .attrs
                .push(declarations::derive_attribute(generator, derive, span)),
        }
    }
    std::iter::once(declaration).chain(items).collect()
}

/// Render the single payload with ordinary Rust tuple Debug punctuation and the checked source type name.
fn tuple_debug(model: &GenericModelDeclaration, span: Span) -> Box<ast::Item> {
    let payload = expression(
        ast::ExprKind::Field(self_value(span), ident(NEWTYPE_TUPLE_FIELD, span)),
        span,
    );
    let payload = expression(
        ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, payload),
        span,
    );
    let tuple = method_call(
        local("formatter", span),
        "debug_tuple",
        thin_vec![text(&model.source_name, span)],
        span,
    );
    let field = method_call(tuple, "field", thin_vec![payload], span);
    let result = method_call(field, "finish", ThinVec::new(), span);
    let body = block(thin_vec![expression_statement(result, span)], span);
    trait_impl(
        model,
        &["core", "fmt", RUST_FMT_DEBUG_SYMBOL],
        trait_method("fmt", crate::union_debug::fmt_signature(span), body, span),
        span,
    )
}

/// Supply procedural derives with the same generic binders and field types as the injected ADT. Serde sees only
/// authored fields: the compiler's zero-sized marker is skipped, and diagnostic struct names retain their source
/// spelling.
fn generic_model_tokens(
    model: &GenericModelDeclaration,
    marker: Option<(&str, &ast::Ty)>,
    span: Span,
) -> ast::tokenstream::LazyAttrTokenStream {
    use ast::token::{Delimiter, Token, TokenKind};
    use ast::tokenstream::{AttrTokenStream, AttrTokenTree, DelimSpacing, DelimSpan, LazyAttrTokenStream, Spacing};
    let punctuation = |kind| AttrTokenTree::Token(Token::new(kind, span), Spacing::Alone);
    let mut fields = Vec::new();
    for field in &model.fields {
        if field.public {
            fields.push(declarations::keyword_token("pub", span));
        }
        if marker.is_some() {
            fields.push(declarations::name_token(&field.name, span));
            fields.push(punctuation(TokenKind::Colon));
        }
        fields.extend(declarations::type_tokens(&layout_type(&field.ty, span)));
        fields.push(punctuation(TokenKind::Comma));
    }
    if let Some((name, ty)) = marker {
        fields.extend(serde_skip_tokens(span));
        fields.push(declarations::name_token(name, span));
        fields.push(punctuation(TokenKind::Colon));
        fields.extend(declarations::type_tokens(ty));
        fields.push(punctuation(TokenKind::Comma));
    }
    let mut tokens = Vec::new();
    if model.source_name != model.name {
        tokens.extend(declarations::serde_rename_tokens(&model.source_name, span));
    }
    tokens.push(declarations::keyword_token("pub", span));
    tokens.push(declarations::keyword_token("struct", span));
    tokens.push(declarations::name_token(&model.name, span));
    tokens.push(punctuation(TokenKind::Lt));
    for parameter in &model.parameters {
        tokens.push(declarations::name_token(parameter, span));
        tokens.push(punctuation(TokenKind::Comma));
    }
    tokens.push(punctuation(TokenKind::Gt));
    tokens.push(AttrTokenTree::Delimited(
        DelimSpan::from_single(span),
        DelimSpacing::new(Spacing::Alone, Spacing::Alone),
        if marker.is_some() {
            Delimiter::Brace
        } else {
            Delimiter::Parenthesis
        },
        AttrTokenStream::new(fields),
    ));
    if marker.is_none() {
        tokens.push(punctuation(TokenKind::Semi));
    }
    LazyAttrTokenStream::new_direct(AttrTokenStream::new(tokens))
}

/// Hide the compiler-only marker from serialization and reconstruct its zero-sized default during deserialization.
fn serde_skip_tokens(span: Span) -> Vec<ast::tokenstream::AttrTokenTree> {
    use ast::token::{Delimiter, Token, TokenKind};
    use ast::tokenstream::{AttrTokenStream, AttrTokenTree, DelimSpacing, DelimSpan, Spacing};
    vec![
        AttrTokenTree::Token(Token::new(TokenKind::Pound, span), Spacing::JointHidden),
        AttrTokenTree::Delimited(
            DelimSpan::from_single(span),
            DelimSpacing::new(Spacing::JointHidden, Spacing::Alone),
            Delimiter::Bracket,
            AttrTokenStream::new(vec![
                declarations::name_token("serde", span),
                AttrTokenTree::Delimited(
                    DelimSpan::from_single(span),
                    DelimSpacing::new(Spacing::Alone, Spacing::Alone),
                    Delimiter::Parenthesis,
                    AttrTokenStream::new(vec![declarations::name_token("skip", span)]),
                ),
            ]),
        ),
    ]
}

/// Build one source field or the compiler-private marker without changing source field indices.
fn field_definition(name: &str, ty: Box<ast::Ty>, public: bool, span: Span) -> ast::FieldDef {
    ast::FieldDef {
        attrs: ThinVec::new(),
        id: ast::DUMMY_NODE_ID,
        span,
        vis: ast::Visibility {
            kind: if public {
                ast::VisibilityKind::Public
            } else {
                ast::VisibilityKind::Inherited
            },
            span,
            tokens: None,
        },
        mut_restriction: ast::MutRestriction {
            kind: ast::RestrictionKind::Unrestricted,
            span,
            tokens: None,
        },
        safety: ast::Safety::Default,
        ident: Some(ident(name, span)),
        ty,
        default: None,
        is_placeholder: false,
    }
}

/// Choose a private marker name outside the authored field set.
fn marker_name(model: &GenericModelDeclaration) -> String {
    let mut name = MARKER_PREFIX.to_owned();
    while model.fields.iter().any(|field| field.name == name) {
        name.push('_');
    }
    name
}

/// Preserve declared binders, bounding only parameters that occur in authored fields. The private marker must not
/// impose Clone or Debug requirements on otherwise unused type arguments.
fn parameters_of(model: &GenericModelDeclaration, bound: Option<&[&str]>, span: Span) -> ast::Generics {
    let fields = model.fields.iter().map(|field| &field.ty).collect::<Vec<_>>();
    parameters(&model.parameters, &fields, bound, span)
}

/// Preserve ADT binders and derive only the requirements imposed by payload storage, not callable signature types.
pub(crate) fn parameters(
    names: &[String],
    fields: &[&GenericLayoutType],
    bound: Option<&[&str]>,
    span: Span,
) -> ast::Generics {
    ast::Generics {
        params: names
            .iter()
            .map(|name| ast::GenericParam {
                id: ast::DUMMY_NODE_ID,
                ident: ident(name, span),
                attrs: ThinVec::new(),
                bounds: if let Some(bound) = bound.filter(|_| fields.iter().any(|field| uses_parameter(field, name))) {
                    vec![trait_bound(global_path(bound, span), span)]
                } else {
                    Vec::new()
                },
                is_placeholder: false,
                kind: ast::GenericParamKind::Type { default: None },
                colon_span: None,
            })
            .collect(),
        where_clause: ast::WhereClause::default(),
        span,
    }
}

/// Whether a field requires its binder's Clone or Debug implementation. Callback storage implements its admitted
/// derives independently of its input and result types. The compiler-private marker never imposes either bound.
fn uses_parameter(ty: &GenericLayoutType, parameter: &str) -> bool {
    match ty {
        GenericLayoutType::Parameter(name) => name == parameter,
        GenericLayoutType::Applied(_, arguments) | GenericLayoutType::Tuple(arguments) => {
            arguments.iter().any(|argument| uses_parameter(argument, parameter))
        }
        GenericLayoutType::Concrete(_)
        | GenericLayoutType::FunctionPointer(_)
        | GenericLayoutType::CallableView(..)
        | GenericLayoutType::SharedReference(_) => false,
    }
}

/// Translate the plan's structural field type to AST while retaining binder names and nominal paths exactly.
pub(crate) fn layout_type(layout: &GenericLayoutType, span: Span) -> Box<ast::Ty> {
    match layout {
        GenericLayoutType::Concrete(ty) => declarations::ty(ty, span),
        GenericLayoutType::Parameter(name) => path_ty(ast::Path::from_ident(ident(name, span)), span),
        GenericLayoutType::Tuple(elements) => Box::new(ast::Ty {
            id: ast::DUMMY_NODE_ID,
            kind: ast::TyKind::Tup(elements.iter().map(|element| layout_type(element, span)).collect()),
            span,
            tokens: None,
        }),
        GenericLayoutType::FunctionPointer(signature) => {
            let Some((result, parameters)) = signature.split_last() else {
                unreachable!("preflight rejects empty generic function-pointer signatures");
            };
            crate::ast_build::function_pointer(
                parameters
                    .iter()
                    .map(|parameter| layout_type(parameter, span))
                    .collect(),
                layout_type(result, span),
                span,
            )
        }
        GenericLayoutType::CallableView(signature, exclusive) => {
            let arguments = signature.split_last().map(|(result, inputs)| {
                (
                    inputs.iter().map(|input| layout_type(input, span)).collect(),
                    layout_type(result, span),
                )
            });
            let object = crate::cloneable_closures::object_ty_from_arguments(arguments, *exclusive, span);
            Box::new(ast::Ty {
                id: ast::DUMMY_NODE_ID,
                kind: crate::cloneable_closures::view_ast(object, span),
                span,
                tokens: None,
            })
        }
        GenericLayoutType::SharedReference(referent) => Box::new(ast::Ty {
            id: ast::DUMMY_NODE_ID,
            kind: ast::TyKind::Ref(
                None,
                ast::MutTy {
                    ty: layout_type(referent, span),
                    mutbl: ast::Mutability::Not,
                },
            ),
            span,
            tokens: None,
        }),
        GenericLayoutType::Applied(name, arguments) => path_ty(
            applied_path(name, arguments.iter().map(|value| layout_type(value, span)), span),
            span,
        ),
    }
}

/// Apply native type arguments to the last segment of the selected declaration's path.
pub(crate) fn applied_path(name: &str, arguments: impl Iterator<Item = Box<ast::Ty>>, span: Span) -> ast::Path {
    let mut segments = name.split("::");
    let mut path = ast::Path::from_ident(ident(segments.next().unwrap_or_default(), span));
    for segment in segments {
        path.segments.push(ast::PathSegment::from_ident(ident(segment, span)));
    }
    if let Some(last) = path.segments.last_mut() {
        last.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
            span,
            args: arguments
                .map(|ty| ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty)))
                .collect(),
        })));
    }
    path
}

/// Clone authored fields and recreate the zero-sized marker without requiring unused parameters to implement Clone.
fn clone_impl(model: &GenericModelDeclaration, span: Span) -> Box<ast::Item> {
    let mut fields: ThinVec<_> = model
        .fields
        .iter()
        .map(|field| {
            let read = expression(ast::ExprKind::Field(self_value(span), ident(&field.name, span)), span);
            initialized_field(&field.name, method_call(read, "clone", ThinVec::new(), span), span)
        })
        .collect();
    fields.push(initialized_field(
        &marker_name(model),
        expression(
            ast::ExprKind::Path(None, global_path(&["core", "marker", "PhantomData"], span)),
            span,
        ),
        span,
    ));
    let value = expression(
        ast::ExprKind::Struct(Box::new(ast::StructExpr {
            qself: None,
            path: ast::Path::from_ident(Ident::new(kw::SelfUpper, span)),
            fields,
            rest: ast::StructRest::None,
        })),
        span,
    );
    let signature = clone_signature(span);
    let body = block(thin_vec![expression_statement(value, span)], span);
    trait_impl(
        model,
        &["core", "clone", RUST_CLONE_SYMBOL],
        trait_method("clone", signature, body, span),
        span,
    )
}

/// The native Clone receiver and Self result, shared by provider-owned generic models and enums.
pub(crate) fn clone_signature(span: Span) -> ast::FnSig {
    let receiver = ast::Param::from_self(
        ThinVec::new(),
        respan(span, ast::SelfKind::Region(None, ast::Mutability::Not)),
        Ident::new(kw::SelfLower, span),
    );
    ast::FnSig {
        header: ast::FnHeader::default(),
        decl: Box::new(ast::FnDecl {
            inputs: thin_vec![receiver],
            output: ast::FnRetTy::Ty(path_ty(ast::Path::from_ident(Ident::new(kw::SelfUpper, span)), span)),
        }),
        span,
    }
}

/// Initialize one generic struct field with a fully constructed expression.
fn initialized_field(name: &str, expr: Box<ast::Expr>, span: Span) -> ast::ExprField {
    ast::ExprField {
        attrs: ThinVec::new(),
        id: ast::DUMMY_NODE_ID,
        span,
        ident: ident(name, span),
        expr,
        is_shorthand: false,
        is_placeholder: false,
    }
}

/// Declare one method in a native trait implementation without authored source tokens.
pub(crate) fn trait_method(name: &str, sig: ast::FnSig, body: Box<ast::Block>, span: Span) -> Box<ast::AssocItem> {
    Box::new(ast::AssocItem {
        attrs: ThinVec::new(),
        id: ast::DUMMY_NODE_ID,
        span,
        vis: inherited(span),
        kind: ast::AssocItemKind::Fn(Box::new(ast::Fn {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(name, span),
            generics: ast::Generics::default(),
            sig,
            contract: None,
            define_opaque: None,
            body: Some(body),
            eii_impls: ThinVec::new(),
        })),
        tokens: None,
    })
}

/// Apply a standard trait to the provider-owned generic ADT, with requirements derived only from authored fields.
fn trait_impl(
    model: &GenericModelDeclaration,
    path: &[&str],
    method: Box<ast::AssocItem>,
    span: Span,
) -> Box<ast::Item> {
    trait_implementation(
        applied_type(&model.name, &model.parameters, span),
        parameters_of(model, Some(path), span),
        path,
        thin_vec![method],
        span,
    )
}

/// Wrap checked generic methods in their exact native trait implementation; source visibility stays in metadata.
pub(crate) fn trait_implementation(
    self_ty: Box<ast::Ty>,
    generics: ast::Generics,
    path: &[&str],
    methods: ThinVec<Box<ast::AssocItem>>,
    span: Span,
) -> Box<ast::Item> {
    let mut implementation = declarations::item(
        ast::ItemKind::Impl(ast::Impl {
            generics,
            constness: ast::Const::No,
            of_trait: Some(Box::new(ast::TraitImplHeader {
                defaultness: ast::Defaultness::Implicit,
                safety: ast::Safety::Default,
                polarity: ast::ImplPolarity::Positive,
                trait_ref: ast::TraitRef {
                    path: global_path(path, span),
                    ref_id: ast::DUMMY_NODE_ID,
                },
            })),
            self_ty,
            items: methods,
        }),
        span,
    );
    implementation.vis = inherited(span);
    implementation
}

/// Apply a provider's declared type parameters in their original order for every native trait implementation.
pub(crate) fn applied_type(name: &str, parameters: &[String], span: Span) -> Box<ast::Ty> {
    let arguments = parameters
        .iter()
        .map(|name| GenericLayoutType::Parameter(name.clone()))
        .collect();
    layout_type(&GenericLayoutType::Applied(name.into(), arguments), span)
}

/// A source string literal used only by the injected Debug implementation.
pub(crate) fn text(value: &str, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Str,
            Symbol::intern(value),
            None,
        )),
        span,
    )
}

/// A native method call whose receiver and arguments already carry their source-independent AST structure.
pub(crate) fn method_call(
    receiver: Box<ast::Expr>,
    name: &str,
    args: ThinVec<Box<ast::Expr>>,
    span: Span,
) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::MethodCall(Box::new(ast::MethodCall {
            seg: ast::PathSegment::from_ident(ident(name, span)),
            receiver,
            args,
            span,
        })),
        span,
    )
}

/// Admit only the provider's extra private PhantomData field at the end of its authored fields. Its tuple must name
/// exactly the ADT's type arguments; arbitrary extra zero-sized fields do not authorize a changed source layout.
pub(crate) fn marker_type<'tcx>(
    tcx: TyCtxt<'tcx>,
    adt: ty::AdtDef<'tcx>,
    args: ty::GenericArgsRef<'tcx>,
    source_fields: usize,
) -> Option<Ty<'tcx>> {
    if !adt.is_struct() {
        return None;
    }
    let fields = &adt.non_enum_variant().fields;
    if fields.len() != source_fields + 1 || args.is_empty() {
        return None;
    }
    let field = fields.iter().next_back()?;
    if !field.name.as_str().starts_with(MARKER_PREFIX) || tcx.visibility(field.did).is_public() {
        return None;
    }
    let ty = field.ty(tcx, args).skip_normalization();
    let ty::Adt(marker, parameters) = ty.kind() else {
        return None;
    };
    let tuple = Ty::new_tup(tcx, &args.types().collect::<Vec<_>>());
    (Some(marker.did()) == tcx.lang_items().phantom_data() && parameters.types().eq([tuple])).then_some(ty)
}
