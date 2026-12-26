//! Text satisfies a Rust `&Path` parameter as a view with no copy; a value of any other builtin type is refused for it
//! by the checker, where an opaque Rust path used to admit it and the build failed.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker, bir};
use crate::loaf_index::LoafIndex;
use incan_lang::interop::{RustFunctionSig, RustItemKind, RustItemMetadata, RustParam, RustTypeInfo, RustVisibility};
use std::collections::BTreeMap;
use std::sync::Arc;

/// A Rust function `demo::set_mode(path: &std::path::Path, mode: u32)`, as the Platform's `set_file_mode` is declared,
/// and the facts of `std::path::Path` itself, which a program reaching the function has as well.
fn path_loaves() -> LoafIndex {
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([
            (
                "std::path::Path".to_owned(),
                RustItemMetadata {
                    canonical_path: "std::path::Path".into(),
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind: RustItemKind::Type(RustTypeInfo::default()),
                },
            ),
            (
                "demo::set_mode".to_owned(),
                RustItemMetadata {
                    canonical_path: "demo::set_mode".into(),
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind: RustItemKind::Function(RustFunctionSig {
                        receiver_contract: None,
                        type_params: Vec::new(),
                        bounds: Vec::new(),
                        params: vec![
                            RustParam {
                                name: Some("path".into()),
                                type_display: "&std::path::Path".into(),
                            },
                            RustParam {
                                name: Some("mode".into()),
                                type_display: "u32".into(),
                            },
                        ],
                        return_type: "()".into(),
                        is_async: false,
                        is_unsafe: false,
                    }),
                },
            ),
        ]),
    );
    loaves
}

/// Check `source` against `demo::set_mode`: the checker and program, or the rendered errors.
fn check(source: &str) -> Result<Result<(crate::ast::Program, TypeChecker), String>, Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(path_loaves()));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    Ok(match checker.check_test_program(&program) {
        Ok(_) => Ok((program, checker)),
        Err(errors) => Err(format!("{errors:?}")),
    })
}

/// Check and lower `source`, returning the rendered plan blocks of its function `name`.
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
    // The driver places held Rust owners, `std::path::Path` here, in their native namespace before planning.
    let mut modules = vec![module];
    for declaration in bir::held_rust_items(&modules) {
        let owner = bir::native_nominal_module(&declaration.canonical).ok_or("a held Rust owner has no module")?;
        let mut native = bir::BodyIrModule::declarations_only(owner);
        native.nominal_declarations.push(declaration);
        modules.push(native);
    }
    let inputs = incan_lowering::SourceInputs {
        sources: std::iter::once(source.to_owned())
            .chain(std::iter::repeat_n(String::new(), modules.len() - 1))
            .collect(),
        files: std::iter::once("app.incn".to_owned())
            .chain(std::iter::repeat_n(String::new(), modules.len() - 1))
            .collect(),
        ..Default::default()
    };
    let mut published = Vec::new();
    let plan = match incan_lowering::unit_plan(
        &modules,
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

/// A text literal and a text parameter are viewed as the Rust path through `AsRef`, with no owned copy.
#[test]
fn text_is_viewed_as_a_rust_path() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import set_mode\n\ndef lock(folder: str) -> None:\n    set_mode(folder, 448)\n    \
set_mode(\"held\", 493)\n";
    let blocks = lowered(source, "lock")?;
    assert_eq!(blocks.matches("core::convert::AsRef::as_ref").count(), 2, "{blocks}");
    Ok(())
}

/// An int is not text and not a Rust path: the checker refuses it, naming the parameter and both types.
#[test]
fn an_int_for_a_rust_path_is_refused_naming_the_parameter() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import set_mode\n\ndef lock() -> None:\n    set_mode(5, 448)\n";
    let errors = check(source)?.err().ok_or("an int was admitted for a Rust path")?;
    assert!(errors.contains("Type mismatch"), "{errors}");
    assert!(errors.contains("The Rust parameter `path` takes"), "{errors}");
    assert!(errors.contains("Pass the path as text"), "{errors}");
    Ok(())
}
