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
    for (name, target) in [
        ("view_os", "&std::ffi::OsStr"),
        ("own_path", "std::path::PathBuf"),
        ("own_os", "std::ffi::OsString"),
    ] {
        loaves.add_rust_facts(
            &Default::default(),
            BTreeMap::from([(
                format!("demo::{name}"),
                RustItemMetadata {
                    canonical_path: format!("demo::{name}"),
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind: RustItemKind::Function(RustFunctionSig {
                        params: vec![RustParam {
                            name: Some("path".into()),
                            type_display: target.into(),
                        }],
                        return_type: "()".into(),
                        receiver_contract: None,
                        type_params: Vec::new(),
                        bounds: Vec::new(),
                        is_async: false,
                        is_unsafe: false,
                    }),
                },
            )]),
        );
    }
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

/// Refusals name every path parameter and preserve its complete message, notes and remedy at the bad argument.
#[test]
fn an_int_for_a_rust_path_is_refused_naming_the_parameter() -> Result<(), Box<dyn std::error::Error>> {
    for (name, target, suffix) in [
        ("set_mode", "&std::path::Path", ", 448"),
        ("view_os", "&std::ffi::OsStr", ""),
        ("own_path", "std::path::PathBuf", ""),
        ("own_os", "std::ffi::OsString", ""),
    ] {
        let source = format!("from rust::demo import {name}\n\ndef lock() -> None:\n    {name}(5{suffix})\n");
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(path_loaves()));
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let errors = checker
            .check_test_program(&program)
            .err()
            .ok_or("an int was admitted for a path")?;
        let [error] = errors.as_slice() else {
            return Err(format!("unexpected errors: {errors:?}").into());
        };
        assert_eq!(
            error.message,
            format!("Argument 'path' of 'demo::{name}' has type mismatch: expected '{target}', found 'int'")
        );
        assert_eq!(
            error.notes(),
            [format!(
                "The Rust parameter `path` takes `{target}`, and `int` is not one"
            )]
        );
        assert_eq!(
            error.hints(),
            ["Pass text or a text-backed path value; use `str(...)` to make text of another value"]
        );
        assert_eq!(source.get(error.span.start..error.span.end), Some("5"));
    }
    for declaration in [
        "type Number = newtype int\n",
        "model Number:\n    value: int\n",
        "class Number:\n    value: int\n",
        "enum Number:\n    One\n",
    ] {
        for (name, suffix) in [("set_mode", ", 448"), ("view_os", ""), ("own_path", ""), ("own_os", "")] {
            let source = format!(
                "from rust::demo import {name}\n{declaration}\ndef send(value: Number) -> None:\n    {name}(value{suffix})\n"
            );
            assert!(check(&source)?.is_err(), "non-text nominal value admitted: {source}");
        }
    }
    Ok(())
}

/// Text-backed newtypes use their stored text directly at both path views and owned path boundaries.
#[test]
fn text_newtypes_and_owned_paths_have_one_selected_conversion() -> Result<(), Box<dyn std::error::Error>> {
    let mut failures = Vec::new();
    for (name, target) in [
        ("set_mode", "view"),
        ("view_os", "view"),
        ("own_path", "owned"),
        ("own_os", "owned"),
    ] {
        for (declaration, ty) in [
            ("", "str"),
            ("", "FrozenStr"),
            ("type Label[T] = newtype T\n", "Label[str]"),
            ("type Label[T] = newtype T\n", "Label[Label[str]]"),
            ("type Folder = newtype str\n", "Folder"),
            ("type Inner = newtype str\ntype Folder = newtype Inner\n", "Folder"),
        ] {
            for annotation in [ty.to_owned(), format!("Borrowed[{ty}]"), format!("Owned[{ty}]")] {
                let arguments = if name == "set_mode" { "folder, 448" } else { "folder" };
                let source = format!(
                    "from rust::demo import {name}\n{declaration}\ndef send(folder: {annotation}) -> None:\n    {name}({arguments})\n"
                );
                match lowered(&source, "send") {
                    Ok(blocks) => {
                        let adapter = if target == "view" {
                            "core::convert::AsRef::as_ref"
                        } else {
                            "core::convert::From::from"
                        };
                        if blocks.matches(adapter).count() != 1 || blocks.contains("clone") {
                            failures.push(format!("{name}({annotation}): unexpected conversion plan {blocks}"));
                        }
                    }
                    Err(error) => failures.push(format!("{name}({annotation}): {error}")),
                }
            }
        }
    }
    for name in ["set_mode", "view_os", "own_path", "own_os"] {
        let arguments = if name == "set_mode" { "folder, 448" } else { "folder" };
        let source = format!(
            "from rust::demo import {name}\n\ndef keep(folder: Owned[str]) -> str:\n    {name}({arguments})\n    return folder\n"
        );
        if let Err(error) = check(&source)? {
            failures.push(format!("{name} moved its source text: {error}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
