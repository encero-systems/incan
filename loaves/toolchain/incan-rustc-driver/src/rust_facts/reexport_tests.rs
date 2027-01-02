//! A library that re-exports another library's items names them in its own fact set and leaves their description to
//! the defining library's set; a consumer reads them there under the re-exporter's spelling.

use std::fs;
use std::path::{Path, PathBuf};

use incan_driver::check::{CheckOutput, check_unit};
use incan_driver::session::RustFactsSetup;
use incan_driver::unit::UnitDescription;
use incan_frontend::checker_records::GraphBodyRecords;
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::rust_abi_cache::{NoAdmittedSets, RustAbiCache};
use incan_lang::interop::RustItemKind;

use super::declaration_tests::{TestResult, compile};

/// A library of type-level numbers: nominal numbers, a trait they implement, and a type alias naming one value.
const NUMBERS: &str = "pub struct UInt<const N: usize>;\npub trait Unsigned { const USIZE: usize; }\nimpl<const N: usize> Unsigned for UInt<N> { const USIZE: usize = N; }\npub type U32 = UInt<32>;\npub struct Bits;\npub struct Nibble;\nimpl Unsigned for Bits { const USIZE: usize = 8; }\nimpl Unsigned for Nibble { const USIZE: usize = 4; }\nimpl Bits { pub const WIDTH: usize = 8; }\n";

/// A library that re-exports the numbers and implements its own trait for some of them.
const FACADE: &str = "pub use numbers_owner;\npub unsafe trait ArraySize {}\nunsafe impl ArraySize for numbers_owner::U32 {}\nunsafe impl ArraySize for numbers_owner::Bits {}\npub struct Array<U: ArraySize>(core::marker::PhantomData<U>);\nimpl From<Array<numbers_owner::Bits>> for Vec<u8> { fn from(_: Array<numbers_owner::Bits>) -> Self { Vec::new() } }\npub use std::task::Poll;\n";

/// Write one crate's graph and fact set the way Oven does, beside each other.
fn export_graph(
    sysroot: &Path,
    directory: &Path,
    name: &str,
    source: &str,
    externs: &[(&str, &Path)],
) -> TestResult<PathBuf> {
    fs::create_dir_all(directory)?;
    let input = directory.join(format!("{name}.rs"));
    fs::write(&input, source)?;
    let graph = directory.join(format!("{name}.incngraph"));
    let mut arguments = vec![
        graph.display().to_string(),
        directory.display().to_string(),
        "--sysroot".into(),
        sysroot.display().to_string(),
        format!("--crate-name={name}"),
        "--crate-type=rlib".into(),
        "--edition=2024".into(),
    ];
    for (crate_name, rlib) in externs {
        arguments.push(format!("--extern={crate_name}={}", rlib.display()));
    }
    arguments.push(input.display().to_string());
    crate::rust_codegraph::export(&arguments)?;
    Ok(incan_frontend::rust_abi_cache::graph_fact_set(
        &graph.with_extension("incngraph"),
    ))
}

/// The two fact sets, written from the same source a consumer links.
struct Sets {
    owner: PathBuf,
    facade: PathBuf,
}

/// Write the owner crate's fact set and the facade's, which links the owner's library, under `directory`.
fn sets(directory: &Path) -> TestResult<Sets> {
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let rlib = compile(&sysroot, &directory.join("owner-rlib"), "numbers_owner", NUMBERS, &[])?;
    let owner = export_graph(&sysroot, &directory.join("owner"), "numbers_owner", NUMBERS, &[])?;
    let facade = export_graph(
        &sysroot,
        &directory.join("facade"),
        "array_facade",
        FACADE,
        &[("numbers_owner", &rlib)],
    )?;
    Ok(Sets { owner, facade })
}

#[test]
fn a_reexported_library_is_forwarded_and_never_described_again() -> TestResult {
    let root = tempfile::tempdir()?;
    let sets = sets(root.path())?;
    let facade = RustAbiCache::open(&sets.facade)?;
    // The facade names the re-exported items; their facts stay in the owner's set.
    for path in [
        "array_facade::numbers_owner::U32",
        "array_facade::numbers_owner::UInt",
        "array_facade::numbers_owner::Unsigned",
    ] {
        assert!(facade.contains(path), "{path} is not named by the re-exporter");
        // Without the owner's set, the re-exporter's set does not answer the path: it is left for extraction.
        assert!(
            facade.get(path, &NoAdmittedSets)?.is_none(),
            "{path}: a forwarded path was described in the re-exporter's set"
        );
    }
    // Its own trait still lists its implementation for the foreign number.
    let RustItemKind::Trait(size) = facade
        .get("array_facade::ArraySize", &NoAdmittedSets)?
        .ok_or("missing the facade's own trait")?
        .kind
    else {
        return Err("ArraySize is not a trait".into());
    };
    assert!(
        size.implementations
            .iter()
            .any(|implementation| implementation.self_type == "numbers_owner::UInt<32>"),
        "{:?}",
        size.implementations
    );
    // The facade's own type still lists the standard implementations that apply to it, read through its own set.
    let RustItemKind::Type(array) = facade
        .get("array_facade::Array", &NoAdmittedSets)?
        .ok_or("missing the facade's own type")?
        .kind
    else {
        return Err("Array is not a type".into());
    };
    let listed = array
        .implemented_traits
        .iter()
        .map(|implemented| implemented.path.as_str())
        .collect::<Vec<_>>();
    assert!(listed.iter().any(|path| path.ends_with("::From")), "{listed:?}");
    let owner = RustAbiCache::open(&sets.owner)?;
    let RustItemKind::Type(bits) = owner
        .get("numbers_owner::Bits", &NoAdmittedSets)?
        .ok_or("missing the owner's number")?
        .kind
    else {
        return Err("Bits is not a type".into());
    };
    assert!(
        bits.implemented_traits
            .iter()
            .any(|implemented| implemented.path == "numbers_owner::Unsigned")
    );
    Ok(())
}

/// Check a consumer program against both sets, as a unit that declares the facade crate.
fn check_consumer(root: &Path, sets: &Sets, program: &str) -> TestResult<CheckOutput> {
    let source = root.join("main.incn");
    fs::write(&source, program)?;
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let described = internal_models_native::UnitRecord {
        kind: "program".into(),
        source: text(&source),
        project_root: text(root),
        source_root: text(root),
        package: "numbers_consumer".into(),
        version: "0.1.0".into(),
        profile: "release".into(),
        rust_crates: vec!["array_facade".into()],
        rust_abi: vec![text(&sets.facade), text(&sets.owner)],
        ..Default::default()
    };
    let unit = UnitDescription::from_record(described, &root.join("main.unit")).map_err(|error| error.message)?;
    let rust = RustFactsSetup {
        caches: vec![sets.facade.clone(), sets.owner.clone()],
        local_headers: None,
    };
    let (report, _) = check_unit(&unit, &rust, GraphBodyRecords::default()).map_err(|error| error.message)?;
    Ok(report)
}

/// The consumer's diagnostic text, for a failed assertion.
fn diagnostics(report: &CheckOutput) -> String {
    format!("{:?} {:?}", report.human_message, report.json)
}

#[test]
fn a_consumer_reads_a_reexported_item_through_the_defining_set() -> TestResult {
    let root = tempfile::tempdir()?;
    let sets = sets(root.path())?;
    let mut index = LoafIndex::new([])?;
    index.admit_rust_abi_cache(&sets.facade)?;
    index.admit_rust_abi_cache(&sets.owner)?;
    let alias = index
        .rust_abi_item("array_facade::numbers_owner::U32")
        .ok_or("the re-exported alias did not resolve")?;
    assert_eq!(alias.canonical_path, "array_facade::numbers_owner::U32");
    let RustItemKind::Type(info) = &alias.kind else {
        return Err("the re-exported alias is not a type".into());
    };
    assert_eq!(info.alias_target.as_deref(), Some("numbers_owner::UInt<32>"));
    index.validate_demands()?;
    let report = check_consumer(
        root.path(),
        &sets,
        "from rust::array_facade::numbers_owner import Bits, Unsigned\n\ntype Number = rusttype Bits with Unsigned\n\ndef main() -> None:\n    println(1)\n",
    )?;
    assert_eq!(report.exit_code, 0, "{}", diagnostics(&report));
    Ok(())
}

#[test]
fn a_reexported_types_associated_constant_reads_through_the_owners_set() -> TestResult {
    let root = tempfile::tempdir()?;
    let sets = sets(root.path())?;
    let mut index = LoafIndex::new([])?;
    index.admit_rust_abi_cache(&sets.facade)?;
    index.admit_rust_abi_cache(&sets.owner)?;
    // The re-exporter points to the type once and names none of its members; the owner holds the constant under the
    // type's path, where the lookup reads it.
    let facade = RustAbiCache::open(&sets.facade)?;
    assert!(facade.contains("array_facade::numbers_owner::Bits"));
    assert!(!facade.contains("array_facade::numbers_owner::Bits::WIDTH"));
    let constant = index
        .rust_abi_item("array_facade::numbers_owner::Bits::WIDTH")
        .ok_or("the re-exported type's associated constant did not resolve")?;
    assert_eq!(constant.definition_path.as_deref(), Some("numbers_owner::Bits::WIDTH"));
    // A standard type's constant, too, whose impl sits in another module than the type: each standard publication
    // holds `Poll::FINISHED` under the type's path in its own crate. A set in its place, naming the crate the facade
    // points into, holds it there and nowhere else.
    let marker = sets.facade.display().to_string();
    let table = internal_models_native::rust_fact_sets::published_rust_crates(&marker)?;
    for linked in table.linked.iter().filter(|linked| linked.name != "numbers_owner") {
        let path = format!("{}::task::Poll::FINISHED", linked.name);
        let facts = incan_frontend::rust_abi_cache::NativeFacts {
            producer: Some(incan_frontend::rust_abi_cache::RustCrateIdentity {
                library: linked.name.clone(),
                crate_id: linked.crate_id.clone(),
            }),
            ..incan_frontend::rust_abi_cache::NativeFacts::from([(
                path.clone(),
                incan_lang::interop::RustItemMetadata {
                    canonical_path: path,
                    definition_path: None,
                    visibility: incan_lang::interop::RustVisibility::Public,
                    kind: RustItemKind::Constant {
                        type_display: "core::task::Poll<core::option::Option<T>>".to_owned(),
                    },
                },
            )])
        };
        let graph = root.path().join(format!("{}.incngraph", linked.name));
        let set = incan_frontend::rust_abi_cache::graph_fact_set(&graph);
        incan_frontend::library_manifest::write_rust_fact_set(&set, &linked.name, &facts)?;
        index.admit_rust_abi_cache(&set)?;
    }
    let finished = index
        .rust_abi_item("array_facade::Poll::FINISHED")
        .ok_or("the re-exported standard type's associated constant did not resolve")?;
    assert_eq!(finished.canonical_path, "array_facade::Poll::FINISHED");
    assert_eq!(finished.definition_path.as_deref(), Some("core::task::Poll::FINISHED"));
    index.validate_demands()?;
    Ok(())
}

#[test]
fn a_consumer_uses_the_reexporters_own_impl_for_the_foreign_type() -> TestResult {
    let root = tempfile::tempdir()?;
    let sets = sets(root.path())?;
    let program = |number: &str| {
        format!(
            "from rust::array_facade import ArraySize\nfrom rust::array_facade::numbers_owner import {number}\n\ntype Size = rusttype {number} with ArraySize\n\ndef main() -> None:\n    println(1)\n"
        )
    };
    let implemented = check_consumer(root.path(), &sets, &program("Bits"))?;
    assert_eq!(implemented.exit_code, 0, "{}", diagnostics(&implemented));
    // The facade implements its trait for Bits, not for Nibble; the same proof refuses Nibble.
    let refused = check_consumer(root.path(), &sets, &program("Nibble"))?;
    assert_eq!(refused.exit_code, 1, "{}", diagnostics(&refused));
    Ok(())
}

#[test]
fn a_crates_own_set_describes_no_foreign_item_but_a_trait_it_implements_for_a_foreign_type() -> TestResult {
    let root = tempfile::tempdir()?;
    let sets = sets(root.path())?;
    let items = RustAbiCache::open(&sets.facade)?.into_items(&NoAdmittedSets)?;
    // Standard and re-exported items are read from their own sets; `From` stays, because the facade's
    // `impl From<Array<Bits>> for Vec<u8>` is listed on no type the facade describes.
    let foreign = items
        .keys()
        .filter(|path| !path.contains("array_facade::") && !path.ends_with("convert::From"))
        .collect::<Vec<_>>();
    assert!(foreign.is_empty(), "{foreign:?}");
    let from = items
        .iter()
        .find_map(|(path, item)| path.ends_with("convert::From").then_some(item))
        .ok_or("the facade's set lost the trait it implements for a foreign type")?;
    let RustItemKind::Trait(from) = &from.kind else {
        return Err("From is not a trait".into());
    };
    assert!(
        from.implementations
            .iter()
            .any(|implementation| implementation.self_type.contains("Vec<u8")),
        "{:?}",
        from.implementations
    );
    Ok(())
}

/// A library without the injected standard library that imports `std` and a renamed `alloc` itself, beside a public
/// module that shares a standard crate's name.
const AUTHORED_STANDARD: &str = "#![no_std]\nextern crate std;\nextern crate alloc as heap;\npub mod alloc { pub struct Pool; }\npub struct Source(pub alloc::Pool);\nimpl std::io::Read for Source { fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> { Ok(0) } }\npub struct Wrapped<R: std::io::Read>(pub R);\npub trait Shared {}\nimpl<R: std::io::Read> Shared for Wrapped<R> where for<'a> &'a R: std::io::Read {}\npub fn buffered() -> heap::vec::Vec<u8> { heap::vec::Vec::new() }\n";

/// A crate's own import of a standard crate is private to it: its published facts name the standard items the way
/// every dependent does, or a method of an implemented standard trait is never found on its types.
#[test]
fn a_crate_that_imports_the_standard_library_itself_publishes_standard_names() -> TestResult {
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let set = export_graph(&sysroot, root.path(), "authored_standard", AUTHORED_STANDARD, &[])?;
    let items = RustAbiCache::open(&set)?.into_items(&NoAdmittedSets)?;
    let RustItemKind::Type(source) = &items
        .get("authored_standard::Source")
        .ok_or("missing the crate's own type")?
        .kind
    else {
        return Err("Source is not a type".into());
    };
    assert!(
        source
            .implemented_traits
            .iter()
            .any(|implemented| implemented.path == "std::io::Read"),
        "{:?}",
        source.implemented_traits
    );
    let published = format!("{items:?}");
    for private in ["authored_standard::std::", "authored_standard::heap::"] {
        assert!(!published.contains(private), "{private} was published: {published}");
    }
    // The crate's own module keeps its name, though a standard crate has the same one.
    assert!(published.contains("authored_standard::alloc::Pool"), "{published}");
    Ok(())
}
