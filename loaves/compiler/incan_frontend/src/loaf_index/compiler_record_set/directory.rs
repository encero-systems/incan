//! Logical records selected by prefix and optional exact name from a toolchain-pinned immutable directory (#2946).
use super::{OnceLock, REACHABLE_DECLARATION_ORDINAL, RecordEntry, RecordSet, valid_digest};

/// Installed entry point provided by the native driver, which links the Incan store implementation.
pub type DirectoryReader =
    fn(&str, &str, &str, Vec<String>, Option<String>, bool, usize) -> Result<(Vec<(String, String)>, usize), String>;
static READER: OnceLock<DirectoryReader> = OnceLock::new();

/// Connect the compiler support library to the driver's generation-matched Incan worker host.
pub fn install_directory_reader(reader: DirectoryReader) {
    let _ = READER.set(reader);
}

impl RecordSet {
    /// `limit == 0` leaves the exact selected range unrestricted (e.g. all overloads). Existence probes ask for one.
    pub(super) fn members(
        &self,
        prefix: &str,
        member_hash: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RecordEntry>, String> {
        self.select_members(vec![prefix.to_owned()], member_hash, false, limit)
    }

    /// Select only ordinary declarations of the requested families in one directory traversal.
    pub(super) fn ordinary_members(&self, prefixes: Vec<String>) -> Result<Vec<RecordEntry>, String> {
        self.select_members(prefixes, None, true, 0)
    }

    /// Keep a predecessor manifest range seek bounded by family and verify the installed reader's returned scope.
    fn select_members(
        &self,
        prefixes: Vec<String>,
        member_hash: Option<&str>,
        ordinary: bool,
        limit: usize,
    ) -> Result<Vec<RecordEntry>, String> {
        let suffix = member_hash.map(|hash| format!("/{hash}"));
        let accepts = |key: &str| suffix.as_ref().is_none_or(|suffix| key.ends_with(suffix));
        if let Some((seal, top)) = &self.directory {
            let reader = READER
                .get()
                .ok_or("installed compiler selector has no generation-matched reader")?;
            let path = self.root.join("selection");
            let (rows, bytes) = reader(
                path.to_str().ok_or("non-UTF-8 compiler selector directory")?,
                top,
                seal,
                prefixes.clone(),
                member_hash.map(str::to_owned),
                ordinary,
                limit,
            )?;
            tracing::trace!(target: "incan::invocation", phase = "record_directory_pages", digest = %seal,
                root = %top, selectors = ?prefixes, ordinary, limit, bytes, records = rows.len());
            let mut result = Vec::with_capacity(rows.len());
            for (key, revision) in rows {
                if !prefixes.iter().any(|prefix| key.starts_with(prefix)) || !accepts(&key) {
                    return Err("installed compiler reader returned a different selector".into());
                }
                valid_digest(&revision)?;
                result.push(RecordEntry {
                    key,
                    value: revision.clone(),
                    revision,
                });
            }
            result.sort_unstable_by(|a, b| a.key.cmp(&b.key));
            if result.windows(2).any(|pair| pair[0].key == pair[1].key) {
                return Err("duplicate installed compiler directory key".into());
            }
            return Ok(result);
        }
        let count = if limit == 0 { usize::MAX } else { limit };
        let mut selected = Vec::new();
        for prefix in prefixes {
            let first = self.entries.partition_point(|row| row.key.as_str() < prefix.as_str());
            let remaining = count.saturating_sub(selected.len());
            selected.extend(
                self.entries[first..]
                    .iter()
                    .take_while(|row| row.key.starts_with(&prefix))
                    .filter(|row| accepts(&row.key) && (!ordinary || ordinary_ordinal(&row.key)))
                    .take(remaining)
                    .cloned(),
            );
        }
        tracing::trace!(target: "incan::invocation", phase = "record_directory_entries", records = selected.len());
        Ok(selected)
    }
}

/// A predecessor's selected family range may still contain reachable-only declaration ordinals.
fn ordinary_ordinal(key: &str) -> bool {
    key.rsplit('/')
        .nth(1)
        .and_then(|ordinal| ordinal.parse::<usize>().ok())
        .is_none_or(|ordinal| ordinal < REACHABLE_DECLARATION_ORDINAL)
}
