//! A Rust record field whose type holds another Rust record retains that record's layout, so lowering can carry the
//! payload even where the source never reads the record's own fields.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker};
use crate::loaf_index::LoafIndex;
use incan_lang::interop::{RustFieldInfo, RustItemKind, RustItemMetadata, RustTypeInfo, RustTypeShape, RustVisibility};
use std::collections::BTreeMap;
use std::sync::Arc;

/// `demo::Admitted { placement: Option<demo::Placement> }` and `demo::Placement { key: String }`.
fn placement_facts() -> BTreeMap<String, RustItemMetadata> {
    let record = |path: &str, field: RustFieldInfo| {
        (
            path.to_owned(),
            RustItemMetadata {
                canonical_path: path.into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Type(RustTypeInfo {
                    fields: vec![field],
                    ..RustTypeInfo::default()
                }),
            },
        )
    };
    BTreeMap::from([
        record(
            "demo::Admitted",
            RustFieldInfo {
                name: "placement".into(),
                type_display: "core::option::Option<demo::Placement>".into(),
                type_shape: RustTypeShape::Option(Box::new(RustTypeShape::RustPath {
                    path: "demo::Placement".into(),
                    args: Vec::new(),
                })),
            },
        ),
        record(
            "demo::Placement",
            RustFieldInfo {
                name: "key".into(),
                type_display: "alloc::string::String".into(),
                type_shape: RustTypeShape::Str,
            },
        ),
    ])
}

/// Testing an `Option` of a Rust record for `None` retains the record's layout beside its owner's.
#[test]
fn optional_rust_record_field_retains_its_payload_layout() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import Admitted\n\ndef placed(admitted: Admitted) -> bool:\n    return admitted.placement is None\n";
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(&Default::default(), placement_facts());
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let layouts: Vec<&String> = facts.rust.checked_layouts.keys().collect();
    assert!(facts.rust.checked_layouts.contains_key("demo::Admitted"), "{layouts:?}");
    assert!(
        facts.rust.checked_layouts.contains_key("demo::Placement"),
        "{layouts:?}"
    );
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module = super::build_module_seed(&program, &[], &facts, &context);
    let rendered = format!("{:?}", module.bodies);
    assert!(!rendered.contains("unsupported"), "{rendered}");
    Ok(())
}

/// Only a closed record with public fields gets a payload layout: a generic wrapper such as `Box<T>`, whose fields
/// are private, keeps its native representation (release S3's `borrowed_rust_enum_payload` plan refused a retained
/// `Box` layout as an invalid model field declaration).
#[test]
fn generic_wrapper_payload_keeps_no_layout() -> Result<(), Box<dyn std::error::Error>> {
    let source =
        "from rust::demo import Holder\n\ndef held(holder: Holder) -> bool:\n    return holder.inner is None\n";
    let mut facts = placement_facts();
    facts.insert(
        "demo::Holder".to_owned(),
        RustItemMetadata {
            canonical_path: "demo::Holder".into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Type(RustTypeInfo {
                fields: vec![RustFieldInfo {
                    name: "inner".into(),
                    type_display: "core::option::Option<demo::Wrapper<demo::Placement>>".into(),
                    type_shape: RustTypeShape::Option(Box::new(RustTypeShape::RustPath {
                        path: "demo::Wrapper".into(),
                        args: vec![RustTypeShape::RustPath {
                            path: "demo::Placement".into(),
                            args: Vec::new(),
                        }],
                    })),
                }],
                ..RustTypeInfo::default()
            }),
        },
    );
    facts.insert(
        "demo::Wrapper".to_owned(),
        RustItemMetadata {
            canonical_path: "demo::Wrapper".into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Type(RustTypeInfo {
                type_params: vec!["T".into()],
                fields: vec![RustFieldInfo {
                    name: "pointer".into(),
                    type_display: "T".into(),
                    type_shape: RustTypeShape::TypeParam("T".into()),
                }],
                ..RustTypeInfo::default()
            }),
        },
    );
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(&Default::default(), facts);
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let layouts: Vec<&String> = facts.rust.checked_layouts.keys().collect();
    assert!(
        !layouts.iter().any(|layout| layout.starts_with("demo::Wrapper")),
        "{layouts:?}"
    );
    Ok(())
}

/// One Rust record that a crate offers at two public paths, as a record another Loaf published declares it: both
/// paths declare `records::scope::RecordKey`, which the nested path displays by the crate's shorter one.
fn record_at_two_paths() -> Result<LoafIndex, Box<dyn std::error::Error>> {
    use crate::rust_abi_cache::{
        LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, RustAbiCache,
    };
    let item = |path: &str, displayed: Option<&str>| RustItemMetadata {
        canonical_path: path.into(),
        definition_path: displayed.map(str::to_owned),
        visibility: RustVisibility::Public,
        kind: RustItemKind::Type(RustTypeInfo {
            fields: vec![RustFieldInfo {
                name: "value".into(),
                type_display: "i64".into(),
                type_shape: RustTypeShape::Int,
            }],
            ..RustTypeInfo::default()
        }),
    };
    let declared = NativeDeclaration {
        definition: LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Class,
            identity: "records::scope::RecordKey".into(),
        },
        defining_library: "records".into(),
        exporting_library: None,
        alias: None,
        references: Vec::new(),
        fields: Vec::new(),
        signature_digest: None,
        body_digest: None,
    };
    let exported = NativeDeclaration {
        alias: Some(LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Alias,
            identity: "records::RecordKey".into(),
        }),
        ..declared.clone()
    };
    let items = [
        ("records::RecordKey", item("records::RecordKey", None)),
        (
            "records::scope::RecordKey",
            item("records::scope::RecordKey", Some("records::RecordKey")),
        ),
    ];
    let declarations = BTreeMap::from([
        ("records::RecordKey".to_owned(), exported),
        ("records::scope::RecordKey".to_owned(), declared),
    ]);
    let facts = NativeFacts {
        items: items.into_iter().map(|(path, item)| (path.to_owned(), item)).collect(),
        declarations,
        ..NativeFacts::new()
    };
    let mut loaves = LoafIndex::default();
    loaves.add_rust_abi_cache(Arc::new(RustAbiCache::from_facts("records", &facts)?));
    Ok(loaves)
}

/// Fields read through either path of one Rust record name the fields of the one layout the unit retains for it.
#[test]
fn both_paths_of_a_rust_record_share_its_layout() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "from rust::records import RecordKey\nfrom rust::records::scope import RecordKey as ScopedKey\n\ndef total(left: RecordKey, right: ScopedKey) -> int:\n    return left.value + right.value\n",
        "from rust::records::scope import RecordKey\n\ndef total(key: RecordKey) -> int:\n    return key.value\n",
    ] {
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(record_at_two_paths()?));
        let (_, facts, module) = super::seed::seed_with(source, checker)?;
        let layouts: Vec<&String> = facts.rust.checked_layouts.keys().collect();
        assert_eq!(layouts, ["records::RecordKey"]);
        let record = module
            .nominal_declarations
            .iter()
            .find(|declaration| declaration.field_identities.len() == 1)
            .ok_or("missing retained Rust record")?;
        let field = format!("{:?}", record.field_identities[0]);
        let rendered = format!("{:?}", module.bodies);
        assert_eq!(
            rendered.matches(&field).count(),
            source.matches(".value").count(),
            "{rendered}"
        );
        assert!(!rendered.contains("\"scope\""), "{rendered}");
        assert!(!rendered.contains("unsupported"), "{rendered}");
    }
    Ok(())
}
