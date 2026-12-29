//! Rust constants read from Incan source.

use super::{
    ResolvedType, RustImportBindingKind, RustItemInfo, RustItemKind, RustItemMetadata, RustVisibility, Span, Symbol,
    SymbolKind, TypeChecker,
};

/// A Rust `&'static str` constant reads as Incan text, while Body IR keeps its native borrow; other constants keep
/// their native type.
#[test]
fn static_text_constants_read_as_incan_text() -> Result<(), Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    let text = Span::new(3, 9);
    let ty = checker.checked_rust_constant(text, "dep::GREETING".into(), "&'static str", "dep::GREETING");
    assert_eq!(ty, ResolvedType::Str);
    assert_eq!(
        checker.type_info.rust.checked_constants.get(&text),
        Some(&"dep::GREETING".to_owned())
    );
    assert_eq!(
        checker.type_info.expressions.body_ir_expr_types.get(&text),
        Some(&ResolvedType::Ref(Box::new(ResolvedType::RustPath("str".into()))))
    );
    let number = Span::new(10, 15);
    let ty = checker.checked_rust_constant(number, "dep::LIMIT".into(), "i64", "dep::LIMIT");
    assert_eq!(ty, ResolvedType::Int);
    assert!(!checker.type_info.expressions.body_ir_expr_types.contains_key(&number));

    // A facade may have collected this exact path before the native provider was demanded. Consumption must use
    // that provider's checked constant facts rather than mistaking the import for a local storage place.
    let path = "dep::GREETING";
    let mut loaves = crate::loaf_index::LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        std::collections::BTreeMap::from([(
            path.to_owned(),
            RustItemMetadata {
                canonical_path: path.into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Constant {
                    type_display: "&'static str".into(),
                },
            },
        )]),
    );
    let mut checker = TypeChecker::new();
    checker.set_loaves(std::sync::Arc::new(loaves));
    checker.symbols.define_import_binding_with_inferred_target(Symbol {
        name: "GREETING".into(),
        kind: SymbolKind::RustItem(RustItemInfo {
            crate_name: "dep".into(),
            path: path.into(),
            binding: RustImportBindingKind::FromImport,
            metadata: None,
        }),
        span: Span::default(),
        scope: 0,
    });
    let source = "model Record:\n    owner: str\n    root: str\n\ndef observe(profile: Borrowed[str], owner: Borrowed[str], root: Borrowed[str]) -> int:\n    return len(profile) + len(owner) + len(root)\n\ndef inspect(seed: Owned[int]) -> int:\n    after = Record(owner=\"owner\", root=\"root\")\n    return observe(GREETING, after.owner, after.root)\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    assert!(
        checker
            .type_info
            .rust
            .checked_constants
            .values()
            .any(|value| value == path)
    );
    let owner = checker
        .type_info
        .protocols
        .explicit_input_flow
        .keys()
        .find(|owner| owner.declaration_name == "inspect")
        .ok_or("missing constant and record argument proof")?;
    assert!(checker.type_info.checked_input_body(owner)?.is_some());
    let shadowed = "def inspect(seed: Owned[int]) -> str:\n    value = \"local\"\n    GREETING: Borrowed[str] = value\n    return GREETING\n";
    let tokens = crate::lexer::lex(shadowed).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut shadowed_checker = TypeChecker::new();
    assert!(
        shadowed_checker.check_test_program(&program).is_err(),
        "a same-named borrowed local acquired constant authority"
    );
    Ok(())
}
