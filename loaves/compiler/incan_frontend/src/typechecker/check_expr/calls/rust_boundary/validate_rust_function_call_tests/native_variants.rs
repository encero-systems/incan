//! Declared payload context for native enum construction.

use super::{ResolvedType, Span, TypeChecker};

/// Native variants use their declared collection payload and their destination's owner arguments, including named
/// fields written out of declaration order. The synthetic facts retain rustc's default allocator argument.
pub(super) fn check_native_variant_argument_context() -> Result<(), Box<dyn std::error::Error>> {
    for with_callable_metadata in [false, true] {
        check_native_variant_facts(native_variant_facts(with_callable_metadata))?;
    }
    Ok(())
}

/// The callable and enum-layout routes must accept the same declared contexts and refuse the same open payloads.
fn check_native_variant_facts(
    loaves: std::sync::Arc<crate::loaf_index::LoafIndex>,
) -> Result<(), Box<dyn std::error::Error>> {
    // ---- Fields: declared parameters supply concrete payload types ----
    for expression in [
        "Native.Items([])",
        "Native.Alternative(1, [])",
        "Native.Named(payload=[], key=1)",
    ] {
        let source = format!("from rust::demo import Native\n\ndef main() -> None:\n    value = {expression}\n");
        let mut checker = check_native_variant_program(&source, &loaves)?;
        let start = source.rfind("[]").ok_or("missing native collection literal")?;
        assert_eq!(
            checker.body_ir_checked_value_type(Span::new(start, start + 2)),
            Some(&ResolvedType::Generic("List".into(), vec![ResolvedType::Int]))
        );
        checker.assert_retained_test_diagnostics();
    }

    // ---- Destinations: one owner specializes payloads through declared wrappers ----
    for (ty, value) in [
        ("list[int]", "[]"),
        ("dict[str, int]", "{}"),
        ("Option[int]", "None"),
        ("set[int]", "set()"),
        ("tuple[Option[int], list[int]]", "(None, [])"),
        ("Result[list[int], str]", "Ok([])"),
        ("Result[list[int], str]", "Err(\"missing\")"),
        ("list[int]", "list()"),
        ("dict[str, int]", "dict()"),
    ] {
        let source = format!(
            "from rust::demo import Holder, Native\n\ndef main() -> None:\n    value: Holder[{ty}] = Holder.Item({value})\n"
        );
        for destination in [
            format!("Holder[{ty}]"),
            format!("Option[Holder[{ty}]]"),
            format!("Holder[{ty}] | str"),
            format!("Holder[{ty}] | Native"),
        ] {
            let source = source.replace(&format!("value: Holder[{ty}]"), &format!("value: {destination}"));
            let checker = check_native_variant_program(&source, &loaves)?;
            let start = source
                .rfind("Holder.Item(")
                .ok_or("missing native variant construction")?;
            let end = source.rfind(')').ok_or("missing native variant closing parenthesis")? + 1;
            let owner = checker
                .body_ir_checked_value_type(Span::new(start, end))
                .ok_or("missing native owner")?;
            assert!(TypeChecker::is_settled_type_argument(owner), "{destination}: {owner:?}");
        }
    }

    // ---- Inference: authored and peer-supplied owner types remain determined ----
    let source = "from rust::demo import Holder\n\ndef empty[T]() -> Holder[list[T]]:\n    return Holder.Item([])\n";
    let checker = check_native_variant_program(source, &loaves)?;
    let start = source
        .find("Holder.Item(")
        .ok_or("missing generic native construction")?;
    let end = source.rfind(')').ok_or("missing generic native closing parenthesis")? + 1;
    assert!(
        matches!(checker.body_ir_checked_value_type(Span::new(start, end)), Some(ResolvedType::Generic(_, args)) if args.len() == 1),
        "authored type parameters lost their native owner"
    );
    let source = "from rust::demo import Holder\n\ndef main() -> None:\n    value = Holder.Pair(1, [])\n";
    let checker = check_native_variant_program(source, &loaves)?;
    let start = source.rfind("[]").ok_or("missing peer-constrained literal")?;
    assert_eq!(
        checker.body_ir_checked_value_type(Span::new(start, start + 2)),
        Some(&ResolvedType::Generic("List".into(), vec![ResolvedType::Int]))
    );

    // ---- Refusals: absent evidence and ambiguous owners grant no payload type ----
    let source = "from rust::demo import Holder\n\ndef main() -> None:\n    value = Holder.Maybe(None)\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(std::sync::Arc::clone(&loaves));
    let errors = checker
        .check_test_program(&program)
        .err()
        .ok_or("an unbound native payload was accepted")?;
    assert!(
        errors.iter().any(|error| {
            error.stable_code() == Some("INCAN-T0156") || error.message.contains("Could not infer type parameter 'T'")
        }),
        "{errors:?}"
    );
    let source = "from rust::demo import Holder, Native\n\ndef main() -> None:\n    value: Holder[list[int]] | Holder[list[str]] = Holder.Item([])\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    let errors = checker
        .check_test_program(&program)
        .err()
        .ok_or("ambiguous native owner was accepted")?;
    assert!(
        errors.iter().any(|error| {
            error.stable_code() == Some("INCAN-T0156") || error.message.contains("Could not infer type parameter 'T'")
        }),
        "{errors:?}"
    );
    Ok(())
}

/// Native payload metadata includes the default allocator, a named variant and an owner-generic variant.
fn native_variant_facts(with_callable_metadata: bool) -> std::sync::Arc<crate::loaf_index::LoafIndex> {
    use incan_lang::interop::{
        RustItemKind, RustItemMetadata, RustTypeInfo, RustTypeShape, RustVariantInfo, RustVisibility,
    };

    let vector = || RustTypeShape::RustPath {
        path: "alloc::vec::Vec".into(),
        args: vec![
            RustTypeShape::Int,
            RustTypeShape::RustPath {
                path: "alloc::alloc::Global".into(),
                args: Vec::new(),
            },
        ],
    };
    let variant = |name: &str, fields, displays: &[&str], names: &[&str]| RustVariantInfo {
        name: name.into(),
        fields,
        field_type_displays: displays.iter().map(|value| (*value).into()).collect(),
        field_names: names.iter().map(|value| (*value).into()).collect(),
        field_carriers: Vec::new(),
    };
    let item = |path: &str, info| {
        (
            path.into(),
            RustItemMetadata {
                canonical_path: path.into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Type(info),
            },
        )
    };
    let mut loaves = crate::loaf_index::LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        std::collections::BTreeMap::from([
            item(
                "alloc::vec::Vec",
                RustTypeInfo {
                    type_params: vec!["T".into(), "A".into()],
                    type_param_defaults: vec![None, Some("alloc::alloc::Global".into())],
                    ..Default::default()
                },
            ),
            item(
                "demo::Native",
                RustTypeInfo {
                    variants: vec![
                        variant("Items", vec![vector()], &["alloc::vec::Vec<i64>"], &[]),
                        variant(
                            "Alternative",
                            vec![RustTypeShape::Int, vector()],
                            &["i64", "alloc::vec::Vec<i64>"],
                            &[],
                        ),
                        variant(
                            "Named",
                            vec![RustTypeShape::Int, vector()],
                            &["i64", "alloc::vec::Vec<i64>"],
                            &["key", "payload"],
                        ),
                    ],
                    ..Default::default()
                },
            ),
            item(
                "demo::Holder",
                RustTypeInfo {
                    type_params: vec!["T".into()],
                    variants: vec![
                        variant("Item", vec![RustTypeShape::TypeParam("T".into())], &["T"], &[]),
                        variant(
                            "Maybe",
                            vec![RustTypeShape::Option(Box::new(RustTypeShape::TypeParam("T".into())))],
                            &["Option<T>"],
                            &[],
                        ),
                        variant(
                            "Pair",
                            vec![
                                RustTypeShape::TypeParam("T".into()),
                                RustTypeShape::RustPath {
                                    path: "alloc::vec::Vec".into(),
                                    args: vec![RustTypeShape::TypeParam("T".into())],
                                },
                            ],
                            &["T", "Vec<T>"],
                            &[],
                        ),
                    ],
                    ..Default::default()
                },
            ),
        ]),
    );
    if with_callable_metadata {
        add_native_variant_callables(&mut loaves);
    }
    std::sync::Arc::new(loaves)
}

/// Admit the same tuple variants through ordinary native function metadata as well as their enum layout.
fn add_native_variant_callables(loaves: &mut crate::loaf_index::LoafIndex) {
    use incan_lang::interop::{RustFunctionSig, RustItemKind, RustItemMetadata, RustParam, RustVisibility};

    let functions = [
        ("Item", vec!["T"]),
        ("Maybe", vec!["Option<T>"]),
        ("Pair", vec!["T", "Vec<T>"]),
    ]
    .into_iter()
    .map(|(name, parameters)| {
        let path = format!("demo::Holder::{name}");
        let metadata = RustItemMetadata {
            canonical_path: path.clone(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Function(RustFunctionSig {
                receiver_contract: None,
                type_params: vec!["T".into()],
                bounds: Vec::new(),
                params: parameters
                    .into_iter()
                    .map(|display| RustParam {
                        name: None,
                        type_display: display.into(),
                    })
                    .collect(),
                return_type: "demo::Holder<T>".into(),
                is_async: false,
                is_unsafe: false,
            }),
        };
        (path, metadata)
    })
    .collect();
    loaves.add_rust_facts(&Default::default(), functions);
}

/// Check a complete source body with one shared immutable metadata index, so the final publication guard runs.
fn check_native_variant_program(
    source: &str,
    loaves: &std::sync::Arc<crate::loaf_index::LoafIndex>,
) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(std::sync::Arc::clone(loaves));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{source}: {errors:?}"))?;
    Ok(checker)
}
