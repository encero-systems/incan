//! Editor navigation asks the engine. Oven exports the editor view's overlay as `incan graph` does and answers the
//! declarations, references and calls of a checked identity or a call hierarchy item, at byte ranges in their files;
//! the editor maps those ranges against the buffers it holds, or the files on disk, and never resolves a target itself.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_semantics_core::CanonicalSymbolId;
use tower_lsp::lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyItem, CallHierarchyOutgoingCall, Location, Range, SymbolKind, Url,
};

use crate::diagnostics::LineIndex;

use super::live_documents::{LiveBuffer, LiveSnapshot, resolved};

/// What one graph ask needs of the editor: the asking document's buffer and version, and every open buffer.
pub(super) struct GraphRequest {
    /// The asking document's file.
    pub(super) path: PathBuf,
    /// The asking document's URI, which items name as the document they were prepared in.
    pub(super) uri: Url,
    /// Its buffer.
    pub(super) source: Arc<str>,
    /// Its version.
    pub(super) version: i32,
    /// The open document revision, distinct across close and reopen.
    pub(super) revision: u64,
    /// Every open buffer, by canonical path, which the overlay mirrors and the answer's ranges describe.
    pub(super) open_sources: HashMap<PathBuf, Arc<str>>,
}

impl GraphRequest {
    /// Select live buffers and resolve paths on the blocking overlay thread.
    pub(super) fn for_document(uri: Url, buffer: &LiveBuffer, snapshot: &LiveSnapshot) -> Option<Self> {
        let path = buffer.path()?.to_path_buf();
        let mut open_sources = snapshot.sources();
        open_sources.insert(path.clone(), Arc::clone(&buffer.source));
        Some(Self {
            path,
            uri,
            source: Arc::clone(&buffer.source),
            version: buffer.version,
            revision: buffer.revision,
            open_sources,
        })
    }

    /// The ask that starts from a checked identity.
    pub(super) fn identity_ask(
        query: &str,
        identity: &CanonicalSymbolId,
        include_declaration: bool,
    ) -> serde_json::Value {
        serde_json::json!({"query": query, "identity": identity, "include_declaration": include_declaration})
    }

    /// The impact ask a hover sends: counts from an export Oven already holds, never one it starts.
    pub(super) fn impact_ask(identity: &CanonicalSymbolId) -> serde_json::Value {
        serde_json::json!({"query": "impact", "identity": identity, "cached_only": true})
    }

    /// The ask for the public project declarations named `name`.
    pub(super) fn named_ask(name: &str) -> serde_json::Value {
        serde_json::json!({"query": "named", "name": name})
    }

    /// The ask that starts from a call hierarchy item this request's document prepared at its current version; an
    /// item from another version asks nothing.
    pub(super) fn item_ask(&self, query: &str, item: &CallHierarchyItem) -> Option<serde_json::Value> {
        let data = item.data.as_ref()?;
        if data.get("documentVersion")?.as_i64()? != i64::from(self.version)
            || data.get("documentRevision")?.as_u64()? != self.revision
            || data.get("document")?.as_str()? != self.uri.as_str()
        {
            return None;
        }
        Some(serde_json::json!({"query": query, "item": data.get("id")?.as_str()?}))
    }

    /// A declaration hit as a call hierarchy item bound to this request's document and version.
    fn item(&self, hit: &serde_json::Value, sources: &mut ReplySources<'_>) -> Option<CallHierarchyItem> {
        let location = sources.location(hit)?;
        let kind = match hit["kind"].as_str()? {
            "function" => SymbolKind::FUNCTION,
            "method" => SymbolKind::METHOD,
            "model" | "struct" | "class" => SymbolKind::STRUCT,
            "enum" => SymbolKind::ENUM,
            "const" => SymbolKind::CONSTANT,
            _ => SymbolKind::VARIABLE,
        };
        Some(CallHierarchyItem {
            name: hit["name"].as_str()?.to_string(),
            kind,
            tags: None,
            detail: hit["signature"].as_str().map(str::to_string),
            uri: location.uri,
            range: location.range,
            selection_range: location.range,
            data: Some(serde_json::json!({
                "id": hit["id"].as_str()?,
                "documentVersion": self.version,
                "documentRevision": self.revision,
                "document": self.uri.as_str(),
            })),
        })
    }

    /// The first located hit.
    pub(super) fn definition(&self, hits: &[serde_json::Value]) -> Option<Location> {
        let mut sources = ReplySources::new(&self.open_sources);
        hits.iter().find_map(|hit| sources.location(hit))
    }

    /// Every located hit once, in the order the answer lists them.
    pub(super) fn references(&self, hits: &[serde_json::Value]) -> Vec<Location> {
        let mut sources = ReplySources::new(&self.open_sources);
        let mut seen = HashSet::new();
        hits.iter()
            .filter_map(|hit| sources.location(hit))
            .filter(|location| {
                let Range { start, end } = location.range;
                seen.insert((
                    location.uri.clone(),
                    start.line,
                    start.character,
                    end.line,
                    end.character,
                ))
            })
            .collect()
    }

    /// The declarations as call hierarchy items.
    pub(super) fn items(&self, hits: &[serde_json::Value]) -> Vec<CallHierarchyItem> {
        let mut sources = ReplySources::new(&self.open_sources);
        hits.iter().filter_map(|hit| self.item(hit, &mut sources)).collect()
    }

    /// Each caller with the ranges of its calls.
    pub(super) fn incoming(&self, calls: &[serde_json::Value]) -> Vec<CallHierarchyIncomingCall> {
        self.calls(calls)
            .into_values()
            .map(|(from, from_ranges)| CallHierarchyIncomingCall { from, from_ranges })
            .collect()
    }

    /// Each callee with the ranges of the calls to it.
    pub(super) fn outgoing(&self, calls: &[serde_json::Value]) -> Vec<CallHierarchyOutgoingCall> {
        self.calls(calls)
            .into_values()
            .map(|(to, from_ranges)| CallHierarchyOutgoingCall { to, from_ranges })
            .collect()
    }

    /// An incoming or outgoing answer's items and call ranges, by item id.
    fn calls(&self, calls: &[serde_json::Value]) -> BTreeMap<String, (CallHierarchyItem, Vec<Range>)> {
        let mut grouped = BTreeMap::new();
        let mut sources = ReplySources::new(&self.open_sources);
        for call in calls {
            let Some(item) = self.item(&call["item"], &mut sources) else {
                continue;
            };
            let ranges = call["ranges"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|range| sources.location(range))
                .map(|location| location.range)
                .collect::<Vec<_>>();
            let id = call["item"]["id"].as_str().unwrap_or_default().to_string();
            grouped.insert(id, (item, ranges));
        }
        grouped
    }
}

/// A source and its line index pinned for every occurrence projected from one reply.
struct SourceView {
    source: Arc<str>,
    lines: LineIndex,
}

/// Resolve each hit path once and observe each canonical file at most once, including failed reads.
struct ReplySources<'a> {
    open: &'a HashMap<PathBuf, Arc<str>>,
    canonical: HashMap<PathBuf, PathBuf>,
    observed: HashMap<PathBuf, Option<SourceView>>,
}

impl<'a> ReplySources<'a> {
    /// Start a reply with its immutable open buffers. Disk files are observed only if a hit names them.
    fn new(open: &'a HashMap<PathBuf, Arc<str>>) -> Self {
        Self {
            open,
            canonical: HashMap::new(),
            observed: HashMap::new(),
        }
    }

    /// Convert one well-formed graph hit using its pinned source. Keep the engine's URI spelling.
    fn location(&mut self, hit: &serde_json::Value) -> Option<Location> {
        let path = Path::new(hit["path"].as_str()?);
        let start = usize::try_from(hit["start"].as_u64()?).ok()?;
        let end = usize::try_from(hit["end"].as_u64()?).ok()?;
        let uri = Url::from_file_path(path).ok()?;
        if !self.canonical.contains_key(path) {
            let canonical = if self.open.contains_key(path) {
                path.to_path_buf()
            } else {
                resolved(path)
            };
            self.canonical.insert(path.to_path_buf(), canonical);
        }
        let canonical = self.canonical.get(path)?;
        if !self.observed.contains_key(canonical) {
            let source = self
                .open
                .get(canonical)
                .cloned()
                .or_else(|| std::fs::read_to_string(canonical).ok().map(Arc::from));
            self.observed.insert(
                canonical.clone(),
                source.map(|source| SourceView {
                    lines: LineIndex::new(&source),
                    source,
                }),
            );
        }
        let view = self.observed.get(canonical)?.as_ref()?;
        view.source.get(start..end)?;
        Some(Location {
            uri,
            range: view.lines.range(&view.source, start, end),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{HashMap, ReplySources};

    /// A hit on an open file is mapped against its buffer, not the file on disk, though the answer writes the file's
    /// path another way.
    #[test]
    fn a_hit_on_an_open_file_reads_its_buffer() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan lsp open {}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let path = folder.join("a.incn");
            std::fs::write(&path, "saved\n")?;
            let open = HashMap::from([(super::resolved(&path), std::sync::Arc::from("\n\nunsaved\n"))]);
            let named = std::fs::canonicalize(&folder)?.join("a.incn");
            let hit = serde_json::json!({"path": named, "start": 2, "end": 9});
            let location = ReplySources::new(&open).location(&hit).ok_or("no location")?;
            assert_eq!(location.range.start.line, 2);
            // The space in the folder's name is escaped in the address, which names the same file again.
            assert!(location.uri.path().contains("incan%20lsp%20open"), "{}", location.uri);
            let answered = location.uri.to_file_path().map_err(|()| "the address names no file")?;
            assert_eq!(super::resolved(&answered), super::resolved(&path));
            Ok(())
        })();
        std::fs::remove_dir_all(folder)?;
        result
    }

    /// A closed source remains the same observation for every hit until the next reply.
    #[test]
    fn one_source_revision_supplies_every_hit() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("incan-lsp-reply-{}.incn", std::process::id()));
        let mut file = std::fs::OpenOptions::new().create_new(true).write(true).open(&path)?;
        let result = (|| {
            use std::io::Write;
            file.write_all("😀hello\n".as_bytes())?;
            let hit = serde_json::json!({"path": path, "start": 4, "end": 9});
            let open = HashMap::new();
            let mut first = ReplySources::new(&open);
            let observed = first.location(&hit).ok_or("no initial location")?;
            std::fs::write(&path, "x\n hello\n")?;
            let retained = first.location(&hit).ok_or("no retained location")?;
            assert_eq!(retained, observed);
            assert_eq!(retained.range.start.character, 2);
            let later = ReplySources::new(&open).location(&hit).ok_or("no later location")?;
            assert_eq!(later.range.start.line, 1);
            Ok(())
        })();
        drop(file);
        std::fs::remove_file(path)?;
        result
    }
}
