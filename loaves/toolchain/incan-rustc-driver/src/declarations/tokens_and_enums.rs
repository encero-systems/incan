//! Type tokens, derive attributes, numeric and hashed types, enum declarations and zip types.

use super::{
    Carrier, ListLeaf, PlanType, SizedNumeric, Span, ThinVec, ast, ident, item, keyword_token, library_alias,
    list_leaf_type, name_token, thin_vec, tuple_element_type, ty,
};

/// Mirror admitted types into procedural attribute tokens, preserving explicit lifetimes and qualified paths.
pub(crate) fn type_tokens(ty: &ast::Ty) -> Vec<ast::tokenstream::AttrTokenTree> {
    use ast::token::{Delimiter, Token, TokenKind};
    use ast::tokenstream::{AttrTokenStream, AttrTokenTree, DelimSpacing, DelimSpan, Spacing};
    match &ty.kind {
        ast::TyKind::Path(qualified, path) => path_tokens(qualified.as_deref(), path, ty.span),
        ast::TyKind::Never => vec![AttrTokenTree::Token(
            Token::new(TokenKind::Bang, ty.span),
            Spacing::Alone,
        )],
        ast::TyKind::Tup(elements) => {
            let mut tokens = Vec::new();
            for element in elements {
                tokens.extend(type_tokens(element));
                tokens.push(AttrTokenTree::Token(
                    Token::new(TokenKind::Comma, ty.span),
                    Spacing::Alone,
                ));
            }
            vec![AttrTokenTree::Delimited(
                DelimSpan::from_single(ty.span),
                DelimSpacing::new(Spacing::Alone, Spacing::Alone),
                Delimiter::Parenthesis,
                AttrTokenStream::new(tokens),
            )]
        }
        ast::TyKind::Ref(lifetime, referent) => {
            let mut tokens = vec![AttrTokenTree::Token(
                Token::new(TokenKind::And, ty.span),
                Spacing::Alone,
            )];
            if let Some(lifetime) = lifetime {
                tokens.push(AttrTokenTree::Token(
                    Token::new(
                        TokenKind::Lifetime(lifetime.ident.name, ast::token::IdentIsRaw::No),
                        ty.span,
                    ),
                    Spacing::Alone,
                ));
            }
            if referent.mutbl == ast::Mutability::Mut {
                tokens.push(keyword_token("mut", ty.span));
            }
            tokens.extend(type_tokens(&referent.ty));
            tokens
        }
        ast::TyKind::FnPtr(pointer) => function_pointer_tokens(pointer, ty.span),
        ast::TyKind::TraitObject(bounds, _) => trait_object_tokens(bounds, ty.span),
        ast::TyKind::Slice(element) => vec![AttrTokenTree::Delimited(
            DelimSpan::from_single(ty.span),
            DelimSpacing::new(Spacing::Alone, Spacing::Alone),
            Delimiter::Bracket,
            AttrTokenStream::new(type_tokens(element)),
        )],
        _ => {
            unreachable!("the admitted AST type builder emits paths, tuples, references, slices, and callable types")
        }
    }
}

/// Preserve the trait and associated item of a qualified type, including root-qualified segments on both sides.
fn path_tokens(qualified: Option<&ast::QSelf>, path: &ast::Path, span: Span) -> Vec<ast::tokenstream::AttrTokenTree> {
    use ast::token::{Token, TokenKind};
    use ast::tokenstream::{AttrTokenTree, Spacing};
    let token = |kind| AttrTokenTree::Token(Token::new(kind, span), Spacing::Alone);
    let mut tokens = Vec::new();
    if let Some(qualified) = qualified {
        tokens.push(token(TokenKind::Lt));
        tokens.extend(type_tokens(&qualified.ty));
        if qualified.position > 0 {
            tokens.push(keyword_token("as", span));
        }
    }
    for (index, segment) in path.segments.iter().enumerate() {
        if segment.ident.name == rustc_span::kw::PathRoot {
            continue;
        }
        let closes_qualification = qualified.is_some_and(|qualified| qualified.position == index);
        if closes_qualification {
            tokens.push(token(TokenKind::Gt));
        }
        if index != 0 || closes_qualification {
            tokens.push(token(TokenKind::PathSep));
        }
        tokens.push(name_token(segment.ident.name.as_str(), span));
        if let Some(arguments) = &segment.args {
            tokens.extend(generic_argument_tokens(arguments, span));
        }
    }
    tokens
}

/// Mirror a native object's checked trait bounds and the storage lifetime introduced by the owning field.
fn trait_object_tokens(bounds: &[ast::GenericBound], span: Span) -> Vec<ast::tokenstream::AttrTokenTree> {
    use ast::token::{Token, TokenKind};
    use ast::tokenstream::{AttrTokenTree, Spacing};

    let mut tokens = vec![keyword_token("dyn", span)];
    for (index, bound) in bounds.iter().enumerate() {
        if index != 0 {
            tokens.push(AttrTokenTree::Token(Token::new(TokenKind::Plus, span), Spacing::Alone));
        }
        match bound {
            ast::GenericBound::Trait(bound) => tokens.extend(path_tokens(None, &bound.trait_ref.path, span)),
            ast::GenericBound::Outlives(lifetime) => {
                tokens.push(AttrTokenTree::Token(
                    Token::new(
                        TokenKind::Lifetime(lifetime.ident.name, ast::token::IdentIsRaw::No),
                        span,
                    ),
                    Spacing::Alone,
                ));
            }
            _ => unreachable!("checked callable objects have only trait and lifetime bounds"),
        }
    }
    tokens
}

/// Mirror a function pointer's exact inputs and output, preserving references nested in its signature.
pub(super) fn function_pointer_tokens(pointer: &ast::FnPtrTy, span: Span) -> Vec<ast::tokenstream::AttrTokenTree> {
    let mut tokens = vec![keyword_token("fn", span)];
    tokens.extend(callable_argument_tokens(
        pointer.decl.inputs.iter().map(|parameter| parameter.ty.as_ref()),
        &pointer.decl.output,
        span,
    ));
    tokens
}

/// Preserve the same parenthesized signature grammar for pointers and the native Fn-family bounds.
fn callable_argument_tokens<'a>(
    inputs: impl IntoIterator<Item = &'a ast::Ty>,
    output: &ast::FnRetTy,
    span: Span,
) -> Vec<ast::tokenstream::AttrTokenTree> {
    use ast::token::{Delimiter, Token, TokenKind};
    use ast::tokenstream::{AttrTokenStream, AttrTokenTree, DelimSpacing, DelimSpan, Spacing};

    let mut parameters = Vec::new();
    for parameter in inputs {
        parameters.extend(type_tokens(parameter));
        parameters.push(AttrTokenTree::Token(Token::new(TokenKind::Comma, span), Spacing::Alone));
    }
    let mut tokens = vec![AttrTokenTree::Delimited(
        DelimSpan::from_single(span),
        DelimSpacing::new(Spacing::Alone, Spacing::Alone),
        Delimiter::Parenthesis,
        AttrTokenStream::new(parameters),
    )];
    if let ast::FnRetTy::Ty(output) = output {
        tokens.push(AttrTokenTree::Token(
            Token::new(TokenKind::RArrow, span),
            Spacing::Alone,
        ));
        tokens.extend(type_tokens(output));
    }
    tokens
}

/// Mirror a path segment's lifetime and type arguments (`View<'a>`, `Vec<Tag>`) into derive input tokens.
///
/// Without them a derive would name a generic struct bare and fail to compile; the admitted type builder spells only
/// declaration-owned lifetimes and type arguments, never constants.
pub(super) fn generic_argument_tokens(
    arguments: &ast::GenericArgs,
    span: Span,
) -> Vec<ast::tokenstream::AttrTokenTree> {
    use ast::token::{Token, TokenKind};
    use ast::tokenstream::{AttrTokenTree, Spacing};
    if let ast::GenericArgs::Parenthesized(arguments) = arguments {
        return callable_argument_tokens(arguments.inputs.iter().map(Box::as_ref), &arguments.output, span);
    }
    let ast::GenericArgs::AngleBracketed(angle) = arguments else {
        unreachable!("the admitted AST type builder emits only type arguments or callable signatures")
    };
    let mut tokens = vec![AttrTokenTree::Token(Token::new(TokenKind::Lt, span), Spacing::Alone)];
    for (index, argument) in angle.args.iter().enumerate() {
        if index != 0 {
            tokens.push(AttrTokenTree::Token(Token::new(TokenKind::Comma, span), Spacing::Alone));
        }
        match argument {
            ast::AngleBracketedArg::Arg(ast::GenericArg::Type(argument)) => tokens.extend(type_tokens(argument)),
            ast::AngleBracketedArg::Arg(ast::GenericArg::Lifetime(lifetime)) => {
                tokens.push(AttrTokenTree::Token(
                    Token::new(
                        TokenKind::Lifetime(lifetime.ident.name, ast::token::IdentIsRaw::No),
                        span,
                    ),
                    Spacing::Alone,
                ));
            }
            _ => unreachable!("the admitted AST type builder emits only lifetime and type arguments"),
        }
    }
    tokens.push(AttrTokenTree::Token(Token::new(TokenKind::Gt, span), Spacing::Alone));
    tokens
}

/// Convert checked visibility without widening private fields.
pub(super) fn visibility(public: bool, span: Span) -> ast::Visibility {
    ast::Visibility {
        kind: if public {
            ast::VisibilityKind::Public
        } else {
            ast::VisibilityKind::Inherited
        },
        span,
        tokens: None,
    }
}

/// Build derive path tokens directly from the admitted registry names, including compiler-owned proc macros.
pub fn derive_attribute(generator: &ast::attr::AttrIdGenerator, name: &str, span: Span) -> ast::Attribute {
    use ast::token::{Delimiter, Token, TokenKind};
    use ast::tokenstream::{
        AttrTokenStream, AttrTokenTree, DelimSpacing, DelimSpan, LazyAttrTokenStream, Spacing, TokenStream,
    };
    let mut tokens = Vec::new();
    if name.starts_with("serde::") {
        tokens.push(AttrTokenTree::Token(
            Token::new(TokenKind::PathSep, span),
            Spacing::Alone,
        ));
    }
    if matches!(name, "FieldInfo" | "IncanClass") {
        tokens.push(AttrTokenTree::Token(
            Token::from_ast_ident(ident("incan_derive", span)),
            Spacing::Alone,
        ));
        tokens.push(AttrTokenTree::Token(
            Token::new(TokenKind::PathSep, span),
            Spacing::Alone,
        ));
    }
    for (index, segment) in name.split("::").enumerate() {
        if index != 0 {
            tokens.push(AttrTokenTree::Token(
                Token::new(TokenKind::PathSep, span),
                Spacing::Alone,
            ));
        }
        tokens.push(AttrTokenTree::Token(
            Token::from_ast_ident(ident(segment, span)),
            Spacing::Alone,
        ));
    }
    let arguments = AttrTokenStream::new(tokens);
    let attribute_tokens = LazyAttrTokenStream::new_direct(AttrTokenStream::new(vec![
        AttrTokenTree::Token(Token::new(TokenKind::Pound, span), Spacing::JointHidden),
        AttrTokenTree::Delimited(
            DelimSpan::from_single(span),
            DelimSpacing::new(Spacing::JointHidden, Spacing::Alone),
            Delimiter::Bracket,
            AttrTokenStream::new(vec![
                name_token("derive", span),
                AttrTokenTree::Delimited(
                    DelimSpan::from_single(span),
                    DelimSpacing::new(Spacing::Alone, Spacing::Alone),
                    Delimiter::Parenthesis,
                    arguments.clone(),
                ),
            ]),
        ),
    ]));
    ast::attr::mk_attr_from_item(
        generator,
        ast::AttrItem {
            unsafety: ast::Safety::Default,
            path: ast::Path::from_ident(ident("derive", span)),
            args: ast::AttrItemKind::Unparsed(ast::AttrArgs::Delimited(ast::DelimArgs {
                dspan: DelimSpan::from_single(span),
                delim: Delimiter::Parenthesis,
                tokens: TokenStream::new(arguments.to_token_trees()),
            })),
            tokens: None,
        },
        Some(attribute_tokens),
        ast::AttrStyle::Outer,
        span,
    )
}

/// Construct the type of an admitted overflow-pair value.
pub(super) fn numeric_ty(kind: &SizedNumeric, span: Span) -> Box<ast::Ty> {
    let kind = match kind {
        SizedNumeric::I8 => PlanType::I8,
        SizedNumeric::I16 => PlanType::I16,
        SizedNumeric::I32 => PlanType::I32,
        SizedNumeric::I128 => PlanType::I128,
        SizedNumeric::U8 => PlanType::U8,
        SizedNumeric::U16 => PlanType::U16,
        SizedNumeric::U32 => PlanType::U32,
        SizedNumeric::U64 => PlanType::U64,
        SizedNumeric::U128 => PlanType::U128,
        SizedNumeric::F32 => PlanType::F32,
        SizedNumeric::F64 => PlanType::F64,
        SizedNumeric::ISize => PlanType::ISize,
        SizedNumeric::USize => PlanType::USize,
    };
    ty(&kind, span)
}

/// Build the standard collection path with explicit checked primitive type arguments.
pub(super) fn hashed_type(name: &str, leaves: &[&ListLeaf], span: Span) -> Box<ast::Ty> {
    let mut path = ast::Path::from_ident(ident("std", span));
    path.segments
        .push(ast::PathSegment::from_ident(ident("collections", span)));
    let mut segment = ast::PathSegment::from_ident(ident(name, span));
    segment.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
        span,
        args: leaves
            .iter()
            .map(|leaf| ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty(&list_leaf_type(leaf), span))))
            .collect(),
    })));
    path.segments.push(segment);
    Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Path(None, path),
        span,
        tokens: None,
    })
}

/// Inject source-ordered unit and tuple variants as AST nodes; executable bodies still enter only through MIR.
/// Retained payload references receive the declaration-owned lifetime binders recorded by lowering.
pub fn enum_declaration(
    plan: &crate::plan::Plan,
    value: &crate::plan::EnumDeclaration,
    span: Span,
) -> Result<Box<ast::Item>, crate::error::PlanError> {
    if value.carrier != Carrier::Declared || !value.library_item.is_empty() {
        return Ok(library_alias(&value.name, value.public, span));
    }
    let mut field_types = value
        .variants
        .iter()
        .flat_map(|variant| variant.fields.iter().map(|field| ty(field, span)))
        .collect::<Vec<_>>();
    let generics = crate::signature_lifetimes::apply_model_field_lifetimes(
        plan,
        &mut field_types,
        value.view_lifetime_count,
        span,
    )
    .map_err(|reason| crate::error::PlanError::Invalid {
        function: value.name.clone(),
        reason: reason.into(),
    })?;
    let mut selected = field_types.into_iter();
    let mut token_types = Vec::new();
    let mut variants = ThinVec::new();
    for variant in &value.variants {
        let mut variant_token_types = Vec::new();
        let mut fields = ThinVec::new();
        for _ in &variant.fields {
            let field_type = selected.next().ok_or_else(|| crate::error::PlanError::Invalid {
                function: value.name.clone(),
                reason: "enum lifetime field inventory is incomplete".into(),
            })?;
            variant_token_types.push(field_type.clone());
            fields.push(ast::FieldDef {
                attrs: ThinVec::new(),
                id: ast::DUMMY_NODE_ID,
                span,
                vis: visibility(false, span),
                mut_restriction: ast::MutRestriction {
                    kind: ast::RestrictionKind::Unrestricted,
                    span,
                    tokens: None,
                },
                safety: ast::Safety::Default,
                ident: None,
                ty: field_type,
                default: None,
                is_placeholder: false,
            });
        }
        token_types.push(variant_token_types);
        variants.push(ast::Variant {
            attrs: ThinVec::new(),
            id: ast::DUMMY_NODE_ID,
            span,
            vis: visibility(false, span),
            ident: ident(&variant.name, span),
            data: if fields.is_empty() {
                ast::VariantData::Unit(ast::DUMMY_NODE_ID)
            } else {
                ast::VariantData::Tuple(fields, ast::DUMMY_NODE_ID)
            },
            disr_expr: None,
            is_placeholder: false,
        });
    }
    if selected.next().is_some() {
        return Err(crate::error::PlanError::Invalid {
            function: value.name.clone(),
            reason: "enum lifetime field inventory has trailing entries".into(),
        });
    }
    let mut declaration = item(
        ast::ItemKind::Enum(ident(&value.name, span), generics, ast::EnumDef { variants }),
        span,
    );
    declaration.vis = visibility(value.public, span);
    declaration.tokens = Some(enum_tokens(value, &token_types, span));
    Ok(declaration)
}

/// Preserve enum tokens for derives from the exact planned layout without parsing generated Rust source.
pub(super) fn enum_tokens(
    value: &crate::plan::EnumDeclaration,
    field_types: &[Vec<Box<ast::Ty>>],
    span: Span,
) -> ast::tokenstream::LazyAttrTokenStream {
    use ast::token::{Delimiter, Token, TokenKind};
    use ast::tokenstream::{AttrTokenStream, AttrTokenTree, DelimSpacing, DelimSpan, LazyAttrTokenStream, Spacing};
    let mut variants = Vec::new();
    for (variant, field_types) in value.variants.iter().zip(field_types) {
        variants.push(name_token(&variant.name, span));
        if !field_types.is_empty() {
            let mut fields = Vec::new();
            for field in field_types {
                fields.extend(type_tokens(field));
                fields.push(AttrTokenTree::Token(Token::new(TokenKind::Comma, span), Spacing::Alone));
            }
            variants.push(AttrTokenTree::Delimited(
                DelimSpan::from_single(span),
                DelimSpacing::new(Spacing::Alone, Spacing::Alone),
                Delimiter::Parenthesis,
                AttrTokenStream::new(fields),
            ));
        }
        variants.push(AttrTokenTree::Token(Token::new(TokenKind::Comma, span), Spacing::Alone));
    }
    let mut tokens = Vec::new();
    if value.public {
        tokens.push(keyword_token("pub", span));
    }
    tokens.push(keyword_token("enum", span));
    tokens.push(name_token(&value.name, span));
    tokens.push(AttrTokenTree::Delimited(
        DelimSpan::from_single(span),
        DelimSpacing::new(Spacing::Alone, Spacing::Alone),
        Delimiter::Brace,
        AttrTokenStream::new(variants),
    ));
    LazyAttrTokenStream::new_direct(AttrTokenStream::new(tokens))
}

/// Name the selected zip storage alias and preserve its checked shared or exclusive reference.
pub(super) fn zip_signature_ty(kind: &PlanType, span: Span) -> Option<Box<ast::Ty>> {
    let (left, right, mutability) = match kind {
        PlanType::ZipIterator(left, right) => (left, right, None),
        PlanType::ZipIteratorRef(left, right) => (left, right, Some(ast::Mutability::Not)),
        PlanType::ZipIteratorMutRef(left, right) => (left, right, Some(ast::Mutability::Mut)),
        _ => return None,
    };
    let path = ast::Path::from_ident(ident(&crate::zip_carriers::alias_name(left, right), span));
    let owned = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Path(None, path),
        span,
        tokens: None,
    });
    Some(match mutability {
        None => owned,
        Some(mutbl) => Box::new(ast::Ty {
            id: ast::DUMMY_NODE_ID,
            kind: ast::TyKind::Ref(None, ast::MutTy { ty: owned, mutbl }),
            span,
            tokens: None,
        }),
    })
}

/// Name the linked runtime's generic zip wrapper when no governed source result owns the closed carrier.
pub(crate) fn linked_zip_ty(
    left: &crate::plan::TupleElement,
    right: &crate::plan::TupleElement,
    span: Span,
) -> Box<ast::Ty> {
    let mut path = ast::Path::from_ident(ident("incan_native_runtime", span));
    let mut segment = ast::PathSegment::from_ident(ident("ZipLists", span));
    segment.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
        span,
        args: thin_vec![
            ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty(&tuple_element_type(&left), span))),
            ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty(&tuple_element_type(&right), span))),
        ],
    })));
    path.segments.push(segment);
    Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Path(None, path),
        span,
        tokens: None,
    })
}

/// Declare the SDK's type marker with erased zero-sized storage; the validated plan retains represented identity.
pub(super) fn type_token_ty(elements: &[PlanType], span: Span) -> Box<ast::Ty> {
    let mut path = ast::Path::from_ident(ident("incan_std_primitives", span));
    path.segments
        .push(ast::PathSegment::from_ident(ident("reflection", span)));
    let mut segment = ast::PathSegment::from_ident(ident("TypeToken", span));
    let arguments = elements
        .iter()
        .map(|_| ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty(&PlanType::Unit, span))))
        .collect();
    segment.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
        span,
        args: arguments,
    })));
    path.segments.push(segment);
    Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Path(None, path),
        span,
        tokens: None,
    })
}
