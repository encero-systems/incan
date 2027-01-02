//! The installed compiler records of one Loaf and their independent digests (RFC 179).
//!
//! The toolchain's driver exports these records once at installation: one record per exported declaration and
//! per made-private type, vocabulary and soft-keyword activation, the Loaf's contract metadata, its documentation, its
//! Rust ABI, its executable descriptor and public executable identities (all executable resolution reads besides the
//! metadata), its runtime callable bindings (all native lowering reads of it), each checked declaration's signature,
//! layout and defaults (what a consumer reads of one declaration), each public namespace of its checked API (what a
//! consumer reads to resolve an import of it), and the Loaf's metadata record, which carries the digests.
//!
//! - The **record-content digest** covers every record, documentation included: each record's key, model description
//!   hash and object hash (the SHA-256 of its bytes), in key order.
//! - The **semantic facts digest** covers every record except documentation: each record's key, kind, model description
//!   hash and canonical hash, in key order. A canonical hash leaves out source positions: anchor spans, the spans
//!   inside canonical identities, and the executable descriptor's digest of the governed bodies' bytes, whose Body IR
//!   carries spans. The metadata record's canonical value also leaves out its publication fields: the Loaf's version,
//!   the version of the toolchain that checked it and the digest of the manifest file, which covers docstrings.
//!   Republishing a Loaf under another version, or changing only its documentation, whatever its length, keeps its
//!   semantic facts digest.
//!
//! - The **code-generation facts digest** covers stable declaration addresses and semantic body digests for every
//!   implementation consumers compile. It is independent of checking facts, positions and documentation.
//!
//! The digest fields themselves are left out of the metadata value the digests cover.

use incan_lang::lang::stdlib::STDLIB_PRIMITIVES_LOAF;
use std::borrow::Cow;
use std::collections::BTreeMap;

use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, decode_library_declaration_kind,
    encode_library_declaration, library_declaration_hash, library_declaration_hash_with_projection,
};
use internal_models_native::library_documentation::{
    LibraryDocumentation, encode_library_documentation_with_hash, library_documentation_hash,
    library_documentation_schema_hash,
};
use internal_models_native::library_executable_facts;
use internal_models_native::library_fact_archive::{FactSetReceipt, surface_schema};
use internal_models_native::library_fact_values::{Metadata, read_value};
use internal_models_native::library_metadata::{LibraryMetadata, encode_library_metadata, library_metadata_hash};
use internal_models_native::library_name_facts;
use internal_models_native::library_runtime_facts;
use internal_models_native::source_position_records;
use serde::Serialize;
use serde_json::Map;
use sha2::{Digest, Sha256};

use super::executable_surface::{own_public_identities, runtime_bindings};
use super::fact_set::named_records_digest;
use super::install_record::{LoafInstallRecord, project_typed_install_value, write_install_value};
use super::type_scope::module_type_scopes;
use super::{LibraryManifest, LibraryManifestError};

mod namespace;
use crate::typechecker::contract_projection;
use namespace::namespace_records;

pub(crate) use internal_models_native::library_fact_families::REACHABLE_DECLARATION_ORDINAL;
use internal_models_native::library_fact_families::address;
pub(super) use internal_models_native::library_fact_families::record_address;
pub use internal_models_native::library_fact_families::{COMPILER_RECORD_PROFILE, CompilerRecord, RecordFamily};
pub use internal_models_native::library_signature_positions::AuthoredSource;

/// The exact authored file selected by each checked module owned by a Loaf.
pub type AuthoredDeclarationSources = std::collections::BTreeMap<Vec<String>, AuthoredSource>;

/// The executable descriptor's field naming the governed bodies by the digest of their bytes, which carry positions.
const BODIES_DIGEST_FIELD: &str = "content_digest";

/// Project the public source-metadata report only after the checked interface and its documentation have been read
/// through their declared library records. The returned JSON is a reporting view and never a compiler-record input.
pub fn source_metadata_report(path: &std::path::Path) -> Result<Vec<u8>, LibraryManifestError> {
    crate::loaf_index::read_fact_manifest(path, true)?.source_metadata_json()
}

/// Read the checked registry projection alone from a compiled library's contract record.
pub fn read_registry_metadata(
    path: &std::path::Path,
) -> Result<Option<crate::registry_metadata::CheckedRegistryMetadataPackage>, LibraryManifestError> {
    let (mut set, marker) = super::fact_set::PublishedFactSet::from_publication(path)?;
    let key = format!(
        "{}/00000000/{}",
        RecordFamily::ContractMetadata.as_str(),
        sha256_hex(marker.name.as_bytes())
    );
    let bytes = set
        .read(&key)
        .map_err(|source| LibraryManifestError::Read {
            path: path.to_owned(),
            source,
        })?
        .ok_or_else(|| LibraryManifestError::Invalid(format!("missing library contract record `{key}`")))?;
    if let Some(registry) = contract_projection::registry(&bytes).map_err(LibraryManifestError::Parse)? {
        return Ok(registry);
    }
    #[derive(serde::Deserialize)]
    struct RegistryView {
        registry: Option<crate::registry_metadata::CheckedRegistryMetadataPackage>,
    }
    let view: RegistryView = crate::library_manifest::fact_value::decode(&bytes)?;
    Ok(view.registry)
}

/// Verify the same value roster the producer digested, while handing the caller each exact encoded record.
#[derive(Default)]
pub struct RecordContentVerification {
    entries: Vec<[String; 3]>,
}

impl RecordContentVerification {
    /// Record one published value without regenerating the metadata or declaration that produced it.
    pub fn record(&mut self, key: &str, value: &[u8]) -> Result<(), LibraryManifestError> {
        let family = key.split('/').next().unwrap_or_default();
        let family = RecordFamily::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == family)
            .ok_or_else(|| {
                let schema = if value.get(32..36) == Some(b"CRMB") {
                    hex::encode(&value[..32])
                } else {
                    String::from("absent")
                };
                LibraryManifestError::Invalid(format!(
                    "compiler record `{key}` has unknown kind `{family}` and schema {schema}; expected schema is unregistered"
                ))
            })?;
        self.entries.push(content_member(key.to_owned(), family, value)?);
        Ok(())
    }

    /// Finish verification using the producer's bytewise key order.
    pub fn verify(mut self, expected: &str) -> Result<(), LibraryManifestError> {
        self.entries.sort_unstable();
        let digest = facts_digest(b"incan.library.record-content/1", &self.entries)?;
        if digest != expected {
            return Err(LibraryManifestError::Invalid(format!(
                "library record-content digest differs from its publication receipt: recorded {expected}, computed {digest}"
            )));
        }
        Ok(())
    }
}

/// Address a declaration by its stable kind and identity, independently of any public alias.
pub(crate) fn scoped_record_address(key: &LibraryDeclarationKey) -> String {
    address(key.kind.name(), REACHABLE_DECLARATION_ORDINAL, &key.identity)
}

/// Independent content, checking and consumer-code digests of one Loaf's compiler records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactDigests {
    /// Every record's key, model description hash and object hash.
    pub record_content: String,
    /// Every record's key, kind, model description hash and canonical hash, without documentation and publication
    /// fields.
    pub semantic_facts: String,
    /// Stable declaration addresses and bodies compiled by consumers, excluding positions and documentation.
    pub codegen_facts: String,
}

/// One Loaf's installed compiler records, the metadata record first, and their digests.
#[derive(Clone, Debug)]
pub struct CompilerRecordSet {
    pub records: Vec<CompilerRecord>,
    pub digests: FactDigests,
}

/// A producer's indexed compiler records and the exact publication receipt that authenticates them.
pub struct PreparedLoafFacts {
    /// Proof and install metadata of this publication.
    pub receipt: Vec<u8>,
    /// Exact bytes of the library's indexed compiler records.
    pub records: Vec<u8>,
}

/// The install value and its independently addressed records, prepared together by the Loaf producer.
pub struct PreparedInstallRecord {
    record: CompilerRecord,
    named: PreparedNamedRecords,
}

struct PreparedNamedRecords {
    api: Vec<CompilerRecord>,
    executable: Vec<CompilerRecord>,
}

impl LibraryManifest {
    /// Encode the checked Rust declarations that travel with this Loaf's Incan declarations.
    pub fn prepare_native_records(&mut self) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
        self.rust_abi
            .as_mut()
            .map(super::prepare_mixed_records)
            .transpose()
            .map(Option::unwrap_or_default)
    }

    /// Publish a checked interface for tooling without claiming native code was emitted.
    pub fn write_checked_interface(&self, path: &std::path::Path) -> Result<(), LibraryManifestError> {
        let marker = self.publication_header()?;
        let facts = self.prepare_loaf_facts(&marker, None)?;
        Self::write_prepared_interface(path, &marker, &facts)
    }

    /// Publish an extracted Rust library using the same metadata, declaration and admission models as an Incan Loaf.
    pub(super) fn write_native_interface(
        &self,
        path: &std::path::Path,
        declarations: Vec<CompilerRecord>,
    ) -> Result<(), LibraryManifestError> {
        let (marker, facts) = self.prepare_native_interface(declarations)?;
        Self::write_prepared_interface(path, &marker, &facts)
    }

    /// Prepare an extracted Rust library's publication, its marker and its facts, to be written or read in memory.
    pub(super) fn prepare_native_interface(
        &self,
        declarations: Vec<CompilerRecord>,
    ) -> Result<(Vec<u8>, PreparedLoafFacts), LibraryManifestError> {
        let marker = self.publication_header()?;
        let digest = sha256_hex(&marker);
        let records = self.compiler_records_with_named_install(&digest, None, None, declarations, None, None)?;
        let facts = seal_loaf_facts(records, digest)?;
        Ok((marker, facts))
    }

    /// Publish the selected records and their byte proof before the marker an opener reads.
    fn write_prepared_interface(
        path: &std::path::Path,
        marker: &[u8],
        facts: &PreparedLoafFacts,
    ) -> Result<(), LibraryManifestError> {
        let write = |path: &std::path::Path, value: &[u8]| {
            std::fs::write(path, value).map_err(|source| LibraryManifestError::Read {
                path: path.to_owned(),
                source,
            })
        };
        write(
            &path.with_extension(super::fact_set::FACT_SET_EXTENSION),
            &facts.records,
        )?;
        write(&path.with_extension("incnfacts"), &facts.receipt)?;
        write(path, marker)
    }

    /// Round-trip checked facts through the same file reader used by a documentation consumer.
    #[cfg(test)]
    pub(crate) fn round_trip_checked_interface(&self) -> Result<Self, Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("checked.incnlib");
        self.write_checked_interface(&path)?;
        Ok(crate::loaf_index::read_fact_manifest(&path, true)?)
    }

    /// Project the checked source tool's metadata and parser registration without writing a library type manifest.
    ///
    /// What a type's values store and which derives it provides are facts for the checker, which reads them from the
    /// typed records only. This JSON is the public reporting view; private source metadata exchange uses the declared
    /// checked interface instead of retaining this view as another document.
    pub fn source_metadata_json(&self) -> Result<Vec<u8>, LibraryManifestError> {
        let mut contract_metadata = self.contract_metadata.clone();
        let modules = contract_metadata.api.iter_mut().flat_map(|api| &mut api.modules);
        for declaration in modules.flat_map(|module| &mut module.declarations) {
            declaration.drop_checker_facts();
        }
        let mut data = Map::new();
        data.insert(
            "contract_metadata".into(),
            serde_json::to_value(&contract_metadata)
                .map_err(|error| LibraryManifestError::Serialize(error.to_string()))?,
        );
        if let Some(vocab) = &self.vocab {
            data.insert(
                "vocab".into(),
                serde_json::to_value(super::wire::RawVocabExports::from_semantic(vocab))
                    .map_err(|error| LibraryManifestError::Serialize(error.to_string()))?,
            );
        }
        serde_json::to_vec(&data).map_err(|error| LibraryManifestError::Serialize(error.to_string()))
    }

    /// Bind the checked install value and named record receipt to the manifest. The ABI flag records that this
    /// producer included its explicit Rust re-exports in the manifest-selected ABI index.
    pub fn prepare_install_record(
        &mut self,
        install: &LoafInstallRecord,
        indexed_rust_reexports: bool,
    ) -> Result<PreparedInstallRecord, LibraryManifestError> {
        self.prepare_install_record_with_sources(install, indexed_rust_reexports, None)
    }

    /// Prepare the install witness and named rows from the same checked authored file selection.
    pub fn prepare_install_record_with_sources(
        &mut self,
        install: &LoafInstallRecord,
        indexed_rust_reexports: bool,
        authored: Option<&AuthoredDeclarationSources>,
    ) -> Result<PreparedInstallRecord, LibraryManifestError> {
        let named = PreparedNamedRecords {
            api: api_records(self, &self.contract_metadata, authored)?,
            executable: self.executable_records()?,
        };
        let path_lookup_digest = named_records_digest(named.api.iter().chain(&named.executable));
        let indexed_namespaces = self
            .contract_metadata
            .api
            .as_ref()
            .is_some_and(|api| !api.public_namespaces.is_empty());
        let value = write_install_value(
            install,
            &path_lookup_digest,
            indexed_rust_reexports,
            (indexed_rust_reexports && indexed_namespaces).then_some(self.publication_format()),
        )?;
        let record = CompilerRecord {
            family: RecordFamily::InstallRecord,
            index: 0,
            name: self.name.clone(),
            value,
        };
        self.contract_metadata.install_record_digest = Some(sha256_hex(&record.value));
        Ok(PreparedInstallRecord { record, named })
    }

    /// Publish the same fact set and receipt as the compiler for an in-process fixture's generated Loaf.
    #[cfg(test)]
    pub(crate) fn write_test_loaf_facts(
        &self,
        path: &std::path::Path,
        encoded: &[u8],
        install: Option<PreparedInstallRecord>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let facts = self.prepare_loaf_facts(encoded, install)?;
        std::fs::write(path.with_extension(super::fact_set::FACT_SET_EXTENSION), facts.records)?;
        std::fs::write(path, facts.receipt)?;
        Ok(())
    }

    /// Prepare the Loaf's existing publication receipt and the exact records it attests in one projection.
    pub fn prepare_loaf_facts(
        &self,
        encoded: &[u8],
        install: Option<PreparedInstallRecord>,
    ) -> Result<PreparedLoafFacts, LibraryManifestError> {
        self.prepare_loaf_publication_facts(encoded, install, None, None, Vec::new())
    }

    /// Prepare a compiled Loaf's checked records and the exact executable range receipts in the same publication.
    pub fn prepare_loaf_publication_facts(
        &self,
        encoded: &[u8],
        install: Option<PreparedInstallRecord>,
        surface: Option<&[u8]>,
        reached: Option<
            &std::collections::BTreeMap<
                incan_semantics_core::CanonicalSymbolId,
                incan_semantics_core::executable_representation::ExecutableDeclarationFacts,
            >,
        >,
        native: Vec<CompilerRecord>,
    ) -> Result<PreparedLoafFacts, LibraryManifestError> {
        self.prepare_loaf_publication_facts_with_sources(encoded, install, surface, reached, native, None)
    }

    /// Prepare one checked publication with its verified authored module evidence.
    pub fn prepare_loaf_publication_facts_with_sources(
        &self,
        encoded: &[u8],
        install: Option<PreparedInstallRecord>,
        surface: Option<&[u8]>,
        reached: Option<
            &std::collections::BTreeMap<
                incan_semantics_core::CanonicalSymbolId,
                incan_semantics_core::executable_representation::ExecutableDeclarationFacts,
            >,
        >,
        mut native: Vec<CompilerRecord>,
        authored: Option<&AuthoredDeclarationSources>,
    ) -> Result<PreparedLoafFacts, LibraryManifestError> {
        let manifest_digest = sha256_hex(encoded);
        let (record, named) = install
            .map(|install| (Some(install.record), Some(install.named)))
            .unwrap_or_default();
        let transport = surface
            .map(|surface| super::executable_ranges::prepare_ranges(self, &manifest_digest, surface))
            .transpose()
            .map_err(|error| LibraryManifestError::Serialize(error.to_string()))?
            .unwrap_or_default();
        native.extend(transport);
        let set =
            self.compiler_records_with_named_install(&manifest_digest, record, named, native, reached, authored)?;
        seal_loaf_facts(set, manifest_digest)
    }

    /// Split this validated manifest into its installed compiler records; `manifest_digest` names the manifest file.
    pub fn compiler_records(&self, manifest_digest: &str) -> Result<CompilerRecordSet, LibraryManifestError> {
        self.compiler_records_with_install(manifest_digest, None)
    }

    /// Project the compiler records with the exact install bytes selected by the manifest's sidecar descriptor.
    pub fn compiler_records_with_install(
        &self,
        manifest_digest: &str,
        install: Option<CompilerRecord>,
    ) -> Result<CompilerRecordSet, LibraryManifestError> {
        self.compiler_records_with_named_install(manifest_digest, install, None, Vec::new(), None, None)
    }

    /// Reuse the producer's API and executable rows when this publication already projected them.
    fn compiler_records_with_named_install(
        &self,
        manifest_digest: &str,
        install: Option<CompilerRecord>,
        prepared: Option<PreparedNamedRecords>,
        transport: Vec<CompilerRecord>,
        reached: Option<
            &std::collections::BTreeMap<
                incan_semantics_core::CanonicalSymbolId,
                incan_semantics_core::executable_representation::ExecutableDeclarationFacts,
            >,
        >,
        authored: Option<&AuthoredDeclarationSources>,
    ) -> Result<CompilerRecordSet, LibraryManifestError> {
        let (contract_facts, documentation) = self.contract_metadata.split_documentation();
        let facts =
            super::declaration_facts::DeclarationFacts::new(self, contract_facts.api.as_ref(), reached, authored);
        let mut records = self.declaration_records(&facts)?;
        append_reachable_records(&mut records, &self.name, &facts)?;
        match (self.contract_metadata.install_record_digest.as_deref(), install) {
            (Some(expected), Some(record))
                if record.family == RecordFamily::InstallRecord
                    && record.index == 0
                    && record.name == self.name
                    && sha256_hex(&record.value) == expected =>
            {
                records.push(record);
            }
            (None, None) => {}
            _ => {
                return Err(LibraryManifestError::Invalid(
                    "install record disagrees with its manifest".into(),
                ));
            }
        }
        records.push(CompilerRecord {
            family: RecordFamily::ContractMetadata,
            index: 0,
            name: self.name.clone(),
            value: contract_projection::encode(&contract_facts, self.package_internal.as_ref())
                .map_err(LibraryManifestError::Serialize)?,
        });
        // A consumer reads one declaration's signature, layout or defaults by name, never the whole checked API.
        let (api, executable) = match prepared {
            Some(PreparedNamedRecords { api, executable }) => (api, executable),
            None => (
                api_records(self, &contract_facts, authored)?,
                self.executable_records()?,
            ),
        };
        records.extend(api);
        let mut documentation_content = BTreeMap::new();
        for item in documentation {
            let (record, hash) = prepared_documentation_record(item)?;
            let schema = library_documentation_schema_hash().map_err(LibraryManifestError::Serialize)?;
            documentation_content.insert(record.key(), (hex::encode(schema), hex::encode(hash)));
            records.push(record);
        }
        records.extend(executable);
        records.extend(transport);
        let metadata = self.metadata_value(manifest_digest);
        records.insert(
            0,
            CompilerRecord {
                family: RecordFamily::Metadata,
                index: 0,
                name: self.name.clone(),
                value: encode_library_metadata(metadata).map_err(LibraryManifestError::Serialize)?,
            },
        );
        let digests = digests_with_documentation(&records, documentation_content)?;
        Ok(CompilerRecordSet { records, digests })
    }

    /// Project the records executable resolution and native lowering need from a Loaf (RFC 179).
    fn executable_records(&self) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
        let mut records = Vec::new();
        if let Some(descriptor) = &self.contract_metadata.executable_representation {
            records.push(CompilerRecord {
                family: RecordFamily::ExecutableDescriptor,
                index: 0,
                name: self.name.clone(),
                value: library_executable_facts::encode_descriptor(descriptor)
                    .map_err(LibraryManifestError::Serialize)?,
            });
        }
        let identities = own_public_identities(self);
        records.push(CompilerRecord {
            family: RecordFamily::PublicIdentities,
            index: 0,
            name: self.name.clone(),
            value: library_runtime_facts::encode_public_identities(&identities)
                .map_err(LibraryManifestError::Serialize)?,
        });
        let bindings = runtime_bindings(self);
        records.push(CompilerRecord {
            family: RecordFamily::RuntimeBindings,
            index: 0,
            name: self.name.clone(),
            value: library_runtime_facts::encode_runtime_bindings(&bindings)
                .map_err(LibraryManifestError::Serialize)?,
        });
        if matches!(self.name.as_str(), "incan_native_runtime" | STDLIB_PRIMITIVES_LOAF) {
            for (index, binding) in bindings.iter().enumerate() {
                records.push(CompilerRecord {
                    family: RecordFamily::RuntimeBinding,
                    index,
                    name: binding.path.clone(),
                    value: library_runtime_facts::encode_runtime_binding(binding)
                        .map_err(LibraryManifestError::Serialize)?,
                });
            }
        }
        Ok(records)
    }

    /// One record per exported declaration, made-private type, vocabulary and soft-keyword activation.
    fn declaration_records(
        &self,
        facts: &super::declaration_facts::DeclarationFacts<'_>,
    ) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
        let facts = Some(facts);
        let mut records = Vec::new();
        self.append_export_records(&mut records, facts)?;
        self.append_value_declarations(&mut records, facts)?;
        if let Some(vocab) = &self.vocab {
            records.push(CompilerRecord {
                family: RecordFamily::Vocabulary,
                index: 0,
                name: vocab.package_name.clone(),
                value: vocab.encode_fact_value()?,
            });
        }
        for (index, item) in self.soft_keywords.activations.iter().enumerate() {
            records.push(CompilerRecord {
                family: RecordFamily::SoftKeyword,
                index,
                name: item.keyword.clone(),
                value: library_name_facts::encode_soft_keyword(&item.namespace, &item.keyword)
                    .map_err(LibraryManifestError::Serialize)?,
            });
        }
        Ok(records)
    }

    /// Append the root aliases, callable signatures, and type declarations in projection order.
    fn append_export_records(
        &self,
        records: &mut Vec<CompilerRecord>,
        facts: Option<&super::declaration_facts::DeclarationFacts<'_>>,
    ) -> Result<(), LibraryManifestError> {
        let exports = &self.exports;
        let library = &self.name;
        named(records, library, facts, RecordFamily::Alias, &exports.aliases, |item| {
            &item.name
        })?;
        named(
            records,
            library,
            facts,
            RecordFamily::Partial,
            &exports.partials,
            |item| &item.name,
        )?;
        named(records, library, facts, RecordFamily::Model, &exports.models, |item| {
            &item.name
        })?;
        named(records, library, facts, RecordFamily::Class, &exports.classes, |item| {
            &item.name
        })?;
        named(
            records,
            library,
            facts,
            RecordFamily::Function,
            &exports.functions,
            |item| &item.name,
        )?;
        named(records, library, facts, RecordFamily::Trait, &exports.traits, |item| {
            &item.name
        })?;
        named(records, library, facts, RecordFamily::Enum, &exports.enums, |item| {
            &item.name
        })?;
        enum_variant_records(records, &exports.enums)?;
        named(
            records,
            library,
            facts,
            RecordFamily::TypeAlias,
            &exports.type_aliases,
            |item| &item.name,
        )?;
        named(
            records,
            library,
            facts,
            RecordFamily::Newtype,
            &exports.newtypes,
            |item| &item.name,
        )
    }

    /// Append value declarations and private types used by the library's checked surface.
    fn append_value_declarations(
        &self,
        records: &mut Vec<CompilerRecord>,
        facts: Option<&super::declaration_facts::DeclarationFacts<'_>>,
    ) -> Result<(), LibraryManifestError> {
        let library = &self.name;
        named(
            records,
            library,
            facts,
            RecordFamily::Const,
            &self.exports.consts,
            |item| &item.name,
        )?;
        named(
            records,
            library,
            facts,
            RecordFamily::Static,
            &self.exports.statics,
            |item| &item.name,
        )?;
        named(
            records,
            library,
            facts,
            RecordFamily::MadePrivateType,
            &self.made_private_types,
            |item| &item.name,
        )
    }

    /// Project the library's indexable inventory without embedding declaration values.
    fn metadata_value(&self, manifest_digest: &str) -> LibraryMetadata {
        let rust_paths = self
            .rust_abi
            .as_ref()
            .map(|abi| abi.binding_paths.clone())
            .unwrap_or_default();
        let rust_abi_cache_digest = self.rust_abi.as_ref().and_then(|abi| abi.cache_digest.clone());
        LibraryMetadata {
            name: self.name.clone(),
            native_crate: incan_loaf_names::linked_crate_name(&self.name),
            version: self.version.clone(),
            incan_version: self.incan_version.clone(),
            manifest_format: self.publication_format(),
            manifest_digest: manifest_digest.to_owned(),
            vocabulary: self.vocab.is_some(),
            provider_operations: !self.contract_metadata.provider.operation_descriptors.is_empty(),
            native_unions: !self.contract_metadata.native_unions.is_empty(),
            rust_paths,
            rust_abi_cache_declared: rust_abi_cache_digest.is_some(),
            rust_abi_cache_digest,
        }
    }
}

/// Bind the publisher's record-content hashes and exact archive ranges in one receipt.
fn seal_loaf_facts(set: CompilerRecordSet, manifest_digest: String) -> Result<PreparedLoafFacts, LibraryManifestError> {
    let (records, directory) = super::fact_set::encode(set.records)?;
    let receipt = FactSetReceipt {
        manifest_digest,
        semantic_facts: set.digests.semantic_facts,
        codegen_facts: set.digests.codegen_facts,
        record_content: set.digests.record_content,
        record_directory: directory,
        record_set_payload: sha256_hex(&records),
        signature_atlas: String::new(),
    }
    .encode()
    .map_err(LibraryManifestError::Serialize)?;
    Ok(PreparedLoafFacts { receipt, records })
}

/// Add one record per value of a repeatable family, in declaration order.
fn named<T: Serialize + crate::typechecker::CheckedCellProjection>(
    records: &mut Vec<CompilerRecord>,
    library: &str,
    facts: Option<&super::declaration_facts::DeclarationFacts<'_>>,
    family: RecordFamily,
    values: &[T],
    name: impl Fn(&T) -> &str,
) -> Result<(), LibraryManifestError> {
    let kind = LibraryDeclarationKind::from_name(family.as_str()).ok_or_else(|| {
        LibraryManifestError::Serialize(format!("{} has no declared root signature model", family.as_str()))
    })?;
    for (index, value) in values.iter().enumerate() {
        let name = name(value);
        let value = wrap_declaration(library, kind, name, value, facts)?;
        records.push(CompilerRecord {
            family,
            index,
            name: name.to_owned(),
            value,
        });
    }
    Ok(())
}

/// Store one Incan declaration in the shared language-neutral declaration model. Its checked projection still
/// supplies the same Incan source contracts to manifest readers.
fn wrap_declaration<T: Serialize + crate::typechecker::CheckedCellProjection>(
    library: &str,
    kind: LibraryDeclarationKind,
    name: &str,
    signature: &T,
    facts: Option<&super::declaration_facts::DeclarationFacts<'_>>,
) -> Result<Vec<u8>, LibraryManifestError> {
    let source = facts.and_then(|facts| {
        facts
            .root(kind, name)
            .and_then(|identity| facts.identity_source(identity))
    });
    let (canonical, members) = super::root_signature::split(kind, signature, source.is_some()).map_err(|error| {
        LibraryManifestError::Serialize(format!("{} root signature `{name}`: {error}", kind.name()))
    })?;
    let mut key = LibraryDeclarationKey {
        kind,
        identity: String::new(),
    };
    let selected = facts.and_then(|facts| {
        let identity = facts.root(kind, name)?;
        Some((facts, identity, facts.key(identity)?))
    });
    let native_alias = (kind == LibraryDeclarationKind::Alias)
        .then(|| facts.and_then(|facts| facts.rust_alias(name)))
        .flatten();
    let (references, body_digest) = if let Some(target) = native_alias {
        key.identity = format!("{library}::{name}");
        (vec![target.clone()], None)
    } else if let Some((facts, identity, selected)) = selected {
        if selected.kind == kind {
            key = selected;
            facts.selected(identity)
        } else {
            (vec![selected], None)
        }
    } else {
        (Vec::new(), None)
    };
    if key.identity.is_empty() {
        let (previous, _) =
            super::signature_positions::identity_seed(signature, source).map_err(LibraryManifestError::Serialize)?;
        key.identity = format!("{library}::{name}|{}", sha256_hex(&previous));
    }
    let signature_positions = super::signature_positions::encode_positions(members, &key.identity, source)
        .map_err(LibraryManifestError::Serialize)?;
    encode_library_declaration(
        &key,
        LibraryDeclarationRow {
            language: "incan".to_owned(),
            library: library.to_owned(),
            exported: kind != LibraryDeclarationKind::MadePrivateType,
            signature: canonical,
            signature_positions,
            storage: None,
            references,
            body_digest,
        },
    )
    .map_err(LibraryManifestError::Serialize)
}

/// Publish namespaced definitions and reached private declarations under their own checked identities.
/// Observable executable bodies keep their digest and separately addressed range.
fn append_reachable_records(
    records: &mut Vec<CompilerRecord>,
    library: &str,
    facts: &super::declaration_facts::DeclarationFacts<'_>,
) -> Result<(), LibraryManifestError> {
    for (key, identity, exported) in facts.reached() {
        let (references, body_digest) = facts.selected(identity);
        let declaration = facts.api_declaration(identity);
        let source = if let (Some(_), incan_semantics_core::SymbolOrigin::Package { module_path, .. }) =
            (declaration, &identity.origin)
        {
            facts.api_source(module_path)?
        } else {
            None
        };
        records.push(authored_record(
            library,
            key,
            declaration,
            source,
            exported,
            references,
            body_digest,
        )?);
    }
    Ok(())
}

/// Write one checked declaration under its owning key, with only the body facts consumers can observe.
fn authored_record(
    library: &str,
    key: LibraryDeclarationKey,
    declaration: Option<&crate::api_metadata::ApiDeclaration>,
    source: Option<&AuthoredSource>,
    exported: bool,
    references: Vec<LibraryDeclarationKey>,
    body_digest: Option<Vec<u8>>,
) -> Result<CompilerRecord, LibraryManifestError> {
    let family = RecordFamily::ALL
        .into_iter()
        .find(|family| family.as_str() == key.kind.name())
        .ok_or_else(|| LibraryManifestError::Invalid("unregistered authored declaration kind".into()))?;
    let (signature, members) = match declaration {
        Some(declaration) => super::checked_signature::split(declaration, source.is_some()).map_err(|error| {
            LibraryManifestError::Serialize(format!("checked signature `{}`: {error}", key.identity))
        })?,
        None => (Vec::new(), Vec::new()),
    };
    let signature_positions = super::signature_positions::encode_positions(members, &key.identity, source)
        .map_err(LibraryManifestError::Serialize)?;
    let value = encode_library_declaration(
        &key,
        LibraryDeclarationRow {
            language: "incan".to_owned(),
            library: library.to_owned(),
            exported,
            signature,
            signature_positions,
            storage: None,
            references,
            body_digest,
        },
    )
    .map_err(LibraryManifestError::Serialize)?;
    Ok(CompilerRecord {
        family,
        index: REACHABLE_DECLARATION_ORDINAL,
        name: key.identity,
        value,
    })
}

/// One record per name an exported enum publishes at the package root beside its own: each variant and each variant
/// alias, named by it, so the records' names alone tell a consumer whether the root exports a name.
fn enum_variant_records(
    records: &mut Vec<CompilerRecord>,
    enums: &[super::EnumExport],
) -> Result<(), LibraryManifestError> {
    let mut index = 0;
    for exported in enums {
        let variants = exported.variants.iter().map(|variant| (&variant.name, &variant.name));
        let aliases = exported
            .variant_aliases
            .iter()
            .map(|alias| (&alias.name, &alias.target));
        for (name, variant) in variants.chain(aliases) {
            records.push(CompilerRecord {
                family: RecordFamily::EnumVariant,
                index,
                name: name.clone(),
                value: library_name_facts::encode_enum_variant(&exported.name, variant)
                    .map_err(LibraryManifestError::Serialize)?,
            });
            index += 1;
        }
    }
    Ok(())
}

/// Project named declaration, namespace and type-scope values in the order their producer declares them.
fn api_records(
    manifest: &LibraryManifest,
    contract: &super::LibraryContractMetadata,
    authored: Option<&AuthoredDeclarationSources>,
) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    let Some(api) = &contract.api else {
        return Ok(Vec::new());
    };
    let mut records = source_records(manifest, api, authored)?;
    records.extend(namespace_records(api, &contract.identity_graph, &manifest.name)?);
    records.extend(type_scope_records(api, &contract.identity_graph, &manifest.name)?);
    Ok(records)
}

/// Publish the source address directory and the declarations that the public identity graph has no key for.
fn source_records(
    manifest: &LibraryManifest,
    api: &crate::api_metadata::CheckedApiMetadataPackage,
    authored: Option<&AuthoredDeclarationSources>,
) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    let facts = super::declaration_facts::DeclarationFacts::new(manifest, Some(api), None, authored);
    let (sources, additional) = facts.sources();
    let mut records = Vec::with_capacity(sources.len() + additional.len());
    for (index, (name, selection)) in sources.into_iter().enumerate() {
        records.push(CompilerRecord {
            family: RecordFamily::DeclarationSource,
            index,
            name,
            value: library_name_facts::encode_declaration_source(&selection)
                .map_err(LibraryManifestError::Serialize)?,
        });
    }
    for (key, module, declaration) in additional {
        records.push(authored_record(
            &manifest.name,
            key,
            Some(declaration),
            facts.api_source(module)?,
            false,
            Vec::new(),
            None,
        )?);
    }
    Ok(records)
}

/// One record per module of the documentation-free `api`, named by its path: its type scope, so a consumer reads how
/// one module spells the Loaf's types from that record.
fn type_scope_records(
    api: &crate::api_metadata::CheckedApiMetadataPackage,
    graph: &super::LibraryIdentityGraph,
    package: &str,
) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    use internal_models_native::library_type_scope::{self, TypeSpelling};

    module_type_scopes(api, graph, package)
        .into_iter()
        .enumerate()
        .map(|(index, scope)| {
            let name = scope.module.join("::");
            let spellings = scope.names.into_iter().map(|(spelling, resolved)| {
                let identity = resolved
                    .identity
                    .map(|identity| identity.hydrate().ok_or("published type scope identity cannot hydrate"))
                    .transpose()
                    .map_err(str::to_owned)?;
                Ok(TypeSpelling {
                    spelling,
                    module: resolved.module,
                    name: resolved.name,
                    scoped: resolved.scoped,
                    identity,
                })
            });
            Ok(CompilerRecord {
                family: RecordFamily::TypeScope,
                index,
                name,
                value: library_type_scope::encode(scope.module, scope.standard, spellings)
                    .map_err(LibraryManifestError::Serialize)?,
            })
        })
        .collect()
}

/// Build one independently addressed documentation record from the checked API's documentable slot.
pub(crate) fn documentation_record(
    item: crate::api_metadata::ApiDocumentation,
) -> Result<CompilerRecord, LibraryManifestError> {
    prepared_documentation_record(item).map(|(record, _)| record)
}

/// Keep the content digest beside the row built from the checked documentation value, before publishing its bytes.
fn prepared_documentation_record(
    item: crate::api_metadata::ApiDocumentation,
) -> Result<(CompilerRecord, Vec<u8>), LibraryManifestError> {
    let sections = item.docstring_sections.map(Into::into);
    let (value, hash) = encode_library_documentation_with_hash(LibraryDocumentation {
        anchor: item.anchor.clone(),
        position: item.position,
        text: item.docstring,
        sections,
    })
    .map_err(LibraryManifestError::Serialize)?;
    Ok((
        CompilerRecord {
            family: RecordFamily::Documentation,
            index: item.position,
            name: item.anchor,
            value,
        },
        hash,
    ))
}

/// Encode one file's position record under its ordinal in the Loaf's sorted file paths.
pub fn source_position_record(
    index: usize,
    file: &str,
    positions: &incan_semantics_core::native_positions::NativePositionMap,
) -> Result<CompilerRecord, LibraryManifestError> {
    Ok(CompilerRecord {
        family: RecordFamily::SourcePosition,
        index,
        name: file.to_owned(),
        value: source_position_records::encode(file, positions).map_err(LibraryManifestError::Serialize)?,
    })
}

/// Build one entry from its logical model and full value, retaining byte hashes for predecessor record models.
fn content_member(key: String, family: RecordFamily, value: &[u8]) -> Result<[String; 3], LibraryManifestError> {
    if let Some(kind) = LibraryDeclarationKind::from_name(family.as_str()) {
        let (schema, hash) = library_declaration_hash(kind, &key, value, false).map_err(LibraryManifestError::Parse)?;
        return Ok([key, hex::encode(schema), hex::encode(hash)]);
    }
    if family == RecordFamily::Metadata {
        let (schema, hash) = library_metadata_hash(value, &key, false).map_err(LibraryManifestError::Parse)?;
        return Ok([key, hex::encode(schema), hex::encode(hash)]);
    }
    if family == RecordFamily::Documentation {
        let (schema, hash) = library_documentation_hash(value, &key).map_err(LibraryManifestError::Parse)?;
        return Ok([key, hex::encode(schema), hex::encode(hash)]);
    }
    if family == RecordFamily::SourcePosition {
        let (schema, _) = source_position_records::source_position_schema().map_err(LibraryManifestError::Parse)?;
        if value.starts_with(schema) {
            return Ok([key, hex::encode(schema), sha256_hex(value)]);
        }
    }
    if family == RecordFamily::ContractMetadata {
        let (_, ordinal, name) =
            internal_models_native::library_fact_archive::split_address(&key).map_err(LibraryManifestError::Parse)?;
        let schema = if ordinal != REACHABLE_DECLARATION_ORDINAL as u64 {
            None
        } else if &name == internal_models_native::library_native_names::name() {
            Some(
                internal_models_native::library_native_names::schema()
                    .map_err(LibraryManifestError::Parse)?
                    .0,
            )
        } else if &name == internal_models_native::library_native_paths::name() {
            Some(
                internal_models_native::library_native_paths::schema()
                    .map_err(LibraryManifestError::Parse)?
                    .0,
            )
        } else {
            None
        };
        if let Some(schema) = schema {
            if !value.starts_with(schema) {
                return Err(LibraryManifestError::Parse(
                    "native lookup index has another model".into(),
                ));
            }
            return Ok([key, hex::encode(schema), sha256_hex(value)]);
        }
    }
    if let Some((schema, _)) = surface_schema(family).map_err(LibraryManifestError::Parse)?
        && value.starts_with(schema)
    {
        return Ok([key, hex::encode(schema), sha256_hex(value)]);
    }
    Ok([key, family.model_description_hash(), sha256_hex(value)])
}

/// Split a declaration into the consumer's checking projection and its optional consumer-compiled body digest. A
/// generic owner is checked against its own binders and closed later by lowering, so body changes must affect native
/// reuse without changing checking facts. The removed digest is returned from the same decode, while the original
/// record-content digest still binds it.
fn checked_declaration<'v>(
    kind: LibraryDeclarationKind,
    key: &str,
    value: &'v [u8],
) -> Result<(Cow<'v, [u8]>, Option<(String, Vec<u8>)>), LibraryManifestError> {
    let (identity, mut row) = decode_library_declaration_kind(kind, key, value).map_err(LibraryManifestError::Parse)?;
    let body = row.body_digest.take();
    if body.is_none() {
        return Ok((Cow::Borrowed(value), None));
    }
    let declaration = LibraryDeclarationKey { kind, identity };
    let checked = encode_library_declaration(&declaration, row).map_err(LibraryManifestError::Parse)?;
    Ok((Cow::Owned(checked), body.map(|digest| (declaration.identity, digest))))
}

/// Compute content, checking and consumer-code digests in one record pass. Checking reads generic signatures and bounds
/// without their bodies. A native consumer must separately select the body digests it instantiates before reusing an
/// executable; this aggregate records the producer's complete projection. Record content authenticates implementation
/// ranges for lowering.
#[cfg(test)]
fn digests(records: &[CompilerRecord]) -> Result<FactDigests, LibraryManifestError> {
    digests_with_documentation(records, BTreeMap::new())
}

/// Reuse producer-computed documentation content hashes; independent verification still reads the stored rows.
fn digests_with_documentation(
    records: &[CompilerRecord],
    mut documentation: BTreeMap<String, (String, String)>,
) -> Result<FactDigests, LibraryManifestError> {
    let mut content = Vec::with_capacity(records.len());
    let mut semantic = Vec::new();
    let mut codegen = Vec::new();
    for record in records {
        let key = record.key();
        if record.family == RecordFamily::Documentation
            && let Some((schema, hash)) = documentation.remove(&key)
        {
            content.push([key, schema, hash]);
        } else {
            content.push(content_member(key, record.family, &record.value)?);
        }
        if matches!(
            record.family,
            RecordFamily::Documentation
                | RecordFamily::SourcePosition
                | RecordFamily::ExecutableRangeSet
                | RecordFamily::ExecutableRange
        ) {
            continue;
        }
        if record.family == RecordFamily::Metadata {
            let key = record.key();
            let (schema, hash) =
                library_metadata_hash(&record.value, &key, true).map_err(LibraryManifestError::Parse)?;
            semantic.push([key, hex::encode(schema), hex::encode(hash)]);
            continue;
        }
        if let Some(kind) = LibraryDeclarationKind::from_name(record.family.as_str()) {
            let key = record.key();
            let (checked, body) = checked_declaration(kind, &key, &record.value)?;
            if let Some((identity, body)) = body {
                codegen.push([format!("{}/{}", kind.name(), identity), hex::encode(body)]);
            }
            let (schema, hash) = library_declaration_hash_with_projection(
                kind,
                &key,
                &checked,
                true,
                Some(super::root_signature::canonical_record),
            )
            .map_err(LibraryManifestError::Parse)?;
            semantic.push([key, hex::encode(schema), hex::encode(hash)]);
            continue;
        }
        semantic.push(semantic_entry(record, &canonical_digest(record.family, &record.value)?));
    }
    content.sort();
    semantic.sort();
    codegen.sort();
    codegen.dedup();
    Ok(FactDigests {
        record_content: facts_digest(b"incan.library.record-content/1", &content)?,
        semantic_facts: facts_digest(b"incan.library.semantic-facts/1", &semantic)?,
        codegen_facts: facts_digest(b"incan.library.codegen-facts/1", &codegen)?,
    })
}

/// A record's canonical hash, excluding source positions and publication fields. Generic projection bytes stay inside
/// their hash boundary and cannot become publication input.
///
/// Spans locate a declaration in its producer's source, and a declaration's canonical identity carries its span; a
/// docstring that changes length moves every later one. What a declaration is stays in its identity's namespace,
/// origin and name, the parts `StableDeclarationId` keeps, and in the rest of its record.
///
/// The executable descriptor names the governed bodies by the digest of their `.incnbody` bytes, and their Body IR
/// carries spans and node identities derived from spans, so a longer docstring changes that digest while every body
/// stays what it was. The descriptor's representation version stays a compile fact; what the bodies execute is
/// identified by the content of the native library compiled from the same checked bodies, which a consumer's unit
/// identity folds beside these facts.
fn canonical_digest(family: RecordFamily, value: &[u8]) -> Result<String, LibraryManifestError> {
    if internal_models_native::library_native_item::matches(value).map_err(LibraryManifestError::Parse)? {
        return Ok(sha256_hex(value));
    }
    let projection = match family {
        RecordFamily::InstallRecord => project_typed_install_value(value),
        RecordFamily::ContractMetadata => contract_projection::decode(value).and_then(|contract| {
            contract
                .as_ref()
                .map(internal_models_native::library_fact_values::project)
                .transpose()
        }),
        _ => Ok(None),
    };
    let mut decoded = match projection.map_err(LibraryManifestError::Parse)? {
        Some(typed) => typed,
        None => read_value(value).map_err(LibraryManifestError::Parse)?,
    };
    // Keep semantic digests in their predecessor format while publishing typed name fields.
    let mut changed = !value.starts_with(b"CRMB\x01");
    changed |= strip_noncanonical_fields(family, &mut decoded);
    if !changed {
        return Ok(sha256_hex(value));
    }
    internal_models_native::library_fact_values::canonical_digest(decoded)
        .map(hex::encode)
        .map_err(|error| {
            LibraryManifestError::Serialize(format!("canonical library {} record: {error}", family.as_str()))
        })
}

/// Remove the source positions and publication fields that one family's canonical hash leaves out, and report whether
/// there were any.
fn strip_noncanonical_fields(family: RecordFamily, decoded: &mut Metadata) -> bool {
    let mut changed = super::signature_positions::strip(decoded);
    let descriptor = match family {
        RecordFamily::ExecutableDescriptor => Some(&mut *decoded),
        RecordFamily::ContractMetadata => {
            // The install record already contributes its normalized value. Its byte address can include positions.
            changed |= remove_fields(decoded, &["install_record_digest"]);
            // Rust documentation presents the written defaults under their authored declaration anchors.
            // The checked default expressions already contribute to the callable's semantic record.
            changed |= remove_fields(decoded, &["caller_default_docs"]);
            // An authored alias spelling is displayed, not checked: the checked types beside it are the facts.
            changed |= super::signature_positions::strip_presentation_spellings(decoded);
            // These are two views of the publishing package. Dependency versions elsewhere still identify the
            // selected dependencies that the checker observed.
            for name in ["api", "registry"] {
                if let Some(package) = named_field(decoded, name).and_then(|value| named_field(value, "package")) {
                    changed |= remove_fields(package, &["version"]);
                }
            }
            named_field(decoded, "executable_representation")
        }
        _ => None,
    };
    if let Some(descriptor) = descriptor {
        changed |= remove_fields(descriptor, &[BODIES_DIGEST_FIELD, "receiver_section"]);
    }
    if family == RecordFamily::InstallRecord {
        // The exact lookup-byte receipt includes source positions. Its semantic rows each carry their own hash.
        changed |= remove_fields(decoded, &["path_lookup_digest", "indexed_rust_reexports"]);
    }
    changed
}

/// Select a named metadata child without copying its contents.
fn named_field<'a>(value: &'a mut Metadata, name: &str) -> Option<&'a mut Metadata> {
    let Metadata::Map(fields) = value else { return None };
    fields
        .iter_mut()
        .find(|field| field.key == name)
        .map(|field| &mut field.value)
}

/// Erase nonsemantic publication fields from one typed metadata map.
fn remove_fields(value: &mut Metadata, names: &[&str]) -> bool {
    let Metadata::Map(fields) = value else { return false };
    let original = fields.len();
    fields.retain(|field| !names.contains(&field.key.as_str()));
    fields.len() != original
}

/// One predecessor projection's semantic facts entry: key, model description hash and canonical hash.
fn semantic_entry(record: &CompilerRecord, canonical: &str) -> [String; 3] {
    [
        record.key(),
        record.family.model_description_hash(),
        canonical.to_owned(),
    ]
}

/// Bind the sorted keys and their model and value hashes under an independent domain for each projection.
fn facts_digest<const N: usize>(domain: &[u8], entries: &[[String; N]]) -> Result<String, LibraryManifestError> {
    let mut digest = Sha256::new();
    digest.update(domain);
    digest.update([0]);
    for fields in entries {
        for field in fields {
            let length =
                u64::try_from(field.len()).map_err(|error| LibraryManifestError::Serialize(error.to_string()))?;
            digest.update(length.to_be_bytes());
            digest.update(field.as_bytes());
        }
    }
    Ok(hex::encode(digest.finalize()))
}

/// The lowercase hexadecimal SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests;
