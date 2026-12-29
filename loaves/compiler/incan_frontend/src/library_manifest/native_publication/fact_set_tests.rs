//! One extraction's fact set: its own definitions, and pointers to the definitions other crates' sets hold.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use incan_lang::interop::{RustItemKind, RustItemMetadata, RustVisibility};

use super::write_rust_fact_set;
use crate::loaf_index::LoafIndex;
use crate::rust_abi_cache::{
    LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, RustCrateIdentity, RustForward,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The definition `numbers` holds, and the path `facade` re-exports it under.
const DEFINED: &str = "numbers::VALUE";
const REEXPORTED: &str = "facade::numbers::VALUE";

/// The key of the defining crate's constant.
fn defined_key() -> LibraryDeclarationKey {
    LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Const,
        identity: DEFINED.into(),
    }
}

/// The defining crate's extraction: one public constant, described by the build `crate_id`.
fn numbers(crate_id: &str) -> NativeFacts {
    let mut facts = NativeFacts {
        producer: Some(RustCrateIdentity {
            library: "numbers".into(),
            crate_id: crate_id.into(),
        }),
        ..NativeFacts::new()
    };
    facts.items.insert(
        DEFINED.into(),
        RustItemMetadata {
            canonical_path: DEFINED.into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Constant {
                type_display: "u32".into(),
            },
        },
    );
    facts.declarations.insert(
        DEFINED.into(),
        NativeDeclaration {
            definition: defined_key(),
            defining_library: "numbers".into(),
            alias: None,
            exporting_library: None,
            signature_digest: None,
            body_digest: None,
            references: Vec::new(),
            fields: Vec::new(),
        },
    );
    facts
}

/// The re-exporting crate's extraction, compiled against the build `0000000000000001` of `numbers`.
fn facade() -> NativeFacts {
    NativeFacts {
        producer: Some(RustCrateIdentity {
            library: "facade".into(),
            crate_id: "00000000000000fa".into(),
        }),
        forwards: BTreeMap::from([(
            REEXPORTED.into(),
            RustForward {
                path: DEFINED.into(),
                crate_id: "0000000000000001".into(),
                definition: defined_key(),
            },
        )]),
        ..NativeFacts::new()
    }
}

/// Write each crate's set in its own directory, so no set is found beside another.
fn write(root: &Path, name: &str, facts: &NativeFacts) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let directory = root.join(name);
    std::fs::create_dir(&directory)?;
    let marker = directory.join(format!("{name}.incnlib"));
    write_rust_fact_set(&marker, name, facts)?;
    Ok(marker)
}

/// A followed pointer's origin names the definition, its defining library and the library that re-exports it, by
/// the definition's key and, in a set that holds the path the pointer was recorded with under another key, as an
/// extraction of named paths does, by that path. The follow itself, the missing set and the other build are
/// `loaf_index::forward_tests`.
#[test]
fn a_followed_pointer_names_its_definition_and_exporting_library() -> TestResult {
    let root = tempfile::tempdir()?;
    let facade = write(root.path(), "facade", &facade())?;
    let defining = write(root.path(), "numbers", &numbers("0000000000000001"))?;
    let mut index = LoafIndex::default();
    index.admit_rust_abi_cache(&facade)?;
    index.admit_rust_abi_cache(&defining)?;
    let origin = index.rust_abi_origin(REEXPORTED).ok_or("the pointer has no origin")?;
    assert_eq!(origin.definition, defined_key());
    assert_eq!(origin.defining_library, "numbers");
    assert_eq!(origin.exporting_library.as_deref(), Some("facade"));
    index.validate_demands()?;

    let mut named = numbers("0000000000000001");
    if let Some(declaration) = named.declarations.get_mut(DEFINED) {
        declaration.definition.identity = "numbers::inner::VALUE".into();
    }
    let elsewhere = tempfile::tempdir()?;
    let named = write(elsewhere.path(), "numbers", &named)?;
    let mut index = LoafIndex::default();
    index.admit_rust_abi_cache(&facade)?;
    index.admit_rust_abi_cache(&named)?;
    let item = index
        .rust_abi_item(REEXPORTED)
        .ok_or("the recorded path was not followed")?;
    assert_eq!(item.canonical_path, REEXPORTED);
    assert_eq!(item.definition_path.as_deref(), Some(DEFINED));
    let origin = index
        .rust_abi_origin(REEXPORTED)
        .ok_or("the path route has no origin")?;
    assert_eq!(origin.defining_library, "numbers");
    assert_eq!(origin.exporting_library.as_deref(), Some("facade"));
    index.validate_demands()?;
    Ok(())
}

/// A re-exported type is one pointer: a member of it, such as an associated constant, is read in the set that holds
/// the type, under the type's path there.
#[test]
fn a_member_of_a_reexported_type_reads_in_the_set_that_holds_the_type() -> TestResult {
    let root = tempfile::tempdir()?;
    let (ty, member) = ("numbers::Duration", "numbers::Duration::ZERO");
    let reexported = "facade::Duration";
    let key = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Class,
        identity: ty.into(),
    };
    let mut defining = numbers("0000000000000001");
    for (path, kind) in [
        (ty, RustItemKind::Type(Default::default())),
        (
            member,
            RustItemKind::Constant {
                type_display: "numbers::Duration".into(),
            },
        ),
    ] {
        defining.items.insert(
            path.into(),
            RustItemMetadata {
                canonical_path: path.into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind,
            },
        );
    }
    for (path, definition) in [
        (ty, key.clone()),
        (
            member,
            LibraryDeclarationKey {
                kind: LibraryDeclarationKind::Const,
                identity: member.into(),
            },
        ),
    ] {
        defining.declarations.insert(
            path.into(),
            NativeDeclaration {
                definition,
                defining_library: "numbers".into(),
                alias: None,
                exporting_library: None,
                signature_digest: None,
                body_digest: None,
                references: Vec::new(),
                fields: Vec::new(),
            },
        );
    }
    let mut facts = facade();
    facts.forwards = BTreeMap::from([(
        reexported.into(),
        RustForward {
            path: ty.into(),
            crate_id: "0000000000000001".into(),
            definition: key,
        },
    )]);
    let identity = crate::rust_abi_cache::RustTypeIdentity {
        crate_id: u64::MAX,
        local_id: u64::MAX - 1,
    };
    defining.type_names.definitions.insert(ty.into(), identity);
    defining.type_names.roots.insert(
        "numbers".into(),
        crate::rust_abi_cache::RustPublicRoot {
            crate_id: 12,
            paths: BTreeMap::from([(identity, "Type".into())]),
        },
    );
    // The type-name index is a declared model, and its canonical facts keep the established identity fields.
    let record = super::type_index(&defining.type_names).map_err(|error| error.to_string())?;
    let decoded = internal_models_native::library_native_names::decode(&record.value)?;
    assert_eq!(
        decoded.definitions,
        vec![("numbers::Duration".into(), u64::MAX, u64::MAX - 1)]
    );
    let canonical = internal_models_native::library_fact_values::read_value(&record.value)?;
    let expected = internal_models_native::library_fact_values::project(&serde_json::json!({
        "definitions": [["numbers::Duration", { "crate_id": u64::MAX, "local_id": u64::MAX - 1 }]],
        "roots": [["numbers", 12, [[{ "crate_id": u64::MAX, "local_id": u64::MAX - 1 }, "Type"]]]]
    }))?;
    assert_eq!(canonical, expected);
    let mut unknown = record.value.clone();
    let first = unknown.first_mut().ok_or("type-name index has no form identity")?;
    *first ^= 1;
    let expected_form = internal_models_native::library_native_names::schema()?.0;
    let refusal = internal_models_native::library_native_names::decode(&unknown)
        .err()
        .ok_or("unknown selected type-name form was accepted")?;
    assert!(refusal.contains("native type-name index"));
    assert!(refusal.contains(&hex::encode(&unknown[..32])));
    assert!(refusal.contains(&hex::encode(expected_form)));

    let facade = write(root.path(), "facade", &facts)?;
    let defining = write(root.path(), "numbers", &defining)?;
    let mut index = LoafIndex::default();
    index.admit_rust_abi_cache(&facade)?;
    index.admit_rust_abi_cache(&defining)?;

    let path = format!("{reexported}::ZERO");
    let item = index
        .rust_abi_item(&path)
        .ok_or("the member was not read through the re-export")?;
    assert_eq!(item.canonical_path, path);
    assert_eq!(item.definition_path.as_deref(), Some(member));
    assert!(matches!(item.kind, RustItemKind::Constant { .. }));
    // The member is the defining crate's, reached through the facade's re-export of its type.
    let origin = index.rust_abi_origin(&path).ok_or("the member has no origin")?;
    assert_eq!(origin.defining_library, "numbers");
    assert_eq!(origin.exporting_library.as_deref(), Some("facade"));
    index.validate_demands()?;
    Ok(())
}
