//! Reserved and soft keyword surfaces: language-owned `async` / `await`, contextual `property`, library vocab
//! blocks, expression-list clauses and clause modifiers, expression desugaring, braced blocks, nested declaration
//! surfaces and in-block placement.

use super::{
    CompileError, Declaration, Expr, ImportKind, ParseCase, Statement, SurfaceExprPayload, VocabCase, parse_str,
    require_function_decl, run_parse_cases, run_vocab_cases,
};

#[test]
fn test_parse_async_fixture_with_yield_ok() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
from std.testing import fixture

@fixture(scope="function")
async def resource() -> int:
  yield 1
"#;
    let program = parse_str(source).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?;
    let Declaration::Function(func) = &program.declarations[1].node else {
        return Err(std::io::Error::other("expected function declaration").into());
    };
    assert!(func.is_async());
    assert!(matches!(
        &func.body[0].node,
        Statement::Expr(expr) if matches!(expr.node, Expr::Yield(Some(_)))
    ));
    Ok(())
}

#[test]
fn test_parse_async_and_await_identifiers_are_reserved() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def value(async: int) -> int:\n  return 1\n",
        "def value(await: int) -> int:\n  return 1\n",
        "def async() -> int:\n  return 1\n",
        "async = 1\n",
        "await = 1\n",
    ] {
        let Err(errors) = parse_str(source) else {
            return Err(format!("expected reserved-word refusal for {source:?}").into());
        };
        assert!(
            errors.iter().any(|error| error.message.contains("reserved word")),
            "expected reserved-word diagnostic, got: {errors:?}"
        );
    }
    Ok(())
}

#[test]
fn soft_keyword_parse_cases() {
    run_parse_cases(SOFT_KEYWORD_PARSE_CASES);
}

const SOFT_KEYWORD_PARSE_CASES: &[ParseCase] = &[
    ParseCase {
        name: "test_parse_import_path_with_async_segment",
        source: r#"
from std.async.time import sleep
import std.async
from std import async
from std.runtime.host.model import invoke as model_invoke
"#,
        check: |_source, program| {
            let Declaration::Import(decl) = &program.declarations[0].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected from-import".to_string(),
                    program.declarations[0].span,
                )]);
            };
            let ImportKind::From { module, .. } = &decl.kind else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected from-import kind".to_string(),
                    program.declarations[0].span,
                )]);
            };
            assert_eq!(module.segments, vec!["std", "async", "time"]);

            let Declaration::Import(module_import) = &program.declarations[1].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected module import".to_string(),
                    program.declarations[1].span,
                )]);
            };
            let ImportKind::Module(module) = &module_import.kind else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected module import kind".to_string(),
                    program.declarations[1].span,
                )]);
            };
            assert_eq!(module.segments, vec!["std", "async"]);

            let Declaration::Import(from_std) = &program.declarations[2].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected std from-import".to_string(),
                    program.declarations[2].span,
                )]);
            };
            let ImportKind::From { module, items } = &from_std.kind else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected std from-import kind".to_string(),
                    program.declarations[2].span,
                )]);
            };
            assert_eq!(module.segments, vec!["std"]);
            assert_eq!(items[0].name, "async");

            let Declaration::Import(model_import) = &program.declarations[3].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected model capability import".to_string(),
                    program.declarations[3].span,
                )]);
            };
            let ImportKind::From { module, items } = &model_import.kind else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected model from-import kind".to_string(),
                    program.declarations[3].span,
                )]);
            };
            assert_eq!(module.segments, vec!["std", "runtime", "host", "model"]);
            assert_eq!(items[0].name, "invoke");
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_async_without_std_async_import",
        source: r#"
async def foo() -> None:
  pass
"#,
        check: |_source, program| {
            let Declaration::Function(function) = &program.declarations[0].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected function declaration".to_string(),
                    program.declarations[0].span,
                )]);
            };
            assert!(function.is_async());
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_async_with_std_async_import_ok",
        source: r#"
import std.async

async def foo() -> None:
  await async.sleep(0.0)
"#,
        check: |_source, program| {
            let Declaration::Function(func) = &program.declarations[1].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected function declaration".to_string(),
                    program.declarations[1].span,
                )]);
            };
            assert!(func.is_async());
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_await_with_std_async_import_ok",
        source: r#"
from std.async.time import sleep

async def foo() -> None:
  await sleep(1.0)
"#,
        check: |_source, program| {
            let Declaration::Function(func) = &program.declarations[1].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected function declaration".to_string(),
                    program.declarations[1].span,
                )]);
            };
            assert!(matches!(
                &func.body[0].node,
                Statement::Expr(expr)
                    if matches!(
                        expr.node,
                        Expr::Surface(ref surface)
                            if matches!(
                                surface.payload,
                                SurfaceExprPayload::PrefixUnary(_)
                            )
                    )
            ));
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_property_identifier_without_member_context_ok",
        source: r#"
def value(property: int) -> int:
  return property
"#,
        check: |_source, program| {
            let func = require_function_decl(&program.declarations[0])?;
            assert_eq!(func.params[0].node.name, "property");
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_async_method_without_std_async_import",
        source: r#"
class Worker:
  async def run(self) -> None:
    pass
"#,
        check: |_source, program| {
            let Declaration::Class(class) = &program.declarations[0].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected class declaration".to_string(),
                    program.declarations[0].span,
                )]);
            };
            assert!(class.methods[0].node.is_async());
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_async_trait_method_without_std_async_import",
        source: r#"
trait Worker:
  async def run(self) -> None:
    ...
"#,
        check: |_source, program| {
            let Declaration::Trait(trait_decl) = &program.declarations[0].node else {
                return Err(vec![CompileError::new(
                    "parser test internal error: expected trait declaration".to_string(),
                    program.declarations[0].span,
                )]);
            };
            assert!(trait_decl.methods[0].node.is_async());
            Ok(())
        },
    },
];

#[test]
fn imported_vocab_cases() {
    run_vocab_cases(IMPORTED_VOCAB_CASES);
}

/// Build parser inputs from the compiler-facing projection of each provider's rich declarations.
fn clause_owner_registrations(
    providers: &[(&str, &[(&str, incan_vocab::ClauseSurface)])],
) -> (super::helpers::VocabKeywords, Option<super::helpers::VocabSurfaces>) {
    let mut keywords = super::helpers::VocabKeywords::new();
    let mut surfaces = super::helpers::VocabSurfaces::new();
    for (provider, declarations) in providers {
        let surface = declarations.iter().fold(
            incan_vocab::DslSurface::on_import(provider),
            |surface, (name, clause)| {
                surface.with_declaration(
                    incan_vocab::DeclarationSurface::named(name)
                        .with_clause_body()
                        .desugars_to_expression()
                        .with_clause(clause.clone()),
                )
            },
        );
        let metadata = incan_vocab::VocabRegistration::new().with_surface(surface).metadata();
        keywords.insert((*provider).to_string(), metadata.keyword_registrations);
        surfaces.insert((*provider).to_string(), metadata.dsl_surfaces);
    }
    (keywords, Some(surfaces))
}

/// Check that both blocks parsed their shared spelling with the selected declaration's body kind and provider.
fn check_shared_clause_owners(
    parsed: Result<crate::ast::Program, Vec<CompileError>>,
    providers: [&str; 2],
) -> Result<(), Box<dyn std::error::Error>> {
    let program = parsed.map_err(|errors| format!("parse errors: {errors:?}"))?;
    let Some(crate::ast::Declaration::Function(function)) = program.declarations.last().map(|decl| &decl.node) else {
        return Err("expected function declaration".into());
    };
    assert_eq!(function.body.len(), providers.len());
    let kinds = [
        incan_vocab::ClauseBodyKind::Expression,
        incan_vocab::ClauseBodyKind::ExpressionList,
    ];
    for ((statement, provider), kind) in function.body.iter().zip(providers).zip(kinds) {
        let crate::ast::Statement::Assignment(assignment) = &statement.node else {
            return Err("expected assignment".into());
        };
        let crate::ast::Expr::VocabBlock(block) = &assignment.value.node else {
            return Err("expected vocabulary expression".into());
        };
        let [clause] = block.body.as_slice() else {
            return Err("expected one vocabulary clause".into());
        };
        let crate::ast::Statement::VocabBlock(clause) = &clause.node else {
            return Err("expected an owned clause".into());
        };
        assert_eq!(clause.keyword, "FROM");
        assert!(clause.keyword_binding.is_declaration_owned_clause);
        assert_eq!(clause.keyword_binding.dependency_key, provider);
        assert_eq!(clause.keyword_binding.clause_body_kind, Some(kind));
    }
    Ok(())
}

const IMPORTED_VOCAB_CASES: &[VocabCase] = &[
    VocabCase {
        name: "test_parse_imported_vocab_block_statement",
        source: "import pub::routes\n\ndef configure() -> None:\n  route statement_path():\n    pass\n\n@cached(expiry())\nroute declaration_path():\n  pass\n",
        registrations: || {
            let mut map = std::collections::HashMap::new();
            map.insert(
                "routes".to_string(),
                vec![incan_vocab::KeywordRegistration {
                    activation: incan_vocab::KeywordActivation::OnImport {
                        namespace: "routes.dsl".to_string(),
                    },
                    keywords: vec![incan_vocab::KeywordSpec {
                        name: "route".to_string(),
                        surface_kind: incan_vocab::KeywordSurfaceKind::BlockDeclaration,
                        compound_tokens: Vec::new(),
                        placement: incan_vocab::KeywordPlacement::TopLevel,
                    }],
                    valid_decorators: vec!["cached".to_string()],
                }],
            );
            (map, None)
        },
        check: |source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            assert!(matches!(function.body[0].node, crate::ast::Statement::VocabBlock(_)));
            let mut visits = Vec::new();
            crate::ast_walk::any_spanned_expr_in_program(&program, |expr, span| {
                if matches!(expr, Expr::Call(_, _, _)) {
                    visits.extend(source.get(span.start..span.end));
                }
                false
            });
            assert_eq!(visits, ["statement_path()", "expiry()", "declaration_path()"]);
            Ok(())
        },
    },
    VocabCase {
        name: "test_imported_vocab_keyword_can_still_parse_assignment_statement",
        source: "import pub::routes\n\ndef configure() -> None:\n  route = \"/health\"\n",
        registrations: || {
            let mut map = std::collections::HashMap::new();
            map.insert(
                "routes".to_string(),
                vec![incan_vocab::KeywordRegistration {
                    activation: incan_vocab::KeywordActivation::OnImport {
                        namespace: "routes.dsl".to_string(),
                    },
                    keywords: vec![incan_vocab::KeywordSpec {
                        name: "route".to_string(),
                        surface_kind: incan_vocab::KeywordSurfaceKind::BlockDeclaration,
                        compound_tokens: Vec::new(),
                        placement: incan_vocab::KeywordPlacement::TopLevel,
                    }],
                    valid_decorators: Vec::new(),
                }],
            );
            (map, None)
        },
        check: |_source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            assert!(matches!(function.body[0].node, crate::ast::Statement::Assignment(_)));
            Ok(())
        },
    },
    VocabCase {
        name: "test_expression_list_clause_accepts_declared_item_modifiers",
        source: "import pub::analytics\n\ndef configure() -> None:\n  query:\n    SELECT:\n      sum(amount) as total for customer with context\n      amount\n",
        registrations: || {
            let metadata = incan_vocab::VocabRegistration::new()
                .with_surface(
                    incan_vocab::DslSurface::on_import("analytics.query").with_declaration(
                        incan_vocab::DeclarationSurface::named("query")
                            .with_clause_body()
                            .with_clause(
                                incan_vocab::ClauseSurface::expr_list("SELECT")
                                    .with_expression_item_modifiers([
                                        incan_vocab::ExpressionItemModifierSurface::expr("for"),
                                        incan_vocab::ExpressionItemModifierSurface::expr("with"),
                                    ])
                                    .required(),
                            ),
                    ),
                )
                .metadata();
            let mut keyword_map = std::collections::HashMap::new();
            keyword_map.insert("analytics".to_string(), metadata.keyword_registrations);
            let mut surface_map = std::collections::HashMap::new();
            surface_map.insert("analytics".to_string(), metadata.dsl_surfaces);
            (keyword_map, Some(surface_map))
        },
        check: |_source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            let crate::ast::Statement::VocabBlock(query_block) = &function.body[0].node else {
                return Err(format!("expected query vocab block, got {:?}", function.body[0].node).into());
            };
            let crate::ast::Statement::VocabBlock(select_block) = &query_block.body[0].node else {
                return Err(format!("expected SELECT clause block, got {:?}", query_block.body[0].node).into());
            };
            assert_eq!(
                select_block.keyword_binding.clause_body_kind,
                Some(incan_vocab::ClauseBodyKind::ExpressionList)
            );
            assert!(matches!(
                &select_block.body[0].node,
                crate::ast::Statement::VocabExpressionItem(item)
                    if item.alias.as_deref() == Some("total")
                        && item.modifiers.len() == 2
                        && item.modifiers[0].keyword == "for"
                        && matches!(&item.modifiers[0].value.node, crate::ast::Expr::Ident(name) if name == "customer")
                        && item.modifiers[1].keyword == "with"
                        && matches!(&item.modifiers[1].value.node, crate::ast::Expr::Ident(name) if name == "context")
                        && matches!(&item.expr.node, crate::ast::Expr::Call(callee, _, _)
                            if matches!(&callee.node, crate::ast::Expr::Ident(name) if name == "sum"))
            ));
            assert!(matches!(
                &select_block.body[1].node,
                crate::ast::Statement::Expr(expr)
                    if matches!(&expr.node, crate::ast::Expr::Ident(name) if name == "amount")
            ));
            Ok(())
        },
    },
    VocabCase {
        name: "test_expression_desugaring_vocab_block_parses_in_assignment_value",
        source: "import pub::analytics\n\ndef configure() -> None:\n  value = query:\n    FROM orders\n    SELECT:\n      amount as total\n",
        registrations: || {
            let metadata = incan_vocab::VocabRegistration::new()
                .with_surface(
                    incan_vocab::DslSurface::on_import("analytics.query").with_declaration(
                        incan_vocab::DeclarationSurface::named("query")
                            .with_clause_body()
                            .desugars_to_expression()
                            .with_clause(incan_vocab::ClauseSurface::expr("FROM").required())
                            .with_clause(incan_vocab::ClauseSurface::expr_list("SELECT").required()),
                    ),
                )
                .metadata();
            let mut keyword_map = std::collections::HashMap::new();
            keyword_map.insert("analytics".to_string(), metadata.keyword_registrations);
            let mut surface_map = std::collections::HashMap::new();
            surface_map.insert("analytics".to_string(), metadata.dsl_surfaces);
            (keyword_map, Some(surface_map))
        },
        check: |_source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            let crate::ast::Statement::Assignment(assign) = &function.body[0].node else {
                return Err(format!("expected assignment, got {:?}", function.body[0].node).into());
            };
            let crate::ast::Expr::VocabBlock(block) = &assign.value.node else {
                return Err(format!("expected vocab expression block, got {:?}", assign.value.node).into());
            };
            assert_eq!(block.keyword, "query");
            assert!(matches!(
                &block.body[0].node,
                crate::ast::Statement::VocabBlock(from)
                    if from.keyword == "FROM"
                        && matches!(
                            &from.body[0].node,
                            crate::ast::Statement::Expr(expr)
                                if matches!(&expr.node, crate::ast::Expr::Ident(name) if name == "orders")
                        )
            ));
            assert!(matches!(
                &block.body[1].node,
                crate::ast::Statement::VocabBlock(select)
                    if select.keyword == "SELECT"
                        && matches!(
                            &select.body[0].node,
                            crate::ast::Statement::VocabExpressionItem(item)
                                if item.alias.as_deref() == Some("total")
                        )
            ));
            Ok(())
        },
    },
    VocabCase {
        name: "shared_clause_uses_its_declaration_in_one_provider",
        source: "import pub::analytics\n\ndef configure() -> None:\n  a = query one:\n    FROM orders\n  b = query two:\n    FROM amount as total\n",
        registrations: || {
            clause_owner_registrations(&[(
                "analytics",
                &[
                    ("query one", incan_vocab::ClauseSurface::expr("FROM")),
                    ("query two", incan_vocab::ClauseSurface::expr_list("FROM")),
                ],
            )])
        },
        check: |_source, parsed| check_shared_clause_owners(parsed, ["analytics", "analytics"]),
    },
    VocabCase {
        name: "shared_clause_uses_its_declaration_across_providers",
        source: "import pub::first\nimport pub::second\n\ndef configure() -> None:\n  a = query one { FROM orders }\n  b = query two { FROM amount as total }\n",
        registrations: || {
            clause_owner_registrations(&[
                ("first", &[("query one", incan_vocab::ClauseSurface::expr("FROM"))]),
                (
                    "second",
                    &[("query two", incan_vocab::ClauseSurface::expr_list("FROM"))],
                ),
            ])
        },
        check: |_source, parsed| check_shared_clause_owners(parsed, ["first", "second"]),
    },
    VocabCase {
        name: "a_clause_registered_by_another_declaration_stays_a_statement",
        source: "import pub::first\nimport pub::second\n\ndef configure() -> None:\n  value = query two:\n    FROM\n",
        registrations: || {
            clause_owner_registrations(&[
                ("first", &[("query one", incan_vocab::ClauseSurface::expr("FROM"))]),
                ("second", &[("query two", incan_vocab::ClauseSurface::expr("SELECT"))]),
            ])
        },
        check: |source, parsed| {
            let errors = parsed.err().ok_or("expected an ordinary-statement diagnostic")?;
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].message, "Expected a clause in `query`, found a statement");
            let span = errors[0].span;
            assert_eq!(source.get(span.start..span.end), Some("FROM"));
            Ok(())
        },
    },
    VocabCase {
        name: "test_braced_expression_vocab_block_uses_clause_metadata_boundaries",
        source: "import pub::analytics\n\ndef configure() -> None:\n  value = query { FROM orders GROUP BY amount as grouped SELECT total as total }\n",
        registrations: || {
            let metadata = incan_vocab::VocabRegistration::new()
                .with_surface(
                    incan_vocab::DslSurface::on_import("analytics.query").with_declaration(
                        incan_vocab::DeclarationSurface::named("query")
                            .with_clause_body()
                            .desugars_to_expression()
                            .with_clauses([
                                incan_vocab::ClauseSurface::expr("FROM").required(),
                                incan_vocab::ClauseSurface::expr_list("GROUP BY").optional(),
                                incan_vocab::ClauseSurface::expr_list("SELECT").required(),
                            ]),
                    ),
                )
                .metadata();
            let mut keyword_map = std::collections::HashMap::new();
            keyword_map.insert("analytics".to_string(), metadata.keyword_registrations);
            let mut surface_map = std::collections::HashMap::new();
            surface_map.insert("analytics".to_string(), metadata.dsl_surfaces);
            (keyword_map, Some(surface_map))
        },
        check: |_source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            let crate::ast::Statement::Assignment(assign) = &function.body[0].node else {
                return Err(format!("expected assignment, got {:?}", function.body[0].node).into());
            };
            let crate::ast::Expr::VocabBlock(block) = &assign.value.node else {
                return Err(format!("expected vocab expression block, got {:?}", assign.value.node).into());
            };
            assert_eq!(block.body.len(), 3);
            assert!(matches!(
                &block.body[0].node,
                crate::ast::Statement::VocabBlock(from)
                    if from.keyword == "FROM"
                        && matches!(
                            &from.body[0].node,
                            crate::ast::Statement::Expr(expr)
                                if matches!(&expr.node, crate::ast::Expr::Ident(name) if name == "orders")
                        )
            ));
            assert!(matches!(
                &block.body[1].node,
                crate::ast::Statement::VocabBlock(group)
                    if group.keyword == "GROUP"
                        && group.keyword_binding.compound_tokens == vec!["BY".to_string()]
                        && matches!(
                            &group.body[0].node,
                            crate::ast::Statement::VocabExpressionItem(item)
                                if item.alias.as_deref() == Some("grouped")
                        )
            ));
            assert!(matches!(
                &block.body[2].node,
                crate::ast::Statement::VocabBlock(select)
                    if select.keyword == "SELECT"
                        && matches!(
                            &select.body[0].node,
                            crate::ast::Statement::VocabExpressionItem(item)
                                if item.alias.as_deref() == Some("total")
                        )
            ));
            Ok(())
        },
    },
    VocabCase {
        name: "nested_declaration_vocab_preserves_signature_and_keyword_heads",
        source: "from std.interop import c\n\nbinding Fixture:\n    header = \"fixture.h\"\n    link = c.system_library(\"fixture\")\n\n    symbol version(n: int = default_version()) -> c.i32:\n        native = \"fixture_version\"\n\n    enum Status:\n        OK: c.i32 = fixture_status.OK\n\n    struct Pair:\n        native = \"fixture_pair\"\n        left: c.i32 = left\n",
        registrations: || {
            let metadata = incan_vocab::VocabRegistration::new()
                .with_surface(
                    incan_vocab::DslSurface::on_import("std.interop").with_declaration(
                        incan_vocab::DeclarationSurface::named("binding")
                            .with_statement_body()
                            .with_declaration(
                                incan_vocab::DeclarationSurface::named("symbol")
                                    .with_signature_head()
                                    .with_statement_body(),
                            )
                            .with_declaration(incan_vocab::DeclarationSurface::named("enum").with_statement_body())
                            .with_declaration(incan_vocab::DeclarationSurface::named("struct").with_statement_body()),
                    ),
                )
                .metadata();
            let mut keyword_map = std::collections::HashMap::new();
            keyword_map.insert("std.interop".to_string(), metadata.keyword_registrations);
            let mut surface_map = std::collections::HashMap::new();
            surface_map.insert("std.interop".to_string(), metadata.dsl_surfaces);
            (keyword_map, Some(surface_map))
        },
        check: |source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let crate::ast::Declaration::VocabBlock(binding) = &program.declarations[1].node else {
                return Err(format!("expected binding declaration, got {:?}", program.declarations[1].node).into());
            };
            let crate::ast::Statement::VocabBlock(symbol) = &binding.body[2].node else {
                return Err(format!("expected symbol declaration, got {:?}", binding.body[2].node).into());
            };
            assert!(matches!(
                &symbol.signature_head,
                Some(head) if head.name == "version" && head.return_type.is_some()
            ));
            assert!(crate::ast_walk::any_spanned_expr_in_program(&program, |expr, span| {
                matches!(expr, Expr::Call(_, _, _)) && source.get(span.start..span.end) == Some("default_version()")
            }));
            assert!(matches!(
                &binding.body[3].node,
                crate::ast::Statement::VocabBlock(block) if block.keyword == "enum"
            ));
            assert!(matches!(
                &binding.body[4].node,
                crate::ast::Statement::VocabBlock(block) if block.keyword == "struct"
            ));
            Ok(())
        },
    },
    VocabCase {
        name: "test_imported_vocab_keyword_can_still_parse_expression_statement",
        source: "import pub::routes\n\ndef configure() -> None:\n  route(\"/health\")\n",
        registrations: || {
            let mut map = std::collections::HashMap::new();
            map.insert(
                "routes".to_string(),
                vec![incan_vocab::KeywordRegistration {
                    activation: incan_vocab::KeywordActivation::OnImport {
                        namespace: "routes.dsl".to_string(),
                    },
                    keywords: vec![incan_vocab::KeywordSpec {
                        name: "route".to_string(),
                        surface_kind: incan_vocab::KeywordSurfaceKind::BlockDeclaration,
                        compound_tokens: Vec::new(),
                        placement: incan_vocab::KeywordPlacement::TopLevel,
                    }],
                    valid_decorators: Vec::new(),
                }],
            );
            (map, None)
        },
        check: |_source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            assert!(matches!(function.body[0].node, crate::ast::Statement::Expr(_)));
            Ok(())
        },
    },
    VocabCase {
        name: "test_imported_vocab_keyword_can_still_parse_typed_assignment_statement",
        source: "import pub::routes\n\ndef configure() -> None:\n  route: str = \"/health\"\n",
        registrations: || {
            let mut map = std::collections::HashMap::new();
            map.insert(
                "routes".to_string(),
                vec![incan_vocab::KeywordRegistration {
                    activation: incan_vocab::KeywordActivation::OnImport {
                        namespace: "routes.dsl".to_string(),
                    },
                    keywords: vec![incan_vocab::KeywordSpec {
                        name: "route".to_string(),
                        surface_kind: incan_vocab::KeywordSurfaceKind::BlockDeclaration,
                        compound_tokens: Vec::new(),
                        placement: incan_vocab::KeywordPlacement::TopLevel,
                    }],
                    valid_decorators: Vec::new(),
                }],
            );
            (map, None)
        },
        check: |_source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            assert!(matches!(function.body[0].node, crate::ast::Statement::Assignment(_)));
            Ok(())
        },
    },
    VocabCase {
        name: "test_parse_nested_vocab_block_with_in_block_placement",
        source: "import pub::routes\n\ndef configure() -> None:\n  route \"/home\":\n    get:\n      pass\n",
        registrations: || {
            let mut map = std::collections::HashMap::new();
            map.insert(
                "routes".to_string(),
                vec![incan_vocab::KeywordRegistration {
                    activation: incan_vocab::KeywordActivation::OnImport {
                        namespace: "routes.dsl".to_string(),
                    },
                    keywords: vec![
                        incan_vocab::KeywordSpec {
                            name: "route".to_string(),
                            surface_kind: incan_vocab::KeywordSurfaceKind::BlockDeclaration,
                            compound_tokens: Vec::new(),
                            placement: incan_vocab::KeywordPlacement::TopLevel,
                        },
                        incan_vocab::KeywordSpec {
                            name: "get".to_string(),
                            surface_kind: incan_vocab::KeywordSurfaceKind::SubBlock,
                            compound_tokens: Vec::new(),
                            placement: incan_vocab::KeywordPlacement::InBlock(vec!["route".to_string()]),
                        },
                    ],
                    valid_decorators: Vec::new(),
                }],
            );
            (map, None)
        },
        check: |_source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            let crate::ast::Statement::VocabBlock(route_block) = &function.body[0].node else {
                return Err("expected top-level vocab block in function body".into());
            };
            assert!(matches!(route_block.body[0].node, crate::ast::Statement::VocabBlock(_)));
            Ok(())
        },
    },
    VocabCase {
        name: "test_parse_block_context_keyword_surface_as_vocab_block",
        source: "import pub::routes\n\ndef configure() -> None:\n  route \"/home\":\n    middleware auth:\n      pass\n",
        registrations: || {
            let mut map = std::collections::HashMap::new();
            map.insert(
                "routes".to_string(),
                vec![incan_vocab::KeywordRegistration {
                    activation: incan_vocab::KeywordActivation::OnImport {
                        namespace: "routes.dsl".to_string(),
                    },
                    keywords: vec![
                        incan_vocab::KeywordSpec {
                            name: "route".to_string(),
                            surface_kind: incan_vocab::KeywordSurfaceKind::BlockDeclaration,
                            compound_tokens: Vec::new(),
                            placement: incan_vocab::KeywordPlacement::TopLevel,
                        },
                        incan_vocab::KeywordSpec {
                            name: "middleware".to_string(),
                            surface_kind: incan_vocab::KeywordSurfaceKind::BlockContextKeyword,
                            compound_tokens: Vec::new(),
                            placement: incan_vocab::KeywordPlacement::InBlock(vec!["route".to_string()]),
                        },
                    ],
                    valid_decorators: Vec::new(),
                }],
            );
            (map, None)
        },
        check: |_source, parsed| {
            let program = parsed.map_err(|errs| format!("parse errors: {errs:?}"))?;
            let function = match &program.declarations[1].node {
                crate::ast::Declaration::Function(function) => function,
                other => return Err(format!("expected function declaration, got {other:?}").into()),
            };
            let crate::ast::Statement::VocabBlock(route_block) = &function.body[0].node else {
                return Err("expected top-level vocab block in function body".into());
            };
            let crate::ast::Statement::VocabBlock(context_block) = &route_block.body[0].node else {
                return Err("expected nested context vocab block in route body".into());
            };
            assert_eq!(context_block.keyword, "middleware");
            Ok(())
        },
    },
];
