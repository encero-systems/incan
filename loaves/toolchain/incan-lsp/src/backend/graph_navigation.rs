//! Editor navigation asks the engine. Oven exports the editor view's overlay as `incan graph` does and answers the
//! declarations, references and calls of a checked identity or a call hierarchy item, at byte ranges in their files;
//! the editor maps those ranges against the buffers it holds, or the files on disk, and never resolves a target itself.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use incan_semantics_core::CanonicalSymbolId;
use tower_lsp::lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyItem, CallHierarchyOutgoingCall, Location, Range, SymbolKind, Url,
};

use super::{DocumentState, span_to_range};

/// What one graph ask needs of the editor: the asking document's buffer and version, and every open buffer.
pub(super) struct GraphRequest {
    /// The asking document's file.
    pub(super) path: PathBuf,
    /// The asking document's URI, which items name as the document they were prepared in.
    pub(super) uri: Url,
    /// Its buffer.
    pub(super) source: String,
    /// Its version.
    pub(super) version: i32,
    /// Every open buffer, by canonical path, which the overlay mirrors and the answer's ranges describe.
    pub(super) open_sources: HashMap<PathBuf, String>,
}

impl GraphRequest {
    /// The request for a document, when it is a file.
    pub(super) fn for_document(uri: &Url, documents: &HashMap<Url, DocumentState>) -> Option<Self> {
        let document = documents.get(uri)?;
        let path = uri.to_file_path().ok()?;
        let open_sources = documents
            .iter()
            .filter_map(|(open, document)| {
                let path = open.to_file_path().ok()?;
                Some((path.canonicalize().unwrap_or(path), document.source.clone()))
            })
            .collect();
        Some(Self {
            path: path.canonicalize().unwrap_or(path),
            uri: uri.clone(),
            source: document.source.clone(),
            version: document.version,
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
            || data.get("document")?.as_str()? != self.uri.as_str()
        {
            return None;
        }
        Some(serde_json::json!({"query": query, "item": data.get("id")?.as_str()?}))
    }

    /// A hit's location, mapped against the open buffer of its file or the file on disk.
    fn location(&self, hit: &serde_json::Value) -> Option<Location> {
        let path = PathBuf::from(hit["path"].as_str()?);
        let start = usize::try_from(hit["start"].as_u64()?).ok()?;
        let end = usize::try_from(hit["end"].as_u64()?).ok()?;
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        let source = match self.open_sources.get(&canonical) {
            Some(source) => source.clone(),
            None => std::fs::read_to_string(&path).ok()?,
        };
        source.get(start..end)?;
        Some(Location {
            uri: Url::from_file_path(&path).ok()?,
            range: span_to_range(&source, start, end),
        })
    }

    /// A declaration hit as a call hierarchy item bound to this request's document and version.
    fn item(&self, hit: &serde_json::Value) -> Option<CallHierarchyItem> {
        let location = self.location(hit)?;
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
                "document": self.uri.as_str(),
            })),
        })
    }

    /// The first located hit.
    pub(super) fn definition(&self, hits: &[serde_json::Value]) -> Option<Location> {
        hits.iter().find_map(|hit| self.location(hit))
    }

    /// Every located hit once, in the order the answer lists them.
    pub(super) fn references(&self, hits: &[serde_json::Value]) -> Vec<Location> {
        let mut locations = Vec::new();
        for location in hits.iter().filter_map(|hit| self.location(hit)) {
            if !locations.contains(&location) {
                locations.push(location);
            }
        }
        locations
    }

    /// The declarations as call hierarchy items.
    pub(super) fn items(&self, hits: &[serde_json::Value]) -> Vec<CallHierarchyItem> {
        hits.iter().filter_map(|hit| self.item(hit)).collect()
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
        for call in calls {
            let Some(item) = self.item(&call["item"]) else {
                continue;
            };
            let ranges = call["ranges"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|range| self.location(range))
                .map(|location| location.range)
                .collect::<Vec<_>>();
            let id = call["item"]["id"].as_str().unwrap_or_default().to_string();
            grouped.insert(id, (item, ranges));
        }
        grouped
    }
}
