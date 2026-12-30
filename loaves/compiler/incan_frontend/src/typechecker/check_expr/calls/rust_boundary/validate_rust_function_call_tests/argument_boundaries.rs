//! Argument boundary matching and the parameter shapes recorded for Rust method and function calls.

use super::{
    CallArg, CallableParam, CollectionTypeId, Expr, HashMap, IntLiteral, Literal, NewtypeInfo, NumericTypeId,
    ResolvedType, RustAssociatedTypeBinding, RustFunctionSig, RustParam, RustTraitBound, Span, Spanned, Symbol,
    SymbolKind, TypeChecker, TypeInfo, VariableInfo, collections, numerics,
};

/// A `List[str]` argument structurally matches a `Vec<String>` boundary.
#[test]
fn rust_arg_boundary_accepts_structural_list_to_vec() {
    let checker = TypeChecker::new();
    let arg_ty = ResolvedType::Generic("List".to_string(), vec![ResolvedType::Str]);
    assert!(checker.rust_arg_matches_boundary(&arg_ty, "Vec<String>"));
}

/// Optional arguments match Rust boundaries, and absent literals retain a specialized native parameter's payload.
#[test]
fn rust_arg_boundary_accepts_structural_option_int_to_option_i64() -> Result<(), Box<dyn std::error::Error>> {
    let checker = TypeChecker::new();
    let arg_ty = ResolvedType::Generic("Option".to_string(), vec![ResolvedType::Int]);
    assert!(checker.rust_arg_matches_boundary(&arg_ty, "Option<i64>"));
    for path in ["Option<i64>", "core::option::Option<alloc::sync::Arc<std::fs::File>>"] {
        let mut checker = TypeChecker::new();
        let absent = Spanned::new(Expr::Literal(Literal::None), Span::new(100, 104));
        let expression = Spanned::new(Expr::Paren(Box::new(absent)), Span::new(99, 105));
        let provisional = checker.check_expr(&expression);
        let checked = checker
            .contextual_rust_argument_type(&expression, &provisional, &ResolvedType::RustPath(path.into()))
            .ok_or("an absent native Option has no parameter context")?;
        assert!(checked.option_inner_type().is_some(), "{checked:?}");
        assert!(!checked.has_inference_hole(), "{checked:?}");
        assert!(checker.rust_arg_matches_boundary(&checked, path), "{path}: {checked:?}");
        assert_eq!(checker.body_ir_checked_value_type(expression.span), Some(&checked));
        assert_eq!(checker.body_ir_checked_value_type(Span::new(100, 104)), Some(&checked));
    }
    check_specialized_rust_literal_arguments()?;
    check_native_context_does_not_skip_nested_call();
    check_open_native_context_keeps_literals_open();
    check_free_function_context_reaches_native_constructor()?;
    super::native_variants::check_native_variant_argument_context()?;
    Ok(())
}

/// A closed contextual snapshot is not a newly settled source carrier. A nested factory must still be checked
/// against its owner's specialized parameter so its retained native signature agrees with the source expression.
fn check_native_context_does_not_skip_nested_call() {
    let mut checker = TypeChecker::new();
    let span = Span::new(100, 120);
    let expression = Spanned::new(
        Expr::MethodCall(
            Box::new(Spanned::new(Expr::Ident("Cell".into()), Span::new(100, 104))),
            "new".into(),
            Vec::new(),
            vec![CallArg::Positional(Spanned::new(
                Expr::Literal(Literal::None),
                Span::new(109, 113),
            ))],
        ),
        span,
    );
    let provisional = ResolvedType::Generic("native::Cell".into(), vec![ResolvedType::Unknown]);
    let target = ResolvedType::Generic("native::Cell".into(), vec![ResolvedType::Int]);
    checker.record_expr_type(span, provisional.clone());
    checker.retain_body_ir_value_type(span, target.clone());
    assert!(
        checker
            .retain_rust_argument_carrier(&expression, &provisional, &target)
            .is_none()
    );
    assert_eq!(checker.body_ir_checked_value_type(span), Some(&target));
}

/// Native `_` and foreign binders supply no concrete storage, including inside nested dictionary owners. Signature
/// intake retains their unknown status so a later declared destination can fill them rather than preserve a fake item.
fn check_open_native_context_keeps_literals_open() {
    let mut checker = TypeChecker::new();

    // ---- Intake: underscores remain inference placeholders ----
    for display in ["_", "Vec<_>", "HashMap<_, _>"] {
        let source = checker.resolved_type_from_rust_display(display);
        let native = checker.native_rust_signature_type(display, "");
        let boundary = checker.resolved_rust_boundary_target_from_param_display(display);
        assert!(source.has_inference_hole(), "{display}: {source:?}");
        assert!(native.has_inference_hole(), "{display}: {native:?}");
        assert!(boundary.has_inference_hole(), "{display}: {boundary:?}");
    }

    // ---- Storage: an open native parameter cannot settle an empty source carrier ----
    let value = Spanned::new(Expr::Dict(Vec::new()), Span::new(100, 102));
    let provisional = checker.check_expr(&value);
    for target in [
        ResolvedType::Generic("Dict".into(), vec![ResolvedType::RustPath("_".into()); 2]),
        ResolvedType::Generic(
            "Dict".into(),
            vec![ResolvedType::TypeVar("K".into()), ResolvedType::TypeVar("V".into())],
        ),
    ] {
        assert!(
            checker
                .retain_rust_argument_carrier(&value, &provisional, &target)
                .is_none()
        );
        assert_eq!(checker.body_ir_checked_value_type(value.span), Some(&provisional));
    }

    // ---- Opaque types: inferred element syntax remains open ----
    assert!(checker.rust_inference_value_has_open_native_binder(&ResolvedType::RustPath("[_; 2]".into())));
}

/// Native owner parameters reach constructors through both function/method calls, parentheses and borrow layers.
/// The Loaf facts exercise normal import and call selection without requiring an installed Rust provider.
fn check_free_function_context_reaches_native_constructor() -> Result<(), Box<dyn std::error::Error>> {
    let loaves = std::sync::Arc::new(native_owner_argument_facts());
    for expression in [
        "select[Cell[list[int]]](Cell.new([]))",
        "select[Cell[list[int]]]((Cell.new([])))",
        "borrow[Cell[list[int]]]((Cell.new([])))",
        "Inspect.take(Cell.new([]))",
        "Inspect.take((Cell.new([])))",
        "Inspect.borrow((Cell.new([])))",
        "select[list[Cell[list[int]]]]([Cell.new([])])",
        "select[dict[str, Cell[list[int]]]]({\"cache\": Cell.new([])})",
        "select[tuple[int, Cell[list[int]]]]((1, Cell.new([])))",
    ] {
        // ---- Source: only the outer parameter states the constructor's collection type ----
        let source = format!(
            "from rust::demo import Cell, Inspect, select, borrow\n\ndef main() -> None:\n    value = {expression}\n"
        );
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_loaves(std::sync::Arc::clone(&loaves));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{source}: {errors:?}"))?;

        // ---- Publication: the nested source literal has concrete storage ----
        let start = source.rfind("[]").ok_or("missing constructor literal")?;
        assert_eq!(
            checker.body_ir_checked_value_type(Span::new(start, start + 2)),
            Some(&ResolvedType::Generic("List".into(), vec![ResolvedType::Int]))
        );
    }
    // A computed byte buffer already has storage. A borrowed slice parameter must not recheck its source list's
    // elements as inference-only List[u8] values after signature specialization (the compiler projection-reader case).
    for expression in ["buffers([buffer()])", "Inspect.buffers([buffer()])"] {
        let source = format!(
            "from rust::demo import Inspect, buffer, buffers\n\ndef main() -> None:\n    value = {expression}\n"
        );
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_loaves(std::sync::Arc::clone(&loaves));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{source}: {errors:?}"))?;
    }
    Ok(())
}

/// One generic native owner, a generic function and a nongeneric owner whose methods borrow or own that value.
/// Each checker borrows these immutable facts through one shared Loaf index.
fn native_owner_argument_facts() -> crate::loaf_index::LoafIndex {
    use incan_lang::interop::{RustItemKind, RustItemMetadata, RustMethodSig, RustTypeInfo, RustVisibility};

    // ---- Signatures: the native declarations own their parameter and result binders ----
    let signature = |parameters, argument: &str, result: &str| RustFunctionSig {
        receiver_contract: None,
        type_params: parameters,
        bounds: Vec::new(),
        params: vec![RustParam {
            name: Some("value".into()),
            type_display: argument.into(),
        }],
        return_type: result.into(),
        is_async: false,
        is_unsafe: false,
    };

    // ---- Owners: construction and borrowing use the same declared Cell type ----
    let owner = RustTypeInfo {
        type_params: vec!["T".into()],
        methods: vec![RustMethodSig {
            name: "new".into(),
            impl_type_params: vec!["T".into()],
            impl_self_type: Some("demo::Cell<T>".into()),
            signature: signature(Vec::new(), "T", "Self"),
        }],
        ..RustTypeInfo::default()
    };
    let inspect = RustTypeInfo {
        methods: vec![
            RustMethodSig {
                name: "buffers".into(),
                impl_type_params: Vec::new(),
                impl_self_type: Some("demo::Inspect".into()),
                signature: signature(Vec::new(), "&[Vec<u8>]", "bool"),
            },
            RustMethodSig {
                name: "take".into(),
                impl_type_params: Vec::new(),
                impl_self_type: Some("demo::Inspect".into()),
                signature: signature(Vec::new(), "demo::Cell<Vec<i64>>", "bool"),
            },
            RustMethodSig {
                name: "borrow".into(),
                impl_type_params: Vec::new(),
                impl_self_type: Some("demo::Inspect".into()),
                signature: signature(Vec::new(), "&demo::Cell<Vec<i64>>", "bool"),
            },
        ],
        ..RustTypeInfo::default()
    };

    // ---- Index: every case shares these immutable import facts ----
    let item = |path: &str, kind| {
        (
            path.into(),
            RustItemMetadata {
                canonical_path: path.into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind,
            },
        )
    };
    let mut loaves = crate::loaf_index::LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        std::collections::BTreeMap::from([
            item("demo::Cell", RustItemKind::Type(owner)),
            item("demo::Inspect", RustItemKind::Type(inspect)),
            item(
                "demo::buffer",
                RustItemKind::Function(RustFunctionSig {
                    params: Vec::new(),
                    ..signature(Vec::new(), "", "Vec<u8>")
                }),
            ),
            item(
                "demo::buffers",
                RustItemKind::Function(signature(Vec::new(), "&[Vec<u8>]", "bool")),
            ),
            item(
                "demo::select",
                RustItemKind::Function(signature(vec!["U".into()], "U", "U")),
            ),
            item(
                "demo::borrow",
                RustItemKind::Function(signature(vec!["U".into()], "&U", "bool")),
            ),
        ]),
    );
    loaves
}

/// Generic free calls settle literal storage after explicit arguments bind their inspected parameter, for named and
/// positional slots. This exercises the actual function-call entry point, rather than only its contextual helper.
fn check_specialized_rust_literal_arguments() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ast::Type;

    for (name, literal, boundary) in [
        ("Option", Expr::Literal(Literal::None), "Option<i64>"),
        ("List", Expr::List(Vec::new()), "Vec<i64>"),
    ] {
        for named in [false, true] {
            // ---- Case: an independent literal and argument slot ----
            let mut checker = TypeChecker::new();
            let span = Span::new(100, 104);
            let value = Spanned::new(literal.clone(), span);
            let args = [if named {
                CallArg::Named(Spanned::new("value".into(), Span::new(90, 95)), value)
            } else {
                CallArg::Positional(value)
            }];

            // ---- Signature: the explicit argument fixes the native parameter ----
            let signature = RustFunctionSig {
                receiver_contract: None,
                bounds: Vec::new(),
                type_params: vec!["T".into()],
                params: vec![RustParam {
                    name: Some("value".into()),
                    type_display: "T".into(),
                }],
                return_type: "T".into(),
                is_async: false,
                is_unsafe: false,
            };
            let explicit = [Spanned::new(
                Type::Generic(
                    name.into(),
                    vec![Spanned::new(Type::Simple("int".into()), Span::new(20, 23))],
                ),
                Span::new(10, 24),
            )];

            // ---- Proof: source storage and the result contain no inference holes ----
            let returned = checker.validate_rust_function_call_with_type_arguments(
                "rust::demo::select",
                &signature,
                &explicit,
                &args,
                Span::new(0, 105),
                None,
            );
            assert!(checker.errors.is_empty(), "{name}: {:?}", checker.errors);
            assert!(!returned.has_inference_hole(), "{name}: {returned:?}");
            let checked = checker
                .body_ir_checked_value_type(span)
                .ok_or("missing specialized literal type")?;
            assert!(!checked.has_inference_hole(), "{name}: {checked:?}");
            assert!(
                checker.rust_arg_matches_boundary(checked, boundary),
                "{name}: {checked:?}"
            );
        }
    }
    Ok(())
}

/// A frozen `str`-to-`float` dict does not match a `HashMap<&str, f32>` boundary, where its `float` values would narrow
/// to `f32`.
#[test]
fn rust_arg_boundary_rejects_structural_float_to_f32() {
    let checker = TypeChecker::new();
    let arg_ty = ResolvedType::FrozenDict(Box::new(ResolvedType::Str), Box::new(ResolvedType::Float));
    assert!(!checker.rust_arg_matches_boundary(&arg_ty, "std::collections::HashMap<&str, f32>"));
}

/// An exact-width `i16` argument widens losslessly to an `i64` boundary.
#[test]
fn rust_arg_boundary_accepts_lossless_exact_width_numeric_widening() {
    let checker = TypeChecker::new();
    let arg_ty = ResolvedType::Numeric(NumericTypeId::I16);
    assert!(checker.rust_arg_matches_boundary(&arg_ty, "i64"));
}

/// `isize` and `usize` arguments match their own pointer-sized Rust boundaries.
#[test]
fn rust_arg_boundary_accepts_pointer_sized_numeric_identity() {
    let checker = TypeChecker::new();
    assert!(checker.rust_arg_matches_boundary(&ResolvedType::Numeric(NumericTypeId::ISize), "isize"));
    assert!(checker.rust_arg_matches_boundary(&ResolvedType::Numeric(NumericTypeId::USize), "usize"));
}

/// An `i16` argument does not match an `i8` boundary, which would narrow it.
#[test]
fn rust_arg_boundary_rejects_exact_width_numeric_narrowing() {
    let checker = TypeChecker::new();
    let arg_ty = ResolvedType::Numeric(NumericTypeId::I16);
    assert!(!checker.rust_arg_matches_boundary(&arg_ty, "i8"));
}

/// A `List[str]` argument does not match a `Vec<i64>` boundary: a structural match needs matching element types.
#[test]
fn rust_arg_boundary_rejects_structural_list_str_to_vec_i64() {
    let checker = TypeChecker::new();
    let arg_ty = ResolvedType::Generic("List".to_string(), vec![ResolvedType::Str]);
    assert!(!checker.rust_arg_matches_boundary(&arg_ty, "Vec<i64>"));
}

/// Fixed-array relation binds type and const parameters only from exact concrete lengths, including nested arrays.
#[test]
fn rust_array_inference_retains_only_exact_literal_lengths() {
    let mut checker = TypeChecker::new();
    let type_parameters = vec!["T".to_string()];
    let const_parameters = vec!["N".to_string(), "M".to_string()];
    let mut bindings = HashMap::new();

    checker.infer_rust_array_display_bindings(
        "[[T; M]; N]",
        "rust::[[u8; 8]; 4]",
        "",
        &type_parameters,
        &const_parameters,
        &mut bindings,
    );
    assert_eq!(bindings.get("T"), Some(&ResolvedType::Numeric(NumericTypeId::U8)));
    assert_eq!(bindings.get("M"), Some(&ResolvedType::RustPath("8".to_string())));
    assert_eq!(bindings.get("N"), Some(&ResolvedType::RustPath("4".to_string())));

    checker.infer_rust_array_display_bindings("[u8; N]", "[u8; 32]", "", &[], &const_parameters, &mut bindings);
    assert_eq!(bindings.get("N"), Some(&ResolvedType::Unknown));

    let mut unconstrained = HashMap::new();
    checker.infer_rust_array_display_bindings("[u8; N]", "[u8; M]", "", &[], &const_parameters, &mut unconstrained);
    assert!(!unconstrained.contains_key("N"));
    assert!(TypeChecker::rust_call_arg_wants_owner_expectation(
        &ResolvedType::RustPath("[u8;N]".to_string()),
        &ResolvedType::RustPath("[u8;32]".to_string())
    ));

    let signature = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: vec!["T".to_string()],
        params: Vec::new(),
        return_type: "[T; N]".to_string(),
        is_async: false,
        is_unsafe: false,
    };
    let parameters = TypeChecker::rust_signature_inference_parameters(&signature);
    let inferred = checker.infer_rust_signature_bindings(
        &signature,
        "std::array::from_fn",
        &parameters,
        &[],
        &[],
        Some(&ResolvedType::RustPath("[u8; 32]".to_string())),
    );
    assert_eq!(inferred.get("T"), Some(&ResolvedType::Numeric(NumericTypeId::U8)));
    assert_eq!(inferred.get("N"), Some(&ResolvedType::RustPath("32".to_string())));

    let nested = checker.infer_rust_signature_bindings(
        &signature,
        "std::array::from_fn",
        &parameters,
        &[],
        &[],
        Some(&ResolvedType::RustPath("[[u8; 8]; 4]".to_string())),
    );
    assert_eq!(nested.get("T"), Some(&ResolvedType::RustPath("[u8;8]".to_string())));
    assert_eq!(nested.get("N"), Some(&ResolvedType::RustPath("4".to_string())));

    assert_fixed_array_expectations(&checker);

    assert_callback_array_bindings(&mut checker);
    let retained_span = Span::new(2, 3);
    checker.retain_checked_rust_function("std::array::from_fn", &signature, &inferred, retained_span);
    assert_eq!(
        checker
            .type_info
            .rust
            .checked_calls
            .get(&retained_span)
            .map(|call| &call.return_type),
        Some(&ResolvedType::RustPath("[u8;32]".to_string()))
    );

    assert_unfixed_const_parameter_is_refused(&signature);
}

/// A fixed array inside an `Option` target is an owner expectation with a projected fixed-array expectation; a
/// nested map is not.
fn assert_fixed_array_expectations(checker: &TypeChecker) {
    let option_target = checker.rust_inference_type(
        &ResolvedType::RustPath("std::option::Option<[u8; 32]>".to_string()),
        &[],
    );
    let provisional_option = ResolvedType::Generic(
        "Option".to_string(),
        vec![ResolvedType::RustPath("[u8; N]".to_string())],
    );
    assert_eq!(
        option_target,
        ResolvedType::Generic(
            "Option".to_string(),
            vec![ResolvedType::RustPath("[u8;32]".to_string())],
        )
    );
    assert!(TypeChecker::rust_call_arg_wants_owner_expectation(
        &provisional_option,
        &option_target
    ));
    assert!(TypeChecker::rust_call_arg_wants_projected_fixed_array_expectation(
        &provisional_option,
        &option_target
    ));

    let nested_map = ResolvedType::Generic(
        "Mutex".to_string(),
        vec![ResolvedType::Generic(
            "HashMap".to_string(),
            vec![ResolvedType::Str, ResolvedType::Int],
        )],
    );
    assert!(!TypeChecker::rust_call_arg_wants_projected_fixed_array_expectation(
        &nested_map,
        &nested_map
    ));
}

/// A callback whose `FnMut` output is the array element binds the element and length from a nested array target.
fn assert_callback_array_bindings(checker: &mut TypeChecker) {
    let callback_signature = RustFunctionSig {
        receiver_contract: None,
        bounds: vec![RustTraitBound {
            self_type: "F".to_string(),
            path: "std::ops::FnMut".to_string(),
            type_arguments: vec!["(usize,)".to_string()],
            associated_type_bindings: vec![RustAssociatedTypeBinding {
                name: "Output".to_string(),
                value_path: "T".to_string(),
            }],
        }],
        type_params: vec!["F".to_string(), "T".to_string()],
        params: vec![RustParam {
            name: Some("callback".to_string()),
            type_display: "F".to_string(),
        }],
        return_type: "[T; N]".to_string(),
        is_async: false,
        is_unsafe: false,
    };
    let callback_parameters = TypeChecker::rust_signature_inference_parameters(&callback_signature);
    let callback_args = [CallArg::Positional(Spanned::new(
        Expr::Ident("callback".to_string()),
        Span::new(4, 5),
    ))];
    let provisional_callback = ResolvedType::Function(
        vec![CallableParam::positional(ResolvedType::Numeric(NumericTypeId::USize))],
        Box::new(ResolvedType::RustPath("[T; N]".to_string())),
    );
    let callback_inferred = checker.infer_rust_signature_bindings(
        &callback_signature,
        "std::array::from_fn",
        &callback_parameters,
        &callback_args,
        &[provisional_callback],
        Some(&ResolvedType::RustPath("[[u8; 8]; 4]".to_string())),
    );
    assert_eq!(
        callback_inferred.get("T"),
        Some(&ResolvedType::RustPath("[u8;8]".to_string()))
    );
    assert_eq!(
        callback_inferred.get("N"),
        Some(&ResolvedType::RustPath("4".to_string()))
    );
}

/// An unbound const parameter is provisional inside a call argument and refused once the call completes.
fn assert_unfixed_const_parameter_is_refused(signature: &RustFunctionSig) {
    let mut provisional = TypeChecker::new();
    provisional.call_argument_depth = 1;
    provisional.record_inferred_rust_arguments("std::array::from_fn", signature, &HashMap::new(), Span::new(0, 1));
    assert!(provisional.errors.is_empty());
    assert!(!TypeChecker::rust_signature_const_parameters_are_bound(
        signature,
        &HashMap::new()
    ));

    provisional.call_argument_depth = 0;
    provisional.record_inferred_rust_arguments("std::array::from_fn", signature, &HashMap::new(), Span::new(0, 1));
    assert!(
        provisional
            .errors
            .iter()
            .any(|error| error.message.contains("const parameter `N` is not fixed"))
    );
}

/// A Rust receiver does not satisfy a missing required value parameter.
#[test]
fn rust_method_call_rejects_missing_required_arguments_after_receiver() {
    let mut checker = TypeChecker::new();
    let span = Span::new(0, 1);
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![
            RustParam {
                name: Some("self".to_string()),
                type_display: "&Self".to_string(),
            },
            RustParam {
                name: Some("pattern".to_string()),
                type_display: "&str".to_string(),
            },
        ],
        return_type: "bool".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_method_call("rust::regex::Regex.is_match", &sig, &[], &[], span);

    assert!(
        checker
            .errors
            .iter()
            .any(|e| e.message.contains("rust::regex::Regex.is_match()") && e.message.contains("expects 1 argument")),
        "expected arity diagnostic for missing method arg, errors={:?}",
        checker.errors
    );
}

/// A method's first authored argument is checked after the receiver and names the actual callee and parameter alongside
/// structured mismatch facts.
#[test]
fn rust_method_call_rejects_type_mismatch_after_receiver() {
    let mut checker = TypeChecker::new();
    let span = Span::new(0, 1);
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![
            RustParam {
                name: Some("self".to_string()),
                type_display: "&Self".to_string(),
            },
            RustParam {
                name: Some("pattern".to_string()),
                type_display: "&str".to_string(),
            },
        ],
        return_type: "bool".to_string(),
        is_async: false,
        is_unsafe: false,
    };
    let arg_expr = Spanned::new(Expr::Literal(Literal::Int(IntLiteral::synthetic(123))), span);
    let args = [CallArg::Positional(arg_expr)];
    let arg_types = [ResolvedType::Int];

    let _ = checker.validate_rust_method_call("rust::regex::Regex.is_match", &sig, &args, &arg_types, span);

    assert!(
        checker.errors.iter().any(|error| {
            error.span == span
                && error.message.contains("rust::regex::Regex.is_match")
                && error.message.contains("pattern")
                && error.expected() == Some("&str")
                && error.actual() == Some(numerics::descriptor(NumericTypeId::I64))
        }),
        "expected type mismatch diagnostic for method arg, errors={:?}",
        checker.errors
    );
}

/// A lookup-preserving method accepts a string probe for an inspected String reference without coercing it.
#[test]
fn rust_lookup_preserving_method_accepts_string_probe_for_ref_string_param() {
    let mut checker = TypeChecker::new();
    let span = Span::new(0, 1);
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: vec![incan_lang::interop::RustTraitBound {
            self_type: "K".into(),
            path: "core::borrow::Borrow".into(),
            type_arguments: vec!["String".into()],
            associated_type_bindings: Vec::new(),
        }],
        type_params: Vec::new(),
        params: vec![
            RustParam {
                name: Some("self".to_string()),
                type_display: "&Self".to_string(),
            },
            RustParam {
                name: Some("key".to_string()),
                type_display: "&String".to_string(),
            },
        ],
        return_type: "Option<&i64>".to_string(),
        is_async: false,
        is_unsafe: false,
    };
    let arg_expr = Spanned::new(Expr::Literal(Literal::String("the".to_string())), span);
    let args = [CallArg::Positional(arg_expr)];
    let arg_types = [ResolvedType::Str];

    let _ = checker.validate_rust_method_call("rust::std::collections::HashMap.get", &sig, &args, &arg_types, span);

    assert!(
        checker.errors.is_empty(),
        "expected lookup-preserving rust method call to stay permissive for string probes, errors={:?}",
        checker.errors
    );
    assert!(
        checker.type_info.rust.arg_coercions.is_empty(),
        "expected lookup-preserving rust method call to preserve arg shape without coercion, got {:?}",
        checker.type_info.rust.arg_coercions
    );
}

/// A lookup-preserving generic reference parameter keeps a string probe's original argument shape, and native
/// retention preserves validated written method arguments independently of the receiver's impl binders.
#[test]
fn rust_lookup_preserving_method_accepts_string_probe_for_generic_ref_param() {
    let mut checker = TypeChecker::new();
    let span = Span::new(0, 1);
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: vec![incan_lang::interop::RustTraitBound {
            self_type: "K".into(),
            path: "core::borrow::Borrow".into(),
            type_arguments: vec!["Q".into()],
            associated_type_bindings: Vec::new(),
        }],
        type_params: Vec::new(),
        params: vec![
            RustParam {
                name: Some("self".to_string()),
                type_display: "&Self".to_string(),
            },
            RustParam {
                name: Some("key".to_string()),
                type_display: "&Q".to_string(),
            },
        ],
        return_type: "Option<&i64>".to_string(),
        is_async: false,
        is_unsafe: false,
    };
    let arg_expr = Spanned::new(Expr::Ident("word".to_string()), span);
    let args = [CallArg::Positional(arg_expr)];
    let arg_types = [ResolvedType::Str];

    let _ = checker.validate_rust_method_call("rust::std::collections::HashMap.get", &sig, &args, &arg_types, span);

    assert!(
        checker.errors.is_empty(),
        "expected lookup-preserving generic probe to stay permissive for string probes, errors={:?}",
        checker.errors
    );
    assert!(
        checker.type_info.rust.arg_coercions.is_empty(),
        "expected lookup-preserving generic probe to preserve arg shape without coercion, got {:?}",
        checker.type_info.rust.arg_coercions
    );
    TypeChecker::verify_written_native_method_arguments();
}

/// A `str` argument matches a boundary naming a rusttype newtype whose interop edge and implicit coercion admit it.
#[test]
fn rust_arg_boundary_accepts_rusttype_from_interop_target() {
    let mut checker = TypeChecker::new();
    let span = Span::new(0, 1);
    checker.symbols.define(Symbol {
        name: "Email".to_string(),
        kind: SymbolKind::Type(TypeInfo::Newtype(NewtypeInfo {
            type_params: Vec::new(),
            is_rusttype: true,
            has_interop: true,
            underlying: ResolvedType::Named("RustString".to_string()),
            constraints: Vec::new(),
            implicit_coercion_enabled: true,
            method_rebindings: HashMap::new(),
            traits: Vec::new(),
            trait_adoptions: Vec::new(),
            derives: Vec::new(),
            stored_borrows: None,
            builtin_derives: Vec::new(),
            derive_list_complete: false,
            automatic_derives_listed: false,
            method_aliases: HashMap::new(),
            methods: HashMap::new(),
            method_overloads: HashMap::new(),
        })),
        span,
        scope: 0,
    });

    assert!(
        checker.rust_arg_matches_boundary(&ResolvedType::Str, "Email"),
        "expected `str` to be admitted for rusttype target boundary via `from` interop edge hint"
    );
}

/// A string value is accepted at a Rust function's borrowed String boundary.
#[test]
fn rust_function_call_accepts_string_for_borrowed_string_param() {
    let mut checker = TypeChecker::new();
    let span = Span::new(10, 20);
    let arg_expr = Spanned::new(Expr::Literal(Literal::String("{}".to_string())), span);
    let args = [CallArg::Positional(arg_expr)];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![RustParam {
            name: Some("value".to_string()),
            type_display: "&String".to_string(),
        }],
        return_type: "()".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_function_call("rust::demo::takes_borrowed_string", &sig, &args, span);

    assert!(
        checker.errors.is_empty(),
        "expected borrowed String boundary to admit Incan str, errors={:?}",
        checker.errors
    );
    assert!(
        checker.type_info.rust.arg_coercions.contains_key(&span),
        "expected rust arg coercion metadata for borrowed String boundary"
    );
    let expected = ResolvedType::Ref(Box::new(ResolvedType::RustPath("String".to_string())));
    assert_eq!(
        checker
            .type_info
            .rust
            .arg_coercions
            .get(&span)
            .map(|coercion| &coercion.target_type),
        Some(&expected),
        "borrowed owned Rust params must preserve owned target shape in lowering metadata"
    );
}

/// A string value is accepted at a Rust function's borrowed str boundary.
#[test]
fn rust_function_call_accepts_string_for_borrowed_str_param() {
    let mut checker = TypeChecker::new();
    let span = Span::new(10, 20);
    let arg_expr = Spanned::new(Expr::Literal(Literal::String("{}".to_string())), span);
    let args = [CallArg::Positional(arg_expr)];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![RustParam {
            name: Some("value".to_string()),
            type_display: "&str".to_string(),
        }],
        return_type: "()".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_function_call("rust::demo::takes_borrowed_str", &sig, &args, span);

    assert!(
        checker.errors.is_empty(),
        "expected borrowed str boundary to admit Incan str, errors={:?}",
        checker.errors
    );
    let expected = ResolvedType::Ref(Box::new(ResolvedType::Str));
    assert_eq!(
        checker
            .type_info
            .rust
            .arg_coercions
            .get(&span)
            .map(|coercion| &coercion.target_type),
        Some(&expected),
        "borrowed str params must stay distinct from borrowed owned String params"
    );
}

/// Bytes satisfy an inspected borrowed byte-vector parameter.
#[test]
fn rust_function_call_accepts_bytes_for_borrowed_vec_param() {
    let mut checker = TypeChecker::new();
    let span = Span::new(10, 20);
    let arg_expr = Spanned::new(Expr::Literal(Literal::Bytes(b"abc".to_vec())), span);
    let args = [CallArg::Positional(arg_expr)];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![RustParam {
            name: Some("value".to_string()),
            type_display: "&Vec<u8>".to_string(),
        }],
        return_type: "()".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_function_call("rust::demo::takes_borrowed_vec", &sig, &args, span);

    assert!(
        checker.errors.is_empty(),
        "expected borrowed Vec<u8> boundary to admit Incan bytes, errors={:?}",
        checker.errors
    );
    let expected = ResolvedType::Ref(Box::new(ResolvedType::RustPath("Vec<u8>".to_string())));
    assert_eq!(
        checker
            .type_info
            .rust
            .arg_coercions
            .get(&span)
            .map(|coercion| &coercion.target_type),
        Some(&expected),
        "borrowed owned Rust byte-vector params must preserve owned target shape in lowering metadata"
    );
}

/// A concrete borrowed Rust path keeps its nominal type instead of becoming an unknown-reference diagnostic.
#[test]
fn rust_function_call_accepts_concrete_borrowed_rust_path_param_without_ref_unknown_diagnostic() {
    let mut checker = TypeChecker::new();
    let span = Span::new(10, 20);
    checker.symbols.define(Symbol {
        name: "plan".to_string(),
        kind: SymbolKind::Variable(VariableInfo {
            ty: ResolvedType::RustPath("demo::Plan".to_string()),
            is_mutable: false,
            is_used: false,
        }),
        span,
        scope: 0,
    });

    let arg_expr = Spanned::new(Expr::Ident("plan".to_string()), span);
    let args = [CallArg::Positional(arg_expr)];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![RustParam {
            name: Some("value".to_string()),
            type_display: "&demo::Plan".to_string(),
        }],
        return_type: "()".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_function_call("rust::demo::consume_plan", &sig, &args, span);

    assert!(
        checker.errors.is_empty(),
        "expected concrete borrowed Rust path boundary to typecheck, errors={:?}",
        checker.errors
    );
}

/// An accepted rusttype function argument records the interop conversion required by lowering.
#[test]
fn validate_rust_function_call_records_interop_coercion_for_rusttype_target() {
    let mut checker = TypeChecker::new();
    let span = Span::new(10, 20);
    checker.symbols.define(Symbol {
        name: "Email".to_string(),
        kind: SymbolKind::Type(TypeInfo::Newtype(NewtypeInfo {
            type_params: Vec::new(),
            is_rusttype: true,
            has_interop: true,
            underlying: ResolvedType::Named("RustString".to_string()),
            constraints: Vec::new(),
            implicit_coercion_enabled: true,
            method_rebindings: HashMap::new(),
            traits: Vec::new(),
            trait_adoptions: Vec::new(),
            derives: Vec::new(),
            stored_borrows: None,
            builtin_derives: Vec::new(),
            derive_list_complete: false,
            automatic_derives_listed: false,
            method_aliases: HashMap::new(),
            methods: HashMap::new(),
            method_overloads: HashMap::new(),
        })),
        span,
        scope: 0,
    });

    let arg_expr = Spanned::new(Expr::Literal(Literal::String("alice@example.com".to_string())), span);
    let args = [CallArg::Positional(arg_expr)];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![RustParam {
            name: Some("value".to_string()),
            type_display: "Email".to_string(),
        }],
        return_type: "()".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_function_call("rust::demo::takes_email", &sig, &args, span);

    assert!(
        checker.errors.is_empty(),
        "expected rusttype interop boundary to avoid type mismatch, errors={:?}",
        checker.errors
    );
    assert!(
        checker.type_info.rust.arg_coercions.contains_key(&span),
        "expected rust arg coercion metadata for rusttype target boundary"
    );
}

/// Owned Incan values match generic Rust parameters written bare, borrowed (`&T`, `&TValue`) or as `impl Buf` with or
/// without the space.
#[test]
fn borrowed_generic_rust_function_param_accepts_owned_incan_value() {
    let checker = TypeChecker::new();

    assert!(checker.rust_arg_matches_boundary(&ResolvedType::Named("Payload".to_string()), "T",));
    assert!(checker.rust_arg_matches_boundary(&ResolvedType::Bytes, "impl Buf"));
    assert!(checker.rust_arg_matches_boundary(&ResolvedType::Bytes, "implBuf"));
    assert!(checker.rust_arg_matches_boundary(&ResolvedType::Named("Payload".to_string()), "&T",));
    assert!(checker.rust_arg_matches_boundary(&ResolvedType::Named("Payload".to_string()), "&TValue",));
}

/// A by-value generic Rust method parameter retains its checked concrete argument shape for lowering.
#[test]
fn validate_rust_method_call_records_by_value_generic_param_shape() {
    let mut checker = TypeChecker::new();
    let span = Span::new(30, 40);
    let arg_expr = Spanned::new(Expr::Ident("cursor".to_string()), span);
    let args = [CallArg::Positional(arg_expr)];
    let arg_types = [ResolvedType::RustPath("std::io::Cursor<Vec<u8>>".to_string())];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![RustParam {
            name: Some("buf".to_string()),
            type_display: "T".to_string(),
        }],
        return_type: "demo::FileDescriptorSet".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_method_call("rust::demo::FileDescriptorSet.decode", &sig, &args, &arg_types, span);

    assert!(
        checker.errors.is_empty(),
        "expected by-value Rust generic param to accept the owned argument, got {:?}",
        checker.errors
    );
    assert!(
        checker.type_info.rust.arg_coercions.is_empty(),
        "an owned generic argument must not acquire a borrow coercion: {:?}",
        checker.type_info.rust.arg_coercions
    );
    assert!(
        checker
            .type_info
            .calls
            .call_site_callable_params
            .get(&span)
            .is_some_and(|params| params.len() == 1 && params[0].ty == arg_types[0]),
        "expected the concrete owned Rust generic method parameter, got {:?}",
        checker.type_info.calls.call_site_callable_params
    );
}

/// An inspected owned String method parameter remains by value in the recorded callable signature.
#[test]
fn validate_rust_method_call_records_owned_string_param_shape() {
    let mut checker = TypeChecker::new();
    let span = Span::new(30, 40);
    let arg_expr = Spanned::new(Expr::Ident("value".to_string()), span);
    let args = [CallArg::Positional(arg_expr)];
    let arg_types = [ResolvedType::Str];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![RustParam {
            name: Some("value".to_string()),
            type_display: "String".to_string(),
        }],
        return_type: "demo::Value".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_method_call("rust::demo::Value.string", &sig, &args, &arg_types, span);

    assert!(
        checker.errors.is_empty(),
        "unexpected Rust boundary errors: {:?}",
        checker.errors
    );
    assert!(
        checker
            .type_info
            .calls
            .call_site_callable_params
            .get(&span)
            .is_some_and(|params| params.len() == 1 && params[0].ty == ResolvedType::Str),
        "an inspected by-value String parameter must reach lowering exactly"
    );
}

/// A by-value impl Trait method parameter retains its inferred byte-vector storage without a borrow coercion.
#[test]
fn validate_rust_method_call_records_by_value_impl_trait_param_shape() {
    let mut checker = TypeChecker::new();
    let span = Span::new(30, 40);
    let arg_expr = Spanned::new(Expr::Ident("encoded".to_string()), span);
    let args = [CallArg::Positional(arg_expr)];
    let arg_types = [ResolvedType::Bytes];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![RustParam {
            name: Some("buf".to_string()),
            type_display: "implBuf".to_string(),
        }],
        return_type: "demo::FileDescriptorSet".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_method_call("rust::demo::FileDescriptorSet.decode", &sig, &args, &arg_types, span);

    assert!(
        checker.errors.is_empty(),
        "expected by-value impl Trait Rust param to accept bytes without borrow coercion, got {:?}",
        checker.errors
    );
    assert!(
        checker.type_info.rust.arg_coercions.is_empty(),
        "expected by-value impl Trait Rust param to avoid borrow coercion, got {:?}",
        checker.type_info.rust.arg_coercions
    );
    assert!(
        checker
            .type_info
            .calls
            .call_site_callable_params
            .get(&span)
            .is_some_and(|params| params.len() == 1
                && params[0].ty
                    == ResolvedType::Generic(
                        collections::as_str(CollectionTypeId::List).to_owned(),
                        vec![ResolvedType::Numeric(NumericTypeId::U8)],
                    )),
        "expected the concrete owned byte-vector method parameter, got {:?}",
        checker.type_info.calls.call_site_callable_params
    );
}

/// A borrowed-slice callback preserves the exact inspected Rust parameter displays for lowering.
#[test]
fn validate_rust_method_call_records_borrowed_slice_callback_displays_issue835() {
    let mut checker = TypeChecker::new();
    let span = Span::new(30, 40);
    let callback_span = Span::new(12, 25);
    let callback_expr = Spanned::new(Expr::Ident("write_silence".to_string()), callback_span);
    let args = [CallArg::Positional(callback_expr)];
    let callback_ty = ResolvedType::Function(
        vec![
            CallableParam::positional(ResolvedType::RefMut(Box::new(ResolvedType::Generic(
                "List".to_string(),
                vec![ResolvedType::Numeric(NumericTypeId::F32)],
            )))),
            CallableParam::positional(ResolvedType::Ref(Box::new(ResolvedType::RustPath(
                "demo::OutputCallbackInfo".to_string(),
            )))),
        ],
        Box::new(ResolvedType::Unit),
    );
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![
            RustParam {
                name: Some("self".to_string()),
                type_display: "&self".to_string(),
            },
            RustParam {
                name: Some("callback".to_string()),
                type_display: "impl FnMut(&mut [f32], &demo::OutputCallbackInfo)".to_string(),
            },
        ],
        return_type: "()".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_method_call("rust::demo::Device.run", &sig, &args, &[callback_ty], span);

    assert!(
        checker.errors.is_empty(),
        "expected the borrowed-slice callback to satisfy the Rust method bound, got {:?}",
        checker.errors
    );
    assert_eq!(
        checker.type_info.rust.function_param_type_displays.get("write_silence"),
        Some(&vec!["&mut [f32]".to_string(), "&demo::OutputCallbackInfo".to_string(),]),
        "expected method validation to preserve exact callback parameter displays"
    );
}

/// An accepted rusttype method argument records the same interop conversion as a function argument.
#[test]
fn validate_rust_method_call_records_interop_coercion_for_rusttype_target() {
    let mut checker = TypeChecker::new();
    let span = Span::new(30, 40);
    checker.symbols.define(Symbol {
        name: "Email".to_string(),
        kind: SymbolKind::Type(TypeInfo::Newtype(NewtypeInfo {
            type_params: Vec::new(),
            is_rusttype: true,
            has_interop: true,
            underlying: ResolvedType::Named("RustString".to_string()),
            constraints: Vec::new(),
            implicit_coercion_enabled: true,
            method_rebindings: HashMap::new(),
            traits: Vec::new(),
            trait_adoptions: Vec::new(),
            derives: Vec::new(),
            stored_borrows: None,
            builtin_derives: Vec::new(),
            derive_list_complete: false,
            automatic_derives_listed: false,
            method_aliases: HashMap::new(),
            methods: HashMap::new(),
            method_overloads: HashMap::new(),
        })),
        span,
        scope: 0,
    });

    let arg_expr = Spanned::new(Expr::Literal(Literal::String("alice@example.com".to_string())), span);
    let args = [CallArg::Positional(arg_expr)];
    let arg_types = [ResolvedType::Str];
    let sig = RustFunctionSig {
        receiver_contract: None,
        bounds: Vec::new(),
        type_params: Vec::new(),
        params: vec![
            RustParam {
                name: Some("self".to_string()),
                type_display: "&Self".to_string(),
            },
            RustParam {
                name: Some("value".to_string()),
                type_display: "Email".to_string(),
            },
        ],
        return_type: "()".to_string(),
        is_async: false,
        is_unsafe: false,
    };

    let _ = checker.validate_rust_method_call("rust::demo::EmailService.set_email", &sig, &args, &arg_types, span);

    assert!(
        checker.errors.is_empty(),
        "expected rusttype interop boundary to avoid type mismatch, errors={:?}",
        checker.errors
    );
    assert!(
        checker.type_info.rust.arg_coercions.contains_key(&span),
        "expected rust arg coercion metadata for rust method boundary"
    );
}
