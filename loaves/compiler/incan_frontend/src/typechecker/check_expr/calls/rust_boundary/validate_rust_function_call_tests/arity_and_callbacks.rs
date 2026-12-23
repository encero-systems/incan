//! Rust call arity, callable bounds, and keyword arguments.

use super::{
    CallArg, CallableParam, Expr, HashMap, IntLiteral, Literal, ResolvedType, RustAssociatedTypeBinding,
    RustFunctionSig, RustParam, RustTraitBound, ScopeKind, Span, Spanned, Symbol, SymbolKind, TypeChecker, TypeInfo,
    VariableInfo,
};
use crate::test_rows::{MutRow, run_mut_rows};

/// Keep nested source identities through generic callback substitution and named argument ordering, while
/// rejecting a callback whose input loses the native predicate's exclusive borrow.
fn verify_structured_generic_callback_binding() {
    let mut checker = TypeChecker::new();
    let span = Span::new(100, 180);
    let native_map = ResolvedType::Generic(
        "std::collections::HashMap".into(),
        vec![ResolvedType::Str, ResolvedType::Named("SourceEntry".into())],
    );
    let projected_map = ResolvedType::Generic(
        "Dict".into(),
        vec![ResolvedType::Str, ResolvedType::Named("SourceEntry".into())],
    );
    assert_eq!(checker.rust_inference_type(&native_map, &[]), projected_map);
    let callback = ResolvedType::Function(
        vec![CallableParam::positional(ResolvedType::RefMut(Box::new(
            native_map.clone(),
        )))],
        Box::new(ResolvedType::Bool),
    );
    for (name, ty) in [("entries", native_map.clone()), ("predicate", callback)] {
        checker.symbols.define(Symbol {
            name: name.into(),
            kind: SymbolKind::Variable(VariableInfo {
                ty,
                is_mutable: false,
                is_used: false,
            }),
            span,
            scope: 0,
        });
    }
    let signature = RustFunctionSig {
        receiver_contract: None,
        type_params: vec!["T".into(), "F".into()],
        bounds: vec![RustTraitBound {
            self_type: "F".into(),
            path: "std::ops::FnMut".into(),
            type_arguments: vec!["(&mut T,)".into()],
            associated_type_bindings: vec![RustAssociatedTypeBinding {
                name: "Output".into(),
                value_path: "bool".into(),
            }],
        }],
        params: vec![
            RustParam {
                name: Some("entries".into()),
                type_display: "T".into(),
            },
            RustParam {
                name: Some("predicate".into()),
                type_display: "F".into(),
            },
        ],
        return_type: "bool".into(),
        is_async: false,
        is_unsafe: false,
    };
    let args = [
        CallArg::Named(
            Spanned::new("predicate".into(), span),
            Spanned::new(Expr::Ident("predicate".into()), span),
        ),
        CallArg::Named(
            Spanned::new("entries".into(), span),
            Spanned::new(Expr::Ident("entries".into()), span),
        ),
    ];
    let _ = checker.validate_rust_function_call("rust::demo::visit", &signature, &args, span);
    assert!(
        checker.errors.is_empty(),
        "nested source callback must stay structural: {:?}",
        checker.errors
    );
    let wrong_input = ResolvedType::Function(
        vec![CallableParam::positional(native_map.clone())],
        Box::new(ResolvedType::Bool),
    );
    let bindings = HashMap::from([("T".into(), native_map)]);
    assert!(checker.validate_rust_bound_callable_argument(
        &signature,
        "F",
        &bindings,
        &Spanned::new(Expr::Ident("predicate".into()), span),
        &wrong_input,
    ));
    assert!(
        !checker.errors.is_empty(),
        "an owned callback cannot satisfy an exclusive input"
    );
}

/// Keyword arguments bind by inspected Rust parameter names even when written in another order.
#[test]
fn rust_function_call_binds_keyword_args_by_inspected_param_name() -> Result<(), String> {
    let mut checker = TypeChecker::new();
    let span = Span::new(0, 60);
    let text_span = Span::new(10, 20);
    let count_span = Span::new(30, 31);
    let args = [
        CallArg::Named(
            Spanned::new("text".to_string(), text_span),
            Spanned::new(Expr::Literal(Literal::String("demo".to_string())), text_span),
        ),
        CallArg::Named(
            Spanned::new("count".to_string(), count_span),
            Spanned::new(Expr::Literal(Literal::Int(IntLiteral::synthetic(3))), count_span),
        ),
    ];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![
            RustParam {
                name: Some("count".to_string()),
                type_display: "i64".to_string(),
            },
            RustParam {
                name: Some("text".to_string()),
                type_display: "&str".to_string(),
            },
        ],
        return_type: "()".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_function_call("rust::crate::f", &sig, &args, span);

    assert!(
        checker.errors.is_empty(),
        "expected keyword Rust call args to bind by parameter name, errors={:?}",
        checker.errors
    );
    let recorded = checker
        .type_info
        .calls
        .call_site_callable_params
        .get(&span)
        .ok_or("keyword Rust calls should record exact call-site params for lowering")?;
    let names: Vec<_> = recorded.iter().filter_map(|param| param.name.as_deref()).collect();
    assert_eq!(names, vec!["count", "text"]);
    Ok(())
}

/// Each row checks one Rust call in a fresh checker: arity diagnostics for zero-parameter and short signatures, and
/// which callbacks satisfy a borrowed `FnMut` bound.
#[test]
fn arity_and_callbacks_fresh_checker_cases() {
    let storage = callback_storage_follows_its_native_binder();
    assert!(storage.is_ok(), "{storage:?}");
    run_mut_rows(ARITY_AND_CALLBACKS_FRESH_CHECKER_CASES, TypeChecker::new);
}

const ARITY_AND_CALLBACKS_FRESH_CHECKER_CASES: &[MutRow<TypeChecker, String>] = &[
    // A parameterless Rust function refuses an extra argument with an arity diagnostic.
    MutRow {
        name: "zero_parameter_rust_sig_rejects_extra_arguments",
        check: |mut checker| {
            let span = Span::new(0, 1);
            let arg_expr = Spanned::new(Expr::Literal(Literal::Int(IntLiteral::synthetic(1))), span);
            let args = [CallArg::Positional(arg_expr)];
            let sig = RustFunctionSig {
                receiver_contract: None,
                bounds: Vec::new(),
                type_params: Vec::new(),
                params: Vec::new(),
                return_type: "()".to_string(),
                is_async: false,
                is_unsafe: false,
            };

            let _ = checker.validate_rust_function_call("rust::crate::nop", &sig, &args, span);

            assert!(
                checker.errors.iter().any(|e| {
                    e.message.contains("rust::crate::nop()")
                        && e.message.contains("expects 0 argument")
                        && e.message.contains("got 1")
                }),
                "expected builtin_arity for 0-param Rust call with 1 arg, errors={:?}",
                checker.errors
            );
            Ok(())
        },
    },
    // A Callable literal with unwritten parameter types takes them from the Rust binder's callable bound.
    MutRow {
        name: "untyped_callable_literal_takes_its_binder_inputs",
        check: |mut checker| {
            let source = "def read() -> None:\n    callback = (value) => offset + value\n";
            let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
            let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
            let crate::ast::Declaration::Function(function) = &program.declarations[0].node else {
                return Err("missing function".into());
            };
            let crate::ast::Statement::Assignment(assignment) = &function.body[0].node else {
                return Err("missing Callable literal".into());
            };
            checker.symbols.define(Symbol {
                name: "offset".into(),
                kind: SymbolKind::Variable(VariableInfo {
                    ty: ResolvedType::Int,
                    is_mutable: false,
                    is_used: false,
                }),
                span: Span::new(0, 1),
                scope: 0,
            });
            let sig = RustFunctionSig {
                receiver_contract: None,
                type_params: vec!["F".into()],
                bounds: vec![RustTraitBound {
                    self_type: "F".into(),
                    path: "core::ops::Fn".into(),
                    type_arguments: vec!["(i64,)".into()],
                    associated_type_bindings: vec![RustAssociatedTypeBinding {
                        name: "Output".into(),
                        value_path: "i64".into(),
                    }],
                }],
                params: vec![RustParam {
                    name: Some("callback".into()),
                    type_display: "F".into(),
                }],
                return_type: "i64".into(),
                is_async: false,
                is_unsafe: false,
            };
            let literal = assignment.value.clone();
            let args = [CallArg::Positional(literal.clone())];
            let result = checker.validate_rust_function_call("rust::demo::twice", &sig, &args, literal.span);
            assert!(checker.errors.is_empty(), "{:?}", checker.errors);
            assert_eq!(result, ResolvedType::Int);
            let Some(ResolvedType::Function(inputs, output)) = checker.type_info.expr_type(literal.span) else {
                return Err("the Callable literal has no Callable type".into());
            };
            assert_eq!(
                (
                    inputs.iter().map(|input| &input.ty).collect::<Vec<_>>(),
                    output.as_ref()
                ),
                (vec![&ResolvedType::Int], &ResolvedType::Int)
            );
            Ok(())
        },
    },
    // A callback taking owned values cannot satisfy a Rust FnMut bound requiring borrowed parameters.
    MutRow {
        name: "rust_callable_bound_rejects_by_value_function_for_borrowed_fnmut",
        check: |mut checker| {
            let call_span = Span::new(0, 23);
            let callback_span = Span::new(10, 22);
            let data = ResolvedType::RustPath("demo::Data".to_string());
            let info = ResolvedType::RustPath("demo::OutputCallbackInfo".to_string());
            checker.symbols.define(Symbol {
                name: "write_output".to_string(),
                kind: SymbolKind::Variable(VariableInfo {
                    ty: ResolvedType::Function(
                        vec![CallableParam::positional(data), CallableParam::positional(info)],
                        Box::new(ResolvedType::Unit),
                    ),
                    is_mutable: false,
                    is_used: false,
                }),
                span: callback_span,
                scope: 0,
            });
            let arg_expr = Spanned::new(Expr::Ident("write_output".to_string()), callback_span);
            let args = [CallArg::Positional(arg_expr)];
            let sig = RustFunctionSig {
                receiver_contract: None,
                bounds: Vec::new(),
                type_params: Vec::new(),
                params: vec![RustParam {
                    name: Some("callback".to_string()),
                    type_display: "impl FnMut(&mut demo::Data, &demo::OutputCallbackInfo)".to_string(),
                }],
                return_type: "()".to_string(),
                is_async: false,
                is_unsafe: false,
            };

            let _ = checker.validate_rust_function_call("rust::demo::use_callback", &sig, &args, call_span);

            let diagnostic = concat!(
                "Type mismatch: expected '(BorrowedMut[rust::demo::Data], Borrowed[rust::demo::OutputCallbackInfo]) ",
                "-> Unit', found '(rust::demo::Data, rust::demo::OutputCallbackInfo) -> Unit'",
            );
            assert!(
                checker
                    .errors
                    .iter()
                    .any(|error| error.span == callback_span && error.message == diagnostic),
                "expected a borrowed callback diagnostic before codegen, got {:?}",
                checker.errors
            );
            Ok(())
        },
    },
    // A callback with exactly the inspected borrowed parameters satisfies its Rust FnMut bound.
    MutRow {
        name: "rust_callable_bound_accepts_exact_borrowed_fnmut_function",
        check: |mut checker| {
            let span = Span::new(10, 22);
            let data = ResolvedType::RustPath("demo::Data".to_string());
            let info = ResolvedType::RustPath("demo::OutputCallbackInfo".to_string());
            checker.symbols.define(Symbol {
                name: "write_output".to_string(),
                kind: SymbolKind::Variable(VariableInfo {
                    ty: ResolvedType::Function(
                        vec![
                            CallableParam::positional(ResolvedType::RefMut(Box::new(data))),
                            CallableParam::positional(ResolvedType::Ref(Box::new(info))),
                        ],
                        Box::new(ResolvedType::Unit),
                    ),
                    is_mutable: false,
                    is_used: false,
                }),
                span,
                scope: 0,
            });
            let arg_expr = Spanned::new(Expr::Ident("write_output".to_string()), span);
            let args = [CallArg::Positional(arg_expr)];
            let sig = RustFunctionSig {
                receiver_contract: None,
                bounds: Vec::new(),
                type_params: Vec::new(),
                params: vec![RustParam {
                    name: Some("callback".to_string()),
                    type_display: "impl FnMut(&mut demo::Data, &demo::OutputCallbackInfo)".to_string(),
                }],
                return_type: "()".to_string(),
                is_async: false,
                is_unsafe: false,
            };

            let _ = checker.validate_rust_function_call("rust::demo::use_callback", &sig, &args, span);

            assert!(
                checker.errors.is_empty(),
                "exact borrowed Rust callback should typecheck, got {:?}",
                checker.errors
            );
            verify_structured_generic_callback_binding();
            Ok(())
        },
    },
    // A generic callback placeholder remains admissible while Rust supplies its concrete callable implementation.
    MutRow {
        name: "rust_callable_bound_accepts_generic_placeholder_callback_arg",
        check: |mut checker| {
            let span = Span::new(10, 22);
            checker.symbols.enter_scope(ScopeKind::Function);
            checker.symbols.define(Symbol {
                name: "TaskFn".to_string(),
                kind: SymbolKind::Type(TypeInfo::Builtin),
                span,
                scope: 1,
            });
            checker.symbols.define(Symbol {
                name: "task".to_string(),
                kind: SymbolKind::Variable(VariableInfo {
                    ty: ResolvedType::Named("TaskFn".to_string()),
                    is_mutable: false,
                    is_used: false,
                }),
                span,
                scope: 1,
            });
            let arg_expr = Spanned::new(Expr::Ident("task".to_string()), span);
            let args = [CallArg::Positional(arg_expr)];
            let sig = RustFunctionSig {
                receiver_contract: None,
                bounds: Vec::new(),
                type_params: Vec::new(),
                params: vec![RustParam {
                    name: Some("task".to_string()),
                    type_display: "impl FnOnce() -> T".to_string(),
                }],
                return_type: "()".to_string(),
                is_async: false,
                is_unsafe: false,
            };

            let _ = checker.validate_rust_function_call("rust::demo::spawn_blocking", &sig, &args, span);

            assert!(
                checker.errors.is_empty(),
                "generic placeholder callbacks should keep satisfying generic Rust callable bounds, got {:?}",
                checker.errors
            );
            Ok(())
        },
    },
    // A parameterless Rust function accepts an empty argument list.
    MutRow {
        name: "zero_parameter_rust_sig_allows_no_arguments",
        check: |mut checker| {
            let span = Span::new(0, 1);
            let sig = RustFunctionSig {
                receiver_contract: None,
                bounds: Vec::new(),
                type_params: Vec::new(),
                params: Vec::new(),
                return_type: "()".to_string(),
                is_async: false,
                is_unsafe: false,
            };

            let _ = checker.validate_rust_function_call("rust::crate::nop", &sig, &[], span);

            assert!(
                checker.errors.is_empty(),
                "expected no errors for arity match, got {:?}",
                checker.errors
            );
            Ok(())
        },
    },
    // Missing Rust arguments produce an arity error before parameter-wise validation can truncate the list.
    MutRow {
        name: "too_few_arguments_reports_arity_before_param_zip",
        check: |mut checker| {
            let span = Span::new(0, 1);
            let arg_expr = Spanned::new(Expr::Literal(Literal::Int(IntLiteral::synthetic(1))), span);
            let args = [CallArg::Positional(arg_expr)];
            let sig = RustFunctionSig {
                receiver_contract: None,
                bounds: Vec::new(),
                type_params: Vec::new(),
                params: vec![
                    RustParam {
                        name: Some("a".to_string()),
                        type_display: "i64".to_string(),
                    },
                    RustParam {
                        name: Some("b".to_string()),
                        type_display: "i64".to_string(),
                    },
                ],
                return_type: "()".to_string(),
                is_async: false,
                is_unsafe: false,
            };

            let _ = checker.validate_rust_function_call("rust::crate::f", &sig, &args, span);

            assert!(
                checker
                    .errors
                    .iter()
                    .any(|e| e.message.contains("expects 2 argument") && e.message.contains("got 1")),
                "expected arity error when call has fewer args than Rust params, errors={:?}",
                checker.errors
            );
            Ok(())
        },
    },
];

/// A native return that stores its callback retains the environment at F, independently of its call signature.
fn callback_storage_follows_its_native_binder() -> Result<(), Box<dyn std::error::Error>> {
    completed_native_owners_keep_their_defaults();
    let source = "def read(value: int) -> int:\n    plain = () => 11\n    captured = () => value\n    return plain() + captured()\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let crate::ast::Declaration::Function(function) = &program.declarations[0].node else {
        return Err("missing function".into());
    };
    let signature = RustFunctionSig {
        receiver_contract: None,
        type_params: vec!["F".into()],
        bounds: vec![RustTraitBound {
            self_type: "F".into(),
            path: "core::ops::FnMut".into(),
            type_arguments: vec!["()".into()],
            associated_type_bindings: vec![RustAssociatedTypeBinding {
                name: "Output".into(),
                value_path: "i64".into(),
            }],
        }],
        params: vec![RustParam {
            name: Some("make".into()),
            type_display: "F".into(),
        }],
        return_type: "demo::Kept<F>".into(),
        is_async: false,
        is_unsafe: false,
    };
    for (send, sync) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut signature = signature.clone();
        for (required, path) in [(send, "core::marker::Send"), (sync, "core::marker::Sync")] {
            if required {
                signature.bounds.push(RustTraitBound {
                    self_type: "F".into(),
                    path: path.into(),
                    type_arguments: Vec::new(),
                    associated_type_bindings: Vec::new(),
                });
            }
        }
        for (index, statement) in function.body[..2].iter().enumerate() {
            let crate::ast::Statement::Assignment(assignment) = &statement.node else {
                return Err("missing closure".into());
            };
            let expression = &assignment.value;
            let checked = checker
                .type_info
                .expr_type(expression.span)
                .cloned()
                .ok_or("missing type")?;
            let expected = if index == 0 {
                checked.clone()
            } else {
                ResolvedType::Generic(
                    incan_semantics_core::native_callable_storage(send, sync).into(),
                    vec![checked.clone()],
                )
            };
            let bindings = checker.infer_rust_signature_bindings(
                &signature,
                "demo::keep",
                &signature.type_params,
                &[CallArg::Positional(expression.clone())],
                &[checked],
                None,
            );
            assert_eq!(bindings.get("F"), Some(&expected));
            let retained_span = Span::new(10_000 + index, 10_001 + index);
            checker.retain_checked_rust_function("demo::keep", &signature, &bindings, retained_span);
            let retained = checker
                .type_info
                .rust
                .checked_calls
                .get(&retained_span)
                .ok_or("missing call")?;
            assert_eq!(retained.type_arguments, [expected.clone()]);
            assert_eq!(
                retained.return_type,
                ResolvedType::Generic("demo::Kept".into(), vec![expected])
            );
        }
    }
    Ok(())
}

/// Method selection retains a completed allocator instead of projecting away the native Deref owner.
fn completed_native_owners_keep_their_defaults() {
    let mut checker = TypeChecker::new();
    let byte = ResolvedType::Numeric(incan_lang::lang::types::numerics::NumericTypeId::U8);
    let vector = ResolvedType::Generic("std::vec::Vec".into(), vec![byte.clone()]);
    let allocator = ResolvedType::RustPath("std::alloc::Global".into());
    let info = incan_lang::interop::RustTypeInfo {
        type_params: vec!["T".into(), "A".into()],
        type_param_defaults: vec![None, Some("std::alloc::Global".into())],
        ..Default::default()
    };
    let mut loaves = crate::loaf_index::LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        std::collections::BTreeMap::from([(
            "std::vec::Vec".into(),
            incan_lang::interop::RustItemMetadata {
                canonical_path: "std::vec::Vec".into(),
                definition_path: None,
                visibility: incan_lang::interop::RustVisibility::Public,
                kind: incan_lang::interop::RustItemKind::Type(info.clone()),
            },
        )]),
    );
    checker.set_loaves(std::sync::Arc::new(loaves));
    assert_eq!(
        checker.rust_closed_owner(&vector, &info, "std::vec::Vec"),
        ResolvedType::Generic("std::vec::Vec".into(), vec![byte, allocator])
    );
}
