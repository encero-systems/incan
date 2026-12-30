//! Publish a unit's vocabulary reply references when its collection completes, and retire the stored replies that the
//! project's published references no longer name.
//!
//! The reply directory holds digest-named replies, one typed reply index (`replies.crumb`) and the `evidence.jsonl`
//! projection of that index. Each index row is one request decision of one module, keyed by the unit whose collection
//! selected it. A publication replaces the unit's rows, keeps the rows of other units whose entry still exists, writes
//! the index, removes the replies that the previous index named and the new one does not, and then writes the
//! projection. A failed index write returns before anything is removed, so the previous references stay whole; a failed
//! projection write leaves the new references and their retirement in place.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use internal_models_native::vocabulary_replies::{
    VocabularyReplyRow, decode_vocabulary_replies, encode_vocabulary_replies,
};
use serde_json::json;

use super::NativeDesugarerRuntime;
use crate::loaf_index::publish_private_record;

/// The typed index of the project's published reply references.
const INDEX: &str = "replies.crumb";
/// The evidence projection of the index.
const EVIDENCE: &str = "evidence.jsonl";
/// The lock that orders publications of every unit of one project.
const LOCK: &str = "replies.lock";

impl NativeDesugarerRuntime {
    /// Publish the decisions of a completed collection of the unit `unit_kind` whose entry is `unit_entry`, and whose
    /// selected modules are `modules`.
    ///
    /// The unit's new rows are the decisions of every module this runtime desugared, and the unit's earlier rows of a
    /// module that a collection of this runtime selected and this runtime did not desugar; a module neither selected
    /// nor desugared is gone. Rows of another unit stay while its entry exists. A publication that changes nothing
    /// writes nothing.
    pub fn publish<'a>(
        &mut self,
        unit_kind: &str,
        unit_entry: &Path,
        modules: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<()> {
        if self.directory.as_os_str().is_empty() {
            return Ok(());
        }
        for module in modules {
            let module = self.scoped_module(&module.to_string_lossy());
            self.collected.insert(module);
        }
        if self.activation.values().all(Vec::is_empty) && !self.directory.join(INDEX).exists() {
            return Ok(());
        }
        let unit_entry = self.scoped_module(&unit_entry.to_string_lossy());
        let _lock = lock(&self.directory)?;
        let previous = read_index(&self.directory)?;
        let rows = self.published_rows(unit_kind, &unit_entry, &previous);
        if rows == previous {
            return Ok(());
        }
        write_index(&self.directory, &rows)?;
        retire_superseded(&self.directory, &previous, &rows);
        write_evidence(&self.directory, &rows)
            .map_err(|error| io::Error::other(format!("published the references but not their evidence: {error}")))
    }

    /// The rows a publication of the unit `unit_kind` at `unit_entry` writes, sorted by unit and module: this runtime's
    /// decisions, the unit's `previous` rows of a collected module this runtime did not desugar, and the `previous`
    /// rows of every other unit whose entry still exists.
    fn published_rows(
        &self,
        unit_kind: &str,
        unit_entry: &str,
        previous: &[VocabularyReplyRow],
    ) -> Vec<VocabularyReplyRow> {
        let mut entries = HashMap::new();
        let mut rows = Vec::new();
        for row in previous {
            let keep = if row.unit_kind == unit_kind && row.unit_entry == unit_entry {
                self.collected.contains(&row.module) && !self.activation.contains_key(&row.module)
            } else {
                *entries
                    .entry((row.unit_kind.as_str(), row.unit_entry.as_str()))
                    .or_insert_with(|| self.project_root.join(&row.unit_entry).exists())
            };
            if keep {
                rows.push(row.clone());
            }
        }
        for decisions in self.activation.values() {
            rows.extend(decisions.iter().map(|decision| VocabularyReplyRow {
                unit_kind: unit_kind.to_owned(),
                unit_entry: unit_entry.to_owned(),
                ..decision.clone()
            }));
        }
        rows.sort_by(|left, right| {
            (&left.unit_kind, &left.unit_entry, &left.module).cmp(&(&right.unit_kind, &right.unit_entry, &right.module))
        });
        rows
    }
}

/// Remove each stored reply that a `previous` row named and no published row names any more.
fn retire_superseded(directory: &Path, previous: &[VocabularyReplyRow], rows: &[VocabularyReplyRow]) {
    let referenced: HashSet<&str> = rows.iter().map(|row| row.reply.as_str()).collect();
    let superseded: BTreeSet<&str> = previous
        .iter()
        .map(|row| row.reply.as_str())
        .filter(|reply| !referenced.contains(reply) && is_reply_digest(reply))
        .collect();
    for reply in superseded {
        let _ = std::fs::remove_file(super::cache::path(directory, reply));
        let _ = std::fs::remove_file(directory.join(format!("{reply}.json")));
    }
}

/// Hold the project's publication lock until the returned file is dropped.
fn lock(directory: &Path) -> io::Result<File> {
    std::fs::create_dir_all(directory)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(LOCK))?;
    lock.lock()?;
    Ok(lock)
}

/// Read the published rows. An absent index has none; an index that does not decode names no reply this publication
/// may remove, so it counts as none and is replaced.
fn read_index(directory: &Path) -> io::Result<Vec<VocabularyReplyRow>> {
    match std::fs::read(directory.join(INDEX)) {
        Ok(bytes) => Ok(decode_vocabulary_replies(&bytes).unwrap_or_default()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Write the new index. Without rows, the index is removed instead.
fn write_index(directory: &Path, rows: &[VocabularyReplyRow]) -> io::Result<()> {
    if rows.is_empty() {
        return remove_present(&directory.join(INDEX));
    }
    let encoded = encode_vocabulary_replies(rows).map_err(io::Error::other)?;
    publish_private_record(&directory.join(INDEX), &encoded, "vocab-replies")
}

/// Write the evidence projection of the published rows, one line per distinct decision. Without rows, the projection
/// is removed instead.
fn write_evidence(directory: &Path, rows: &[VocabularyReplyRow]) -> io::Result<()> {
    if rows.is_empty() {
        return remove_present(&directory.join(EVIDENCE));
    }
    let mut seen = HashSet::new();
    let mut evidence = String::new();
    for row in rows {
        let line = json!({"provider": row.provider, "unit_identity": row.unit_identity, "module": row.module,
            "policy": row.policy, "admitted": row.admitted, "capabilities": [], "covered_by": row.covered_by,
            "response": row.response})
        .to_string();
        if seen.insert(line.clone()) {
            evidence.push_str(&line);
            evidence.push('\n');
        }
    }
    publish_private_record(&directory.join(EVIDENCE), evidence.as_bytes(), "vocab-evidence")
}

/// Remove `path` if it exists. On Windows a program that holds it for a moment is waited for.
fn remove_present(path: &Path) -> io::Result<()> {
    match incan_std_primitives::held_files::remove_file_when_free(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Whether `reply` is a SHA-256 request digest, so its file name stays inside the reply directory.
fn is_reply_digest(reply: &str) -> bool {
    reply.len() == 64
        && reply
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

#[cfg(test)]
mod tests;
