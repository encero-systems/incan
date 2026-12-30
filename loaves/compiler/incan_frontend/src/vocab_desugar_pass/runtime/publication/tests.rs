use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use internal_models_native::vocabulary_replies::{VocabularyReplyRow, decode_vocabulary_replies};

use super::{EVIDENCE, INDEX};
use crate::vocab_desugar_pass::NativeDesugarerRuntime;

/// One computed decision of `module` that references the stored reply `reply`.
fn decision(module: &str, reply: &str) -> VocabularyReplyRow {
    VocabularyReplyRow {
        unit_kind: String::new(),
        unit_entry: String::new(),
        module: module.into(),
        provider: "queries".into(),
        unit_identity: "queries-unit".into(),
        policy: "locked-dependencies".into(),
        admitted: true,
        covered_by: "lock".into(),
        response: "computed".into(),
        reply: reply.into(),
    }
}

/// A runtime of one activation that desugared each `(module, reply)` pair and stored its reply.
fn activation(root: &Path, decisions: &[(&str, &str)]) -> std::io::Result<NativeDesugarerRuntime> {
    let mut runtime = NativeDesugarerRuntime::new();
    runtime.project_root = root.to_owned();
    runtime.directory = root.join("target/incan/vocab-responses");
    std::fs::create_dir_all(&runtime.directory)?;
    let mut modules: BTreeMap<String, Vec<VocabularyReplyRow>> = BTreeMap::new();
    for (module, reply) in decisions {
        std::fs::write(super::super::cache::path(&runtime.directory, reply), b"typed fixture")?;
        std::fs::write(runtime.directory.join(format!("{reply}.json")), b"earlier fixture")?;
        modules
            .entry((*module).to_owned())
            .or_default()
            .push(decision(module, reply));
    }
    runtime.activation = modules;
    Ok(runtime)
}

/// The published rows' modules and replies, in index order.
fn published(directory: &Path) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    let rows = decode_vocabulary_replies(&std::fs::read(directory.join(INDEX))?)?;
    Ok(rows.into_iter().map(|row| (row.module, row.reply)).collect())
}

/// A module the unit no longer selects loses its reply, the unit's other references and another unit's references
/// stay, and a publication whose index cannot be written removes nothing and keeps the previous references.
#[test]
fn publication_retires_removed_modules_and_a_failed_one_keeps_references() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let main = root.path().join("src/main.incn");
    let other = root.path().join("src/other.incn");
    let library = root.path().join("src/lib.incn");
    std::fs::create_dir_all(root.path().join("src"))?;
    for entry in [&main, &other, &library] {
        std::fs::write(entry, b"")?;
    }
    let digest = |seed: u8| format!("{seed:064x}");
    let (kept, removed, shared, replacement) = (digest(1), digest(2), digest(3), digest(4));
    let reply = |runtime: &NativeDesugarerRuntime, digest: &str| super::super::cache::path(&runtime.directory, digest);

    let mut first = activation(
        root.path(),
        &[("src/main.incn", kept.as_str()), ("src/other.incn", removed.as_str())],
    )?;
    first.publish("program", &main, [main.as_path(), other.as_path()])?;
    let mut library_unit = activation(root.path(), &[("src/lib.incn", shared.as_str())])?;
    library_unit.publish("library", &library, [library.as_path()])?;
    let directory: PathBuf = first.directory.clone();
    assert_eq!(published(&directory)?.len(), 3);

    let mut second = activation(root.path(), &[("src/main.incn", kept.as_str())])?;
    second.publish("program", &main, [main.as_path()])?;
    assert!(
        !reply(&second, &removed).exists(),
        "the removed module's reply is retired"
    );
    assert!(
        !directory.join(format!("{removed}.json")).exists(),
        "the earlier form is retired too"
    );
    assert!(reply(&second, &kept).exists() && reply(&second, &shared).exists());
    let expected = vec![
        ("src/lib.incn".to_owned(), shared.clone()),
        ("src/main.incn".to_owned(), kept.clone()),
    ];
    assert_eq!(published(&directory)?, expected);
    assert_eq!(
        std::fs::read_to_string(directory.join(EVIDENCE))?.lines().count(),
        expected.len()
    );

    let mut failed = activation(root.path(), &[("src/main.incn", replacement.as_str())])?;
    std::fs::create_dir(directory.join(format!("replies.{}.vocab-replies", std::process::id())))?;
    assert!(failed.publish("program", &main, [main.as_path()]).is_err());
    assert_eq!(
        published(&directory)?,
        expected,
        "a failed publication keeps the previous references"
    );
    assert!(reply(&failed, &kept).exists() && reply(&failed, &replacement).exists());
    Ok(())
}
