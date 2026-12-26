//! Write one extraction as one Rust fact set: a graph unit's crate, or a compiler activation's bounded extraction.
//!
//! The set holds every definition the extraction describes, and embeds the rows of other crates those definitions
//! need, as a mixed Loaf's facet does. A path whose definition another crate's set holds is a pointer: an alias row
//! that names the definition's key. A reader follows it into the set the unit admitted for that crate, which must
//! describe the build this set was compiled against; the set's crate table names that build.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow,
};
use internal_models_native::rust_fact_sets::{RustCrateTable, RustSetCrate};

use super::declaration_projection::native_record;
use super::{
    CompilerRecord, LibraryManifest, LibraryManifestError, NativeLibrary, defining_library, invalid, publish_type_index,
};
use crate::library_manifest::fact_set::FACT_SET_EXTENSION;
use crate::rust_abi_cache::{Implementations, NativeFacts, RustForward};

/// The files of one extraction's set, in the order they are published: its records, their receipt, and last its
/// marker, which a reader opens first.
#[derive(Debug, PartialEq, Eq)]
pub struct RustFactSetFiles {
    pub records: Vec<u8>,
    pub receipt: Vec<u8>,
    pub marker: Vec<u8>,
}

impl RustFactSetFiles {
    /// Where each file of the set whose marker is `marker` lies, in publication order.
    pub fn paths(marker: &Path) -> [PathBuf; 3] {
        [
            marker.with_extension(FACT_SET_EXTENSION),
            marker.with_extension("incnfacts"),
            marker.to_path_buf(),
        ]
    }

    /// Each file's bytes, in publication order.
    pub fn contents(&self) -> [&[u8]; 3] {
        [&self.records, &self.receipt, &self.marker]
    }
}

/// Prepare the set of one extraction under the library `name`: the crate a graph unit's extraction describes, or the
/// name of an activation's bounded extraction.
pub fn prepare_rust_fact_set(name: &str, facts: &NativeFacts) -> Result<RustFactSetFiles, LibraryManifestError> {
    let records = fact_set_records(name, facts)?;
    let (marker, prepared) =
        LibraryManifest::new(name, incan_lang::version::INCAN_VERSION).prepare_native_interface(records)?;
    Ok(RustFactSetFiles {
        records: prepared.records,
        receipt: prepared.receipt,
        marker,
    })
}

/// Write the set of one extraction at `marker`, the set's `.incnlib`, under the library `name`.
pub fn write_rust_fact_set(marker: &Path, name: &str, facts: &NativeFacts) -> Result<(), LibraryManifestError> {
    let files = prepare_rust_fact_set(name, facts)?;
    for (path, bytes) in RustFactSetFiles::paths(marker).iter().zip(files.contents()) {
        std::fs::write(path, bytes).map_err(|source| LibraryManifestError::Read {
            path: path.clone(),
            source,
        })?;
    }
    Ok(())
}

/// The records of one extraction's set.
pub(super) fn fact_set_records(name: &str, facts: &NativeFacts) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    let mut library = NativeLibrary::default();
    let mut embedded = BTreeSet::new();
    for (path, item) in &facts.items {
        library.hold(path, item, facts.declarations.get(path), &mut embedded)?;
    }
    let mut implementations = Implementations::default();
    library.bind_implementations(&mut implementations, false)?;
    for (key, template) in implementations.0 {
        embedded.insert(defining_library(&key)?.to_owned());
        library.implementations.0.insert(key, template);
    }
    let mut linked = BTreeMap::new();
    for (path, forward) in &facts.forwards {
        let target = defining_library(&forward.definition)?;
        if let Some(earlier) = linked.insert(target.to_owned(), forward.crate_id.clone())
            && earlier != forward.crate_id
        {
            return Err(invalid(format!("Rust facts name two builds of `{target}`")));
        }
        library.pointers.insert(path, forward);
    }
    embedded.remove(name);
    let crates = RustCrateTable {
        held: facts
            .producer
            .iter()
            .filter(|producer| producer.library == name)
            .map(|producer| RustSetCrate::new(producer.library.clone(), producer.crate_id.clone()))
            .collect(),
        linked: linked
            .into_iter()
            .map(|(name, crate_id)| RustSetCrate::new(name, crate_id))
            .collect(),
    };
    let (type_index, type_names) = publish_type_index(Some(name), &facts.type_names)?.unzip();
    let mut records = library.into_records(
        type_index.as_ref(),
        Some(&crates),
        embedded.into_iter().collect(),
        None,
        false,
    )?;
    records.extend(type_names);
    Ok(records)
}

/// The alias row of a pointer: the path's own library exports the definition another crate's set holds.
pub(super) fn pointer_record(path: &str, forward: &RustForward) -> Result<CompilerRecord, LibraryManifestError> {
    let (library, _) = path
        .split_once("::")
        .ok_or_else(|| invalid(format!("Rust pointer `{path}` names no library")))?;
    let row = LibraryDeclarationRow {
        language: "rust".into(),
        library: library.to_owned(),
        exported: true,
        signature: internal_models_native::library_native_binding::encode(Some(&forward.path)).map_err(invalid)?,
        signature_positions: None,
        references: vec![forward.definition.clone()],
        storage: None,
        body_digest: None,
    };
    let key = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Alias,
        identity: path.to_owned(),
    };
    native_record(&key, row)
}
