//! Controls for the archive directory's exact documentation selection.

use std::path::Path;

use sha2::{Digest, Sha256};

use super::{CompilerRecord, INDEX_LENGTH_BYTES, RecordFamily, decode_directory, encode};
use crate::library_documentation::{LibraryDocumentation, encode_library_documentation};
use crate::library_metadata::{LibraryMetadata, encode_library_metadata};
use crate::shared_signature_extents::SIGNATURE_EXTENTS_FILE;

/// The atlas locator that the receipt of an archive with inline signatures admits: a sealed Loaf's empty one.
const INLINE_ATLAS: Option<&str> = Some("");

/// Retain the reader's directory roster beginning with CRMBfact version 5, including the typed contract flags.
#[test]
fn directory_profiles_keep_their_own_schema_roster() -> Result<(), String> {
    use super::{
        CONTRACT_DIRECTORY_VERSION, DirectoryProfile, IMPLEMENTATION_DIRECTORY_VERSION, INSTALL_DIRECTORY_VERSION,
        INSTALL_IMPLEMENTATION_DIRECTORY_VERSION, LEGACY_DIRECTORY_VERSION, POSITIONS_DIRECTORY_VERSION,
        RUNTIME_DIRECTORY_VERSION, RUNTIME_IMPLEMENTATION_DIRECTORY_VERSION, SCOPE_IMPLEMENTATION_DIRECTORY_VERSION,
        SURFACE_DIRECTORY_VERSION, TYPE_SCOPE_DIRECTORY_VERSION, VOCABULARY_DIRECTORY_VERSION,
        VOCABULARY_IMPLEMENTATION_DIRECTORY_VERSION, encode_directory,
    };

    let profiles = [
        (LEGACY_DIRECTORY_VERSION, DirectoryProfile::Legacy),
        (POSITIONS_DIRECTORY_VERSION, DirectoryProfile::Positions),
        (SURFACE_DIRECTORY_VERSION, DirectoryProfile::TypedSurface),
        (
            IMPLEMENTATION_DIRECTORY_VERSION,
            DirectoryProfile::SharedImplementations,
        ),
        (RUNTIME_DIRECTORY_VERSION, DirectoryProfile::TypedRuntime),
        (
            RUNTIME_IMPLEMENTATION_DIRECTORY_VERSION,
            DirectoryProfile::SharedRuntimeImplementations,
        ),
        (TYPE_SCOPE_DIRECTORY_VERSION, DirectoryProfile::TypedScopes),
        (
            SCOPE_IMPLEMENTATION_DIRECTORY_VERSION,
            DirectoryProfile::SharedScopeImplementations,
        ),
        (VOCABULARY_DIRECTORY_VERSION, DirectoryProfile::TypedVocabulary),
        (
            VOCABULARY_IMPLEMENTATION_DIRECTORY_VERSION,
            DirectoryProfile::SharedVocabularyImplementations,
        ),
        (INSTALL_DIRECTORY_VERSION, DirectoryProfile::TypedInstall),
        (
            INSTALL_IMPLEMENTATION_DIRECTORY_VERSION,
            DirectoryProfile::SharedInstallImplementations,
        ),
    ];
    let check = |version: &[u8], profile: DirectoryProfile| -> Result<(), String> {
        let kinds = vec![RecordFamily::TraitImplementation, RecordFamily::TypeScope];
        let ranges = vec![(0, 0, [0; 32], [1; 32], 1), (1, 0, [0; 32], [1; 32], 1)];
        let signatures = [(&b"decl"[..], 0)].into();
        let mut bytes = encode_directory(kinds, ranges, Vec::new(), signatures, &[], profile)?;
        bytes[..version.len()].copy_from_slice(version);
        let archive = Path::new("test.incnrecords");
        let directory = decode_directory(&bytes, 2, archive, INLINE_ATLAS)?;
        assert_eq!(directory.entries.len(), 2);
        assert!(directory.documentation.is_empty());
        assert!(decode_directory(&bytes, 2, archive, Some(SIGNATURE_EXTENTS_FILE)).is_err());
        bytes[version.len() - 1] = 4;
        assert!(decode_directory(&bytes, 2, archive, INLINE_ATLAS).is_err());
        Ok(())
    };
    for (header, profile) in profiles {
        check(header, profile)?;
    }
    for install in [false, true] {
        for implementations in [false, true] {
            check(
                CONTRACT_DIRECTORY_VERSION,
                DirectoryProfile::Contract {
                    install,
                    implementations,
                },
            )?;
        }
    }
    Ok(())
}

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
        INLINE_ATLAS,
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
