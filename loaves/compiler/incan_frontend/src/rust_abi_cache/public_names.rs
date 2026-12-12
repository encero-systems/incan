//! Public Rust type names, witnessed by rustc and selected through a unit's exact native bindings.

use std::{borrow::Cow, cell::RefCell, collections::BTreeMap};

use internal_models_native::library_declaration_index::InternedIndexEntry;
use serde::{Deserialize, Serialize};

use super::{RustAbiCache, RustAbiCacheError, append_record, indexed, malformed_cache, strings};

/// A versioned auxiliary address outside source paths and declaration keys.
const TYPE_NAMES: &str = "\0type-names/1";

/// Rustc's native definition identity, independent of the public path and of the graph's logical key.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RustTypeIdentity {
    pub crate_id: u64,
    pub local_id: u64,
}

/// Naming evidence stays separate from declaration identity, signatures, and body records.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct RustTypeNames {
    /// Defining crate identity of each nominal path in this record set's metadata.
    pub definitions: BTreeMap<String, RustTypeIdentity>,
    /// Public nominal re-exports of each crate this record set covers, by its binding name.
    pub roots: BTreeMap<String, RustPublicRoot>,
}

/// Public names reachable through one compiled crate, with paths relative to its root.
#[derive(Debug, Deserialize, Serialize)]
pub struct RustPublicRoot {
    /// Rustc's stable crate identity distinguishes coexisting crates with the same name.
    pub crate_id: u64,
    /// The shortest public path to each definition, keyed by its exact native identity.
    pub paths: BTreeMap<RustTypeIdentity, String>,
}

/// Prefer the defining crate's own name when it is bound to the exact crate. Otherwise choose the first binding
/// of that crate, then the first re-export that reaches the same native identity.
pub fn select_rust_type<'a, 'roots>(
    definition: &'a str,
    identity: RustTypeIdentity,
    roots: impl Iterator<Item = (&'roots str, &'roots RustPublicRoot)>,
) -> Option<Cow<'a, str>> {
    let defining_root = definition.split_once("::").map(|(root, _)| root);
    let (alias, relative) = roots
        .filter_map(|(alias, root)| {
            let reexport = root.crate_id != identity.crate_id;
            let renamed = Some(alias) != defining_root;
            root.paths
                .get(&identity)
                .map(|path| (reexport, renamed, alias, path.as_str()))
        })
        .min()
        .map(|(_, _, alias, relative)| (alias, relative))?;
    if definition.split_once("::") == Some((alias, relative)) {
        return Some(Cow::Borrowed(definition));
    }
    Some(Cow::Owned(format!("{alias}::{relative}")))
}

/// Keep the public name index out of the declaration rows so rebinding does not change their digests.
pub(super) fn append(
    names: &RustTypeNames,
    table: &RefCell<strings::StringTable>,
    index: &mut Vec<InternedIndexEntry>,
    blocks: &mut Vec<Vec<u8>>,
) -> Result<(), RustAbiCacheError> {
    if !names.definitions.is_empty() || !names.roots.is_empty() {
        let record = strings::encode(names, table).map_err(RustAbiCacheError::Record)?;
        let symbol = indexed::intern_path(table, TYPE_NAMES)?;
        index.push(indexed::directory_entry(0, symbol, append_record(blocks, &record)?));
    }
    Ok(())
}

impl RustAbiCache {
    /// Decode the name index once. Readers of raw declarations never demand it.
    pub fn type_names(&self) -> Result<Option<&RustTypeNames>, RustAbiCacheError> {
        if let Some(reader) = self.published_facts() {
            return reader.type_names().map_err(RustAbiCacheError::Record);
        }
        let Some(&location) = self.index.get(TYPE_NAMES) else {
            return Ok(None);
        };
        let names = self.public_names.get_or_init(|| {
            let (block, range) = self.record_bytes(location).map_err(|error| error.to_string())?;
            let record = block.get(range).ok_or_else(|| malformed_cache().to_string())?;
            strings::decode(record, &self.strings)
        });
        names
            .as_ref()
            .map(Some)
            .map_err(|detail| RustAbiCacheError::Record(detail.clone()))
    }
}

/// Read the complete nominal paths of a Rust type display, including nested generic types.
pub(crate) fn type_paths(display: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    display
        .char_indices()
        .chain(std::iter::once((display.len(), ' ')))
        .filter_map(move |(end, ch)| {
            if ch.is_alphanumeric() || matches!(ch, '_' | ':') {
                return None;
            }
            let path = &display[start..end];
            let offset = start;
            start = end + ch.len_utf8();
            path.contains("::").then_some((offset, path))
        })
}

/// Replace nominal paths only when the unit selects another public spelling for the same definition.
pub(super) fn project(
    display: &str,
    names: &RustTypeNames,
    select: &impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
) -> Option<String> {
    let mut output = None::<String>;
    let mut copied = 0;
    for (start, path) in type_paths(display) {
        if let Some(selected) = names.definitions.get(path).and_then(|id| select(path, *id))
            && selected != path
        {
            let output = output.get_or_insert_with(|| String::with_capacity(display.len()));
            output.push_str(&display[copied..start]);
            output.push_str(&selected);
            copied = start + path.len();
        }
    }
    if let Some(output) = &mut output {
        output.push_str(&display[copied..]);
    }
    output
}
