//! Indexed transport for the compiler records prepared during a Loaf bake (RFC 179).
//!
//! The native publication boundary owns the byte ranges. The shared Crumb library index encodes their keys and
//! extents. A caller seeking one value reads the index and the selected range.

#[path = "library_archive_forms.rs"]
mod forms;
/// Admission of a producer publication's registered forms without decoding record values.
pub use forms::publication_is_current;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Seek, Write};
use std::path::Path;
use std::sync::LazyLock;

use crate::library_declaration_index::{
    FactRange, decode_fact_ranges, decode_library_signature_cells, decode_library_symbols, encode_fact_ranges,
    encode_library_signature_cells, encode_library_symbols,
};
use crate::library_declaration_rows::archive::{ArchivedDeclaration, SignatureSelection};
use crate::library_declaration_rows::{
    LibraryDeclarationKind, library_declaration_schema_hash, library_declaration_schema_selector,
};
use crate::library_documentation::{library_documentation_schema_hash, library_documentation_schema_selector};
use crate::library_executable_facts;
use crate::library_fact_values::library_fact_value_schema;
use crate::library_metadata::{library_metadata_schema_hash, library_metadata_schema_selector};
use crate::library_name_facts;
use crate::library_runtime_facts;
use crate::shared_signature_extents::{self, Extent, MappedExtents, SignatureExtentWriter};
use crate::source_position_records::{runtime_anchors, source_position_schema};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::hex_text::{hexlify, unhexlify};
use crate::library_documentation::decode_library_documentation;
use crate::library_fact_families::{CompilerRecord, REACHABLE_DECLARATION_ORDINAL, RecordFamily};

#[path = "library_fact_archive_transport.rs"]
mod transport;

use transport::encode_transport;

#[path = "library_fact_archive_receipt.rs"]
mod receipt;

#[path = "library_fact_archive_directories.rs"]
mod directories;
#[path = "library_fact_archive_source.rs"]
mod source;
use source::{RecordSource, read_directory, read_payload, read_range};

pub use receipt::{
    ARCHIVE_RECEIPT_MODEL, FactSetReceipt, MAX_RECEIPT_BYTES, published_archive_codegen_facts,
    published_archive_semantic_facts,
};

/// Extension of a baked compiler record set next to the library artifact.
pub const FACT_SET_EXTENSION: &str = "incnrecords";

const INDEX_LENGTH_BYTES: u64 = 8;
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
const LEGACY_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x05";
const POSITIONS_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x06";
const SURFACE_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x07";
const IMPLEMENTATION_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x08";
const RUNTIME_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x09";
const RUNTIME_IMPLEMENTATION_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x0a";
const TYPE_SCOPE_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x0b";
const SCOPE_IMPLEMENTATION_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x0c";
const VOCABULARY_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x0d";
const VOCABULARY_IMPLEMENTATION_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x0e";
const INSTALL_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x0f";
const INSTALL_IMPLEMENTATION_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x10";
const CONTRACT_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x11";
const LEGACY_EXTENTS_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x12";
const SHARED_EXTENTS_DIRECTORY_VERSION: &[u8] = b"CRMBfact\x13";
const NAMED_RECORDS_DOMAIN: &[u8] = b"incan.library.named-records/2\0";
const CRUMB_REFERENCE_ROW: &[u8] = b"CRMB\x01\x01\x00";
const MAX_PREFIX: usize = 96;

/// Directory versions select the exact schema of each family without consulting individual records.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DirectoryProfile {
    Legacy,
    Positions,
    TypedSurface,
    SharedImplementations,
    TypedRuntime,
    SharedRuntimeImplementations,
    TypedScopes,
    SharedScopeImplementations,
    TypedVocabulary,
    SharedVocabularyImplementations,
    TypedInstall,
    SharedInstallImplementations,
    Contract { install: bool, implementations: bool },
}

impl DirectoryProfile {
    /// Both current directory formats use the same typed surface roster.
    fn typed_surface(self) -> bool {
        !matches!(self, Self::Legacy | Self::Positions)
    }

    /// Current roster members also include runtime bindings and individual executable ranges.
    fn typed_runtime(self) -> bool {
        matches!(
            self,
            Self::TypedRuntime
                | Self::SharedRuntimeImplementations
                | Self::TypedScopes
                | Self::SharedScopeImplementations
                | Self::TypedVocabulary
                | Self::SharedVocabularyImplementations
                | Self::TypedInstall
                | Self::SharedInstallImplementations
                | Self::Contract { .. }
        )
    }

    /// The successor admits the independently selected typed type scopes.
    fn typed_scope(self) -> bool {
        matches!(self, Self::TypedScopes | Self::SharedScopeImplementations) || self.typed_vocabulary()
    }

    /// The successor shares the typed grammar's description closure with its keyed record.
    fn typed_vocabulary(self) -> bool {
        matches!(self, Self::TypedVocabulary | Self::SharedVocabularyImplementations)
            || self.typed_contract()
            || self.typed_install()
    }

    /// Keep the exact predecessor install schema for directories published before typed install records.
    fn typed_install(self) -> bool {
        matches!(
            self,
            Self::TypedInstall | Self::SharedInstallImplementations | Self::Contract { install: true, .. }
        )
    }

    /// Bind the singleton authored contract separately from the native spelling indexes in the same family.
    fn typed_contract(self) -> bool {
        matches!(self, Self::Contract { .. })
    }

    /// Only archives that actually share signatures carry their physical directory table.
    fn shared_implementations(self) -> bool {
        matches!(
            self,
            Self::SharedImplementations
                | Self::SharedRuntimeImplementations
                | Self::SharedScopeImplementations
                | Self::SharedVocabularyImplementations
                | Self::SharedInstallImplementations
                | Self::Contract {
                    implementations: true,
                    ..
                }
        )
    }
}

static SURFACE_SCHEMA_ROSTER: LazyLock<Result<[u8; 32], String>> = LazyLock::new(|| {
    let mut hash = Sha256::new_with_prefix(b"incan.library.surface-schema-roster/1\0");
    hash.update(library_fact_value_schema()?.0);
    for family in RecordFamily::ALL {
        if let Some((schema, _)) = surface_schema_for(family, DirectoryProfile::TypedSurface)? {
            hash.update(schema);
        }
    }
    Ok(hash.finalize().into())
});

static RUNTIME_SCHEMA_ROSTER: LazyLock<Result<[u8; 32], String>> = LazyLock::new(|| {
    roster_digest(
        b"incan.library.surface-schema-roster/2\0",
        DirectoryProfile::TypedRuntime,
    )
});

static SCOPE_SCHEMA_ROSTER: LazyLock<Result<[u8; 32], String>> = LazyLock::new(|| {
    roster_digest(
        b"incan.library.surface-schema-roster/3\0",
        DirectoryProfile::TypedScopes,
    )
});

static VOCABULARY_SCHEMA_ROSTER: LazyLock<Result<[u8; 32], String>> = LazyLock::new(|| {
    roster_digest(
        b"incan.library.surface-schema-roster/4\0",
        DirectoryProfile::TypedVocabulary,
    )
});

static INSTALL_SCHEMA_ROSTER: LazyLock<Result<[u8; 32], String>> = LazyLock::new(|| {
    roster_digest(
        b"incan.library.surface-schema-roster/5\0",
        DirectoryProfile::TypedInstall,
    )
});

static CONTRACT_SCHEMA_ROSTER: LazyLock<Result<[u8; 32], String>> = LazyLock::new(|| {
    roster_digest(
        b"incan.library.surface-schema-roster/6\0",
        DirectoryProfile::Contract {
            install: false,
            implementations: false,
        },
    )
});

static CONTRACT_INSTALL_SCHEMA_ROSTER: LazyLock<Result<[u8; 32], String>> = LazyLock::new(|| {
    roster_digest(
        b"incan.library.surface-schema-roster/6\0",
        DirectoryProfile::Contract {
            install: true,
            implementations: false,
        },
    )
});

/// Bind the family's exact current and predecessor descriptions in their registry order.
fn roster_digest(domain: &[u8], profile: DirectoryProfile) -> Result<[u8; 32], String> {
    let mut hash = Sha256::new_with_prefix(domain);
    hash.update(library_fact_value_schema()?.0);
    if profile.typed_contract() {
        hash.update(crate::library_native_names::schema()?.0);
        hash.update(crate::library_native_paths::schema()?.0);
        hash.update(crate::library_native_item::schema()?.0);
    }
    for family in RecordFamily::ALL {
        if let Some((schema, _)) = surface_schema_for(family, profile)? {
            hash.update(schema);
        }
    }
    Ok(hash.finalize().into())
}

/// One full schema and its selector. The archive writes the digest once and uses the registry's selector.
#[derive(Clone, Copy, Debug, Default)]
struct SharedSchema {
    digest: &'static [u8],
    selector: &'static [u8],
    external_hash: bool,
    declaration: bool,
    surface_roster: bool,
    shared_implementations: bool,
    contract: bool,
    /// Whether the family holds the Rust fact sets' crate table, which `at` selects by its ordinal and name.
    crate_table: bool,
    /// A record stored as its own bytes after its current dictionary and root have been admitted.
    whole: bool,
}

/// Selected archive slots grouped by family and source spelling digest.
pub type PathLookup = BTreeMap<&'static str, BTreeMap<[u8; 32], Vec<usize>>>;

/// The installed named selectors that the checked install row authorizes.
fn named_family(kind: &str) -> Option<&'static str> {
    use RecordFamily::{DeclarationSource, ExecutableDescriptor, PublicIdentities};
    use RecordFamily::{PublicNamespace, RuntimeBindings, TypeScope};
    [
        DeclarationSource,
        PublicNamespace,
        TypeScope,
        ExecutableDescriptor,
        PublicIdentities,
        RuntimeBindings,
    ]
    .into_iter()
    .map(RecordFamily::as_str)
    .find(|name| *name == kind)
}

/// Bind exactly the named rows in the producer's archive order, independent of transport representation.
pub fn named_records_digest<'a>(records: impl Iterator<Item = &'a CompilerRecord>) -> String {
    let mut entries = records
        .filter(|record| named_family(record.family.as_str()).is_some())
        .map(|record| (record.key(), &record.value))
        .collect::<Vec<_>>();
    entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let mut hash = Sha256::new_with_prefix(NAMED_RECORDS_DOMAIN);
    for (key, value) in entries {
        hash_named_record(&mut hash, &key, &Sha256::digest(value).into());
    }
    format!("{:x}", hash.finalize())
}

/// Frame a checked, NUL-free archive key before adding its fixed-size revision.
fn hash_named_record(hash: &mut Sha256, key: &str, digest: &[u8; 32]) {
    hash.update(key.as_bytes());
    hash.update([0]);
    hash.update(digest);
}

/// Encode the publisher's exact record bytes followed by a keyed Crumb directory and its length.
pub fn encode(records: Vec<CompilerRecord>) -> Result<(Vec<u8>, String), String> {
    let records = records
        .into_iter()
        .map(|record| (record.key(), record.family, record.value))
        .collect();
    encode_transport(records, None).map(|(bytes, directory, _)| (bytes, directory))
}

/// Pack independently authenticated implementation cells beside their owning standard-Loaf archives.
pub fn encode_shared(
    records: Vec<(String, RecordFamily, Vec<u8>)>,
    writer: &mut SignatureExtentWriter,
) -> Result<(Vec<u8>, String, bool), String> {
    encode_transport(records, Some(writer))
}

/// Store kind names, schema hashes and declaration identities once, then encode the ranges using their kind slots.
fn encode_directory(
    kinds: Vec<RecordFamily>,
    ranges: Vec<FactRange>,
    identities: Vec<String>,
    signatures: BTreeMap<&[u8], usize>,
    extents: &[Extent],
    profile: DirectoryProfile,
) -> Result<Vec<u8>, String> {
    let mut index = match profile {
        DirectoryProfile::Contract { .. } if !extents.is_empty() => SHARED_EXTENTS_DIRECTORY_VERSION,
        DirectoryProfile::Contract { .. } => CONTRACT_DIRECTORY_VERSION,
        DirectoryProfile::SharedInstallImplementations => INSTALL_IMPLEMENTATION_DIRECTORY_VERSION,
        DirectoryProfile::TypedInstall => INSTALL_DIRECTORY_VERSION,
        DirectoryProfile::SharedVocabularyImplementations => VOCABULARY_IMPLEMENTATION_DIRECTORY_VERSION,
        _ => VOCABULARY_DIRECTORY_VERSION,
    }
    .to_vec();
    if let DirectoryProfile::Contract {
        install,
        implementations,
    } = profile
    {
        index.push(u8::from(install) | (u8::from(implementations) << 1));
    }
    append_symbols(
        &mut index,
        kinds.iter().map(|family| family.as_str().to_owned()).collect(),
    )?;
    append_symbols(&mut index, identities)?;
    if profile.shared_implementations() {
        let encoded = if extents.is_empty() {
            let cells = signatures.into_keys().map(<[u8]>::to_vec).collect();
            encode_library_signature_cells(cells)?
        } else {
            shared_signature_extents::encode(extents)?
        };
        index.extend_from_slice(&wire_length(encoded.len())?.to_le_bytes());
        index.extend(encoded);
    }
    let mut generic_seen = false;
    for family in kinds {
        let schema = shared_schema(family, profile)?;
        if let Some(digest) = schema.directory_hash(profile, &mut generic_seen)? {
            index.extend_from_slice(digest);
        }
    }
    index.extend(encode_fact_ranges(ranges)?);
    Ok(index)
}

/// Append one bounded Crumb symbol table with its byte extent.
fn append_symbols(index: &mut Vec<u8>, symbols: Vec<String>) -> Result<(), String> {
    let bytes = encode_library_symbols(symbols)?;
    let length = u64::try_from(bytes.len()).map_err(|error| error.to_string())?;
    index.extend(length.to_le_bytes());
    index.extend(bytes);
    Ok(())
}

/// Select the registered reference schema of each typed kind or the common model for generic checked values.
fn shared_schema(family: RecordFamily, profile: DirectoryProfile) -> Result<SharedSchema, String> {
    let (digest, selector, declaration) = match family {
        RecordFamily::Metadata => (
            library_metadata_schema_hash()?,
            library_metadata_schema_selector(),
            false,
        ),
        RecordFamily::Documentation => (
            library_documentation_schema_hash()?,
            library_documentation_schema_selector(),
            false,
        ),
        RecordFamily::SourcePosition if profile != DirectoryProfile::Legacy => {
            let (digest, selector) = source_position_schema()?;
            (digest, selector, false)
        }
        other => {
            let Some(kind) = LibraryDeclarationKind::from_name(other.as_str()) else {
                if profile.typed_surface()
                    && let Some((digest, selector)) = surface_schema_for(other, profile)?
                {
                    return Ok(SharedSchema {
                        digest,
                        selector,
                        external_hash: true,
                        declaration: false,
                        surface_roster: true,
                        shared_implementations: false,
                        contract: other == RecordFamily::ContractMetadata && profile.typed_contract(),
                        crate_table: other == RecordFamily::ContractMetadata,
                        whole: false,
                    });
                }
                let (digest, selector) = library_fact_value_schema()?;
                return Ok(SharedSchema {
                    digest,
                    selector,
                    external_hash: false,
                    declaration: false,
                    surface_roster: true,
                    shared_implementations: false,
                    contract: false,
                    crate_table: other == RecordFamily::ContractMetadata,
                    whole: false,
                });
            };
            (
                library_declaration_schema_hash(kind)?,
                library_declaration_schema_selector(kind)?,
                true,
            )
        }
    };
    Ok(SharedSchema {
        digest,
        selector,
        external_hash: true,
        declaration,
        surface_roster: false,
        shared_implementations: family == RecordFamily::TraitImplementation && profile.shared_implementations(),
        contract: false,
        crate_table: false,
        whole: false,
    })
}

/// Supply the current surface-schema binding used for row admission and content receipts.
pub fn surface_schema(family: RecordFamily) -> Result<Option<(&'static [u8], &'static [u8])>, String> {
    surface_schema_for(
        family,
        DirectoryProfile::Contract {
            install: true,
            implementations: false,
        },
    )
}

/// Fence the added runtime family descriptions behind the successor directory profiles.
fn surface_schema_for(
    family: RecordFamily,
    profile: DirectoryProfile,
) -> Result<Option<(&'static [u8], &'static [u8])>, String> {
    if let Some(schema) = library_name_facts::schema(family)? {
        return Ok(Some(schema));
    }
    if let Some(schema) = library_executable_facts::schema(family)? {
        return Ok(Some(schema));
    }
    if profile.typed_vocabulary() && family == RecordFamily::Vocabulary {
        return crate::library_vocabulary_facts::vocabulary_schema().map(Some);
    }
    if profile.typed_install() && family == RecordFamily::InstallRecord {
        return crate::library_install_record::schema().map(Some);
    }
    if profile.typed_contract() && family == RecordFamily::ContractMetadata {
        return crate::library_contract_record::schema().map(Some);
    }
    if profile.typed_scope() {
        match family {
            RecordFamily::TypeScope => return crate::library_type_scope::schema().map(Some),
            RecordFamily::PublicNamespace => return crate::library_namespace_facts::schema().map(Some),
            _ => {}
        }
    }
    if profile.typed_runtime() {
        return library_runtime_facts::schema(family);
    }
    Ok(None)
}

/// Return the exact family roster digest written once to a contract archive without an install record.
pub fn surface_schema_roster() -> Result<&'static [u8], String> {
    CONTRACT_SCHEMA_ROSTER
        .as_ref()
        .map(|digest| digest.as_slice())
        .map_err(Clone::clone)
}

impl SharedSchema {
    /// Preserve the independent schemas of native supplement records that predate the authored contract model, and
    /// store the Rust fact sets' crate table, a typed model that leads with its own description digest, whole.
    fn at(self, ordinal: u64, name: &[u8; 32]) -> Result<Self, String> {
        if self.crate_table
            && let Some((digest, selector, whole)) = crate::library_native_archive::select(ordinal, name)?
        {
            return Ok(Self {
                digest,
                selector,
                whole,
                external_hash: !whole,
                ..Self::default()
            });
        }
        if !self.crate_table || ordinal == 0 {
            return Ok(self);
        }
        Err(format!(
            "contract supplement {ordinal}/{} has no declared compiler model",
            crate::hex_text::hexlify(name)
        ))
    }

    /// Bind the fixed surface roster once, with the original single generic digest in predecessor archives.
    fn directory_hash(
        self,
        profile: DirectoryProfile,
        roster_seen: &mut bool,
    ) -> Result<Option<&'static [u8]>, String> {
        if !self.surface_roster {
            return Ok(Some(self.digest));
        }
        if std::mem::replace(roster_seen, true) {
            return Ok(None);
        }
        if profile.typed_surface() {
            let roster = if profile.typed_contract() && profile.typed_install() {
                &CONTRACT_INSTALL_SCHEMA_ROSTER
            } else if profile.typed_contract() {
                &CONTRACT_SCHEMA_ROSTER
            } else if profile.typed_install() {
                &INSTALL_SCHEMA_ROSTER
            } else if profile.typed_vocabulary() {
                &VOCABULARY_SCHEMA_ROSTER
            } else if profile.typed_scope() {
                &SCOPE_SCHEMA_ROSTER
            } else if profile.typed_runtime() {
                &RUNTIME_SCHEMA_ROSTER
            } else {
                &SURFACE_SCHEMA_ROSTER
            };
            return roster
                .as_ref()
                .map(|digest| Some(digest.as_slice()))
                .map_err(Clone::clone);
        }
        Ok(Some(self.digest))
    }

    /// Admit the exact current dictionary, sole root and required-field index before retaining whole bytes or
    /// omitting the reference envelope. Nested values stay unopened until the selected family reader asks for them.
    fn payload(self, bytes: &[u8]) -> Result<Option<&[u8]>, String> {
        if self.whole {
            return crate::library_native_archive::admits_whole(self.selector, bytes)
                .map(|admitted| admitted.then_some(bytes));
        }
        let framed = if self.external_hash {
            let Some(framed) = bytes.strip_prefix(self.digest) else {
                return Ok(None);
            };
            framed
        } else {
            bytes
        };
        let admission = crate::library_record_admission::registered(self.selector)?.ok_or_else(|| {
            format!(
                "compiler record selector {} has no current model; register its declared family before publishing",
                crate::hex_text::hexlify(self.selector),
            )
        })?;
        if !admission.admits(framed) {
            return Ok(None);
        }
        Ok(self.framed_payload(bytes, framed))
    }

    /// Remove only the exact current reference envelope after its prepared model admitted the selected row index.
    fn framed_payload<'a>(self, bytes: &'a [u8], framed: &'a [u8]) -> Option<&'a [u8]> {
        let framed = framed.strip_prefix(CRUMB_REFERENCE_ROW)?;
        let length_width = framed.iter().take(10).position(|octet| *octet < 128)? + 1;
        let payload = framed.get(length_width + self.description_len()..)?;
        let mut header = [0; MAX_PREFIX];
        let prefix = self.prefix(u64::try_from(payload.len()).ok()?, &mut header)?;
        bytes.strip_prefix(prefix)
    }

    /// The fixed one-description dictionary after the Crumb frame length.
    fn description_len(self) -> usize {
        3 + self.selector.len() + self.digest.len()
    }

    /// Rebuild the exact original outer hash and one-description Crumb reference header in a bounded stack buffer.
    fn prefix(self, payload_len: u64, buffer: &mut [u8; MAX_PREFIX]) -> Option<&[u8]> {
        if self.whole {
            return buffer.get(..0);
        }
        let size = payload_len.checked_add(u64::try_from(self.description_len()).ok()?)?;
        let mut cursor = io::Cursor::new(buffer.as_mut_slice());
        if self.external_hash {
            cursor.write_all(self.digest).ok()?;
        }
        cursor.write_all(CRUMB_REFERENCE_ROW).ok()?;
        write_crumb_length(&mut cursor, size).ok()?;
        let selector_len = u8::try_from(self.selector.len()).ok()?;
        if selector_len >= 128 {
            return None;
        }
        cursor.write_all(&[1, 1, selector_len]).ok()?;
        cursor.write_all(self.selector).ok()?;
        cursor.write_all(self.digest).ok()?;
        let prefix_len = usize::try_from(cursor.position()).ok()?;
        buffer.get(..prefix_len)
    }
}

/// Write the Crumb frame's shortest unsigned base-128 length.
fn write_crumb_length(output: &mut impl Write, mut size: u64) -> io::Result<()> {
    while size >= 128 {
        let low = u8::try_from(size & 0x7f).map_err(io::Error::other)?;
        output.write_all(&[low | 0x80])?;
        size >>= 7;
    }
    output.write_all(&[u8::try_from(size).map_err(io::Error::other)?])
}

/// Split the logical address used by the independent baked record store into its archive coordinates.
pub fn split_address(key: &str) -> Result<(&str, u64, [u8; 32]), String> {
    let mut parts = key.split('/');
    let (Some(kind), Some(index), Some(name), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(format!("invalid library address `{key}`"));
    };
    let index = index
        .parse()
        .map_err(|_| format!("invalid library ordinal for `{key}`"))?;
    let decoded = unhexlify(name).map_err(|_| format!("invalid library identity for `{key}`"))?;
    let digest = decoded
        .try_into()
        .map_err(|_| format!("invalid library identity for `{key}`"))?;
    Ok((kind, index, digest))
}

/// One selected immutable Loaf publication with its ordered record addresses.
#[derive(Debug)]
pub struct PublishedFactSet {
    file: RecordSource,
    entries: Vec<PublishedEntry>,
    documentation: DocumentationSlots,
    identities: Vec<String>,
    signatures: SignatureCells,
    directory_digest: String,
    directory_bytes: u64,
}

/// Directory cells authenticated together before any caller selects a record address.
struct Directory {
    entries: Vec<PublishedEntry>,
    documentation: DocumentationSlots,
    identities: Vec<String>,
    signatures: SignatureCells,
}

/// A documentation anchor digest selects one admitted slot. Multiple addresses leave an ambiguous selection.
type DocumentationSlots = BTreeMap<[u8; 32], Option<usize>>;

/// Offer the same borrowed signature selection for both archive-local and installation-wide extents.
#[derive(Debug)]
enum SignatureCells {
    Inline(Vec<Vec<u8>>),
    Mapped(MappedExtents),
}

impl SignatureSelection for SignatureCells {
    /// Resolve a slot only when a consumer reads its declaration range.
    fn select(&self, slot: usize) -> Result<&[u8], String> {
        match self {
            Self::Inline(cells) => cells.select(slot),
            Self::Mapped(cells) => cells.select(slot),
        }
    }
}

/// A checked row extent and its independently verifiable byte identity.
#[derive(Debug)]
struct PublishedEntry {
    key: String,
    digest: [u8; 32],
    schema: SharedSchema,
    start: u64,
    length: u64,
}

/// A single-use export of one receipt-pinned archive. The caller stages objects until this cursor finishes and
/// verifies the logical record-content receipt before publishing them.
pub struct FactExport {
    set: PublishedFactSet,
    receipt: FactSetReceipt,
    path: std::path::PathBuf,
    directory: Vec<u8>,
    footer: [u8; 8],
}

impl FactExport {
    /// Select and authenticate the directory without reading any payloads.
    pub fn open(manifest: &Path, manifest_digest: &str) -> Result<Self, String> {
        let receipt = FactSetReceipt::read(manifest, manifest_digest)?;
        let (set, directory, footer) = PublishedFactSet::open_directory(manifest, Some(&receipt))?;
        receipt.require_directory(manifest, &set)?;
        Ok(Self {
            set,
            receipt,
            path: manifest.with_extension(FACT_SET_EXTENSION),
            directory,
            footer,
        })
    }

    /// Whether this publication includes declaration rows eligible for shared signature extents.
    pub fn has_declarations(&self) -> bool {
        self.set.entries.iter().any(|entry| entry.schema.declaration)
    }

    /// Transfer each locally verified row in physical order and verify the transport before releasing its receipt.
    pub fn stage_records<E>(
        self,
        mut stage: impl FnMut(String, Vec<u8>, [u8; 32]) -> Result<(), E>,
    ) -> Result<FactSetReceipt, E>
    where
        E: From<io::Error>,
    {
        let PublishedFactSet {
            mut file,
            entries,
            identities,
            signatures,
            ..
        } = self.set;
        let mut transport = Sha256::new();
        file.rewind()?;
        for entry in entries {
            let value = entry.decode(&identities, &signatures, |prefix| {
                let value = read_payload(&mut file, entry.length, prefix)?;
                transport.update(&value[prefix.len()..]);
                Ok(value)
            })?;
            stage(entry.key, value, entry.digest)?;
        }
        transport.update(self.directory);
        transport.update(self.footer);
        if hexlify(&transport.finalize()) != self.receipt.record_set_payload {
            return Err(io::Error::other(invalid(
                &self.path,
                "payload digest differs from its publication receipt",
            ))
            .into());
        }
        Ok(self.receipt)
    }
}

impl FactSetReceipt {
    /// Admit the receipt's format and bind it to the caller's exact library publication.
    fn read(manifest: &Path, manifest_digest: &str) -> Result<Self, String> {
        let path = manifest.with_extension("incnfacts");
        let receipt = Self::read_path(&path).map_err(|error| invalid(&path, &error))?;
        if receipt.manifest_digest != manifest_digest {
            return Err(invalid(
                &path,
                &format!(
                    "receipt names another manifest: selected {manifest_digest}, receipt {}",
                    receipt.manifest_digest
                ),
            ));
        }
        Ok(receipt)
    }

    /// Require the opened directory to match the receipt before it selects any payload range.
    fn require_directory(&self, manifest: &Path, set: &PublishedFactSet) -> Result<(), String> {
        if set.directory_digest != self.record_directory {
            return Err(invalid(
                &manifest.with_extension("incnfacts"),
                "record directory digest differs from its publication receipt",
            ));
        }
        Ok(())
    }
}

impl PublishedFactSet {
    /// Open the fact set beside `manifest`, admitting its complete index without reading any record payloads.
    pub fn open(manifest: &Path) -> Result<Self, String> {
        Self::open_directory(manifest, None).map(|(set, _, _)| set)
    }

    /// Admit a publication held in memory: `records` are its fact set and `receipt` the receipt that names it. The set
    /// is verified as a published file is, against the same receipt; `label` names it in errors only.
    pub fn open_in_memory(label: &Path, records: Vec<u8>, receipt: &FactSetReceipt) -> Result<Self, String> {
        let size = records.len() as u64;
        let mut source = RecordSource::Memory(io::Cursor::new(records));
        let (start, bytes, footer) = read_directory(&mut source, size, label)?;
        let directory_digest = format!("{:x}", Sha256::digest(&bytes));
        let (set, _, _) = Self::admit(source, label, start, bytes, footer, directory_digest, Some(receipt))?;
        receipt.require_directory(label, &set)?;
        Ok(set)
    }

    /// Read and validate the bounded directory tail once so export can include those same bytes in its transport hash.
    fn open_directory(manifest: &Path, receipt: Option<&FactSetReceipt>) -> Result<(Self, Vec<u8>, [u8; 8]), String> {
        let path = manifest.with_extension(FACT_SET_EXTENSION);
        let read = |source: io::Error| invalid(&path, &source.to_string());
        let mut file = File::open(&path).map_err(read)?;
        let before = directories::FileStamp::observe(&file).map_err(read)?;
        let size = file.metadata().map_err(read)?.len();
        let (start, bytes, footer) = read_directory(&mut file, size, &path)?;
        let after = directories::FileStamp::observe(&file).map_err(read)?;
        let directory_digest = directories::directory_digest(&path, before, after, start, &bytes);
        Self::admit(
            RecordSource::File(file),
            &path,
            start,
            bytes,
            footer,
            directory_digest,
            receipt,
        )
    }

    /// Decode a directory read from `source` and keep the source for the reads it selects.
    fn admit(
        file: RecordSource,
        path: &Path,
        start: u64,
        bytes: Vec<u8>,
        footer: [u8; 8],
        directory_digest: String,
        receipt: Option<&FactSetReceipt>,
    ) -> Result<(Self, Vec<u8>, [u8; 8]), String> {
        let length = bytes.len() as u64;
        let Directory {
            entries,
            documentation,
            identities,
            signatures,
        } = decode_directory(
            &bytes,
            start,
            path,
            receipt.map(|receipt| receipt.signature_atlas.as_str()),
        )
        .map_err(|error| invalid(path, &error))?;
        let set = Self {
            file,
            entries,
            documentation,
            identities,
            signatures,
            directory_digest,
            directory_bytes: length,
        };
        Ok((set, bytes, footer))
    }

    /// Size of the encoded directory used to build the resident address table, excluding on-demand record values.
    pub fn directory_bytes(&self) -> u64 {
        self.directory_bytes
    }

    /// Authenticate the directory without reading unrelated record bytes. Each subsequent read verifies its own range.
    pub fn open_for_read(manifest: &Path, manifest_digest: &str) -> Result<(Self, FactSetReceipt), String> {
        let receipt = FactSetReceipt::read(manifest, manifest_digest)?;
        let (set, _, _) = Self::open_directory(manifest, Some(&receipt))?;
        receipt.require_directory(manifest, &set)?;
        Ok((set, receipt))
    }

    /// List logical addresses in byte order without opening their values.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &str> {
        self.entries.iter().map(|entry| entry.key.as_str())
    }

    /// Derive the named lookup from the admitted ranges. The install row certifies the same identities.
    pub fn named_lookup(&self) -> Result<(PathLookup, String), String> {
        let mut lookup = PathLookup::new();
        let mut hash = Sha256::new_with_prefix(NAMED_RECORDS_DOMAIN);
        for (index, entry) in self.entries.iter().enumerate() {
            let Some((kind, _)) = entry.key.split_once('/') else {
                continue;
            };
            let named = named_family(kind);
            let root = LibraryDeclarationKind::from_name(kind);
            let Some(family) = named.or_else(|| root.map(LibraryDeclarationKind::name)) else {
                continue;
            };
            let (_, ordinal, identity) = split_address(&entry.key)?;
            if named.is_none() && ordinal >= REACHABLE_DECLARATION_ORDINAL as u64 {
                continue;
            }
            lookup
                .entry(family)
                .or_default()
                .entry(identity)
                .or_default()
                .push(index);
            if named.is_some() {
                hash_named_record(&mut hash, &entry.key, &entry.digest);
            }
        }
        Ok((lookup, format!("{:x}", hash.finalize())))
    }

    /// Read one previously selected slot and verify only its own bytes.
    pub fn read_slot(&mut self, slot: usize) -> io::Result<Vec<u8>> {
        let entry = self
            .entries
            .get(slot)
            .ok_or_else(|| io::Error::other("missing selected compiler record"))?;
        entry.read(&mut self.file, &self.identities, &self.signatures)
    }

    /// Read the exact encoded record selected by `key`, leaving unrelated values unread.
    pub fn read(&mut self, key: &str) -> io::Result<Option<Vec<u8>>> {
        self.read_record(key, None)
    }

    /// Honor a verified named lookup's revision, then verify the selected byte range once.
    pub fn read_at_revision(&mut self, key: &str, revision: &str) -> io::Result<Option<Vec<u8>>> {
        self.read_record(key, Some(revision))
    }

    /// Use the same authenticated range for each address or caller-supplied revision.
    fn read_record(&mut self, key: &str, revision: Option<&str>) -> io::Result<Option<Vec<u8>>> {
        self.selected_slot(key, revision)?
            .map(|index| self.read_slot(index))
            .transpose()
    }

    /// Validate the admitted location and its revision without materializing the value.
    pub fn selected_slot(&self, key: &str, revision: Option<&str>) -> io::Result<Option<usize>> {
        let Ok(index) = self.entries.binary_search_by(|entry| entry.key.as_str().cmp(key)) else {
            return Ok(None);
        };
        let entry = &self.entries[index];
        if let Some(revision) = revision {
            if unhexlify(revision).ok().as_deref() != Some(entry.digest.as_slice()) {
                return Err(io::Error::other(format!(
                    "compiler record `{key}` differs from its selected revision"
                )));
            }
        }
        Ok(Some(index))
    }
}

impl PublishedEntry {
    /// Match the exact fetched bytes against the admitted directory before any reader interprets the value.
    fn read(&self, file: &mut RecordSource, identities: &[String], signatures: &SignatureCells) -> io::Result<Vec<u8>> {
        self.decode(identities, signatures, |prefix| {
            read_range(file, self.start, self.length, prefix)
        })
    }

    /// Reconstruct and verify the logical row from the exact physical bytes selected by either reader.
    fn decode(
        &self,
        identities: &[String],
        signatures: &SignatureCells,
        read: impl FnOnce(&[u8]) -> io::Result<Vec<u8>>,
    ) -> io::Result<Vec<u8>> {
        let mut header = [0; MAX_PREFIX];
        let bytes = if self.schema.declaration {
            let physical = read(&[])?;
            let row = if self.schema.shared_implementations || matches!(signatures, SignatureCells::Mapped(_)) {
                ArchivedDeclaration::read_implementation(&physical, identities, signatures)
            } else {
                ArchivedDeclaration::read(&physical, identities)
            }
            .map_err(io::Error::other)?;
            let prefix = self.prefix(u64::try_from(row.payload_len()).map_err(io::Error::other)?, &mut header)?;
            let mut logical = Vec::with_capacity(prefix.len() + row.payload_len());
            logical.extend_from_slice(prefix);
            row.append_to(&mut logical);
            logical
        } else {
            let prefix = self.prefix(self.length, &mut header)?;
            read(prefix)?
        };
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != self.digest {
            return Err(io::Error::other(format!(
                "compiler record `{}` differs from its byte digest",
                self.key
            )));
        }
        Ok(bytes)
    }

    /// Restore the admitted row schema and its exact logical length before verifying the row revision.
    fn prefix<'a>(&self, length: u64, header: &'a mut [u8; MAX_PREFIX]) -> io::Result<&'a [u8]> {
        self.schema
            .prefix(length, header)
            .ok_or_else(|| io::Error::other("invalid compiler record frame length"))
    }
}

/// Decode the selected format and resolve its atlas authority before opening any directory fields.
fn directory_header<'a, 'b>(
    bytes: &'a [u8],
    locator: Option<&'b str>,
) -> Result<(DirectoryProfile, &'a [u8], Option<&'b str>), String> {
    let legacy = bytes.strip_prefix(LEGACY_EXTENTS_DIRECTORY_VERSION);
    let positioned = bytes.strip_prefix(SHARED_EXTENTS_DIRECTORY_VERSION);
    let external = positioned.or(legacy);
    let atlas = if positioned.is_some() {
        Some(
            locator
                .filter(|name| *name == shared_signature_extents::SIGNATURE_EXTENTS_FILE)
                .ok_or("shared signature directory is missing its admitted atlas locator")?,
        )
    } else if legacy.is_some() {
        Some(shared_signature_extents::SIGNATURE_EXTENTS_FILE)
    } else {
        if locator.is_some_and(|name| !name.is_empty()) {
            return Err("inline signature directory has an external atlas locator".into());
        }
        None
    };
    let contract = external.or_else(|| bytes.strip_prefix(CONTRACT_DIRECTORY_VERSION));
    let (profile, data) = if let Some(data) = contract {
        let (&flags, rest) = data.split_first().ok_or("missing contract directory flags")?;
        if flags > 3 || (external.is_some() && flags & 2 == 0) {
            return Err("unsupported contract directory flags".into());
        }
        (
            DirectoryProfile::Contract {
                install: flags & 1 != 0,
                implementations: flags & 2 != 0,
            },
            rest,
        )
    } else if let Some(data) = bytes.strip_prefix(INSTALL_IMPLEMENTATION_DIRECTORY_VERSION) {
        (DirectoryProfile::SharedInstallImplementations, data)
    } else if let Some(data) = bytes.strip_prefix(INSTALL_DIRECTORY_VERSION) {
        (DirectoryProfile::TypedInstall, data)
    } else if let Some(data) = bytes.strip_prefix(VOCABULARY_IMPLEMENTATION_DIRECTORY_VERSION) {
        (DirectoryProfile::SharedVocabularyImplementations, data)
    } else if let Some(data) = bytes.strip_prefix(VOCABULARY_DIRECTORY_VERSION) {
        (DirectoryProfile::TypedVocabulary, data)
    } else if let Some(data) = bytes.strip_prefix(SCOPE_IMPLEMENTATION_DIRECTORY_VERSION) {
        (DirectoryProfile::SharedScopeImplementations, data)
    } else if let Some(data) = bytes.strip_prefix(TYPE_SCOPE_DIRECTORY_VERSION) {
        (DirectoryProfile::TypedScopes, data)
    } else if let Some(data) = bytes.strip_prefix(RUNTIME_IMPLEMENTATION_DIRECTORY_VERSION) {
        (DirectoryProfile::SharedRuntimeImplementations, data)
    } else if let Some(data) = bytes.strip_prefix(RUNTIME_DIRECTORY_VERSION) {
        (DirectoryProfile::TypedRuntime, data)
    } else if let Some(data) = bytes.strip_prefix(IMPLEMENTATION_DIRECTORY_VERSION) {
        (DirectoryProfile::SharedImplementations, data)
    } else if let Some(data) = bytes.strip_prefix(SURFACE_DIRECTORY_VERSION) {
        (DirectoryProfile::TypedSurface, data)
    } else if let Some(data) = bytes.strip_prefix(POSITIONS_DIRECTORY_VERSION) {
        (DirectoryProfile::Positions, data)
    } else {
        (
            DirectoryProfile::Legacy,
            bytes
                .strip_prefix(LEGACY_DIRECTORY_VERSION)
                .ok_or("unsupported library fact directory")?,
        )
    };
    Ok((profile, data, atlas))
}

/// Restore the logical key order and contiguous ranges without touching any record payloads.
fn decode_directory(bytes: &[u8], end: u64, archive: &Path, locator: Option<&str>) -> Result<Directory, String> {
    let (profile, data, atlas) = directory_header(bytes, locator)?;
    let (kinds, data) = read_symbols(data)?;
    let (identities, data) = read_symbols(data)?;
    let (signatures, schemas_and_ranges) = if profile.shared_implementations() {
        let (table, data) = read_directory_table(data)?;
        if atlas.is_none()
            && !kinds
                .iter()
                .any(|kind| kind == RecordFamily::TraitImplementation.as_str())
        {
            return Err("invalid library signature directory".into());
        }
        let signatures = if let Some(atlas) = atlas {
            SignatureCells::Mapped(MappedExtents::open(archive, atlas, table)?)
        } else {
            let signatures = decode_library_signature_cells(table)?;
            if signatures.is_empty() || signatures.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err("invalid library signature dictionary".into());
            }
            SignatureCells::Inline(signatures)
        };
        (signatures, data)
    } else {
        (SignatureCells::Inline(Vec::new()), data)
    };
    let mut unique = BTreeSet::new();
    if identities.iter().any(|name| name.is_empty() || !unique.insert(name)) {
        return Err("invalid library declaration identity table".into());
    }
    if kinds
        .windows(2)
        .any(|pair| pair[0].bytes().chain([b'/']).cmp(pair[1].bytes().chain([b'/'])).is_ge())
    {
        return Err("invalid library kind table".into());
    }
    let mut ranges = schemas_and_ranges;
    let schemas = forms::read_schemas(&kinds, &mut ranges, profile)?.require_current()?;
    let ranges = decode_fact_ranges(ranges)?;
    let mut checked: Vec<PublishedEntry> = Vec::with_capacity(ranges.len());
    let mut documentation = DocumentationSlots::new();
    let mut next = 0_u64;
    let mut used = vec![false; kinds.len()];
    for (kind, index, name, digest, length) in ranges {
        let slot = usize::try_from(kind).map_err(|error| error.to_string())?;
        let kind = kinds.get(slot).ok_or("unknown library fact kind slot")?;
        used[slot] = true;
        let key = format!("{kind}/{index:08}/{}", hexlify(&name));
        if length == 0 || checked.last().is_some_and(|previous| previous.key >= key) {
            return Err(format!("invalid address for compiler record `{key}`"));
        }
        let start = next;
        next = next
            .checked_add(length)
            .filter(|next| *next <= end)
            .ok_or_else(|| format!("compiler record `{key}` extends beyond the data section"))?;
        if kind == RecordFamily::Documentation.as_str() {
            documentation
                .entry(name)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(checked.len()));
        }
        checked.push(PublishedEntry {
            key,
            digest,
            schema: schemas[slot].at(index, &name)?,
            start,
            length,
        });
    }
    if next != end {
        return Err("unaddressed bytes in the compiler record set".into());
    }
    if used.contains(&false) {
        return Err("unaddressed kind in the compiler record set".into());
    }
    Ok(Directory {
        entries: checked,
        documentation,
        identities,
        signatures,
    })
}

/// Admit the bytes of a single symbol table before looking at any subsequent directory field.
fn read_symbols(data: &[u8]) -> Result<(Vec<String>, &[u8]), String> {
    let (table, data) = read_directory_table(data)?;
    Ok((decode_library_symbols(table)?, data))
}

/// Bound the typed table within the complete admitted directory.
fn read_directory_table(data: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let (length, data) = data.split_at_checked(8).ok_or("missing library symbol table extent")?;
    let length = u64::from_le_bytes(length.try_into().map_err(|_| "invalid library symbol table extent")?);
    let length = usize::try_from(length).map_err(|error| error.to_string())?;
    let (table, data) = data.split_at_checked(length).ok_or("incomplete library symbol table")?;
    Ok((table, data))
}

/// Represent lengths independently of the compiling host's pointer width.
fn wire_length(length: usize) -> Result<u64, String> {
    u64::try_from(length).map_err(|error| error.to_string())
}

/// Explain which publication was refused before any record was read.
fn invalid(path: &Path, reason: &str) -> String {
    format!("library record set {}: {reason}", path.display())
}

/// Read exactly the documentable declaration addressed by the publisher's checked anchor.
pub fn documentation_sections(set: &mut PublishedFactSet, anchor: &str) -> Result<Option<String>, String> {
    let digest: [u8; 32] = Sha256::digest(anchor.as_bytes()).into();
    let slot = match set.documentation.get(&digest) {
        None => return Ok(None),
        Some(None) => return Err(format!("ambiguous documentation record for '{anchor}'")),
        Some(Some(slot)) => *slot,
    };
    let bytes = set.read_slot(slot).map_err(|error| error.to_string())?;
    decode_documentation_sections(&bytes, anchor)
}

/// Decode the parsed documentation value after its exact selected record bytes were authenticated.
pub fn decode_documentation_sections(bytes: &[u8], anchor: &str) -> Result<Option<String>, String> {
    let item = decode_library_documentation(bytes, anchor)?;
    if item.anchor != anchor {
        return Err(format!("documentation anchor mismatch for '{anchor}'"));
    }
    item.sections.map(|sections| sections.json()).transpose()
}

/// The value that reflection can observe, independent of archive ordinals and authored indentation.
pub fn documentation_revision(sections: Option<&str>) -> String {
    sections.map_or_else(|| "absent".into(), |text| hexlify(&Sha256::digest(text.as_bytes())))
}

/// Resolve only requested documentation anchors against one admitted library publication.
pub fn published_documentation_revisions(
    manifest: &str,
    manifest_digest: &str,
    anchors: Vec<String>,
) -> Result<Vec<String>, String> {
    let (mut set, _) = PublishedFactSet::open_for_read(
        Path::new(manifest),
        manifest_digest.strip_prefix("sha256:").unwrap_or(manifest_digest),
    )?;
    anchors
        .iter()
        .map(|anchor| {
            documentation_sections(&mut set, anchor).map(|sections| documentation_revision(sections.as_deref()))
        })
        .collect()
}

/// Render the selected Loaf's position records for the native panic reporter and the debug data: one row per elision,
/// its file, then its authored start and end and its native start and end, each as line, byte column and character
/// column. This reader is invoked only to prepare a program launch, after native selection, and does not participate
/// in unit identity.
pub fn published_runtime_positions(manifest: &str, digest: &str, prefix: &str) -> Result<String, String> {
    use std::fmt::Write as _;

    let (mut set, _) =
        PublishedFactSet::open_for_read(Path::new(manifest), digest.strip_prefix("sha256:").unwrap_or(digest))?;
    let family = crate::library_fact_families::RecordFamily::SourcePosition.as_str();
    let mut rows = String::new();
    for index in 0..set.entries.len() {
        let entry = &set.entries[index];
        if entry.key.split('/').next() != Some(family) {
            continue;
        }
        let bytes = set.read_slot(index).map_err(|error| error.to_string())?;
        let (file, anchors) = runtime_anchors(&bytes)?;
        if file.contains(['\t', '\n', '\r']) || prefix.contains(['\t', '\n', '\r']) {
            return Err("runtime position file binding is malformed".into());
        }
        for points in anchors {
            write!(rows, "{prefix}/{file}").map_err(|error| error.to_string())?;
            for point in points {
                write!(
                    rows,
                    "\t{}\t{}\t{}",
                    point.bytes.line, point.bytes.column, point.scalars.column
                )
                .map_err(|error| error.to_string())?;
            }
            rows.push('\n');
        }
    }
    Ok(rows)
}

/// The provider key and exact checked documentation value consumed by one signature query.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SignatureDocumentationRead {
    /// Dependency binding of the canonical declaration's provider in this unit.
    pub provider: String,
    /// Published API anchor, independent of the import or re-export spelling.
    pub anchor: String,
    /// Revision of the observable checked sections, including an explicit absent value.
    pub revision: String,
}

/// Native result and graph companion carrying the exact selected values by authored source module.
pub use crate::signature_documentation_records::SIGNATURE_DOCUMENTATION_FILE;

/// The documentation queries consumed in each checked or replayed source module.
pub type SignatureDocumentation = BTreeMap<String, BTreeSet<SignatureDocumentationRead>>;

#[cfg(test)]
#[path = "library_fact_archive_tests.rs"]
mod tests;
