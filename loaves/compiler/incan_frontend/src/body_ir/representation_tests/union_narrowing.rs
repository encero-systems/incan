//! A checked member read keeps its payload projection even when a pattern supplied its union storage.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker, bir};

const DECLARATIONS: &str = "pub model Failure:\n    pub detail: int\n    pub def message(self) -> int:\n        return self.detail\npub def produce() -> Result[int, Failure | str]:\n    return Err(Failure(detail=7))\n";

/// The two reads exercise both a stored field and a receiver whose native signature requires the member type.
fn guarded(body: &str) -> String {
    format!(
        "def inspect() -> int:\n    match produce():\n        Ok(_) => return 0\n        Err(error) =>\n            {body}\n    return 0\n"
    )
}

/// Assert the checker retained a nominal receiver and Body IR projects that receiver from the original union.
fn assert_member_reads(module: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "inspect")
        .ok_or("missing inspect")?;
    let rendered = format!("{:?}", body.block);
    assert!(rendered.contains("UnionMember"), "{rendered}");
    assert!(!rendered.contains("Unsupported"), "{rendered}");
    Ok(())
}

/// Parameters already narrow; the same proof must survive a fresh Result's payload and a union type pattern.
#[test]
fn local_union_reads_keep_the_checked_member() -> Result<(), Box<dyn std::error::Error>> {
    for (form, consumer) in [
        ("parameter", "def inspect(error: Failure | str) -> int:\n    if isinstance(error, Failure):\n        return error.detail + error.message()\n    return 0\n".to_owned()),
        ("result guard", guarded("if isinstance(error, Failure):\n                return error.detail + error.message()")),
        ("type pattern", guarded("match error:\n                Failure(failure) => return failure.detail + failure.message()\n                str(_) => return 0")),
    ] {
        let source = format!("{DECLARATIONS}{consumer}");
        let (_, facts, module) = super::checked_seed(&source)?;
        let offset = source.find(if form == "type pattern" { "failure.detail" } else { "error.detail" }).ok_or("missing read")?;
        let length = if form == "type pattern" { 7 } else { 5 };
        assert!(matches!(facts.expr_type(crate::ast::Span::new(offset, offset + length)), Some(crate::symbols::ResolvedType::Named(_))));
        assert_member_reads(&module).map_err(|why| format!("{form}: {why}"))?;
        let plan = super::borrowed_plans::lowered(&source).map_err(|why| format!("{form}: {why}"))?;
        assert_eq!(super::static_reads::copies(&plan, "inspect")?, 0, "{form}");
    }
    super::union_enum_boundaries::assert_enum_member_boundaries()?;
    Ok(())
}

/// A source module boundary must preserve the same checker-selected projection, without a standard-Loaf exception.
#[test]
fn project_union_reads_keep_the_checked_member() -> Result<(), Box<dyn std::error::Error>> {
    let parse = |source: &str| -> Result<crate::ast::Program, String> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
    };
    let provider = parse(DECLARATIONS)?;
    for body in [
        "match error:\n                Failure(failure) => return failure.detail + failure.message()\n                str(_) => return 0",
        "if isinstance(error, Failure):\n                return error.detail + error.message()",
    ] {
        let source = format!("from failures import Failure, produce\n{}", guarded(body));
        let consumer = parse(&source)?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["consumer".to_owned()]));
        checker
            .check_test_program_with_imports(&consumer, &[("failures", &provider)])
            .map_err(|errors| format!("{errors:?}"))?;
        let facts = checker.into_type_info();
        let providers = ProviderOperationCatalog::new();
        let context = BodyIrContext {
            modules: Default::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
            stored_callable_contracts: None,
        };
        let module = super::build_body_ir_module(&consumer, &["consumer".to_owned()], &facts, &context);
        assert_member_reads(&module)?;
    }
    // A concrete alias selects an instantiated member; a bare generic is not that exact union alternative.
    let provider = parse(
        "pub model Failure[T]:\n    pub detail: T\npub type IntFailure = Failure[int]\n\
         pub def produce() -> Result[int, Failure[int] | str]:\n    return Err(Failure(detail=7))\n",
    )?;
    for (constructor, accepted) in [("IntFailure", true), ("Failure", false)] {
        let source = format!(
            "from failures import Failure, IntFailure, produce\n{}",
            guarded(&format!(
                "match error:\n                {constructor}(item) => return item.detail\n                str(_) => return 0"
            ))
        );
        let consumer = parse(&source)?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["consumer".to_owned()]));
        let result = checker.check_test_program_with_imports(&consumer, &[("failures", &provider)]);
        if accepted {
            result.map_err(|errors| format!("{errors:?}"))?;
        } else {
            let errors = result
                .err()
                .ok_or("a bare generic selected an instantiated union member")?;
            assert!(
                errors
                    .iter()
                    .any(|error| error.message.contains("Constructor pattern 'Failure'")),
                "{errors:?}"
            );
        }
    }
    Ok(())
}

/// Installed namespace metadata supplies the union and the narrowed nominal without importing its implementation.
#[test]
fn published_union_reads_keep_the_checked_member() -> Result<(), Box<dyn std::error::Error>> {
    let source = format!(
        "from std.derives.copying import Failure, produce\n{}",
        guarded("if isinstance(error, Failure):\n                return error.detail + error.message()")
    );
    let (_, _, module) = super::checked_seed_with_standard(&source, "derives.copying", DECLARATIONS)?;
    assert_member_reads(&module)
}

/// Rebinding ends the read refinement; neither a compound condition nor a negated early exit proves a member read.
#[test]
fn unproven_union_reads_are_refused_with_a_type_pattern() -> Result<(), Box<dyn std::error::Error>> {
    for branch in [
        "    if isinstance(error, Failure):\n        error = Failure(detail=9)\n        return error.detail\n    return 0\n",
        "    if isinstance(error, Failure):\n        error = \"other\"\n        return error.message()\n    return 0\n",
        "    if not isinstance(error, Failure):\n        return 0\n    return error.detail\n",
        "    if isinstance(error, Failure) and True:\n        return error.detail\n    return 0\n",
        "    if isinstance(error, Failure) or False:\n        return error.message()\n    return 0\n",
    ] {
        let source = format!("{DECLARATIONS}def inspect(mut error: Failure | str) -> int:\n{branch}");
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let errors = TypeChecker::new()
            .check_test_program(&program)
            .err()
            .ok_or("an unproven member read was accepted")?;
        assert!(
            errors
                .iter()
                .any(|error| error.hints().iter().any(|hint| hint.contains("T(member)"))),
            "{branch}: {errors:?}"
        );
    }
    Ok(())
}
