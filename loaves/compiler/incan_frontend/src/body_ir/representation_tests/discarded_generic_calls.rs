//! A generic call written as a statement discards its value, so a type parameter that nothing else fixes takes `None`
//! there; anywhere else such a call is refused by the checker, and lowering never sees the open parameter.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker, bir};
use crate::loaf_index::LoafIndex;
use incan_lang::interop::{RustFunctionSig, RustItemKind, RustItemMetadata, RustParam, RustVisibility};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The refusal lowering gave an open parameter before the checker settled it.
const OPEN_IN_LOWERING: &str = "unsupported Body IR type TypeVar";

/// A Rust function `demo::fail_t<T>(msg: String) -> T` whose `T` only its result names.
fn failing_loaves() -> LoafIndex {
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([(
            "demo::fail_t".to_owned(),
            RustItemMetadata {
                canonical_path: "demo::fail_t".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Function(RustFunctionSig {
                    receiver_contract: None,
                    type_params: vec!["T".into()],
                    bounds: Vec::new(),
                    params: vec![RustParam {
                        name: Some("msg".into()),
                        type_display: "String".into(),
                    }],
                    return_type: "T".into(),
                    is_async: false,
                    is_unsafe: false,
                }),
            },
        )]),
    );
    loaves
}

/// Check `source` against `demo::fail_t`, returning the checker's errors rendered, or its facts.
fn check(source: &str) -> Result<Result<(crate::ast::Program, TypeChecker), String>, Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(failing_loaves()));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    Ok(match checker.check_test_program(&program) {
        Ok(_) => Ok((program, checker)),
        Err(errors) => Err(format!("{errors:?}")),
    })
}

/// Check and lower `source`, returning the rendered plan of its function `name`.
fn lowered(source: &str, name: &str) -> Result<String, Box<dyn std::error::Error>> {
    let (program, checker) = check(source)??;
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module: bir::BodyIrModule = crate::body_ir::build_body_ir_module(&program, &[], &facts, &context);
    let inputs = incan_lowering::SourceInputs {
        sources: vec![source.to_owned()],
        files: vec!["app.incn".to_owned()],
        ..Default::default()
    };
    let mut published = Vec::new();
    let plan = match incan_lowering::unit_plan(
        std::slice::from_ref(&module),
        &inputs,
        0,
        "library",
        &mut published,
        &mut incan_lowering::PlanAdmissions::default(),
    )? {
        incan_lowering::UnitPlanning::Complete(Some(plan)) => plan,
        incan_lowering::UnitPlanning::Complete(None) => return Err("no plan".into()),
        incan_lowering::UnitPlanning::NeedsRuntime(_, requirements) => {
            return Err(format!("needs runtime {requirements:?}").into());
        }
    };
    let function = plan
        .functions
        .iter()
        .find(|function| function.name == name)
        .ok_or_else(|| format!("missing {name} plan"))?;
    Ok(format!("{:?}", function.blocks))
}

/// The call as an arm of a match written as a statement: the program that refused to lower.
#[test]
fn a_generic_call_as_an_arm_of_a_statement_match_takes_none() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import fail_t\n\ndef check(outcome: Result[None, str]) -> None:\n    \
match outcome:\n        Ok(_) => pass\n        Err(error) => fail_t(error)\n";
    let blocks = lowered(source, "check")?;
    assert!(!blocks.contains(OPEN_IN_LOWERING), "{blocks}");
    assert!(blocks.contains("demo::fail_t"), "{blocks}");
    Ok(())
}

/// The call as an expression statement inside an `if` body, which failed the same way.
#[test]
fn a_generic_call_as_an_expression_statement_takes_none() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import fail_t\n\ndef check(flag: bool) -> None:\n    if flag:\n        \
fail_t(\"bad\")\n";
    let blocks = lowered(source, "check")?;
    assert!(blocks.contains("demo::fail_t"), "{blocks}");
    Ok(())
}

/// Bound to a name with no annotation, the call is no statement: the checker refuses it naming the call and its
/// parameter, with the written forms that fix it.
#[test]
fn a_generic_call_whose_value_is_used_is_refused_naming_the_parameter() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import fail_t\n\ndef check(flag: bool) -> None:\n    if flag:\n        \
reason = fail_t(\"bad\")\n";
    let errors = check(source)?.err().ok_or("the open call was accepted")?;
    assert!(
        errors.contains("Type parameter 'T' of 'fail_t' is not determined"),
        "{errors}"
    );
    assert!(errors.contains("fail_t[...]("), "{errors}");
    assert!(errors.contains("reason: ... = fail_t"), "{errors}");
    Ok(())
}

/// An annotation fixes the parameter, as before.
#[test]
fn an_annotated_binding_fixes_the_parameter() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import fail_t\n\ndef check(flag: bool) -> int:\n    if flag:\n        \
return 1\n    code: int = fail_t(\"bad\")\n    return code\n";
    let blocks = lowered(source, "check")?;
    assert!(!blocks.contains(OPEN_IN_LOWERING), "{blocks}");
    Ok(())
}

/// A source function's type parameter that only its result names takes `None` in a statement too, and is still
/// refused where the value is used.
#[test]
fn a_source_generic_call_as_a_statement_takes_none() -> Result<(), Box<dyn std::error::Error>> {
    let declaration = "def make[T]() -> list[T]:\n    return []\n\n";
    check(&format!("{declaration}def run() -> None:\n    make()\n"))?.map_err(|errors| errors.to_string())?;
    let errors = check(&format!("{declaration}def run() -> None:\n    items = make()\n"))?
        .err()
        .ok_or("the open source call was accepted")?;
    assert!(
        errors.contains("Type parameter 'T' of 'make' is not determined"),
        "{errors}"
    );
    Ok(())
}
