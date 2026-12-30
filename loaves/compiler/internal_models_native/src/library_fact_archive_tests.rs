//! Controls for the archive directory's exact documentation selection.

use std::path::Path;

use sha2::{Digest, Sha256};

use super::{CompilerRecord, INDEX_LENGTH_BYTES, PublishedFactSet, RecordFamily, decode_directory, encode};
use crate::library_documentation::{
    LibraryDocumentation, encode_library_documentation_with_hash, library_documentation_hash,
};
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
        assert!(super::forms::directory_is_current(&bytes, INLINE_ATLAS)?);
        let current = super::shared_schema(RecordFamily::TypeScope, profile)?;
        let mut generic_seen = false;
        if let Some(schema) = current.directory_hash(profile, &mut generic_seen)? {
            let start = bytes
                .windows(schema.len())
                .position(|window| window == schema)
                .ok_or("test directory has no schema digest")?;
            let mut older = bytes.clone();
            older[start] ^= 1;
            assert!(!super::forms::directory_is_current(&older, INLINE_ATLAS)?);
            assert!(decode_directory(&older, 2, archive, INLINE_ATLAS).is_err());
            assert!(super::forms::directory_is_current(&bytes, INLINE_ATLAS)?);
        }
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
        let (value, hash) = encode_library_documentation_with_hash(LibraryDocumentation {
            anchor: anchor.to_owned(),
            position: index,
            text: None,
            sections: Some(crate::library_documentation::LibraryDocstring {
                summary: Some(anchor.to_owned()),
                params: Vec::new(),
                returns: None,
                fields: Vec::new(),
                aliases: Vec::new(),
                decorators: Vec::new(),
            }),
        })?;
        assert_eq!(
            library_documentation_hash(&value, anchor)?.1,
            hash,
            "the producer hashes the value in hand"
        );
        records.push(CompilerRecord {
            family: RecordFamily::Documentation,
            index,
            name: anchor.to_owned(),
            value,
        });
    }
    records.push(CompilerRecord {
        family: RecordFamily::Metadata,
        index: 0,
        name: "unrelated".to_owned(),
        value: encode_library_metadata(LibraryMetadata {
            name: "unrelated".to_owned(),
            native_crate: "unrelated".to_owned(),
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

/// A fact set reopened by one process at the same file generation keeps its directory digest without hashing it;
/// another path, a rewrite in place and a replacement are each hashed again. Body readers admit both manifest digest
/// spellings but refuse a different manifest.
#[test]
fn a_reopened_fact_set_hashes_its_directory_once_per_file_generation() -> Result<(), String> {
    let root = std::env::temp_dir().join(format!("fact-directory-digests-{}", std::process::id()));
    std::fs::create_dir_all(&root).map_err(|why| why.to_string())?;
    let result = reopened_directories(&root);
    std::fs::remove_dir_all(&root).map_err(|why| why.to_string())?;
    result
}

/// Each case first records a digest that no hash gives, so a reopen that returns it shows that nothing was hashed.
fn reopened_directories(root: &Path) -> Result<(), String> {
    let manifest = root.join("first.incnlib");
    let records = manifest.with_extension(super::FACT_SET_EXTENSION);
    let bytes = fact_set_bytes("first")?;
    std::fs::write(&records, &bytes).map_err(|why| why.to_string())?;
    let first = PublishedFactSet::open(&manifest)?.directory_digest;
    body_archive_identities(&manifest, &bytes, &first)?;
    assert!(super::publication_is_current(&manifest).map_err(|error| error.to_string())?);
    assert!(!super::publication_is_current(&root.join("missing.incnlib")).map_err(|error| error.to_string())?);
    let marker = "0".repeat(64);

    // The same generation: the recorded digest is returned.
    mark(&records, &marker)?;
    assert_eq!(PublishedFactSet::open(&manifest)?.directory_digest, marker);

    // Another path with the same bytes has a digest of its own.
    let second = root.join("second.incnlib");
    std::fs::copy(&records, second.with_extension(super::FACT_SET_EXTENSION)).map_err(|why| why.to_string())?;
    assert_eq!(PublishedFactSet::open(&second)?.directory_digest, first);
    assert!(!super::publication_is_current(&second).map_err(|error| error.to_string())?);
    std::fs::write(second.with_extension("incnfacts"), b"unreadable receipt").map_err(|why| why.to_string())?;
    assert!(!super::publication_is_current(&second).map_err(|error| error.to_string())?);

    // A rewrite in place is another generation.
    mark(&records, &marker)?;
    std::fs::write(&records, fact_set_bytes("rewritten")?).map_err(|why| why.to_string())?;
    let rewritten = PublishedFactSet::open(&manifest)?.directory_digest;
    assert!(rewritten != marker && rewritten != first);

    // A replacement with the same bytes is another generation too.
    mark(&records, &marker)?;
    let staged = root.join("staged.incnrecords");
    std::fs::copy(&records, &staged).map_err(|why| why.to_string())?;
    std::fs::rename(&staged, &records).map_err(|why| why.to_string())?;
    assert_eq!(PublishedFactSet::open(&manifest)?.directory_digest, rewritten);
    Ok(())
}

/// A body reader accepts the compiler's qualified identity and Oven's raw digest for one exact receipt, while a
/// different manifest still prints both identities and refuses admission.
fn body_archive_identities(manifest: &Path, records: &[u8], directory: &str) -> Result<(), String> {
    use crate::native_body_reads::NativeBodyArchive;

    let marker = b"published manifest";
    std::fs::write(manifest, marker).map_err(|why| why.to_string())?;
    let digest = format!("{:x}", Sha256::digest(marker));
    let receipt = super::FactSetReceipt {
        manifest_digest: digest.clone(),
        record_set_payload: format!("{:x}", Sha256::digest(records)),
        record_directory: directory.to_owned(),
        record_content: directory.to_owned(),
        semantic_facts: String::new(),
        codegen_facts: String::new(),
        signature_atlas: String::new(),
    };
    std::fs::write(manifest.with_extension("incnfacts"), receipt.encode()?).map_err(|why| why.to_string())?;
    let path = manifest.to_str().ok_or("test manifest path is not UTF-8")?;
    let qualified = format!("sha256:{digest}");
    for identity in [&digest, &qualified] {
        let _ = NativeBodyArchive::open(path, identity)?;
    }
    let another = "0".repeat(64);
    let Err(reason) = NativeBodyArchive::open(path, &format!("sha256:{another}")) else {
        return Err("a body reader admitted a receipt of another manifest".into());
    };
    assert!(reason.contains("receipt names another manifest"), "{reason}");
    assert!(reason.contains(&format!("selected {another}")), "{reason}");
    assert!(reason.contains(&format!("receipt {digest}")), "{reason}");
    Ok(())
}

/// Record `digest` for the fact set's current generation and directory offset, as a first open would.
fn mark(records: &Path, digest: &str) -> Result<(), String> {
    let bytes = std::fs::read(records).map_err(|why| why.to_string())?;
    let end = bytes.len() - usize::try_from(INDEX_LENGTH_BYTES).map_err(|why| why.to_string())?;
    let length = u64::from_le_bytes(bytes[end..].try_into().map_err(|_| "bad footer")?);
    let start = u64::try_from(end).map_err(|why| why.to_string())? - length;
    let file = std::fs::File::open(records).map_err(|why| why.to_string())?;
    let stamp = super::directories::FileStamp::observe(&file).map_err(|why| why.to_string())?;
    super::directories::record(records, stamp, start, digest);
    Ok(())
}

/// One fact set holding a single metadata record named `name`.
fn fact_set_bytes(name: &str) -> Result<Vec<u8>, String> {
    let record = CompilerRecord {
        family: RecordFamily::Metadata,
        index: 0,
        name: name.to_owned(),
        value: encode_library_metadata(LibraryMetadata {
            name: name.to_owned(),
            native_crate: name.to_owned(),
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
    };
    Ok(encode(vec![record])?.0)
}

/// A Rust fact set's typed supplements retain their exact bytes through the archive, while their registered
/// record addresses cannot publish generic trees under binary or text wrappers.
#[test]
fn a_crate_table_passes_the_archive_byte_for_byte() -> Result<(), String> {
    crate::library_native_item::tests::check_roundtrip()?;
    use crate::library_fact_families::{REACHABLE_DECLARATION_ORDINAL, record_address};
    use crate::rust_fact_sets::{
        CRATE_TABLE_RECORD, RustCrateTable, RustSetCrate, encode_crate_table, published_rust_crates,
        write_crate_table_fixture,
    };
    use incan_lang::interop::metadata::{RustItemKind, RustItemMetadata, RustVisibility};

    // ---- Fixtures: every registered native supplement retains its own model. ----
    let root = std::env::temp_dir().join(format!("fact-crate-table-{}", std::process::id()));
    std::fs::create_dir_all(&root).map_err(|why| why.to_string())?;
    let table = RustCrateTable {
        held: vec![RustSetCrate::new("facade", "000000000000000c")],
        linked: vec![RustSetCrate::new("core", "0000000000000001")],
    };
    let result = (|| -> Result<(), String> {
        let records = vec![
            CompilerRecord {
                family: RecordFamily::ContractMetadata,
                index: REACHABLE_DECLARATION_ORDINAL,
                name: CRATE_TABLE_RECORD.into(),
                value: encode_crate_table(&table)?,
            },
            CompilerRecord {
                family: RecordFamily::ContractMetadata,
                index: REACHABLE_DECLARATION_ORDINAL,
                name: "native-paths/4".into(),
                value: crate::library_native_paths::encode(Vec::new(), Vec::new(), None, Vec::new(), None, Vec::new())?,
            },
            CompilerRecord {
                family: RecordFamily::ContractMetadata,
                index: REACHABLE_DECLARATION_ORDINAL + 1,
                name: "native::item".into(),
                value: crate::library_native_item::encode(&RustItemMetadata {
                    canonical_path: "native::item".into(),
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind: RustItemKind::Unsupported {
                        description: "unrepresented native declaration".into(),
                    },
                })?,
            },
        ];

        // ---- Ordinary publication: an asserted current prefix cannot replace required root fields. ----
        refuse_missing_required_roots()?;

        // ---- Publication: registered supplement addresses refuse generic binary and text wrappers. ----
        let tree = crate::library_fact_values::encode(&["serialized", "tree"])?;
        let wrappers = [
            crate::library_fact_values::Metadata::Binary(tree.clone()),
            crate::library_fact_values::Metadata::Text(crate::hex_text::hexlify(&tree)),
        ];
        for wrapper in wrappers {
            let bytes = crate::library_fact_values::canonical_bytes(&wrapper)?;
            for position in [0, 1, 2] {
                let key = records[position].key();
                let (_, ordinal, name) = super::split_address(&key)?;
                let schema = super::shared_schema(
                    RecordFamily::ContractMetadata,
                    super::DirectoryProfile::Contract {
                        install: false,
                        implementations: false,
                    },
                )?
                .at(ordinal, &name)?;
                for asserted_prefix in 0..3 {
                    if asserted_prefix == 2 && schema.whole {
                        continue;
                    }
                    let mut wrapped = records.clone();
                    let mut header = [0; super::MAX_PREFIX];
                    let mut impostor = match asserted_prefix {
                        0 => Vec::new(),
                        1 => schema.digest.to_vec(),
                        _ => schema
                            .prefix(super::wire_length(bytes.len())?, &mut header)
                            .ok_or("missing current outer prefix")?
                            .to_vec(),
                    };
                    impostor.extend_from_slice(&bytes);
                    wrapped[position].value = impostor;
                    let refusal = encode(wrapped)
                        .err()
                        .ok_or("a generic wrapper crossed a declared record address")?;
                    assert!(refusal.contains(&key), "{refusal}");
                }
            }
        }

        // ---- Selection: known typed supplements remain byte-identical and unknown addresses are refused. ----
        let mut unknown = records.clone();
        unknown.push(CompilerRecord {
            family: RecordFamily::ContractMetadata,
            index: REACHABLE_DECLARATION_ORDINAL,
            name: "unknown-native-supplement".into(),
            value: crate::library_fact_values::encode(&["serialized", "tree"])?,
        });
        assert!(encode(unknown).is_err());
        let manifest = root.join("mixed.incnlib");
        crate::crumb_rows::take_owned_input_copies();
        let (bytes, _) = encode(records.clone())?;
        assert_eq!(
            crate::crumb_rows::take_owned_input_copies(),
            (0, 0),
            "publication admission copied its input"
        );
        std::fs::write(manifest.with_extension(super::FACT_SET_EXTENSION), bytes).map_err(|why| why.to_string())?;
        let mut set = PublishedFactSet::open(&manifest)?;
        for record in &records {
            let key = record_address(record.family, record.index, &record.name);
            let read = set.read(&key).map_err(|why| why.to_string())?;
            assert_eq!(read.as_deref(), Some(record.value.as_slice()), "{}", record.name);
        }

        let marker = root.join("table.incnlib");
        let marker = marker.to_str().ok_or("temporary path is not text")?;
        write_crate_table_fixture(marker, table.clone())?;
        assert_eq!(published_rust_crates(marker)?, table);
        Ok(())
    })();
    std::fs::remove_dir_all(&root).map_err(|why| why.to_string())?;
    result
}

/// Refuse empty and truncated required-field indexes for every current ordinary family and native lookup model.
fn refuse_missing_required_roots() -> Result<(), String> {
    let profile = super::DirectoryProfile::Contract {
        install: true,
        implementations: false,
    };
    for family in RecordFamily::ALL {
        let schema = super::shared_schema(family, profile)?;
        refuse_root_frames(family, 0, "required-field-control", schema)?;
    }
    let contract = super::shared_schema(RecordFamily::ContractMetadata, profile)?;
    for name in [
        crate::library_native_names::TYPE_NAME_INDEX,
        crate::library_native_paths::NATIVE_PATH_INDEX,
    ] {
        let index = crate::library_fact_families::REACHABLE_DECLARATION_ORDINAL;
        let identity: [u8; 32] = Sha256::digest(name).into();
        let ordinal = u64::try_from(index).map_err(|why| why.to_string())?;
        let schema = contract.at(ordinal, &identity)?;
        refuse_root_frames(RecordFamily::ContractMetadata, index, name, schema)?;
    }
    Ok(())
}

/// Keep a valid current prefix while replacing only the root-field frame, and exercise the ordinary archive writer.
fn refuse_root_frames(
    family: RecordFamily,
    index: usize,
    name: &str,
    schema: super::SharedSchema,
) -> Result<(), String> {
    assert!(
        crate::library_record_admission::registered(schema.selector)?.is_some(),
        "{} has no prepared ordinary model",
        family.as_str(),
    );
    for malformed in [&[1u8, 0, 0][..], &[1u8, 0, 1, 0][..]] {
        let mut header = [0; super::MAX_PREFIX];
        let mut value = schema
            .prefix(super::wire_length(malformed.len())?, &mut header)
            .ok_or("required-field fixture has no current prefix")?
            .to_vec();
        value.extend_from_slice(malformed);
        let record = CompilerRecord {
            family,
            index,
            name: name.to_owned(),
            value,
        };
        let key = record.key();
        let refusal = encode(vec![record])
            .err()
            .ok_or_else(|| format!("missing required fields crossed compiler record {key}"))?;
        assert!(refusal.contains(&key), "{refusal}");
    }
    Ok(())
}
