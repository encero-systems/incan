//! Versioned indexed Crumb-row Loaf graphs. The index locates independent records; decoding does not need source or a
//! checker.

mod crumb;
mod paths;
mod store_rows;

pub use store_rows::project_store_rows;

use crate::{CodegraphHeaderRecord, CodegraphRecord};
use crumb::{
    PayloadCodec, decode_graph_value, decode_index, decode_origins, encode_graph_value, encode_origins, read_first_row,
    write_index,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufWriter, Read, Seek, Write};
use std::path::Path;

/// Layout version of `.incngraph`. Independent Crumb origins and a paged range directory precede the record rows.
pub const GRAPH_ARTIFACT_VERSION: u32 = 8;

/// A malformed or unsupported graph never supplies partial semantic facts to an inspection consumer.
#[derive(Debug, thiserror::Error)]
pub enum GraphArtifactError {
    /// The producer or reader could not encode or decode a graph wire value.
    #[error("invalid graph wire value: {0}")]
    Wire(#[from] serde_json::Error),
    /// The output could not accept an encoded graph section.
    #[error("cannot write graph artifact: {0}")]
    Write(#[from] io::Error),
    /// The artifact's header, dictionary, index or payload violates the versioned binary layout.
    #[error("malformed graph artifact: {0}")]
    Malformed(String),
    /// The installed reader does not implement the artifact's layout version.
    #[error(
        "graph artifact version {0}; this compiler reads version {GRAPH_ARTIFACT_VERSION}, the layout with the origins \
         index; rebuild the graph with this compiler"
    )]
    Version(u32),
}

/// One independently decodable graph record in payload order.
struct Entry {
    kind: String,
    id: String,
    offset: u64,
    length: u64,
}

/// Record ranges are decoded once; independently typed Crumb rows remain lazy.
struct Index {
    fields: Vec<String>,
    entries: Vec<Entry>,
}

/// The package and module path of one compiler-resolved dependency origin.
type PackageOrigin = (String, Vec<String>);

/// Encode compiler-owned facts without persisting JSON, physical source roots or span-bearing declaration IDs.
pub fn encode_graph(records: &[CodegraphRecord], root: &Path) -> Result<Vec<u8>, GraphArtifactError> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let ids = paths::identities(records, &root)?;
    let mut output = Vec::new();
    let records = records.iter().map(|record| portable_record(record, &root, &ids));
    write_portable_rows(records, &mut output)?;
    Ok(output)
}

/// Stage each Rust occurrence as it is observed. Only files, modules, declarations and imports precede the body
/// traversal. Their link rewrites are known before the first row, and Rust occurrences can link only to that prefix
/// or to external declarations. An occurrence's own ID can therefore be normalized and forgotten at emission.
///
/// The caller supplies an empty private payload stream and a private destination. The directory must precede the
/// payload on the wire, so only the completed graph is copied into the destination.
pub fn write_rust_graph<P: Read + Write + Seek>(
    header: CodegraphHeaderRecord,
    declarations: Vec<CodegraphRecord>,
    root: &Path,
    payload: &mut P,
    output: &mut impl Write,
    occurrences: impl FnOnce(
        &mut dyn FnMut(CodegraphRecord) -> Result<(), GraphArtifactError>,
    ) -> Result<(), GraphArtifactError>,
) -> Result<(), GraphArtifactError> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let scope = paths::identity_scope(&header);
    let ids = paths::identities_in_scope(&declarations, &root, &scope)?;
    let mut rows = GraphRows::default();
    {
        let mut staged = BufWriter::with_capacity(64 * 1024, &mut *payload);
        for record in std::iter::once(CodegraphRecord::Header(header)).chain(declarations) {
            let wire = portable_record(&record, &root, &ids)?;
            drop(record);
            rows.append(wire, &mut staged)?;
        }
        occurrences(&mut |record| {
            let id = match &record {
                CodegraphRecord::Reference(reference) => &reference.id,
                CodegraphRecord::Call(call) => &call.id,
                _ => return Err(GraphArtifactError::Malformed("expected a Rust occurrence".into())),
            };
            let identity = paths::physical_identity(id, &root, &scope);
            let mut wire = portable_record(&record, &root, &ids)?;
            drop(record);
            if let Some(identity) = identity {
                wire["id"] = Value::String(identity);
            }
            rows.append(wire, &mut staged)
        })?;
        staged.flush()?;
    }
    rows.write_directory(output)?;
    payload.rewind()?;
    io::copy(payload, output)?;
    Ok(())
}

/// Normalize one compiler-owned record before it enters the shared artifact codec.
fn portable_record(
    record: &CodegraphRecord,
    root: &Path,
    ids: &BTreeMap<String, String>,
) -> Result<Value, GraphArtifactError> {
    let mut wire = serde_json::to_value(record)?;
    paths::portable(&mut wire, root, ids);
    Ok(wire)
}

/// Re-encode an authenticated seed reader's complete JSONL export with an empty source root.
/// The semantic schema must match. The existing compiler, export identities and portable paths are preserved.
pub fn reencode_graph(records: impl BufRead, output: &mut impl Write) -> Result<(), GraphArtifactError> {
    let mut records = records.lines();
    let header = records
        .next()
        .ok_or_else(|| GraphArtifactError::Malformed("graph records have no header".into()))??;
    let header: Value = serde_json::from_str(&header)?;
    if header.get("record").and_then(Value::as_str) != Some("header")
        || header.get("schema_version").and_then(Value::as_u64) != Some(u64::from(crate::CODEGRAPH_SCHEMA_VERSION))
    {
        return Err(GraphArtifactError::Malformed(
            "invalid graph header or unsupported graph wire schema".into(),
        ));
    }
    let records = records.map(|line| {
        let wire: Value = serde_json::from_str(&line?)?;
        if wire.get("record").and_then(Value::as_str) == Some("header") {
            return Err(GraphArtifactError::Malformed("graph has more than one header".into()));
        }
        Ok(wire)
    });
    write_portable_rows(std::iter::once(Ok(header)).chain(records), output)
}

/// Write already portable records through the same compiler-owned codec used for new checked graphs.
fn write_portable_rows(
    records: impl Iterator<Item = Result<Value, GraphArtifactError>>,
    output: &mut impl Write,
) -> Result<(), GraphArtifactError> {
    let mut rows = GraphRows::default();
    let mut payload = Vec::new();
    for record in records {
        rows.append(record?, &mut payload)?;
    }
    rows.write_directory(output)?;
    output.write_all(&payload)?;
    Ok(())
}

/// Keep only the metadata needed to locate and decode previously written rows.
#[derive(Default)]
struct GraphRows {
    fields: BTreeMap<String, u32>,
    entries: Vec<Entry>,
    origins: BTreeSet<PackageOrigin>,
    codecs: BTreeMap<String, PayloadCodec>,
    offset: u64,
}

impl GraphRows {
    /// Encode one portable row and retain its range only after the payload stream accepts the bytes.
    fn append(&mut self, mut wire: Value, payload: &mut impl Write) -> Result<(), GraphArtifactError> {
        let object = wire
            .as_object_mut()
            .ok_or_else(|| GraphArtifactError::Malformed("expected graph object".into()))?;
        let Some(Value::String(kind)) = object.remove("record") else {
            return Err(GraphArtifactError::Malformed("missing graph record kind".into()));
        };
        let id = match object.remove("id") {
            Some(Value::String(id)) if kind != "header" && !id.is_empty() => id,
            None if kind == "header" => String::new(),
            _ => return Err(GraphArtifactError::Malformed("invalid graph record identity".into())),
        };
        if matches!(kind.as_str(), "reference" | "call" | "import") {
            package_origins(&wire, &mut self.origins)?;
        }
        let document = encode_graph_value(wire, &mut self.fields)?;
        let bytes = payload_codec(&mut self.codecs, &kind)?
            .write(&id, document)
            .ok_or_else(|| GraphArtifactError::Malformed("cannot encode graph Crumb row".into()))?;
        let length = u64::try_from(bytes.len()).map_err(|error| GraphArtifactError::Malformed(error.to_string()))?;
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(|| GraphArtifactError::Malformed("graph payload range overflow".into()))?;
        payload.write_all(&bytes)?;
        self.entries.push(Entry {
            kind,
            id,
            offset: self.offset,
            length,
        });
        self.offset = end;
        Ok(())
    }

    /// Write the established origins row and directory pages before the caller appends the payload.
    fn write_directory(self, output: &mut impl Write) -> Result<(), GraphArtifactError> {
        let mut names: Vec<_> = self.fields.into_iter().collect();
        names.sort_by_key(|(_, index)| *index);
        let index = Index {
            fields: names.into_iter().map(|(name, _)| name).collect(),
            entries: self.entries,
        };
        output.write_all(&encode_origins(self.origins)?)?;
        write_index(index, output)
    }
}

/// Read a graph file's package origins from its first Crumb row, ahead of the record index.
/// Neither the index nor any record is read. This is a storage projection for selecting dependency Loaves; package
/// selection and closure traversal remain with the consumer.
pub fn read_origins(path: &Path) -> Result<Vec<Value>, GraphArtifactError> {
    let file = std::fs::File::open(path)
        .map_err(|error| GraphArtifactError::Malformed(format!("cannot read {}: {error}", path.display())))?;
    let (origins, _) = decode_origins(&read_first_row(file)?)?;
    Ok(origin_values(&origins))
}

/// Project the typed origins to the public JSON representation in the query's established lexical order.
fn origin_values(origins: &[PackageOrigin]) -> Vec<Value> {
    let mut values = origins
        .iter()
        .map(|(library, module)| serde_json::json!({"kind": "package", "library": library, "module_path": module}))
        .collect::<Vec<_>>();
    values.sort_by_cached_key(Value::to_string);
    values
}

/// Add the package origins one portable reference, call or import record names, on its own identities and its
/// bindings', to the graph's origins directory as resolved package identities.
fn package_origins(record: &Value, origins: &mut BTreeSet<PackageOrigin>) -> Result<(), GraphArtifactError> {
    let bindings = record.get("bindings").and_then(Value::as_array);
    for value in std::iter::once(record).chain(bindings.into_iter().flatten()) {
        for field in ["canonical_identity", "stable_identity"] {
            if let Some(origin) = value.get(field).and_then(|value| value.get("origin"))
                && origin.get("kind").and_then(Value::as_str) == Some("package")
            {
                let crate::CodegraphSymbolOrigin::Package { library, module_path } =
                    serde_json::from_value(origin.clone())?
                else {
                    return Err(GraphArtifactError::Malformed("invalid package origin".into()));
                };
                origins.insert((library, module_path));
            }
        }
    }
    Ok(())
}

/// A validated artifact index and its uninterpreted payload. Readers can request record groups without decoding
/// unrelated facts.
pub struct GraphArtifact {
    origins: Vec<PackageOrigin>,
    index: Index,
    payload: Vec<u8>,
    codecs: BTreeMap<String, PayloadCodec>,
}

impl GraphArtifact {
    /// The compiler-owned package origins the graph's reference, call and import records name, read from the origins
    /// section the producer wrote, so no record is decoded. This is a storage projection for selecting dependency
    /// Loaves; package selection and closure traversal remain with the consumer.
    pub fn origins(&self) -> Result<Vec<Value>, GraphArtifactError> {
        self.value(
            self.index
                .entries
                .first()
                .ok_or_else(|| GraphArtifactError::Malformed("missing header".into()))?,
        )?;
        Ok(origin_values(&self.origins))
    }

    /// Decode and validate the complete directory of record ranges before exposing any graph values.
    pub fn decode(bytes: &[u8]) -> Result<Self, GraphArtifactError> {
        let malformed = || GraphArtifactError::Malformed("invalid header or record range".into());
        let (origins, first) = decode_origins(bytes)?;
        let remaining = bytes.get(first..).ok_or_else(malformed)?;
        let (index, second) = decode_index(remaining)?;
        let payload = remaining.get(second..).ok_or_else(malformed)?.to_vec();
        if index.entries.first().is_none_or(|entry| entry.kind != "header")
            || index.entries.iter().filter(|entry| entry.kind == "header").count() != 1
        {
            return Err(GraphArtifactError::Malformed(
                "expected exactly one leading header".into(),
            ));
        }
        let mut next = 0usize;
        for entry in &index.entries {
            let offset = usize::try_from(entry.offset).map_err(|_| malformed())?;
            let length = usize::try_from(entry.length).map_err(|_| malformed())?;
            let stop = offset.checked_add(length).ok_or_else(malformed)?;
            if offset != next || stop > payload.len() {
                return Err(malformed());
            }
            next = stop;
        }
        if next != payload.len() {
            return Err(malformed());
        }
        let mut codecs = BTreeMap::new();
        for entry in &index.entries {
            payload_codec(&mut codecs, &entry.kind)?;
        }
        Ok(Self {
            origins,
            index,
            payload,
            codecs,
        })
    }

    /// Decode selected wire records for JSON query output. An empty group exports everything; `nodes` keeps module
    /// and declaration nodes, and every group retains headers so provenance remains available to consumers.
    pub fn records(&self, root: &Path, group: &str) -> Result<Vec<Value>, GraphArtifactError> {
        self.projected_records(root, group, &BTreeMap::new())
    }

    /// Decode selected records with an optional consumer-owned field projection per record kind. Wire validation
    /// precedes projection, the complete header remains available, and retained source paths are restored without
    /// inferring any new facts.
    pub fn projected_records(
        &self,
        root: &Path,
        group: &str,
        fields: &BTreeMap<String, Vec<String>>,
    ) -> Result<Vec<Value>, GraphArtifactError> {
        let mut records = Vec::new();
        for entry in &self.index.entries {
            let selected = group.split(',').any(|group| {
                entry.kind == group || (group == "nodes" && matches!(entry.kind.as_str(), "module" | "declaration"))
            });
            if !group.is_empty() && entry.kind != "header" && !selected {
                continue;
            }
            records.push(project_value(self.value(entry)?, &entry.kind, root, fields));
        }
        Ok(records)
    }

    /// Decode one already range-checked payload and verify its index tag and export-local linkage key.
    fn value(&self, entry: &Entry) -> Result<Value, GraphArtifactError> {
        let offset = usize::try_from(entry.offset).map_err(|error| GraphArtifactError::Malformed(error.to_string()))?;
        let length = usize::try_from(entry.length).map_err(|error| GraphArtifactError::Malformed(error.to_string()))?;
        let payload = self
            .codecs
            .get(&entry.kind)
            .and_then(|codec| codec.read(&self.payload[offset..offset + length], &entry.id))
            .ok_or_else(|| GraphArtifactError::Malformed("graph Crumb row does not match its index".into()))?;
        record_value(&payload, &self.index.fields, &entry.kind, &entry.id)
    }
}

/// Admit the decoded row's identity and header schema for both storage placements.
fn record_value(payload: &[u8], fields: &[String], kind: &str, id: &str) -> Result<Value, GraphArtifactError> {
    let Value::Object(mut value) = decode_graph_value(payload, fields)? else {
        return Err(GraphArtifactError::Malformed("expected graph record fields".into()));
    };
    if value.contains_key("record") || value.contains_key("id") {
        return Err(GraphArtifactError::Malformed("repeated graph record identity".into()));
    }
    if kind == "header"
        && value.get("schema_version").and_then(Value::as_u64) != Some(u64::from(crate::CODEGRAPH_SCHEMA_VERSION))
    {
        return Err(GraphArtifactError::Malformed("unsupported graph wire schema".into()));
    }
    value.insert("record".into(), Value::String(kind.to_owned()));
    if !id.is_empty() {
        value.insert("id".into(), Value::String(id.to_owned()));
    }
    Ok(Value::Object(value))
}

/// Apply the same consumer field selection and source anchoring to any admitted graph row.
fn project_value(mut value: Value, kind: &str, root: &Path, fields: &BTreeMap<String, Vec<String>>) -> Value {
    if kind != "header"
        && let Some(kept) = fields.get(kind)
        && let Some(object) = value.as_object_mut()
    {
        object.retain(|field, _| kept.contains(field));
    }
    paths::restore(&mut value, root);
    value
}

/// Prepare each registered row model once per graph, for both the writer and the lazy reader.
fn payload_codec<'a>(
    codecs: &'a mut BTreeMap<String, PayloadCodec>,
    kind: &str,
) -> Result<&'a PayloadCodec, GraphArtifactError> {
    if !codecs.contains_key(kind) {
        let (selector, model) = crumb_model(kind)
            .ok_or_else(|| GraphArtifactError::Malformed(format!("unknown graph record kind {kind}")))?;
        let codec = PayloadCodec::new(selector, model)
            .ok_or_else(|| GraphArtifactError::Malformed(format!("cannot admit graph record model {model}")))?;
        codecs.insert(kind.to_owned(), codec);
    }
    codecs
        .get(kind)
        .ok_or_else(|| GraphArtifactError::Malformed(format!("missing graph record model {kind}")))
}

/// The Crumb selector and versioned model path that a graph record kind's rows are written under; `None` for a kind
/// the wire format does not know.
fn crumb_model(kind: &str) -> Option<(&'static [u8], &'static str)> {
    Some(match kind {
        "header" => (b"cghead\0", "incan.codegraph.header/4"),
        "file" => (b"cgfile\0", "incan.codegraph.file/4"),
        "namespace" => (b"cgnmsp\0", "incan.codegraph.namespace/4"),
        "module" => (b"cgmodu\0", "incan.codegraph.module/4"),
        "declaration" => (b"cgdecl\0", "incan.codegraph.declaration/4"),
        "import" => (b"cgimpt\0", "incan.codegraph.import/4"),
        "export" => (b"cgexpt\0", "incan.codegraph.export/4"),
        "reference" => (b"cgrefe\0", "incan.codegraph.reference/4"),
        "call" => (b"cgcall\0", "incan.codegraph.call/4"),
        "containment" => (b"cgcont\0", "incan.codegraph.containment/4"),
        "diagnostic" => (b"cgdiag\0", "incan.codegraph.diagnostic/4"),
        "registry" => (b"cgregi\0", "incan.codegraph.registry/4"),
        "c_binding" => (b"cgbind\0", "incan.codegraph.c-binding/4"),
        "c_binding_call" => (b"cgclal\0", "incan.codegraph.c-binding-call/4"),
        "c_binding_facade" => (b"cgfacd\0", "incan.codegraph.c-binding-facade/4"),
        "capability" => (b"cgcapb\0", "incan.codegraph.capability/4"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{GraphArtifact, GraphArtifactError, crumb_model, encode_graph, reencode_graph, write_rust_graph};
    use crate::{
        CODEGRAPH_SCHEMA_VERSION, CodegraphFileRecord, CodegraphHeaderRecord, CodegraphLanguage, CodegraphMode,
        CodegraphProvenance, CodegraphRecord,
    };
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::io::Cursor;
    use std::path::Path;

    #[test]
    fn all_sixteen_record_kinds_have_distinct_crumb_models() -> Result<(), String> {
        let kinds = [
            "header",
            "file",
            "namespace",
            "module",
            "declaration",
            "import",
            "export",
            "reference",
            "call",
            "containment",
            "diagnostic",
            "registry",
            "c_binding",
            "c_binding_call",
            "c_binding_facade",
            "capability",
        ];
        let mut selectors = std::collections::BTreeSet::new();
        let mut models = std::collections::BTreeSet::new();
        for kind in kinds {
            let Some((selector, model)) = crumb_model(kind) else {
                return Err(format!("missing Crumb model for {kind}"));
            };
            assert_eq!(selector.len(), 7);
            assert!(selectors.insert(selector));
            assert!(models.insert(model));
        }
        Ok(())
    }

    /// Index each row independently and give repeated rows of one kind the same external model.
    /// Independently published rows use the portable artifact projection.
    #[test]
    fn every_indexed_graph_record_is_an_independent_crumb_row() -> Result<(), Box<dyn std::error::Error>> {
        let records = vec![
            CodegraphRecord::Header(CodegraphHeaderRecord {
                schema_version: CODEGRAPH_SCHEMA_VERSION,
                compiler_version: "test".to_string(),
                mode: CodegraphMode::Strict,
                root_path: "src/main.incn".to_string(),
                languages: vec![CodegraphLanguage::Incan],
                package: None,
                semantic_contexts: Vec::new(),
                degraded: false,
            }),
            CodegraphRecord::File(CodegraphFileRecord {
                id: "file:src/main.incn".to_string(),
                language: CodegraphLanguage::Incan,
                path: "src/main.incn".to_string(),
                size_bytes: 12,
                provenance: CodegraphProvenance::Source,
                degraded: false,
            }),
            CodegraphRecord::File(CodegraphFileRecord {
                id: "file:src/helper.incn".into(),
                language: CodegraphLanguage::Incan,
                path: "src/helper.incn".into(),
                size_bytes: 24,
                provenance: CodegraphProvenance::Source,
                degraded: false,
            }),
        ];
        let encoded = encode_graph(&records, Path::new("."))?;
        let graph = GraphArtifact::decode(&encoded)?;
        let mut file_models = Vec::new();
        for entry in &graph.index.entries {
            let offset = usize::try_from(entry.offset)?;
            let length = usize::try_from(entry.length)?;
            let row = &graph.payload[offset..offset + length];
            assert_eq!(&row[..4], b"CRMB");
            let codec = graph.codecs.get(&entry.kind).ok_or("missing graph row model")?;
            let model = codec.model_reference(row)?;
            if entry.kind == "file" {
                file_models.push(model);
            }
        }
        let [first, second] = file_models.as_slice() else {
            return Err("expected two indexed file rows".into());
        };
        assert_eq!(first, second, "both file rows must reference the same model");
        let mut expected = records
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        for value in &mut expected {
            super::paths::restore(value, Path::new("."));
        }
        assert_eq!(graph.records(Path::new("."), "")?, expected);

        let mut transfer = Vec::new();
        graph.write_store_rows(&mut transfer)?;
        let (_, rows) = std::str::from_utf8(&transfer)?
            .split_once('\n')
            .ok_or("missing transfer origins")?;
        let mut projected = Vec::new();
        super::project_store_rows(rows.as_bytes(), Path::new("."), &Default::default(), &mut projected)?;
        let presented = std::str::from_utf8(&projected)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<serde_json::Value>, _>>()?;
        assert_eq!(presented, expected);
        Ok(())
    }

    /// The projection the origins read made before the index existed, kept as the oracle: decode every reference,
    /// call and import record and collect the package origins on its own and its bindings' identities.
    fn decoded_origins(graph: &GraphArtifact) -> Result<Vec<Value>, GraphArtifactError> {
        let mut origins = BTreeMap::new();
        for entry in &graph.index.entries {
            if !matches!(entry.kind.as_str(), "reference" | "call" | "import") {
                continue;
            }
            let record = graph.value(entry)?;
            let bindings = record.get("bindings").and_then(Value::as_array);
            for value in std::iter::once(&record).chain(bindings.into_iter().flatten()) {
                for field in ["canonical_identity", "stable_identity"] {
                    if let Some(origin) = value.get(field).and_then(|value| value.get("origin"))
                        && origin.get("kind").and_then(Value::as_str) == Some("package")
                    {
                        origins.insert(serde_json::to_string(origin)?, origin.clone());
                    }
                }
            }
        }
        Ok(origins.into_values().collect())
    }

    fn package(library: &str, module: &str) -> Value {
        json!({"kind": "package", "library": library, "module_path": [module]})
    }

    fn canonical(origin: Value, name: &str) -> Value {
        json!({
            "namespace": "value",
            "origin": origin,
            "declaration_name": name,
            "declaration_kind": "function",
            "scope_discriminant": null,
            "declaration_span": {"start": 0, "end": 1}
        })
    }

    fn stable(origin: Value, name: &str) -> Value {
        json!({
            "namespace": "value",
            "origin": origin,
            "declaration_name": name,
            "declaration_kind": "function",
            "location": {"kind": "module_level"}
        })
    }

    /// A header, then a reference, a call and an import whose identities and bindings name package, module and Rust
    /// origins, one package twice, and an export naming a package no reference, call or import names.
    fn origin_records() -> Result<Vec<CodegraphRecord>, serde_json::Error> {
        let rust_crate = json!({"kind": "rust_crate", "path": ["serde_json"]});
        let values = [
            json!({
                "record": "header",
                "schema_version": CODEGRAPH_SCHEMA_VERSION,
                "compiler_version": "test",
                "mode": "strict",
                "root_path": "src/main.incn",
                "languages": ["incan"],
                "package": null,
                "semantic_contexts": [],
                "degraded": false
            }),
            json!({
                "record": "reference",
                "id": "reference:1",
                "language": "incan",
                "module_id": "module:main",
                "name": "first",
                "kind": "identifier",
                "canonical_identity": canonical(package("lib_a", "m"), "first"),
                "stable_identity": stable(package("lib_b", "n"), "first"),
                "provenance": "checked",
                "degraded": false
            }),
            json!({
                "record": "call",
                "id": "call:1",
                "language": "incan",
                "module_id": "module:main",
                "callee": "second",
                "kind": "function",
                "argument_count": 0,
                "type_argument_count": 0,
                "canonical_identity": canonical(json!({"kind": "module", "path": ["main"]}), "second"),
                "stable_identity": stable(package("lib_c", "p"), "second"),
                "provenance": "checked",
                "degraded": false
            }),
            json!({
                "record": "import",
                "id": "import:1",
                "language": "incan",
                "module_id": "module:main",
                "kind": "from",
                "path": "lib_a.m",
                "items": ["first", "native", "third"],
                "bindings": [
                    {"local_name": "first", "canonical_identity": canonical(package("lib_a", "m"), "first")},
                    {"local_name": "native", "canonical_identity": canonical(rust_crate, "native")},
                    {"local_name": "third", "stable_identity": stable(package("lib_d", "q"), "third")}
                ],
                "visibility": "private",
                "provenance": "checked",
                "degraded": false
            }),
            json!({
                "record": "export",
                "id": "export:1",
                "language": "incan",
                "module_id": "module:main",
                "name": "exported",
                "kind": "declaration",
                "source_id": "call:1",
                "canonical_identity": canonical(package("lib_z", "z"), "exported"),
                "provenance": "checked",
                "degraded": false
            }),
        ];
        values.into_iter().map(serde_json::from_value).collect()
    }

    /// The staged Rust producer and the release's graph refresh both use the same portable row and index layout.
    #[test]
    fn streaming_graph_writers_preserve_the_wire_bytes() -> Result<(), GraphArtifactError> {
        let root = Path::new("/graph-streaming-test");
        let mut records = origin_records()?.into_iter();
        let Some(CodegraphRecord::Header(mut header)) = records.next() else {
            return Err(GraphArtifactError::Malformed("test graph has no header".into()));
        };
        header.languages = vec![CodegraphLanguage::Rust];
        let file = CodegraphRecord::File(CodegraphFileRecord {
            id: "file:/graph-streaming-test/src/lib.rs".into(),
            language: CodegraphLanguage::Rust,
            path: "/graph-streaming-test/src/lib.rs".into(),
            size_bytes: 0,
            provenance: CodegraphProvenance::Source,
            degraded: false,
        });
        let mut prefix = vec![file];
        let mut occurrences = Vec::new();
        for record in records {
            match record {
                CodegraphRecord::Reference(mut reference) => {
                    reference.language = CodegraphLanguage::Rust;
                    reference.id.push_str(":/graph-streaming-test");
                    reference.target_id = Some("file:/graph-streaming-test/src/lib.rs".into());
                    occurrences.push(CodegraphRecord::Reference(reference));
                }
                CodegraphRecord::Call(mut call) => {
                    call.language = CodegraphLanguage::Rust;
                    occurrences.push(CodegraphRecord::Call(call));
                }
                CodegraphRecord::Import(mut import) => {
                    import.language = CodegraphLanguage::Rust;
                    prefix.push(CodegraphRecord::Import(import));
                }
                _ => {}
            }
        }
        let records = std::iter::once(CodegraphRecord::Header(header.clone()))
            .chain(prefix.iter().chain(&occurrences).cloned())
            .collect::<Vec<_>>();
        let expected = encode_graph(&records, root)?;
        let mut payload = Cursor::new(Vec::new());
        let mut streamed = Vec::new();
        write_rust_graph(header, prefix, root, &mut payload, &mut streamed, |sink| {
            occurrences.into_iter().try_for_each(sink)
        })?;
        assert_eq!(streamed, expected);

        let expected = encode_graph(&origin_records()?, Path::new("."))?;
        let records = GraphArtifact::decode(&expected)?.records(Path::new(""), "")?;
        let mut transport = Vec::new();
        for record in records {
            serde_json::to_writer(&mut transport, &record)?;
            transport.push(b'\n');
        }
        let mut migrated = Vec::new();
        reencode_graph(transport.as_slice(), &mut migrated)?;
        assert_eq!(migrated, expected);
        assert!(reencode_graph(&b"{\"record\":\"header\",\"schema_version\":0}\n"[..], &mut migrated).is_err());
        Ok(())
    }

    #[test]
    fn the_origins_index_holds_what_a_full_decode_of_the_records_collects() -> Result<(), Box<dyn std::error::Error>> {
        let graph = GraphArtifact::decode(&encode_graph(&origin_records()?, Path::new("."))?)?;
        let expected = vec![
            package("lib_a", "m"),
            package("lib_b", "n"),
            package("lib_c", "p"),
            package("lib_d", "q"),
        ];
        assert_eq!(decoded_origins(&graph)?, expected);
        assert_eq!(graph.origins()?, expected);
        Ok(())
    }

    /// A large directory admits its bounded pages without asking for the referenced record bytes.
    #[test]
    fn a_graph_directory_preserves_ranges_across_pages() -> Result<(), Box<dyn std::error::Error>> {
        let index = super::Index {
            fields: vec!["field".into()],
            entries: (0..5_000_u64)
                .map(|ordinal| super::Entry {
                    kind: if ordinal % 2 == 0 { "reference" } else { "call" }.into(),
                    id: format!("record:{ordinal}"),
                    offset: ordinal * 128,
                    length: 128,
                })
                .collect(),
        };
        let mut encoded = Vec::new();
        super::write_index(index, &mut encoded)?;
        let length = encoded.len();
        encoded.extend(b"payload");
        let (index, consumed) = super::decode_index(&encoded)?;
        assert_eq!(consumed, length);
        assert_eq!(index.fields, ["field"]);
        assert_eq!(index.entries.len(), 5_000);
        let entry = &index.entries[4_097];
        assert_eq!(
            (&*entry.kind, &*entry.id, entry.offset, entry.length),
            ("call", "record:4097", 524_416, 128)
        );
        assert!(super::decode_index(&encoded[..length - 1]).is_err());
        Ok(())
    }

    #[test]
    fn the_origins_read_decodes_no_reference_call_or_import_record() -> Result<(), Box<dyn std::error::Error>> {
        let mut encoded = encode_graph(&origin_records()?, Path::new("."))?;
        let graph = GraphArtifact::decode(&encoded)?;
        let reference = graph
            .index
            .entries
            .iter()
            .find(|entry| entry.kind == "reference")
            .ok_or("the graph has no reference record")?;
        // Damage the reference row's Crumb magic: decoding that record now fails, while its range stays valid.
        let damaged = encoded.len() - graph.payload.len() + usize::try_from(reference.offset)?;
        encoded[damaged] ^= 0xff;
        let graph = GraphArtifact::decode(&encoded)?;
        assert!(graph.records(Path::new("."), "reference").is_err());
        assert_eq!(graph.origins()?.len(), 4);
        Ok(())
    }

    #[test]
    fn a_graph_without_the_origins_index_is_refused_with_its_reason() -> Result<(), Box<dyn std::error::Error>> {
        let mut encoded = encode_graph(&origin_records()?, Path::new("."))?;
        encoded[..4].copy_from_slice(&2u32.to_le_bytes());
        let Err(refusal) = GraphArtifact::decode(&encoded) else {
            return Err("a version 2 graph was read".into());
        };
        assert!(matches!(refusal, GraphArtifactError::Version(2)));
        let reason = refusal.to_string();
        assert!(reason.contains("version 2"), "{reason}");
        assert!(reason.contains("origins index"), "{reason}");
        assert!(reason.contains("rebuild"), "{reason}");
        Ok(())
    }

    #[test]
    fn a_graph_file_answers_its_origins_from_the_bytes_ahead_of_its_records() -> Result<(), Box<dyn std::error::Error>>
    {
        let encoded = encode_graph(&origin_records()?, Path::new("."))?;
        let graph = GraphArtifact::decode(&encoded)?;
        let directory = std::env::temp_dir().join(format!("incan-codegraph-origins-{}", std::process::id()));
        std::fs::create_dir_all(&directory)?;
        let whole = directory.join("whole.incngraph");
        std::fs::write(&whole, &encoded)?;
        assert_eq!(super::read_origins(&whole)?, graph.origins()?);
        // Without the record index and the records, the file still answers its origins, and nothing else.
        let truncated = directory.join("truncated.incngraph");
        let (_, origins_end) = super::decode_origins(&encoded)?;
        std::fs::write(&truncated, &encoded[..origins_end])?;
        assert_eq!(super::read_origins(&truncated)?, graph.origins()?);
        assert!(GraphArtifact::decode(&std::fs::read(&truncated)?).is_err());
        std::fs::remove_dir_all(&directory)?;
        Ok(())
    }

    /// The standard primitives graphs the selected installation ships, every profile it ships one for.
    fn installed_primitives_graphs(home: &Path) -> Result<Vec<std::path::PathBuf>, std::io::Error> {
        let mut graphs = Vec::new();
        let stem = incan_loaf_names::artifact_stem("std/primitives");
        for toolchain in std::fs::read_dir(home.join("toolchains"))? {
            let loaf = toolchain?.path().join("loaves").join(&stem);
            for profile in ["release", "debug"] {
                let graph = loaf.join(profile).join(format!("{stem}.incngraph"));
                if graph.is_file() {
                    graphs.push(graph);
                }
            }
        }
        Ok(graphs)
    }

    /// The largest graph a release ships: its index must hold exactly what decoding all of its records collects. Run
    /// outside an installation, with no `INCAN_HOME`, there is no shipped graph to compare.
    #[test]
    fn the_installed_primitives_graph_indexes_the_origins_its_records_name() -> Result<(), Box<dyn std::error::Error>> {
        let Ok(home) = std::env::var("INCAN_HOME") else {
            return Ok(());
        };
        let graphs = installed_primitives_graphs(Path::new(&home))?;
        assert!(!graphs.is_empty(), "{home} ships no standard primitives graph");
        for path in graphs {
            let graph = GraphArtifact::decode(&std::fs::read(&path)?)?;
            let indexed = graph.origins()?;
            assert!(!indexed.is_empty(), "{} names no package origin", path.display());
            assert_eq!(indexed, decoded_origins(&graph)?, "{}", path.display());
        }
        Ok(())
    }
}
