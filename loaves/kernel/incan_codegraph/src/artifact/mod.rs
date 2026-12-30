//! Versioned Loaf graphs as typed Crumb columns. A leading Crumb row holds the graph's layout and schema versions and
//! the package origins its records name; one `crumb-columns/1` envelope follows, with a column group per record kind,
//! interned identity tables, the export order and an identity index. Decoding needs neither source nor a checker, and
//! a reader decodes only the columns and blocks a request touches.

mod control;
mod crumb;
mod paths;
mod store_rows;

pub use control::{GraphOriginReply, decode_graph_projection, encode_graph_origins, read_graph_projection};
#[cfg(test)]
use control::{decode_graph_origins, encode_graph_projection};
pub use store_rows::project_store_rows;

use crate::CodegraphRecord;
use crumb::{
    GraphColumns, GraphWriter, LEGACY_GRAPH_VERSION, LegacyGraph, decode_origins, encode_origins, read_first_row,
    write_columns,
};
use incan_semantics_core::registry_value_types::RegistryValueTypes;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Layout version of a graph artifact. Version 9 stores the records as typed Crumb columns after the origins row; a
/// reader also reads version 8, one Crumb row per record, which published Loaves may still carry.
pub const GRAPH_ARTIFACT_VERSION: u32 = 9;

/// A malformed or unsupported graph never supplies partial semantic facts to an inspection consumer.
#[derive(Debug, thiserror::Error)]
pub enum GraphArtifactError {
    /// The producer or reader could not encode or decode a graph wire value.
    #[error("invalid graph wire value: {0}")]
    Wire(#[from] serde_json::Error),
    /// The output could not accept an encoded graph section.
    #[error("cannot write graph artifact: {0}")]
    Write(#[from] io::Error),
    /// The graph's source root names a file Windows cannot address without the verbatim prefix.
    #[error("cannot use the graph's source root: {0}")]
    Root(io::Error),
    /// A source shares no ancestor with the graph's source root, as on another Windows drive, so it has no relative
    /// form a portable graph can store.
    #[error(
        "source {path} has no path relative to the graph's source root {root}; move it under a folder the root shares"
    )]
    Unrelated {
        /// The source's path as the record names it.
        path: String,
        /// The graph's source root.
        root: String,
    },
    /// The artifact's origins row, column envelope or a record violates the versioned layout.
    #[error("malformed graph artifact: {0}")]
    Malformed(String),
    /// The installed reader does not implement the artifact's layout version.
    #[error(
        "graph artifact version {0}; this compiler reads versions 8 and {GRAPH_ARTIFACT_VERSION}, the layout with typed \
         Crumb columns; rebuild the graph with this compiler"
    )]
    Version(u32),
}

/// The package and module path of one compiler-resolved dependency origin.
type PackageOrigin = (String, Vec<String>);

/// Encode compiler-owned facts without persisting physical source roots or span-bearing declaration IDs.
pub fn encode_graph(records: &[CodegraphRecord], root: &Path) -> Result<Vec<u8>, GraphArtifactError> {
    let mut encoder = GraphEncoder::new(root, graph_identities(records, root)?)?;
    for record in records {
        encoder.push(record)?;
    }
    let mut output = Vec::new();
    encoder.finish(&mut output)?;
    Ok(output)
}

/// Encode owned records into one output stream, releasing each typed record once its values are in their columns.
/// The byte layout is identical to `encode_graph`; the caller owns the output's publication boundary.
pub fn write_owned_graph(
    records: Vec<CodegraphRecord>,
    root: &Path,
    output: &mut impl Write,
) -> Result<(), GraphArtifactError> {
    let mut encoder = GraphEncoder::new(root, graph_identities(&records, root)?)?;
    for record in records {
        encoder.push(&record)?;
    }
    encoder.finish(output)
}

/// The portable identity of every record ID in an export: declarations by their compiler-proven span-free identity,
/// IDs that spell the source root by their Loaf-relative spelling, and every other ID unchanged. A producer that writes
/// records as it makes them computes this map first and hands it to `GraphEncoder::new`.
pub fn graph_identities(
    records: &[CodegraphRecord],
    root: &Path,
) -> Result<BTreeMap<String, String>, GraphArtifactError> {
    paths::identities(records, &canonical_root(root)?)
}

/// The source root a graph's portable paths are relative to, in its physical spelling: as given when it does not
/// resolve, and refused when Windows cannot address it without the verbatim prefix.
fn canonical_root(root: &Path) -> Result<PathBuf, GraphArtifactError> {
    incan_loaf_names::physical_or_unresolved(root).map_err(GraphArtifactError::Root)
}

/// An incremental graph writer. Each pushed record is projected to its portable wire value and shredded into its
/// kind's compact columns at once, so the caller can release it; the encoder keeps only column dictionaries, packed
/// numbers and the identity index until `finish` writes the origins row and the column envelope. The bytes equal
/// `encode_graph` over the same records in the same order.
pub struct GraphEncoder {
    root: PathBuf,
    ids: BTreeMap<String, String>,
    portable: PortableWriter,
}

impl GraphEncoder {
    /// Start a graph whose source anchors are relative to `root`, with the export's portable identities.
    pub fn new(root: &Path, ids: BTreeMap<String, String>) -> Result<Self, GraphArtifactError> {
        Ok(Self {
            root: canonical_root(root)?,
            ids,
            portable: PortableWriter::new()?,
        })
    }

    /// Add the next record in export order; the first must be the header.
    pub fn push(&mut self, record: &CodegraphRecord) -> Result<(), GraphArtifactError> {
        let mut wire = serde_json::to_value(record)?;
        paths::portable(&mut wire, &self.root, &self.ids)?;
        let owner = match record {
            CodegraphRecord::Registry(registry) => registry.owner_types.as_ref(),
            _ => None,
        };
        self.portable.push_with_owner(wire, owner)
    }

    /// Write the complete graph.
    pub fn finish(self, output: &mut impl Write) -> Result<(), GraphArtifactError> {
        self.portable.finish(output)
    }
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

/// Portable records on their way into one graph: the package origins they name and their typed columns.
struct PortableWriter {
    origins: BTreeSet<PackageOrigin>,
    writer: GraphWriter,
    refused: bool,
}

impl PortableWriter {
    /// An empty graph.
    fn new() -> Result<Self, GraphArtifactError> {
        Ok(Self {
            origins: BTreeSet::new(),
            writer: GraphWriter::new()?,
            refused: false,
        })
    }

    /// Shred one portable record into its kind's columns, collecting the package origins it names.
    fn push_with_owner(
        &mut self,
        wire: Value,
        owner: Option<&Arc<RegistryValueTypes>>,
    ) -> Result<(), GraphArtifactError> {
        self.check_append_state()?;
        let result = self.append(wire, owner);
        self.refused = result.is_err();
        result
    }

    /// Keep a partially mutated builder from publishing after an append refusal.
    fn check_append_state(&self) -> Result<(), GraphArtifactError> {
        if self.refused {
            return Err(GraphArtifactError::Malformed(
                "a previous graph append was refused".into(),
            ));
        }
        Ok(())
    }

    /// Append to both the origin census and the column builders.
    fn append(&mut self, wire: Value, owner: Option<&Arc<RegistryValueTypes>>) -> Result<(), GraphArtifactError> {
        if matches!(
            wire.get("record").and_then(Value::as_str),
            Some("reference" | "call" | "import")
        ) {
            package_origins(&wire, &mut self.origins)?;
        }
        self.writer.push(wire, owner)
    }

    /// Write the origins row, then the column envelope.
    fn finish(self, output: &mut impl Write) -> Result<(), GraphArtifactError> {
        self.check_append_state()?;
        let columns = write_columns(self.writer)?;
        output.write_all(&encode_origins(self.origins)?)?;
        output.write_all(&columns)?;
        Ok(())
    }
}

/// Write already portable records through the same compiler-owned models used for new checked graphs.
fn write_portable_rows(
    records: impl Iterator<Item = Result<Value, GraphArtifactError>>,
    output: &mut impl Write,
) -> Result<(), GraphArtifactError> {
    let mut portable = PortableWriter::new()?;
    for record in records {
        portable.push_with_owner(record?, None)?;
    }
    portable.finish(output)
}

/// Read a graph file's package origins from its first Crumb row, ahead of the record columns.
/// No record is read. This is a storage projection for selecting dependency Loaves; package selection and closure
/// traversal remain with the consumer.
pub fn read_origins(path: &Path) -> Result<Vec<Value>, GraphArtifactError> {
    Ok(origin_values(&read_package_origins(path)?))
}

/// Read typed package origins without projecting them through the published JSON representation.
pub fn read_package_origins(path: &Path) -> Result<Vec<(String, Vec<String>)>, GraphArtifactError> {
    let file = std::fs::File::open(path)
        .map_err(|error| GraphArtifactError::Malformed(format!("cannot read {}: {error}", path.display())))?;
    let (origins, _, _) = decode_origins(&read_first_row(file)?)?;
    Ok(origins)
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

/// An opened graph: its origins, its bytes and the checked directories of its column envelope. Readers request
/// record groups, single records or identities without decoding unrelated columns.
pub struct GraphArtifact {
    origins: Vec<PackageOrigin>,
    bytes: Vec<u8>,
    envelope: usize,
    body: Body,
}

/// The records after the origins row, read by the reader of the graph's layout version.
enum Body {
    /// Layout 9: typed Crumb columns.
    Columns(GraphColumns),
    /// Layout 8: a record directory and one Crumb row per record.
    Rows(LegacyGraph),
}

impl GraphArtifact {
    /// The compiler-owned package origins the graph's reference, call and import records name, read from the origins
    /// row the producer wrote, so no record is decoded. This is a storage projection for selecting dependency
    /// Loaves; package selection and closure traversal remain with the consumer.
    pub fn origins(&self) -> Result<Vec<Value>, GraphArtifactError> {
        Ok(origin_values(&self.origins))
    }

    /// Check a graph's origins row and the directories of its column envelope before exposing any graph values. The
    /// bytes are copied once; `open` takes an owned buffer instead.
    pub fn decode(bytes: &[u8]) -> Result<Self, GraphArtifactError> {
        Self::open(bytes.to_vec())
    }

    /// Check a graph held in an owned buffer, keeping the buffer as the backing of every later read.
    pub fn open(bytes: Vec<u8>) -> Result<Self, GraphArtifactError> {
        let (origins, envelope, version) = decode_origins(&bytes)?;
        let data = bytes.get(envelope..).unwrap_or_default();
        let body = if version == LEGACY_GRAPH_VERSION {
            Body::Rows(LegacyGraph::open(data)?)
        } else {
            Body::Columns(GraphColumns::open(data)?)
        };
        Ok(Self {
            origins,
            bytes,
            envelope,
            body,
        })
    }

    /// The column envelope's bytes.
    fn data(&self) -> &[u8] {
        &self.bytes[self.envelope..]
    }

    /// Decode selected wire records for JSON query output. An empty group exports everything; `nodes` keeps module
    /// and declaration nodes, and every group retains headers so provenance remains available to consumers.
    pub fn records(&self, root: &Path, group: &str) -> Result<Vec<Value>, GraphArtifactError> {
        self.projected_records(root, group, &BTreeMap::new())
    }

    /// Decode selected records with an optional consumer-owned field projection per record kind. Only the kept
    /// fields' columns are read; the complete header remains available, and retained source paths are restored
    /// without inferring any new facts.
    pub fn projected_records(
        &self,
        root: &Path,
        group: &str,
        fields: &BTreeMap<String, Vec<String>>,
    ) -> Result<Vec<Value>, GraphArtifactError> {
        let selected = |kind: &str| {
            group.is_empty()
                || group
                    .split(',')
                    .any(|group| kind == group || (group == "nodes" && matches!(kind, "module" | "declaration")))
        };
        let mut records = Vec::new();
        self.visit_portable(&selected, fields, |record| {
            records.push(project_value(record, root, fields));
            Ok(())
        })?;
        Ok(records)
    }

    /// Deliver both layouts as the same portable record stream before consumer projection.
    fn visit_portable(
        &self,
        selected: &dyn Fn(&str) -> bool,
        fields: &BTreeMap<String, Vec<String>>,
        mut emit: impl FnMut(Value) -> Result<(), GraphArtifactError>,
    ) -> Result<(), GraphArtifactError> {
        match &self.body {
            Body::Columns(columns) => columns.visit(self.data(), selected, fields, &mut emit),
            Body::Rows(rows) => rows.visit(self.data(), selected, &mut emit),
        }
    }

    /// The records whose identity is `id`, in export order. The column reader uses the index and its touched blocks.
    /// The row reader searches the legacy directory before decoding matches.
    pub fn find(&self, root: &Path, id: &str) -> Result<Vec<Value>, GraphArtifactError> {
        if id.is_empty() {
            return Ok(Vec::new());
        }
        let mut records = match &self.body {
            Body::Columns(columns) => columns.find(self.data(), id)?,
            Body::Rows(rows) => rows.find(self.data(), id)?,
        };
        for record in &mut records {
            paths::restore(record, root);
        }
        Ok(records)
    }
}

/// Apply the same consumer projection to the two graph layouts and to independently admitted store rows.
fn project_value(mut value: Value, root: &Path, fields: &BTreeMap<String, Vec<String>>) -> Value {
    if let Some(object) = value.as_object_mut()
        && let Some(kind) = object.get("record").and_then(Value::as_str)
        && kind != "header"
        && let Some(kept) = fields.get(kind)
    {
        object.retain(|field, _| kept.contains(field));
    }
    paths::restore(&mut value, root);
    value
}

#[cfg(test)]
mod tests;
