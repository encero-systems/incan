//! A resident namespace that names package declarations by path is served only against the Loaves it was resolved
//! against, and a stored namespace of an earlier schema is not admitted.

use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;

use incan_frontend::library_manifest::LibraryManifest;
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::package_paths::package_interfaces;
use incan_frontend::typechecker::{CheckedNamespaceInterface, NamespaceCell, NamespaceCrumb, TypeChecker};
use sha2::{Digest, Sha256};

use super::CheckedNamespaceCrumb;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The field of a stored namespace that names its schema.
const SCHEMA_FIELD: u64 = 0xdf0ad6e43880;

/// Publish an empty Loaf `kit` at `version` in its own directory, as a build installs it, and index it.
fn kit(root: &Path, version: &str) -> TestResult<Arc<LoafIndex>> {
    let mut manifest = LibraryManifest::new("kit", version);
    let directory = root.join("kit");
    std::fs::create_dir_all(&directory)?;
    let path = directory.join("kit.incnlib");
    let record = TypeChecker::new().loaf_install_record("kit", &manifest);
    let sidecar = manifest.prepare_install_record(&record, false)?;
    let header = manifest.publication_header()?;
    let facts = manifest.prepare_loaf_facts(&header, Some(sidecar))?;
    std::fs::write(path.with_extension("incnfacts"), facts.receipt)?;
    std::fs::write(path.with_extension("incnrecords"), facts.records)?;
    std::fs::write(&path, header)?;
    Ok(Arc::new(LoafIndex::new([LoafIndex::dependency(
        "kit", "kit", &directory,
    )?])?))
}

/// The checked namespace of `source` as the module `domain`.
fn checked(source: &str) -> TestResult<CheckedNamespaceInterface> {
    let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let path = vec!["domain".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(path.clone()));
    checker
        .check_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(CheckedNamespaceInterface::from_checked("domain", &path, &program, &checker)?.ok_or("missing namespace")?)
}

/// The same stored bytes against the same Loaves are served resident. Against a Loaf whose digest changed, as an edit
/// that moves a declaration changes it, they are restored again, and what that restore resolved replaces the entry
/// resolved against the superseded Loaf, which leaves the resident set.
#[test]
fn a_resident_namespace_is_restored_again_when_a_loaf_it_names_changed() -> TestResult {
    let root = tempfile::tempdir()?;
    let placed = kit(&root.path().join("placed"), "0.1.0")?;
    let moved = kit(&root.path().join("moved"), "0.1.1")?;
    assert_ne!(
        package_interfaces(&placed, ["kit"]),
        package_interfaces(&moved, ["kit"])
    );
    let at_placed = checked("pub def value() -> int:\n    return 1\n")?;
    let at_moved = checked("pub def value() -> int:\n    return 22\n")?;
    let bytes = b"a stored namespace that names kit by path";
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    let decoded = Cell::new(0);
    let restore = |loaves: &Arc<LoafIndex>, interface: &CheckedNamespaceInterface| {
        super::restore_digest(bytes.len(), digest, Some(loaves), || {
            decoded.set(decoded.get() + 1);
            Ok((interface.clone(), package_interfaces(loaves, ["kit"])))
        })
    };
    let hits = super::resident_hits();
    let first = restore(&placed, &at_placed)?;
    let again = restore(&placed, &at_placed)?;
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!((decoded.get(), super::resident_hits() - hits), (1, 1));
    let after_move = restore(&moved, &at_moved)?;
    assert!(!Arc::ptr_eq(&first, &after_move));
    assert_eq!((decoded.get(), super::resident_hits() - hits), (2, 1));
    assert_eq!(
        after_move.checked.to_bytes(&CheckedNamespaceCrumb)?,
        at_moved.to_bytes(&CheckedNamespaceCrumb)?
    );
    assert!(super::published(&digest, Some(&placed)).is_none());
    assert!(super::published(&digest, None).is_none());
    assert!(Arc::ptr_eq(&restore(&moved, &at_moved)?, &after_move));
    assert_eq!((decoded.get(), super::resident_hits() - hits), (2, 2));
    Ok(())
}

/// A namespace stored under the schema before this one is refused where it is admitted and where it is restored, with
/// or without the compiler's proof.
#[test]
fn a_namespace_stored_under_the_previous_schema_is_not_admitted() -> TestResult {
    let interface = checked("pub def value() -> int:\n    return 1\n")?;
    let NamespaceCell::Record(mut fields) = interface.wire_value()? else {
        return Err("a namespace root is a record".into());
    };
    let schema = fields
        .iter_mut()
        .find(|(id, _)| *id == SCHEMA_FIELD)
        .ok_or("no schema field")?;
    schema.1 = NamespaceCell::Unsigned(u64::from(CheckedNamespaceInterface::SCHEMA - 1));
    let earlier = CheckedNamespaceCrumb.write(NamespaceCell::Record(fields))?;
    assert!(CheckedNamespaceInterface::from_bytes(&earlier, &CheckedNamespaceCrumb).is_err());
    assert!(super::admit("domain.incn", &[], super::tests::view(&earlier)?).is_err());
    let digest: [u8; 32] = Sha256::digest(&earlier).into();
    let proof = internal_models::encode_namespace_proof(
        &"domain.incn".to_owned(),
        CheckedNamespaceInterface::SCHEMA - 1,
        "domain",
        &["domain".to_owned()],
        &digest.to_vec(),
    )?;
    let (admitted, _) = super::admit("domain.incn", &proof, super::tests::view(&earlier)?)?;
    assert!(admitted.installable().is_err());
    Ok(())
}
