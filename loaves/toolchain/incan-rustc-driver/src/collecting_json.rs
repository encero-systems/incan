//! Generate a native input adapter from the same layout that authorizes ordinary JSON serialization.

use crate::ast_build::{
    RUST_OPTION_SOME_SYMBOL, binding, block, expression, expression_statement, global_path, ident, local, path_ty,
};
use crate::error::PlanError;
use crate::generic_layouts::{initialized_field, method_call, trait_implementation};
use crate::plan::{Carrier, EnumDeclaration, ListLeaf, ModelDeclaration, Plan, PlanType};
use crate::value_enum_serde::{method, parameter, signature};
use incan_lang::lang::stdlib::{STDLIB_DATA_LOAF, STDLIB_JSON, json_diagnostics};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin, decode_incan_symbol_identity};
use rustc_ast as ast;
use rustc_span::{Ident, Span, Symbol, kw};
use thin_vec::{ThinVec, thin_vec};

mod enums;

const RUNTIME: &[&str] = &["incan_native_runtime", "json_reconstruct"];
const TRAIT: &[&str] = &["incan_native_runtime", "json_reconstruct", "DecodeInput"];
const ERROR_MAPPER: &str = "_retain_json_decode_error";

/// Native registration authenticated from the standard package's checked mapper and its owned layouts.
pub(crate) struct JsonErrorBridge<'a> {
    /// The model index of the aggregate that owns the typed member list.
    pub(crate) aggregate: usize,
    /// The layout field that owns the read-only member view.
    pub(crate) aggregate_field: &'a str,
    /// The implementation that connects the runtime decoder to the authored family.
    pub(crate) decode_impl: Box<ast::Item>,
}

/// Emit one checking implementation on the model that owns the declared wire and presence semantics.
pub(crate) fn implementation(
    plan: &Plan,
    model: &ModelDeclaration,
    owner: &str,
    nested: bool,
    span: Span,
) -> Box<ast::Item> {
    let statements = if !model.checked_deserialize.is_empty() {
        let body = runtime_call(
            &["checked_value"],
            thin_vec![
                local("input", span),
                local("path", span),
                local("failures", span),
                checked_root(&model.checked_deserialize, nested, span),
            ],
            span,
        );
        thin_vec![expression_statement(body, span)]
    } else if let [field] = model.fields.as_slice()
        && field.name == "0"
    {
        if rust_owned_leaf(plan, &field.ty) {
            serde_leaf("a value in its declared wire form", span)
        } else {
            let body = call(
                global_path(TRAIT, span),
                thin_vec![local("input", span), local("path", span), local("failures", span)],
                Some("decode"),
                span,
            );
            let constructor = expression(ast::ExprKind::Path(None, self_path(span)), span);
            thin_vec![expression_statement(
                method_call(body, "map", thin_vec![constructor], span),
                span
            )]
        }
    } else {
        named_fields(plan, model, span)
    };
    decoder_implementation(owner, statements, span)
}

/// Keep the declared Serde variant representation when a checked field contains an enum.
pub(crate) fn enum_implementation(value: &EnumDeclaration, span: Span) -> Box<ast::Item> {
    if value.raw_kind.is_empty() {
        return decoder_implementation(&value.name, enums::tagged_fields(value, span), span);
    }
    decoder_implementation(&value.name, serde_leaf("a declared variant", span), span)
}

/// A Rust import names its own native storage key. A linked Incan declaration keeps its distinct source key.
fn rust_owned_leaf(plan: &Plan, ty: &PlanType) -> bool {
    let names = match ty {
        PlanType::Model(index, _) => usize::try_from(*index)
            .ok()
            .and_then(|index| plan.models.get(index))
            .map(|layout| (&layout.name, &layout.library_item)),
        PlanType::Enum(index, _) => usize::try_from(*index)
            .ok()
            .and_then(|index| plan.enums.get(index))
            .map(|layout| (&layout.name, &layout.library_item)),
        _ => None,
    };
    names.is_some_and(|(key, item)| !item.is_empty() && *key == incan_lowering::model_symbol(item))
}

/// Use the one admitted Serde wire shape when the leaf is Rust-owned or a literal-backed enum.
fn serde_leaf(expected: &str, span: Span) -> ThinVec<ast::Stmt> {
    let body = runtime_call(
        &["decode_serde_value"],
        thin_vec![
            local("input", span),
            local("path", span),
            local("failures", span),
            string_literal(expected, span),
        ],
        span,
    );
    thin_vec![expression_statement(body, span)]
}

/// Emit the input trait's exact move and independent borrow signature for a checked carrier.
fn decoder_implementation(owner: &str, statements: ThinVec<ast::Stmt>, span: Span) -> Box<ast::Item> {
    let output = applied_type(&["core", "option", "Option"], path_ty(self_path(span), span), span);
    let failures = applied_type(&["std", "vec", "Vec"], runtime_type("DecodeFailure", span), span);
    let signature = signature(
        thin_vec![
            parameter("input", runtime_type("JsonInput", span), span),
            parameter("path", reference(runtime_type("PathCursor", span), false, span), span),
            parameter("failures", reference(failures, true, span), span),
        ],
        output,
        span,
    );
    let method = method(
        "decode",
        ast::Generics::default(),
        signature,
        block(statements, span),
        span,
    );
    let owner = path_ty(ast::Path::from_ident(ident(owner, span)), span);
    trait_implementation(owner, ast::Generics::default(), TRAIT, thin_vec![method], span)
}

/// Bind the standard package's checked source mapper to the native collecting endpoint.
/// Rust type checking proves both the original provider payload and the exact returned native error union.
pub(crate) fn error_bridge(plan: &Plan, span: Span) -> Result<Option<JsonErrorBridge<'_>>, PlanError> {
    let mut mappers = plan.exports.iter().filter(|export| is_error_mapper(&export.name));
    let Some(mapper) = mappers.next() else {
        return Ok(None);
    };
    let invalid = || PlanError::Invalid {
        function: ERROR_MAPPER.into(),
        reason: "invalid standard JSON error mapper".into(),
    };
    let name = mapper.path.strip_prefix("crate::").ok_or_else(invalid)?;
    let frame = plan
        .functions
        .iter()
        .find(|frame| frame.name == name)
        .ok_or_else(invalid)?;
    let PlanType::Enum(index, union_name) = &frame.return_type else {
        return Err(invalid());
    };
    let layout = usize::try_from(*index)
        .ok()
        .and_then(|index| plan.enums.get(index))
        .ok_or_else(invalid)?;
    if mappers.next().is_some()
        || frame.parameters.len() != 1
        || frame.is_async
        || layout.carrier != Carrier::Declared
        || layout.semantic_key.is_none()
        || !layout.library_item.is_empty()
    {
        return Err(invalid());
    }
    let (aggregate, aggregate_field) = registered_storage(plan, layout, *index, union_name).ok_or_else(invalid)?;
    let body = expression(
        ast::ExprKind::Call(local(name, span), thin_vec![local("input", span)]),
        span,
    );
    let owner = crate::declarations::ty(&frame.return_type, span);
    let signature = signature(
        thin_vec![parameter("input", runtime_type("InputFailure", span), span)],
        owner.clone(),
        span,
    );
    let method = method(
        "retain",
        ast::Generics::default(),
        signature,
        block(thin_vec![expression_statement(body, span)], span),
        span,
    );
    let decode_impl = trait_implementation(
        owner,
        ast::Generics::default(),
        &["incan_native_runtime", "json_reconstruct", "DecodeInputError"],
        thin_vec![method],
        span,
    );
    Ok(Some(JsonErrorBridge {
        aggregate,
        aggregate_field,
        decode_impl,
    }))
}

/// Select the original Multiple case and prove that its only field owns a list of the exact enclosing cases.
fn registered_storage<'a>(
    plan: &'a Plan,
    layout: &EnumDeclaration,
    union_index: i64,
    union_name: &str,
) -> Option<(usize, &'a str)> {
    let multiple = incan_semantics_core::body_ir::physical_error_case_name(&[
        json_diagnostics::DECODE_ERROR,
        json_diagnostics::MULTIPLE,
    ]);
    let mut cases = layout.variants.iter().filter_map(|variant| {
        let [PlanType::Model(index, _)] = variant.fields.as_slice() else {
            return None;
        };
        let index = usize::try_from(*index).ok()?;
        let model = plan.models.get(index)?;
        (model.source_name == multiple).then_some((index, model))
    });
    let (index, model) = cases.next()?;
    let [member] = model.fields.as_slice() else { return None };
    if cases.next().is_some()
        || model.error_diagnostic.is_none()
        || !model.library_item.is_empty()
        || member.name != json_diagnostics::MEMBERS_FIELD
        || model.field_public.as_slice() != [false]
        || member.ty != PlanType::List(ListLeaf::Enum(union_index, union_name.into()), 1)
    {
        return None;
    }
    Some((index, &member.name))
}

/// Identify the compiler-owned mapper by the defining SDK package, module and declaration kind.
fn is_error_mapper(symbol: &str) -> bool {
    let Ok(Some(identity)) = decode_incan_symbol_identity(symbol) else {
        return false;
    };
    identity.kind == SemanticSourceTargetKind::Function
        && identity.namespace == SymbolNamespace::OrdinaryLexical
        && identity.scope_discriminant.is_none()
        && identity.declaration_name == ERROR_MAPPER
        && is_std_json_origin(&identity.origin)
}

/// Authenticate the physical source module behind the standard JSON facade.
fn is_std_json_origin(origin: &SymbolOrigin) -> bool {
    matches!(origin, SymbolOrigin::Package { library, module_path }
        if library == STDLIB_DATA_LOAF && module_path == &[STDLIB_JSON])
}

/// A specialized type is defined inside its own namespace. The checked hook keeps its crate-root name.
fn checked_root(name: &str, nested: bool, span: Span) -> Box<ast::Expr> {
    if !nested {
        return local(name, span);
    }
    let mut path = ast::Path::from_ident(Ident::new(kw::Super, span));
    path.segments.push(ast::PathSegment::from_ident(ident(name, span)));
    expression(ast::ExprKind::Path(None, path), span)
}

/// Reserve declared names, visit every independent field, then move successful field values into the model.
fn named_fields(plan: &Plan, model: &ModelDeclaration, span: Span) -> ThinVec<ast::Stmt> {
    let names = model
        .fields
        .iter()
        .enumerate()
        .map(|(slot, field)| {
            let wire = model.field_serde_names.get(slot).filter(|wire| !wire.is_empty());
            string_literal(wire.map_or(field.name.as_str(), String::as_str), span)
        })
        .collect();
    let names = expression(
        ast::ExprKind::AddrOf(
            ast::BorrowKind::Ref,
            ast::Mutability::Not,
            expression(ast::ExprKind::Array(names), span),
        ),
        span,
    );
    let names = runtime_call(&["AcceptedFields", "new"], thin_vec![names], span);
    let input = runtime_call(
        &["ObjectInput", "new"],
        thin_vec![
            local("input", span),
            local("path", span),
            names,
            local("failures", span)
        ],
        span,
    );
    let mut statements = thin_vec![bind("object", expression(ast::ExprKind::Try(input), span), true, span)];
    let mut output_fields = ThinVec::with_capacity(model.fields.len());
    for (slot, field) in model.fields.iter().enumerate() {
        let omittable = match &model.argument_model_presence {
            Some(presence) => presence[slot],
            None => is_option(plan, &field.ty),
        };
        let accessor = if omittable { "omittable" } else { "required" };
        let field_value = method_call(
            local("object", span),
            accessor,
            thin_vec![integer_literal(slot, span), local("failures", span)],
            span,
        );
        let temporary = format!("__field_{slot}");
        statements.push(bind(&temporary, field_value, false, span));
        output_fields.push(initialized_field(
            &field.name,
            expression(ast::ExprKind::Try(local(&temporary, span)), span),
            span,
        ));
    }
    let model_value = expression(
        ast::ExprKind::Struct(Box::new(ast::StructExpr {
            qself: None,
            path: self_path(span),
            fields: output_fields,
            rest: ast::StructRest::None,
        })),
        span,
    );
    statements.push(expression_statement(
        call(
            global_path(&["core", "option", "Option", RUST_OPTION_SOME_SYMBOL], span),
            thin_vec![model_value],
            None,
            span,
        ),
        span,
    ));
    statements
}

/// Ordinary nullable fields retain serde's default-on-omission rule. Argument models carry their own flags.
fn is_option(plan: &Plan, ty: &PlanType) -> bool {
    matches!(ty, PlanType::Enum(index, _) if usize::try_from(*index).ok()
        .and_then(|index| plan.enums.get(index)).is_some_and(|layout| layout.carrier == Carrier::Option))
}

/// Construct the compile-time `Self` selected by the enclosing trait implementation.
fn self_path(span: Span) -> ast::Path {
    ast::Path::from_ident(Ident::new(kw::SelfUpper, span))
}

/// Name a type in the compiler-owned reconstruction runtime.
fn runtime_type(name: &str, span: Span) -> Box<ast::Ty> {
    path_ty(global_path(&[RUNTIME, &[name]].concat(), span), span)
}

/// Close one native type argument such as `Option<Self>`.
fn applied_type(path: &[&str], argument: Box<ast::Ty>, span: Span) -> Box<ast::Ty> {
    let mut path = global_path(path, span);
    crate::shared_callables::type_arguments(&mut path, thin_vec![argument], span);
    path_ty(path, span)
}

/// Construct a local borrow whose lifetime is inferred from the ordinary trait signature.
fn reference(ty: Box<ast::Ty>, mutable: bool, span: Span) -> Box<ast::Ty> {
    Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Ref(
            None,
            ast::MutTy {
                ty,
                mutbl: if mutable {
                    ast::Mutability::Mut
                } else {
                    ast::Mutability::Not
                },
            },
        ),
        span,
        tokens: None,
    })
}

/// Call the existing reconstruction runtime without resolving through source imports.
fn runtime_call(path: &[&str], arguments: ThinVec<Box<ast::Expr>>, span: Span) -> Box<ast::Expr> {
    call(global_path(&[RUNTIME, path].concat(), span), arguments, None, span)
}

/// Call an emitted AST function or an associated member on a known trait.
fn call(mut path: ast::Path, arguments: ThinVec<Box<ast::Expr>>, member: Option<&str>, span: Span) -> Box<ast::Expr> {
    if let Some(member) = member {
        path.segments.push(ast::PathSegment::from_ident(ident(member, span)));
    }
    expression(
        ast::ExprKind::Call(expression(ast::ExprKind::Path(None, path), span), arguments),
        span,
    )
}

/// Retain the checked JSON spellings as static strings in the adapter's object table.
fn string_literal(value: &str, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Str,
            Symbol::intern(&value.escape_default().to_string()),
            None,
        )),
        span,
    )
}

/// Construct the checked layout's field index.
fn integer_literal(index: usize, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Integer,
            Symbol::intern(&index.to_string()),
            None,
        )),
        span,
    )
}

/// Join all field checks before the first failed field may return from the model adapter.
fn bind(name: &str, value: Box<ast::Expr>, mutable: bool, span: Span) -> ast::Stmt {
    let mut pattern = binding(name, span);
    if mutable {
        pattern.kind = ast::PatKind::Ident(ast::BindingMode::MUT, ident(name, span), None);
    }
    ast::Stmt {
        id: ast::DUMMY_NODE_ID,
        kind: ast::StmtKind::Let(Box::new(ast::Local {
            id: ast::DUMMY_NODE_ID,
            super_: None,
            pat: pattern,
            ty: None,
            kind: ast::LocalKind::Init(value),
            span,
            colon_sp: None,
            attrs: ThinVec::new(),
            tokens: None,
        })),
        span,
    }
}
