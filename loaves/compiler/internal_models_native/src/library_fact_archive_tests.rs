//! Controls for the archive directory's exact documentation selection.

use std::path::Path;

use sha2::{Digest, Sha256};

use super::{CompilerRecord, INDEX_LENGTH_BYTES, RecordFamily, decode_directory, encode};
use crate::library_documentation::{LibraryDocumentation, encode_library_documentation};
use crate::library_metadata::{LibraryMetadata, encode_library_metadata};

/// Documentation slots reflect only their admitted family and retain ambiguous anchor evidence.
#[test]
fn documentation_slots_follow_the_admitted_directory() -> Result<(), String> {
    let mut records = Vec::new();
    for (index, anchor) in ["single", "repeat", "repeat"].into_iter().enumerate() {
        records.push(CompilerRecord {
            family: RecordFamily::Documentation,
            index,
            name: anchor.to_owned(),
            value: encode_library_documentation(LibraryDocumentation {
                anchor: anchor.to_owned(),
                position: index,
                text: None,
                sections: Some(anchor.to_owned()),
            })?,
        });
    }
    records.push(CompilerRecord {
        family: RecordFamily::Metadata,
        index: 0,
        name: "unrelated".to_owned(),
        value: encode_library_metadata(LibraryMetadata {
            name: "unrelated".to_owned(),
            version: "0.1.0".to_owned(),
            incan_version: "test".to_owned(),
            manifest_format: 1,
            manifest_digest: "digest".to_owned(),
            vocabulary: false,
            provider_operations: false,
            native_unions: false,
            rust_paths: Default::default(),
            rust_abi_cache_declared: false,
            rust_abi_cache_digest: None,
        })?,
    });
    let key = records[0].key();
    let (bytes, _) = encode(records)?;
    let end = bytes.len() - usize::try_from(INDEX_LENGTH_BYTES).map_err(|why| why.to_string())?;
    let length = usize::try_from(u64::from_le_bytes(bytes[end..].try_into().map_err(|_| "bad footer")?))
        .map_err(|why| why.to_string())?;
    let start = end - length;
    let directory = decode_directory(
        &bytes[start..end],
        start.try_into().map_err(|_| "bad index offset")?,
        Path::new("test.incnrecords"),
    )?;
    let digest = |anchor: &[u8]| <[u8; 32]>::from(Sha256::digest(anchor));
    let slot = directory
        .documentation
        .get(&digest(b"single"))
        .copied()
        .flatten()
        .ok_or("missing slot")?;
    assert_eq!(directory.entries[slot].key, key);
    assert_eq!(directory.documentation.get(&digest(b"repeat")), Some(&None));
    assert_eq!(directory.documentation.get(&digest(b"unrelated")), None);
    Ok(())
}
