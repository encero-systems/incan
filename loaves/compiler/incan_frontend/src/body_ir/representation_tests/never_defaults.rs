//! A default whose checked type is Never lowers as the call it is: the construction or call that omits it ends there
//! (#3848). Only a default the checker gave no type stays refused.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker, bir};
use crate::loaf_index::LoafIndex;
use incan_lang::interop::{RustFunctionSig, RustItemKind, RustItemMetadata, RustVisibility};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The refusal a default without a usable type fact carries.
const MISSING_FACT: &str = "lacks a usable typecheck fact";

/// A model whose field default does not return, constructed with that field omitted.
const SETTINGS: &str = "from rust::demo import stop\n\nmodel Settings:\n    code: int = stop()\n\n\
def make() -> Settings:\n    return Settings()\n";

/// Check `source` against a Rust function `demo::stop() -> !` and build its Body IR module.
pub(super) fn stopping_module(source: &str) -> Result<bir::BodyIrModule, Box<dyn std::error::Error>> {
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([(
            "demo::stop".to_owned(),
            RustItemMetadata {
                canonical_path: "demo::stop".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Function(RustFunctionSig {
                    receiver_contract: None,
                    type_params: Vec::new(),
                    bounds: Vec::new(),
                    params: Vec::new(),
                    return_type: "!".into(),
                    is_async: false,
                    is_unsafe: false,
                }),
            },
        )]),
    );
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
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
    Ok(crate::body_ir::build_body_ir_module(&program, &[], &facts, &context))
}

/// A model field default of type Never is a deferred computation, and the construction that omits it is complete.
#[test]
fn never_field_default_is_a_computation() -> Result<(), Box<dyn std::error::Error>> {
    let module = stopping_module(SETTINGS)?;
    let rendered = format!("{module:?}");
    assert!(!rendered.contains(MISSING_FACT), "{rendered}");
    assert!(rendered.contains("defaulted_slots: [0]"), "{rendered}");
    Ok(())
}

/// A parameter default of type Never is a deferred computation of the callable it belongs to.
#[test]
fn never_parameter_default_is_a_computation() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import stop\n\ndef pick(code: int = stop()) -> int:\n    return code\n\n\
def run() -> int:\n    return pick()\n";
    let module = stopping_module(source)?;
    let pick = module
        .bodies
        .iter()
        .find(|body| body.name == "pick")
        .ok_or("missing pick body")?;
    assert!(
        matches!(pick.params[0].default, bir::CallableParamDefault::Source(_)),
        "{:?}",
        pick.params[0].default
    );
    let rendered = format!("{module:?}");
    assert!(!rendered.contains(MISSING_FACT), "{rendered}");
    Ok(())
}

/// The construction lowers: the omitted default calls the function that does not return, and its block ends there.
#[test]
fn never_field_default_ends_the_construction_block() -> Result<(), Box<dyn std::error::Error>> {
    let module = stopping_module(SETTINGS)?;
    let inputs = incan_lowering::SourceInputs {
        sources: vec![SETTINGS.to_owned()],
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
    let make = plan
        .functions
        .iter()
        .find(|function| function.name == "make")
        .ok_or("missing make plan")?;
    let blocks = format!("{:?}", make.blocks);
    let stop = blocks
        .find("demo::stop")
        .ok_or_else(|| format!("no call of the default: {blocks}"))?;
    assert!(blocks[stop..].contains("Unreachable"), "{blocks}");
    Ok(())
}
