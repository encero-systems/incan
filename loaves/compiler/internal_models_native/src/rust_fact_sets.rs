//! The layout of the compiler's Rust fact sets: the one number the compiler writes and reads them by and Oven finds
//! them by, and the crate table a set carries.

use std::path::Path;
use std::sync::LazyLock;

use internal_models_bindings::{Description, Metadata, Value, crumb_message, description_hash};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row, items, text, tuple_items};
use crate::library_fact_archive::{FACT_SET_EXTENSION, FactSetReceipt, PublishedFactSet};
use crate::library_fact_families::{CompilerRecord, REACHABLE_DECLARATION_ORDINAL, RecordFamily, record_address};

/// The layout of the Rust fact sets this toolchain writes. A graph's set is a library publication named
/// `<graph>.<layout>.incnlib`, so a toolchain finds only the sets of the layout it reads.
pub const RUST_FACT_SET_LAYOUT: i64 = 25;

/// The name of the contract record that holds a set's crate table, and of its typed model.
pub const CRATE_TABLE_RECORD: &str = "native-crates/2";

const CRATE_TABLE: &[u8] = b"natcrt\x00";
const HELD: &[u8] = b"held__";
const LINKED: &[u8] = b"linked";

/// The crate table's model and the digest of its description, which leads its stored bytes so that a reader of any
/// contract record tells it from the others.
struct TableModel {
    description: Description,
    hash: Vec<u8>,
    admission: crate::library_record_admission::RecordAdmission,
}

static TABLE_MODEL: LazyLock<Result<TableModel, String>> = LazyLock::new(|| {
    let crates = "list<tuple<string,string>>";
    let description = model_description(
        CRATE_TABLE,
        &format!("compiler.library.{CRATE_TABLE_RECORD}"),
        &[
            ModelField::new(HELD, "held", crates),
            ModelField::new(LINKED, "linked", crates),
        ],
    );
    let hash = description_hash(&description.metadata, &mut operation_budget(0)?, false)
        .map_err(|error| crumb_message(&error))?
        .digest;
    let admission =
        crate::library_record_admission::RecordAdmission::prepare(CRATE_TABLE, std::slice::from_ref(&description))?;
    Ok(TableModel {
        description,
        hash,
        admission,
    })
});

/// The digest of the crate table's record name, by which the library fact archive's directory addresses it.
static CRATE_TABLE_NAME: LazyLock<[u8; 32]> = LazyLock::new(|| Sha256::digest(CRATE_TABLE_RECORD.as_bytes()).into());

/// The name digest of the crate table record in a fact archive's address.
pub(crate) fn crate_table_name() -> &'static [u8; 32] {
    &CRATE_TABLE_NAME
}

/// The crate table's exact model identity, admitted at its registered archive address without decoding its rows.
pub(crate) fn crate_table_schema() -> Result<(&'static [u8], &'static [u8]), String> {
    let model = TABLE_MODEL.as_ref().map_err(Clone::clone)?;
    Ok((&model.hash, CRATE_TABLE))
}

/// Admit the current table's actual dictionary and record root while retaining the producer's original bytes.
pub(crate) fn admits_publication(bytes: &[u8]) -> Result<bool, String> {
    let model = TABLE_MODEL.as_ref().map_err(Clone::clone)?;
    Ok(bytes
        .strip_prefix(model.hash.as_slice())
        .is_some_and(|row| model.admission.admits(row)))
}

/// One crate a Rust fact set names: its crate name and rustc's stable crate id in hexadecimal.
#[derive(Clone, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RustSetCrate {
    pub name: String,
    pub crate_id: String,
}

impl RustSetCrate {
    /// Name one crate and its build.
    pub fn new(name: impl Into<String>, crate_id: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            crate_id: crate_id.into(),
        }
    }
}

/// The crates of one Rust fact set.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct RustCrateTable {
    /// The crates whose definitions the set holds, each with the build it describes.
    pub held: Vec<RustSetCrate>,
    /// The crates whose sets the set's pointers read, each with the build the set was compiled against.
    pub linked: Vec<RustSetCrate>,
}

/// Read the crate table of the publication whose marker is `marker`, without reading any other record. A set that
/// carries no table names no crate.
pub fn published_rust_crates(marker: &str) -> Result<RustCrateTable, String> {
    let manifest = Path::new(marker);
    let content = std::fs::read(manifest).map_err(|error| format!("{marker}: {error}"))?;
    let digest = format!("{:x}", Sha256::digest(content));
    let (mut set, _) = PublishedFactSet::open_for_read(manifest, &digest)?;
    let address = record_address(
        RecordFamily::ContractMetadata,
        REACHABLE_DECLARATION_ORDINAL,
        CRATE_TABLE_RECORD,
    );
    match set.read(&address).map_err(|error| format!("{marker}: {error}"))? {
        Some(bytes) => decode_crate_table(&bytes).map_err(|reason| format!("{marker}: {reason}")),
        None => Ok(RustCrateTable::default()),
    }
}

/// Write a set that holds only a crate table under the marker `marker`: its records, their receipt and last the
/// marker. Oven's admission reads such a set as it reads a compiler-written one; Oven's tests stand in for a
/// compiler-written set with it.
pub fn write_crate_table_fixture(marker: &str, table: RustCrateTable) -> Result<(), String> {
    let manifest = Path::new(marker);
    let envelope = format!("Rust crate table of {marker}\n").into_bytes();
    let record = CompilerRecord {
        family: RecordFamily::ContractMetadata,
        index: REACHABLE_DECLARATION_ORDINAL,
        name: CRATE_TABLE_RECORD.into(),
        value: encode_crate_table(&table)?,
    };
    let (records, directory) = crate::library_fact_archive::encode(vec![record])?;
    let receipt = FactSetReceipt {
        manifest_digest: format!("{:x}", Sha256::digest(&envelope)),
        record_set_payload: format!("{:x}", Sha256::digest(&records)),
        record_content: directory.clone(),
        record_directory: directory,
        semantic_facts: String::new(),
        codegen_facts: String::new(),
        signature_atlas: String::new(),
    }
    .encode()?;
    let write =
        |path: &Path, bytes: &[u8]| std::fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()));
    write(&manifest.with_extension(FACT_SET_EXTENSION), &records)?;
    write(&manifest.with_extension("incnfacts"), &receipt)?;
    write(manifest, &envelope)
}

/// Write a set's crate table as its typed model, after the digest of the model's description.
pub fn encode_crate_table(table: &RustCrateTable) -> Result<Vec<u8>, String> {
    let model = TABLE_MODEL.as_ref().map_err(Clone::clone)?;
    let crates = |crates: &[RustSetCrate]| {
        Value::List(
            crates
                .iter()
                .map(|item| Value::Tuple(vec![Value::Text(item.name.clone()), Value::Text(item.crate_id.clone())]))
                .collect(),
        )
    };
    let mut bytes = model.hash.clone();
    bytes.extend(encode_graph_row(
        CRATE_TABLE,
        &model.description,
        vec![
            required_value(HELD, crates(&table.held)),
            required_value(LINKED, crates(&table.linked)),
        ],
    )?);
    Ok(bytes)
}

/// Read a set's crate table; bytes of another model are refused.
pub fn decode_crate_table(bytes: &[u8]) -> Result<RustCrateTable, String> {
    read_crate_table(bytes)?.ok_or_else(|| format!("a crate table is the typed `{CRATE_TABLE_RECORD}` model"))
}

/// The crate table `bytes` hold, or `None` when they hold another model.
fn read_crate_table(bytes: &[u8]) -> Result<Option<RustCrateTable>, String> {
    let model = TABLE_MODEL.as_ref().map_err(Clone::clone)?;
    let Some(row) = bytes.strip_prefix(model.hash.as_slice()) else {
        return Ok(None);
    };
    let fields = decode_graph_row(row, CRATE_TABLE, &model.description, 2)?;
    let crates = |value: &Value| -> Result<Vec<RustSetCrate>, String> {
        items(value)?
            .iter()
            .map(|item| {
                let pair = tuple_items(item, 2)?;
                Ok(RustSetCrate::new(text(&pair[0])?, text(&pair[1])?))
            })
            .collect()
    };
    Ok(Some(RustCrateTable {
        held: crates(&fields[0].value)?,
        linked: crates(&fields[1].value)?,
    }))
}

/// The crate table `bytes` hold as the fact value a publication's semantic digest folds, or `None` for another model.
pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Metadata>, String> {
    read_crate_table(bytes)?
        .map(|table| crate::library_fact_values::project(&table))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A published crate table preserves both its owned crates and its linked crate identities.
    #[test]
    fn a_crate_table_reads_back_as_written() -> Result<(), String> {
        let table = RustCrateTable {
            held: vec![RustSetCrate::new("facade", "000000000000000c")],
            linked: vec![
                RustSetCrate::new("core", "0000000000000001"),
                RustSetCrate::new("provider", "0000000000000007"),
            ],
        };
        assert_eq!(decode_crate_table(&encode_crate_table(&table)?)?, table);
        let empty = RustCrateTable::default();
        assert_eq!(decode_crate_table(&encode_crate_table(&empty)?)?, empty);
        Ok(())
    }

    /// The table is stored as its own typed model, never as a fact-value tree, and a fact-value tree is refused.
    #[test]
    fn a_crate_table_is_its_typed_model() -> Result<(), String> {
        let table = RustCrateTable {
            held: vec![RustSetCrate::new("facade", "000000000000000c")],
            linked: Vec::new(),
        };
        let bytes = encode_crate_table(&table)?;
        assert!(!bytes.starts_with(b"CRMB\x01"), "a fact-value tree");
        let tree = crate::library_fact_values::encode(&table)?;
        assert!(decode_crate_table(&tree).is_err());
        assert_eq!(
            crate::library_fact_values::read_value(&bytes)?,
            crate::library_fact_values::project(&table)?
        );
        Ok(())
    }
}
