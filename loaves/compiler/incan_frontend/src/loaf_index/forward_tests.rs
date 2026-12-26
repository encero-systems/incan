//! Pointers into other crates' Rust facts: a library's fact set names a re-exported item by its definition in its
//! defining library, and the reader follows it into that library's admitted set.

use super::LoafIndex;
use crate::rust_abi_cache::{
    LibraryDeclarationKey, LibraryDeclarationKind, NativeFacts, RustAbiCache, RustCrateIdentity, RustForward,
};
use incan_lang::interop::{RustItemKind, RustItemMetadata, RustTypeInfo, RustVisibility};
use internal_models_native::rust_fact_sets::{RustSetCrate, published_rust_crates};
use std::collections::BTreeMap;
use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DEFINED: &str = "numbers::U32";
const REEXPORTED: &str = "facade::numbers::U32";

/// A public type alias as the defining library describes it.
fn alias_item(path: &str) -> RustItemMetadata {
    RustItemMetadata {
        canonical_path: path.to_owned(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Type(RustTypeInfo {
            alias_target: Some("numbers::UInt<32>".into()),
            ..RustTypeInfo::default()
        }),
    }
}

/// Where Oven places a library's fact set, so its file name carries the library.
fn set_path(directory: &Path, library: &str) -> std::path::PathBuf {
    crate::rust_abi_cache::graph_fact_set(&directory.join(format!("{library}.incngraph")))
}

/// Write one library's fact set where Oven places it, so its file name carries the library.
fn write_set(directory: &Path, library: &str, facts: &NativeFacts) -> Result<(), Box<dyn std::error::Error>> {
    crate::library_manifest::write_rust_fact_set(&set_path(directory, library), library, facts)?;
    Ok(())
}

/// The re-exporting library's set as this extractor writes it: the path, forwarded to its definition.
fn forwarding_facade() -> NativeFacts {
    NativeFacts {
        forwards: BTreeMap::from([(
            REEXPORTED.to_owned(),
            RustForward {
                path: DEFINED.into(),
                crate_id: "0000000000000001".into(),
                definition: LibraryDeclarationKey {
                    kind: LibraryDeclarationKind::TypeAlias,
                    identity: DEFINED.into(),
                },
            },
        )]),
        ..NativeFacts::default()
    }
}

#[test]
fn a_pointer_reads_the_defining_librarys_facts_under_its_own_spelling() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_set(
        directory.path(),
        "numbers",
        &NativeFacts::from([(DEFINED.to_owned(), alias_item(DEFINED))]),
    )?;
    write_set(directory.path(), "facade", &forwarding_facade())?;
    let mut index = LoafIndex::default();
    index.admit_rust_abi_cache(&set_path(directory.path(), "facade"))?;
    index.admit_rust_abi_cache(&set_path(directory.path(), "numbers"))?;

    let item = index
        .rust_abi_item(REEXPORTED)
        .ok_or("the forwarded path did not resolve")?;

    assert_eq!(item.canonical_path, REEXPORTED);
    assert_eq!(item.definition_path.as_deref(), Some(DEFINED));
    let RustItemKind::Type(info) = &item.kind else {
        return Err("the forwarded item is not a type".into());
    };
    assert_eq!(info.alias_target.as_deref(), Some("numbers::UInt<32>"));
    index.validate_demands()?;
    Ok(())
}

#[test]
fn a_pointer_without_its_defining_set_is_extracted_under_its_own_spelling() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_set(directory.path(), "facade", &forwarding_facade())?;
    let mut index = LoafIndex::default();
    index.admit_rust_abi_cache(&set_path(directory.path(), "facade"))?;

    // No set of `numbers` is admitted: the facade's set does not answer, so the path is uncovered, not refused.
    assert!(index.rust_abi_item(REEXPORTED).is_none());
    index.validate_demands()?;

    // The extraction of uncovered paths describes it as asked, and the lookup reads it there.
    let requested = std::collections::BTreeSet::from([REEXPORTED.to_owned()]);
    let extracted = NativeFacts::from([(REEXPORTED.to_owned(), alias_item(REEXPORTED))]);
    let extraction = RustAbiCache::from_facts("rust_facts", &extracted)?;
    index.add_rust_fact_cache(&requested, std::sync::Arc::new(extraction));
    let item = index
        .rust_abi_item(REEXPORTED)
        .ok_or("the extracted path did not resolve")?;
    assert_eq!(item.canonical_path, REEXPORTED);
    index.validate_demands()?;
    Ok(())
}

/// The defining library's set, as its own extraction names its crate.
fn numbers_set(crate_id: &str) -> NativeFacts {
    NativeFacts {
        producer: Some(RustCrateIdentity {
            library: "numbers".into(),
            crate_id: crate_id.into(),
        }),
        ..NativeFacts::from([(DEFINED.to_owned(), alias_item(DEFINED))])
    }
}

#[test]
fn a_set_names_the_crates_its_pointers_read_in_its_crate_table() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_set(directory.path(), "facade", &forwarding_facade())?;
    let table = published_rust_crates(&set_path(directory.path(), "facade").to_string_lossy())?;
    assert_eq!(table.linked, [RustSetCrate::new("numbers", "0000000000000001")]);
    Ok(())
}

/// The refusal of a pointer into another build of its crate names both builds and the set to rebuild. A reader is
/// shared by every unit of a process, so the check is the unit's: a later unit that admits another build is refused,
/// though an earlier unit already read the pointer through the same reader.
#[test]
fn a_pointer_into_another_build_of_its_crate_is_refused_in_each_unit_that_admits_it() -> TestResult {
    let directory = tempfile::tempdir()?;
    write_set(directory.path(), "facade", &forwarding_facade())?;
    let builds = tempfile::tempdir()?;
    let unit = |crate_id: &str| -> Result<LoafIndex, Box<dyn std::error::Error>> {
        let numbers = builds.path().join(crate_id);
        std::fs::create_dir_all(&numbers)?;
        write_set(&numbers, "numbers", &numbers_set(crate_id))?;
        let mut index = LoafIndex::default();
        index.admit_rust_abi_cache(&set_path(directory.path(), "facade"))?;
        index.admit_rust_abi_cache(&set_path(&numbers, "numbers"))?;
        Ok(index)
    };
    // The build the facade was compiled against answers.
    let first = unit("0000000000000001")?;
    assert!(first.rust_abi_item(REEXPORTED).is_some());
    first.validate_demands()?;

    let second = unit("0000000000000002")?;
    assert!(second.rust_abi_item(REEXPORTED).is_none());
    let error = second
        .validate_demands()
        .err()
        .ok_or("a forward to another build of its crate was accepted")?
        .to_string();
    assert!(
        error.contains("`numbers`")
            && error.contains("0000000000000001")
            && error.contains("0000000000000002")
            && error.contains("rebuild `facade` against the `numbers` this unit links"),
        "{error}"
    );
    Ok(())
}

/// The stable crate id the forwarding sets below name for each standard crate.
const STANDARD_CRATE_ID: u64 = 0xaa;

/// The toolchain's record publications of Rust's standard crates, as the relink writes them: one `<crate>.incnlib`
/// per crate, each holding a public constant `<crate>::VALUE` and recording `crate_id` as the crate's stable id.
fn standard_publications(directory: &Path, crate_id: u64) -> Result<(), Box<dyn std::error::Error>> {
    use crate::rust_abi_cache::{NativeDeclaration, RustPublicRoot};
    let mut facts = NativeFacts::default();
    for library in ["alloc", "core", "std"] {
        let path = format!("{library}::VALUE");
        facts.items.insert(
            path.clone(),
            RustItemMetadata {
                canonical_path: path.clone(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Constant {
                    type_display: "i64".to_owned(),
                },
            },
        );
        facts.declarations.insert(
            path.clone(),
            NativeDeclaration {
                definition: LibraryDeclarationKey {
                    kind: LibraryDeclarationKind::Const,
                    identity: path,
                },
                defining_library: library.to_owned(),
                alias: None,
                exporting_library: None,
                signature_digest: None,
                body_digest: None,
                references: Vec::new(),
                fields: Vec::new(),
            },
        );
        facts.type_names.roots.insert(
            library.to_owned(),
            RustPublicRoot {
                crate_id,
                paths: BTreeMap::new(),
            },
        );
    }
    let requested = std::collections::BTreeSet::from(["alloc".to_owned(), "core".to_owned(), "std".to_owned()]);
    crate::library_manifest::write_rust_library_records(directory, &requested, &facts)?;
    Ok(())
}

/// A unit's index over the toolchain's publications, listed first, then a library's set that forwards
/// `facade::VALUE` to `library`'s constant.
fn forwarding_to_standard(
    directory: &Path,
    library: &str,
    crate_id: u64,
) -> Result<LoafIndex, Box<dyn std::error::Error>> {
    let records = directory.join("rust-abi");
    standard_publications(&records, crate_id)?;
    let facade = NativeFacts {
        forwards: BTreeMap::from([(
            "facade::VALUE".to_owned(),
            RustForward {
                path: format!("{library}::VALUE"),
                crate_id: format!("{STANDARD_CRATE_ID:016x}"),
                definition: LibraryDeclarationKey {
                    kind: LibraryDeclarationKind::Const,
                    identity: format!("{library}::VALUE"),
                },
            },
        )]),
        ..NativeFacts::default()
    };
    write_set(directory, "facade", &facade)?;
    let mut index = LoafIndex::default();
    for standard in ["alloc", "core", "std"] {
        index.admit_rust_abi_cache(&records.join(standard).join(format!("{standard}.incnlib")))?;
    }
    index.admit_rust_abi_cache(&set_path(directory, "facade"))?;
    Ok(index)
}

#[test]
fn a_pointer_into_a_standard_crate_reads_the_toolchains_publication() -> TestResult {
    for library in ["std", "core"] {
        let directory = tempfile::tempdir()?;
        let index = forwarding_to_standard(directory.path(), library, STANDARD_CRATE_ID)?;

        let item = index
            .rust_abi_item("facade::VALUE")
            .ok_or(format!("the path forwarded to `{library}` did not resolve"))?;

        assert_eq!(item.canonical_path, "facade::VALUE");
        assert_eq!(
            item.definition_path.as_deref(),
            Some(format!("{library}::VALUE").as_str())
        );
        index.validate_demands()?;
    }
    // A unit that admits std's publication alone, without the one that holds the toolchain's type-name index, still
    // reads through it, and refuses nothing.
    let directory = tempfile::tempdir()?;
    forwarding_to_standard(directory.path(), "std", STANDARD_CRATE_ID)?;
    let records = directory.path().join("rust-abi");
    let mut index = LoafIndex::default();
    index.admit_rust_abi_cache(&records.join("std").join("std.incnlib"))?;
    index.admit_rust_abi_cache(&set_path(directory.path(), "facade"))?;
    let item = index
        .rust_abi_item("facade::VALUE")
        .ok_or("the path pointing into std alone did not resolve")?;
    assert_eq!(item.definition_path.as_deref(), Some("std::VALUE"));
    index.validate_demands()?;
    Ok(())
}

#[test]
fn a_pointer_into_another_toolchains_standard_crate_names_both_crate_ids() -> TestResult {
    for library in ["std", "core"] {
        let directory = tempfile::tempdir()?;
        let index = forwarding_to_standard(directory.path(), library, 0xbb)?;

        assert!(index.rust_abi_item("facade::VALUE").is_none());

        let error = index
            .validate_demands()
            .err()
            .ok_or(format!("a forward to another build of `{library}` was accepted"))?
            .to_string();
        assert!(
            error.contains(&format!("`{library}`"))
                && error.contains("00000000000000aa")
                && error.contains("00000000000000bb")
                && error.contains(&format!("rebuild `facade` against the `{library}` this unit links")),
            "{error}"
        );
    }
    Ok(())
}

#[test]
fn a_pointer_to_an_item_its_admitted_set_does_not_hold_is_left_uncovered_and_the_rest_reads() -> TestResult {
    const DANGLING: &str = "facade::task::Poll::FINISHED";
    const UNHELD: &str = "std::async_iter::async_iter::<impl std::task::Poll<std::option::Option<T>>>::FINISHED";
    let directory = tempfile::tempdir()?;
    let records = directory.path().join("rust-abi");
    standard_publications(&records, STANDARD_CRATE_ID)?;
    let crate_id = format!("{STANDARD_CRATE_ID:016x}");
    let pointer = |path: &str| RustForward {
        path: path.into(),
        crate_id: crate_id.clone(),
        definition: LibraryDeclarationKey {
            kind: LibraryDeclarationKind::Const,
            identity: path.into(),
        },
    };
    let facade = NativeFacts {
        forwards: BTreeMap::from([
            ("facade::VALUE".to_owned(), pointer("std::VALUE")),
            (DANGLING.to_owned(), pointer(UNHELD)),
        ]),
        ..NativeFacts::default()
    };
    write_set(directory.path(), "facade", &facade)?;
    let mut index = LoafIndex::default();
    for standard in ["alloc", "core", "std"] {
        index.admit_rust_abi_cache(&records.join(standard).join(format!("{standard}.incnlib")))?;
    }
    index.admit_rust_abi_cache(&set_path(directory.path(), "facade"))?;

    // The re-export whose target std's publication does not hold is left uncovered, as a missing set leaves it, and
    // reading it refuses nothing.
    assert!(index.rust_abi_item(DANGLING).is_none());
    index.validate_demands()?;
    // Where a unit uses it, the extraction of uncovered paths describes it as asked, and the lookup reads it there.
    let requested = std::collections::BTreeSet::from([DANGLING.to_owned()]);
    let extracted = NativeFacts::from([(DANGLING.to_owned(), alias_item(DANGLING))]);
    index.add_rust_fact_cache(
        &requested,
        std::sync::Arc::new(RustAbiCache::from_facts("rust_facts", &extracted)?),
    );
    assert_eq!(
        index
            .rust_abi_item(DANGLING)
            .ok_or("the extracted re-export did not resolve")?
            .canonical_path,
        DANGLING
    );
    // The library's other names still resolve.
    let item = index
        .rust_abi_item("facade::VALUE")
        .ok_or("the library's other re-export did not resolve")?;
    assert_eq!(item.definition_path.as_deref(), Some("std::VALUE"));
    index.validate_demands()?;
    // Read directly, the set answers nothing for the re-export: no error is made only to be dropped.
    let sets = vec![
        std::sync::Arc::new(RustAbiCache::open(&set_path(directory.path(), "facade"))?),
        std::sync::Arc::new(RustAbiCache::open(&records.join("std").join("std.incnlib"))?),
    ];
    assert!(sets[0].get(DANGLING, &sets)?.is_none());
    Ok(())
}
