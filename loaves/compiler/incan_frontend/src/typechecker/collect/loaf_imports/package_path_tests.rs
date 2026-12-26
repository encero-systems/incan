//! A package declaration a consumer reached is named by its stable path, and that path names the same declaration in
//! the library after an edit moved it, as long as its meaning is the same.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use super::canonical_remapping_tests::{checker, parse};
use super::rust_reexport_chain_tests::{TestResult, published_module};
use crate::library_manifest::LibraryManifest;
use crate::loaf_index::LoafIndex;
use crate::package_paths::{PackageInterface, PackagePathRefusal, package_interfaces, package_interfaces_current};
use crate::symbols::{SymbolKind, TypeInfo};
use crate::typechecker::{DependencyInterfacePreparationCache, TypeChecker};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

/// The library as first published: a class with a field and a method, two overloads, and a function.
const PLACED: &str = "pub class Cells:\n    pub size: int\n\n    pub def get(self, index: int) -> int:\n        return index\n\npub def pick(value: int) -> int:\n    return value\n\npub def pick(value: str) -> int:\n    return 0\n\npub def lookup(values: list[int], index: int) -> int:\n    return values[index]\n";

/// The same declarations after an edit: a function added above them, the overloads swapped, and longer bodies.
const MOVED: &str = "pub def first() -> int:\n    return 0\n\npub def pick(value: str) -> int:\n    return 0\n\npub def pick(value: int) -> int:\n    return value\n\npub class Cells:\n    pub size: int\n\n    pub def get(self, index: int) -> int:\n        found = index\n        return found\n\npub def lookup(values: list[int], index: int) -> int:\n    position = index + 0\n    return values[position]\n";

/// `lookup` with another signature, and `get` overloaded so its name and kind no longer tell one method apart.
const CHANGED: &str = "pub class Cells:\n    pub size: int\n\n    pub def get(self, index: int) -> int:\n        return index\n\n    pub def get(self, name: str) -> int:\n        return 0\n\npub def pick(value: int) -> int:\n    return value\n\npub def pick(value: str) -> int:\n    return 0\n\npub def lookup(values: list[int], index: int, fallback: int) -> int:\n    return values[index]\n";

/// A consumer that reaches every declaration of the library.
const CONSUMER: &str = "from pub::kit.parts import Cells, lookup, pick\n\ndef main() -> int:\n    cells = Cells(size=1)\n    return lookup([cells.size], cells.get(0)) + pick(1) + pick(\"a\")\n";

/// The consumer of `PLACED` against `CHANGED`, which still checks.
const CHANGED_CONSUMER: &str = "from pub::kit.parts import Cells, pick\n\ndef main() -> int:\n    cells = Cells(size=1)\n    return cells.get(0) + cells.size + pick(1) + pick(\"a\")\n";

/// Publish `source` as `kit.parts` with its compiler records, as a build installs a Loaf, in its own directory.
fn library(root: &Path, source: &str) -> TestResult<Arc<LoafIndex>> {
    let mut manifest: LibraryManifest = published_module("kit", "parts", source, LoafIndex::default(), Vec::new())?;
    let directory = root.join(&manifest.name);
    fs::create_dir_all(&directory)?;
    let path = directory.join(format!("{}.incnlib", manifest.name));
    let record = TypeChecker::new().loaf_install_record(&manifest.name, &manifest);
    let sidecar = manifest.prepare_install_record(&record, false)?;
    let header = manifest.publication_header()?;
    let facts = manifest.prepare_loaf_facts(&header, Some(sidecar))?;
    fs::write(path.with_extension("incnfacts"), facts.receipt)?;
    fs::write(path.with_extension("incnrecords"), facts.records)?;
    fs::write(&path, header)?;
    Ok(Arc::new(LoafIndex::new([LoafIndex::dependency(
        "kit", "kit", &directory,
    )?])?))
}

/// A checker that reads nothing but `loaves`, as a restore resolves paths against them.
fn resolver(loaves: &Arc<LoafIndex>) -> TypeChecker {
    checker("resolver", loaves, &DependencyInterfacePreparationCache::default())
}

/// A checker that checked `consumer` against `loaves`.
fn consumer(loaves: &Arc<LoafIndex>, consumer: &str) -> TestResult<TypeChecker> {
    let program = parse(consumer)?;
    let mut checker = checker("consumer", loaves, &DependencyInterfacePreparationCache::default());
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("consumer: {errors:?}"))?;
    Ok(checker)
}

/// The identities a consumer reached: `lookup`, `Cells`, its field `size` and method `get`, and both `pick` overloads
/// in the library's identity graph, ordered by their signatures.
fn reached(checker: &TypeChecker, loaves: &LoafIndex) -> TestResult<Vec<CanonicalSymbolId>> {
    let package = |identity: &&CanonicalSymbolId| matches!(identity.origin, SymbolOrigin::Package { .. });
    let symbols = checker.symbols.all_symbols();
    let named = |name: &str| {
        (0..symbols.len())
            .filter_map(|id| Some((id, checker.symbols.identity_of(id)?)))
            .find(|(_, identity)| package(identity) && identity.declaration_name == name)
    };
    let mut reached = Vec::new();
    if let Some((_, lookup)) = named("lookup") {
        reached.push(lookup.clone());
    }
    let (cells, identity) = named("Cells").ok_or("no Cells")?;
    reached.push(identity.clone());
    let SymbolKind::Type(TypeInfo::Class(class)) = &symbols[cells].kind else {
        return Err("Cells is not a class".into());
    };
    reached.push(
        class
            .fields
            .get("size")
            .and_then(|field| field.identity.clone())
            .ok_or("no size")?,
    );
    reached.push(
        class
            .methods
            .get("get")
            .and_then(|method| method.identity.clone())
            .ok_or("no get")?,
    );
    let record = loaves.install_record("kit")?.ok_or("no install record")?;
    let mut picks = record
        .identity_graph
        .exports
        .iter()
        .filter(|export| export.public_name == "pick")
        .filter_map(|export| Some((export.source_signature.clone()?, export.canonical.as_ref()?.hydrate()?)))
        .collect::<Vec<_>>();
    if picks.len() != 2 {
        return Err("pick is not two overloads".into());
    }
    picks.sort_by(|left, right| left.0.cmp(&right.0));
    reached.extend(picks.into_iter().map(|(_, identity)| identity));
    Ok(reached)
}

/// Each declaration a consumer reached resolves, by the path recorded before an edit moved it, to where the library
/// declares it now: a function that moved and grew, a class, its field and method, and two overloads that swapped.
#[test]
fn a_recorded_package_path_names_its_declaration_after_an_edit_moved_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let placed = library(&root.path().join("placed"), PLACED)?;
    let moved = library(&root.path().join("moved"), MOVED)?;
    let before = consumer(&placed, CONSUMER)?;
    let recorded = reached(&before, &placed)?;
    let now = reached(&consumer(&moved, CONSUMER)?, &moved)?;
    assert_eq!(recorded.len(), 6);
    assert_eq!(now.len(), 6);
    let writer = before.package_path_writer();
    for (recorded, now) in recorded.iter().zip(&now) {
        assert_ne!(
            recorded.declaration_span,
            now.declaration_span,
            "{} did not move",
            now.render_compact()
        );
        let name = recorded.render_compact();
        let path = writer
            .path(recorded)
            .map_err(|refusal| format!("{name}: no path: {refusal}"))?;
        let resolve = |loaves: &Arc<LoafIndex>| {
            resolver(loaves)
                .resolve_package_path(&path)
                .map_err(|refusal| format!("{name}: {path:?}: {refusal}"))
        };
        assert_eq!(resolve(&placed)?, *recorded);
        assert_eq!(resolve(&moved)?, *now);
    }
    Ok(())
}

/// A path whose declaration changed its signature names nothing, and a method path written while the method was the
/// only one of its name names neither of the two overloads it has now: each fails rather than naming the wrong
/// declaration.
#[test]
fn a_changed_or_overloaded_package_path_names_nothing() -> TestResult {
    let root = tempfile::tempdir()?;
    let placed = library(&root.path().join("placed"), PLACED)?;
    let changed = library(&root.path().join("changed"), CHANGED)?;
    let before = consumer(&placed, CONSUMER)?;
    consumer(&changed, CHANGED_CONSUMER)?;
    let recorded = reached(&before, &placed)?;
    let writer = before.package_path_writer();
    let changed = resolver(&changed);
    let lookup = writer.path(&recorded[0])?;
    let get = writer.path(&recorded[3])?;
    assert_eq!(changed.resolve_package_path(&lookup), Err(PackagePathRefusal::Absent));
    assert_eq!(changed.resolve_package_path(&get), Err(PackagePathRefusal::Absent));
    let size = writer.path(&recorded[2])?;
    assert!(changed.resolve_package_path(&size).is_ok());
    Ok(())
}

/// A class whose method `get` is overloaded from the start, with a type of the library in one signature.
const OVERLOADED: &str = "pub model Key:\n    pub name: str\n\npub class Cells:\n    pub size: int\n\n    pub def get(self, index: int) -> int:\n        return index\n\n    pub def get(self, key: Key) -> int:\n        return 0\n";

/// The same class after an edit: a declaration added above it and its overloads swapped.
const OVERLOADED_MOVED: &str = "pub def first() -> int:\n    return 0\n\npub model Key:\n    pub name: str\n\npub class Cells:\n    pub size: int\n\n    pub def get(self, key: Key) -> int:\n        found = 0\n        return found\n\n    pub def get(self, index: int) -> int:\n        return index\n";

/// A consumer that calls both overloads.
const OVERLOADED_CONSUMER: &str = "from pub::kit.parts import Cells, Key\n\ndef main() -> int:\n    cells = Cells(size=1)\n    return cells.get(0) + cells.get(Key(name=\"a\"))\n";

/// The overloads of `get` that `checker` installed for `Cells`, each identity once.
fn overloads(checker: &TypeChecker) -> TestResult<Vec<CanonicalSymbolId>> {
    let symbols = checker.symbols.all_symbols();
    let cells = (0..symbols.len())
        .find(|id| {
            checker
                .symbols
                .identity_of(*id)
                .is_some_and(|identity| identity.declaration_name == "Cells")
        })
        .ok_or("no Cells")?;
    let SymbolKind::Type(TypeInfo::Class(class)) = &symbols[cells].kind else {
        return Err("Cells is not a class".into());
    };
    let mut found = class
        .method_overloads
        .get("get")
        .into_iter()
        .flatten()
        .filter_map(|method| method.identity.clone())
        .collect::<Vec<_>>();
    found.sort();
    found.dedup();
    Ok(found)
}

/// A method overloaded from the start is named by a path that carries its signature: each overload resolves to
/// itself, and after an edit moved and swapped them, to where the library declares that overload now. The path a
/// consumer wrote resolves in a checker that holds nothing but the Loaves, as a restore resolves it.
#[test]
fn an_overloaded_method_path_names_its_overload() -> TestResult {
    let root = tempfile::tempdir()?;
    let placed = library(&root.path().join("placed"), OVERLOADED)?;
    let moved = library(&root.path().join("moved"), OVERLOADED_MOVED)?;
    let before = consumer(&placed, OVERLOADED_CONSUMER)?;
    let recorded = overloads(&before)?;
    assert_eq!(recorded.len(), 2);
    let writer = before.package_path_writer();
    let paths = recorded
        .iter()
        .map(|identity| writer.path(identity))
        .collect::<Result<Vec<_>, _>>()?;
    assert!(paths.iter().all(|path| path.steps()[0].signature.is_some()));
    assert_ne!(paths[0], paths[1]);
    for (path, identity) in paths.iter().zip(&recorded) {
        assert_eq!(resolver(&placed).resolve_package_path(path)?, *identity);
    }
    let after = consumer(&moved, OVERLOADED_CONSUMER)?;
    let installed = overloads(&after)?;
    let rewriter = after.package_path_writer();
    let moved = resolver(&moved);
    for (path, identity) in paths.iter().zip(&recorded) {
        let now = moved.resolve_package_path(path)?;
        assert!(installed.contains(&now));
        assert_ne!(now.declaration_span, identity.declaration_span);
        assert_eq!(rewriter.path(&now)?, *path);
    }
    Ok(())
}

/// A package no indexed Loaf is and a package two indexed Loaves are give two refusals, and the ambiguous one names
/// both Loaves; the interfaces a namespace was resolved against record the two cases apart.
#[test]
fn an_absent_and_an_ambiguous_package_are_two_answers() -> TestResult {
    let root = tempfile::tempdir()?;
    let placed = library(&root.path().join("placed"), PLACED)?;
    let before = consumer(&placed, CONSUMER)?;
    let path = before.package_path_writer().path(&reached(&before, &placed)?[0])?;
    let directory = root.path().join("placed").join("kit");
    let twice = Arc::new(LoafIndex::new([
        LoafIndex::dependency("kit", "kit", &directory)?,
        LoafIndex::dependency("kit_copy", "kit", &directory)?,
    ])?);
    let none = Arc::new(LoafIndex::default());
    let ambiguous = resolver(&twice).resolve_package_path(&path);
    assert_eq!(
        ambiguous,
        Err(PackagePathRefusal::LoafAmbiguous {
            library: "kit".into(),
            keys: vec!["kit".into(), "kit_copy".into()],
        })
    );
    let message = ambiguous.err().map(|refusal| refusal.to_string()).unwrap_or_default();
    assert!(message.contains("kit_copy") && message.contains("`kit`"), "{message}");
    assert_eq!(
        resolver(&none).resolve_package_path(&path),
        Err(PackagePathRefusal::LoafAbsent("kit".into()))
    );
    let resolved = package_interfaces(&twice, ["kit"]);
    assert_eq!(resolved, vec![("kit".to_owned(), PackageInterface::Ambiguous)]);
    assert_eq!(
        package_interfaces(&none, ["kit"]),
        vec![("kit".to_owned(), PackageInterface::Absent)]
    );
    assert!(package_interfaces_current(&twice, &resolved));
    assert!(!package_interfaces_current(&none, &resolved));
    assert!(!package_interfaces_current(&placed, &resolved));
    Ok(())
}

/// A namespace's roots, stored as rows of its table with paths written by a path book after the consumer's checker is
/// gone, read back after an edit moved every declaration as the identities the library declares now. The book writes
/// the paths the checker's own writer writes. A table whose path names nothing now, or whose library two indexed
/// Loaves both are, refuses the namespace, so its module is checked again.
#[test]
fn stored_namespace_roots_resolve_to_where_the_library_declares_them_now() -> TestResult {
    use crate::checker_records::resolve_namespace_rows;
    use crate::package_paths::{PackagePathBook, PackagePathResolver, PackageRows, stored_identity};
    use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
    let root = tempfile::tempdir()?;
    let placed = library(&root.path().join("placed"), PLACED)?;
    let moved = library(&root.path().join("moved"), MOVED)?;
    let changed = library(&root.path().join("changed"), CHANGED)?;
    let before = consumer(&placed, CONSUMER)?;
    let recorded = reached(&before, &placed)?;
    let writer = before.package_path_writer();
    let mut book = PackagePathBook::new(Arc::clone(&placed));
    writer.record(&mut book, &recorded);
    drop(writer);
    drop(before);
    let mut rows = PackageRows::default();
    let stored = rows.write(|| recorded.iter().map(stored_identity).collect::<Vec<_>>())?;
    let paths = rows.paths(|identity| book.path(identity))?;
    let writer = consumer(&placed, CONSUMER)?;
    let own = recorded
        .iter()
        .map(|identity| writer.package_path_writer().path(identity))
        .collect::<Result<Vec<PackageDeclarationPath>, _>>()?;
    assert_eq!(paths, own);
    assert!(
        stored
            .iter()
            .all(|identity| identity.declaration_span.expansion.is_some())
    );
    // A reader of the stored roots that keys on their libraries alone, as Oven's provider bindings do, reads one set.
    let libraries = |roots: &[CanonicalSymbolId]| -> TestResult<Vec<String>> {
        let mut found = Vec::new();
        for root in roots {
            let encoded = incan_semantics_core::encode_checked_declaration_identity(root);
            let decoded =
                incan_semantics_core::decode_checked_declaration_identity(&encoded)?.ok_or("not an identity")?;
            if let SymbolOrigin::Package { library, .. } = decoded.origin {
                found.push(library);
            }
        }
        Ok(found)
    };
    assert_eq!(libraries(&stored)?, libraries(&recorded)?);
    let now = reached(&consumer(&moved, CONSUMER)?, &moved)?;
    let resolved = resolve_namespace_rows(
        &paths,
        &stored,
        &[],
        &PackagePathResolver::from_loaves(Arc::clone(&moved)),
    )?;
    assert_eq!(resolved.package_roots.as_ref(), now.as_slice());
    assert_ne!(now, recorded);
    // `lookup` gained a parameter: its path names no declaration now. With the library indexed twice, every path names
    // two declarations.
    assert_eq!(
        resolve_namespace_rows(
            &paths[..1],
            &stored[..1],
            &[],
            &PackagePathResolver::from_loaves(Arc::clone(&changed))
        )
        .err(),
        Some(PackagePathRefusal::Absent)
    );
    let directory = root.path().join("moved").join("kit");
    let twice = Arc::new(LoafIndex::new([
        LoafIndex::dependency("kit", "kit", &directory)?,
        LoafIndex::dependency("kit_copy", "kit", &directory)?,
    ])?);
    assert!(matches!(
        resolve_namespace_rows(
            &paths,
            &stored,
            &[],
            &PackagePathResolver::from_loaves(Arc::clone(&twice))
        )
        .err(),
        Some(PackagePathRefusal::LoafAmbiguous { .. })
    ));
    Ok(())
}
