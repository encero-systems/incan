//! The installed compiler records of one Loaf and their two digests (RFC 179).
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
//! The digest fields themselves are left out of the metadata value both digests cover.

use std::borrow::Cow;

use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, encode_library_declaration,
    library_declaration_hash,
};
use internal_models_native::library_documentation::{
    LibraryDocumentation, encode_library_documentation, library_documentation_hash,
};
use internal_models_native::library_fact_values::{Metadata, encode_value, project, read_value};
use internal_models_native::library_metadata::{LibraryMetadata, encode_library_metadata, library_metadata_hash};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::declaration_records::{DeclarationFacet, declaration_facts};
use super::executable_surface::{own_public_identities, runtime_bindings};
use super::install_record::{LOAF_FACTS_SCHEMA, LoafInstallRecord, PublishedInstallRecord, encode_path_lookup};
use super::type_scope::module_type_scopes;
use super::{LibraryManifest, LibraryManifestError};

/// The record identity and value schema every installed compiler record follows.
pub const COMPILER_RECORD_PROFILE: &str = "incan.compiler-records/2";

/// The fields that hold source positions: an anchor's span and a canonical identity's declaration span.
const POSITION_FIELDS: [&str; 2] = ["span", "declaration_span"];

/// The executable descriptor's field naming the governed bodies by the digest of their bytes, which carry positions.
const BODIES_DIGEST_FIELD: &str = "content_digest";

/// The closed record families of one Loaf's installed compiler records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordFamily {
    Metadata,
    Alias,
    Partial,
    Model,
    Class,
    Function,
    Trait,
    Enum,
    TypeAlias,
    Newtype,
    Const,
    Static,
    MadePrivateType,
    Vocabulary,
    SoftKeyword,
    ContractMetadata,
    Documentation,
    /// The executable descriptor executable resolution checks a reached Loaf against.
    ExecutableDescriptor,
    /// Physical authority over a library's executable declaration ranges.
    ExecutableRangeSet,
    /// Exact byte extent and authorization of one executable declaration.
    ExecutableRange,
    /// The public executable identities a Loaf declares itself.
    PublicIdentities,
    /// The runtime callables native lowering binds by their public path.
    RuntimeBindings,
    /// One authenticated public runtime facade, addressed by the path selected by lowering.
    RuntimeBinding,
    /// One declaration's signature: what a caller checks a use against.
    DeclarationSignature,
    /// One nominal declaration's fields or variants.
    Layout,
    /// Which parameters and fields of one declaration have a default, and the defaults.
    Default,
    /// One public namespace of the checked API: its members, child modules and the identities of its public paths, and
    /// what its parent namespace publishes under its name.
    PublicNamespace,
    /// One name an exported enum publishes at the package root beside its own: a variant or a variant alias.
    EnumVariant,
    /// One module's type scope: the type or trait declaration each spelling among its declarations names.
    TypeScope,
    /// The checked interface installed before a consumer asks for any individual layout.
    InstallRecord,
    RustAbi,
}

impl RecordFamily {
    /// Families selected by a published compiler record directory.
    pub const ALL: [Self; 31] = [
        Self::Metadata,
        Self::Alias,
        Self::Partial,
        Self::Model,
        Self::Class,
        Self::Function,
        Self::Trait,
        Self::Enum,
        Self::TypeAlias,
        Self::Newtype,
        Self::Const,
        Self::Static,
        Self::MadePrivateType,
        Self::Vocabulary,
        Self::SoftKeyword,
        Self::ContractMetadata,
        Self::Documentation,
        Self::ExecutableDescriptor,
        Self::ExecutableRangeSet,
        Self::ExecutableRange,
        Self::PublicIdentities,
        Self::RuntimeBindings,
        Self::RuntimeBinding,
        Self::DeclarationSignature,
        Self::Layout,
        Self::Default,
        Self::PublicNamespace,
        Self::EnumVariant,
        Self::TypeScope,
        Self::InstallRecord,
        Self::RustAbi,
    ];

    /// The family's spelling in record keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Metadata => "metadata",
            Self::Alias => "alias",
            Self::Partial => "partial",
            Self::Model => "model",
            Self::Class => "class",
            Self::Function => "function",
            Self::Trait => "trait",
            Self::Enum => "enum",
            Self::TypeAlias => "type-alias",
            Self::Newtype => "newtype",
            Self::Const => "const",
            Self::Static => "static",
            Self::MadePrivateType => "made-private-type",
            Self::Vocabulary => "vocabulary",
            Self::SoftKeyword => "soft-keyword",
            Self::ContractMetadata => "contract-metadata",
            Self::Documentation => "documentation",
            Self::ExecutableDescriptor => "executable-descriptor",
            Self::ExecutableRangeSet => super::executable_ranges::HEAD,
            Self::ExecutableRange => super::executable_ranges::RANGE,
            Self::PublicIdentities => "public-identities",
            Self::RuntimeBindings => "runtime-bindings",
            Self::RuntimeBinding => "runtime-binding",
            Self::DeclarationSignature => "declaration-signature",
            Self::Layout => "layout",
            Self::Default => "default",
            Self::PublicNamespace => "public-namespace",
            Self::EnumVariant => "enum-variant",
            Self::TypeScope => "type-scope",
            Self::InstallRecord => "install-record",
            Self::RustAbi => "rust-abi",
        }
    }

    /// The family holding one declaration fact.
    pub fn of_declaration(facet: DeclarationFacet) -> Self {
        match facet {
            DeclarationFacet::Signature => Self::DeclarationSignature,
            DeclarationFacet::Layout => Self::Layout,
            DeclarationFacet::Defaults => Self::Default,
        }
    }

    /// The hash of the family's value model: its schema within the record profile.
    fn model_description_hash(self) -> String {
        sha256_hex(format!("{COMPILER_RECORD_PROFILE}/{}/crumb-value/1", self.as_str()).as_bytes())
    }
}

/// Read the checked registry projection alone from a compiled library's contract record.
pub fn read_registry_metadata(
    path: &std::path::Path,
) -> Result<Option<crate::registry_metadata::CheckedRegistryMetadataPackage>, LibraryManifestError> {
    let (mut set, marker) = super::fact_set::PublishedFactSet::from_marker(path)?;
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

/// One installed compiler record of a Loaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerRecord {
    pub family: RecordFamily,
    /// The record's position among its family's records.
    pub index: usize,
    /// The declaration or Loaf name the record is addressed by.
    pub name: String,
    /// The record's encoded value.
    pub value: Vec<u8>,
}

impl CompilerRecord {
    /// The record's key below its Loaf: family, ordinal and the digest of its name.
    pub fn key(&self) -> String {
        record_address(self.family, self.index, &self.name)
    }
}

/// Construct the archive address for a selected family and declared name.
pub(super) fn record_address(family: RecordFamily, index: usize, name: &str) -> String {
    format!("{}/{index:08}/{}", family.as_str(), sha256_hex(name.as_bytes()))
}

/// The two digests of one Loaf's compiler records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactDigests {
    /// Every record's key, model description hash and object hash.
    pub record_content: String,
    /// Every record's key, kind, model description hash and canonical hash, without documentation and publication
    /// fields.
    pub semantic_facts: String,
}

/// One Loaf's installed compiler records, the metadata record first, and their digests.
#[derive(Clone, Debug)]
pub struct CompilerRecordSet {
    pub records: Vec<CompilerRecord>,
    pub digests: FactDigests,
}

/// Auxiliary named views use ordinary ordinals. Higher ordinals address closure-only declarations in the same
/// record families, without making them direct package-root imports.
pub(crate) const REACHABLE_DECLARATION_ORDINAL: usize = 1 << 31;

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
    lookup: String,
}

struct PreparedNamedRecords {
    api: Vec<CompilerRecord>,
    executable: Vec<CompilerRecord>,
}

impl LibraryManifest {
    /// Publish a checked interface for tooling without claiming native code was emitted.
    pub fn write_checked_interface(&self, path: &std::path::Path) -> Result<(), LibraryManifestError> {
        let marker = self.encode_publication_marker()?;
        let facts = self.prepare_loaf_facts(&marker, None)?;
        Self::write_prepared_interface(path, &marker, &facts)
    }

    /// Publish an extracted Rust library using the same metadata, declaration and admission models as an Incan Loaf.
    pub(super) fn write_native_interface(
        &self,
        path: &std::path::Path,
        declarations: Vec<CompilerRecord>,
    ) -> Result<(), LibraryManifestError> {
        let marker = self.encode_publication_marker()?;
        let digest = sha256_hex(marker.as_bytes());
        let records = self.compiler_records_with_named_install(&digest, None, None, declarations, None)?;
        let facts = seal_loaf_facts(records, digest, None, None)?;
        Self::write_prepared_interface(path, &marker, &facts)
    }

    /// Publish the selected records and their byte proof before the marker an opener reads.
    fn write_prepared_interface(
        path: &std::path::Path,
        marker: &str,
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
        write(path, marker.as_bytes())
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
    pub fn source_metadata_json(&self) -> Result<Vec<u8>, LibraryManifestError> {
        let mut data = Map::new();
        data.insert(
            "contract_metadata".into(),
            serde_json::to_value(&self.contract_metadata)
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
        #[derive(Serialize)]
        struct InstallValue<'a> {
            #[serde(flatten)]
            install: &'a LoafInstallRecord,
            path_lookup_digest: String,
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            indexed_rust_reexports: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            rust_reexport_manifest_format: Option<u32>,
        }

        let named = PreparedNamedRecords {
            api: api_records(&self.contract_metadata, &self.name)?,
            executable: self.executable_records()?,
        };
        let executable = named
            .executable
            .iter()
            .filter(|row| row.family != RecordFamily::RuntimeBinding);
        let lookup = encode_path_lookup(named.api.iter().chain(executable))?;
        let indexed_namespaces = self
            .contract_metadata
            .api
            .as_ref()
            .is_some_and(|api| !api.public_namespaces.is_empty());
        let value = InstallValue {
            install,
            path_lookup_digest: sha256_hex(lookup.as_bytes()),
            indexed_rust_reexports,
            rust_reexport_manifest_format: (indexed_rust_reexports && indexed_namespaces)
                .then_some(self.publication_format()),
        };
        let record = record(RecordFamily::InstallRecord, 0, &self.name, &value)?;
        self.contract_metadata.install_record_digest = Some(sha256_hex(&record.value));
        Ok(PreparedInstallRecord { record, named, lookup })
    }

    /// Publish the same fact set and receipt as the compiler for an in-process fixture's generated Loaf.
    #[cfg(test)]
    pub(crate) fn write_test_loaf_facts(
        &self,
        path: &std::path::Path,
        encoded: &str,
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
        encoded: &str,
        install: Option<PreparedInstallRecord>,
    ) -> Result<PreparedLoafFacts, LibraryManifestError> {
        self.prepare_loaf_publication_facts(encoded, install, None, None)
    }

    /// Prepare a compiled Loaf's checked records and the exact executable range receipts in the same publication.
    pub fn prepare_loaf_publication_facts(
        &self,
        encoded: &str,
        install: Option<PreparedInstallRecord>,
        surface: Option<&[u8]>,
        reached: Option<
            &std::collections::BTreeMap<
                incan_semantics_core::CanonicalSymbolId,
                incan_semantics_core::executable_representation::ExecutableDeclarationFacts,
            >,
        >,
    ) -> Result<PreparedLoafFacts, LibraryManifestError> {
        let manifest_digest = sha256_hex(encoded.as_bytes());
        let (record, published, named, lookup) = match install {
            Some(install) => {
                let published = PublishedInstallRecord::new(&install.record);
                (
                    Some(install.record),
                    Some(published),
                    Some(install.named),
                    Some(install.lookup),
                )
            }
            None => (None, None, None, None),
        };
        let transport = surface
            .map(|surface| super::executable_ranges::prepare_ranges(self, &manifest_digest, surface))
            .transpose()
            .map_err(|error| LibraryManifestError::Serialize(error.to_string()))?
            .unwrap_or_default();
        let set = self.compiler_records_with_named_install(&manifest_digest, record, named, transport, reached)?;
        seal_loaf_facts(set, manifest_digest, published, lookup)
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
        self.compiler_records_with_named_install(manifest_digest, install, None, Vec::new(), None)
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
    ) -> Result<CompilerRecordSet, LibraryManifestError> {
        let (contract_facts, documentation) = self.contract_metadata.split_documentation();
        let facts = super::declaration_facts::DeclarationFacts::new(self, contract_facts.api.as_ref(), reached);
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
        let contract = PublishedContract {
            metadata: &contract_facts,
            package_internal: self.package_internal.as_ref(),
        };
        records.push(record(RecordFamily::ContractMetadata, 0, &self.name, &contract)?);
        // A consumer reads one declaration's signature, layout or defaults by name, never the whole checked API.
        let (api, executable) = match prepared {
            Some(PreparedNamedRecords { api, executable }) => (api, executable),
            None => (api_records(&contract_facts, &self.name)?, self.executable_records()?),
        };
        records.extend(api);
        records.extend(
            documentation
                .into_iter()
                .map(documentation_record)
                .collect::<Result<Vec<_>, _>>()?,
        );
        records.extend(executable);
        records.extend(transport);
        if let Some(rust_abi) = &self.rust_abi {
            // The legacy ABI is one aggregate. Keep its existing codec until it becomes keyed declarations.
            records.push(CompilerRecord {
                family: RecordFamily::RustAbi,
                index: 0,
                name: self.name.clone(),
                value: super::retained::encode_value(rust_abi).map_err(LibraryManifestError::Serialize)?,
            });
        }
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
        let digests = digests(&records)?;
        Ok(CompilerRecordSet { records, digests })
    }

    /// Project the records executable resolution and native lowering need from a Loaf (RFC 179).
    fn executable_records(&self) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
        let mut records = Vec::new();
        if let Some(descriptor) = &self.contract_metadata.executable_representation {
            records.push(record(RecordFamily::ExecutableDescriptor, 0, &self.name, descriptor)?);
        }
        let identities = own_public_identities(self);
        records.push(record(RecordFamily::PublicIdentities, 0, &self.name, &identities)?);
        let bindings = runtime_bindings(self);
        records.push(record(RecordFamily::RuntimeBindings, 0, &self.name, &bindings)?);
        if matches!(self.name.as_str(), "incan_native_runtime" | "incan_stdlib_primitives") {
            named(
                &mut records,
                &self.name,
                None,
                RecordFamily::RuntimeBinding,
                &bindings,
                |binding| &binding.path,
            )?;
        }
        Ok(records)
    }

    /// One record per exported declaration, made-private type, vocabulary and soft-keyword activation.
    fn declaration_records(
        &self,
        facts: &super::declaration_facts::DeclarationFacts<'_>,
    ) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
        let exports = &self.exports;
        let library = &self.name;
        let facts = Some(facts);
        let mut records = Vec::new();
        named(
            &mut records,
            library,
            facts,
            RecordFamily::Alias,
            &exports.aliases,
            |item| &item.name,
        )?;
        named(
            &mut records,
            library,
            facts,
            RecordFamily::Partial,
            &exports.partials,
            |item| &item.name,
        )?;
        named(
            &mut records,
            library,
            facts,
            RecordFamily::Model,
            &exports.models,
            |item| &item.name,
        )?;
        named(
            &mut records,
            library,
            facts,
            RecordFamily::Class,
            &exports.classes,
            |item| &item.name,
        )?;
        named(
            &mut records,
            library,
            facts,
            RecordFamily::Function,
            &exports.functions,
            |item| &item.name,
        )?;
        named(
            &mut records,
            library,
            facts,
            RecordFamily::Trait,
            &exports.traits,
            |item| &item.name,
        )?;
        named(
            &mut records,
            library,
            facts,
            RecordFamily::Enum,
            &exports.enums,
            |item| &item.name,
        )?;
        enum_variant_records(&mut records, &exports.enums)?;
        named(
            &mut records,
            library,
            facts,
            RecordFamily::TypeAlias,
            &exports.type_aliases,
            |item| &item.name,
        )?;
        named(
            &mut records,
            library,
            facts,
            RecordFamily::Newtype,
            &exports.newtypes,
            |item| &item.name,
        )?;
        self.append_value_declarations(&mut records, facts)?;
        if let Some(vocab) = &self.vocab {
            records.push(CompilerRecord {
                family: RecordFamily::Vocabulary,
                index: 0,
                name: vocab.package_name.clone(),
                value: vocab.encode_fact_value()?,
            });
        }
        named(
            &mut records,
            library,
            facts,
            RecordFamily::SoftKeyword,
            &self.soft_keywords.activations,
            |item| &item.keyword,
        )?;
        Ok(records)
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
            .iter()
            .flat_map(|abi| &abi.items)
            .map(|item| item.canonical_path.clone())
            .collect();
        let rust_abi_cache_digest = self.rust_abi.as_ref().and_then(|abi| abi.cache_digest.clone());
        LibraryMetadata {
            name: self.name.clone(),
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

/// Bind the publisher's record-content hashes, exact archive ranges and optional install inventory in one receipt.
fn seal_loaf_facts(
    set: CompilerRecordSet,
    manifest_digest: String,
    install: Option<PublishedInstallRecord>,
    lookup: Option<String>,
) -> Result<PreparedLoafFacts, LibraryManifestError> {
    let mut facts = Map::from_iter([
        ("schema".to_owned(), LOAF_FACTS_SCHEMA.into()),
        ("manifest_digest".to_owned(), manifest_digest.into()),
        ("semantic_facts".to_owned(), json!(set.digests.semantic_facts)),
        ("record_content".to_owned(), json!(set.digests.record_content)),
    ]);
    if let Some(record) = install {
        facts.insert("install_record".to_owned(), json!(record));
    }
    if let Some(lookup) = lookup {
        facts.insert("path_named_records".to_owned(), Value::String(lookup));
    }
    let (records, directory) = super::fact_set::encode(set.records)?;
    facts.insert("record_directory".to_owned(), json!(directory));
    facts.insert("record_set_payload".to_owned(), json!(sha256_hex(&records)));
    let receipt = serde_json::to_vec(&facts).map_err(|error| LibraryManifestError::Serialize(error.to_string()))?;
    Ok(PreparedLoafFacts { receipt, records })
}

/// Keep package-only checked exports with the owning library's contract record.
#[derive(Serialize)]
struct PublishedContract<'a> {
    #[serde(flatten)]
    metadata: &'a super::LibraryContractMetadata,
    #[serde(skip_serializing_if = "Option::is_none")]
    package_internal: Option<&'a super::PackageInternalExports>,
}

/// Add one record per value of a repeatable family, in declaration order.
fn named<T: Serialize>(
    records: &mut Vec<CompilerRecord>,
    library: &str,
    facts: Option<&super::declaration_facts::DeclarationFacts<'_>>,
    family: RecordFamily,
    values: &[T],
    name: impl Fn(&T) -> &str,
) -> Result<(), LibraryManifestError> {
    for (index, value) in values.iter().enumerate() {
        let name = name(value);
        let value = match LibraryDeclarationKind::from_name(family.as_str()) {
            Some(kind) => wrap_declaration(library, kind, name, value, facts)?,
            None => crate::library_manifest::fact_value::encode(value)?,
        };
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
fn wrap_declaration<T: Serialize>(
    library: &str,
    kind: LibraryDeclarationKind,
    name: &str,
    signature: &T,
    facts: Option<&super::declaration_facts::DeclarationFacts<'_>>,
) -> Result<Vec<u8>, LibraryManifestError> {
    let (canonical, positioned_signature) = split_positioned_signature(signature)?;
    let mut key = LibraryDeclarationKey {
        kind,
        identity: format!("{library}::{name}|{}", sha256_hex(&canonical)),
    };
    let selected = facts.and_then(|facts| {
        let identity = facts.root(kind, name)?;
        Some((facts, identity, facts.key(identity)?))
    });
    let (references, body_digest) = if let Some((facts, identity, selected)) = selected {
        if selected.kind == kind {
            key = selected;
            facts.selected(identity)
        } else {
            (vec![selected], None)
        }
    } else {
        (Vec::new(), None)
    };
    encode_library_declaration(
        &key,
        LibraryDeclarationRow {
            language: "incan".to_owned(),
            library: library.to_owned(),
            exported: kind != LibraryDeclarationKind::MadePrivateType,
            signature: canonical,
            positioned_signature,
            storage: None,
            references,
            body_digest,
        },
    )
    .map_err(LibraryManifestError::Serialize)
}

/// Keep source positions available to editors without letting them change the declaration's semantic identity.
fn split_positioned_signature<T: Serialize>(signature: &T) -> Result<(Vec<u8>, Option<Vec<u8>>), LibraryManifestError> {
    let mut fields = project(signature).map_err(LibraryManifestError::Serialize)?;
    let positioned = encode_value(&fields).map_err(LibraryManifestError::Serialize)?;
    if without_positions(&mut fields) {
        let canonical = encode_value(&fields).map_err(LibraryManifestError::Serialize)?;
        return Ok((canonical, Some(positioned)));
    }
    Ok((positioned, None))
}

/// Publish namespaced definitions and reached private declarations under their own checked identities.
/// Observable executable bodies keep their digest and separately addressed range.
fn append_reachable_records(
    records: &mut Vec<CompilerRecord>,
    library: &str,
    facts: &super::declaration_facts::DeclarationFacts<'_>,
) -> Result<(), LibraryManifestError> {
    for (key, identity, exported) in facts.reached() {
        let family = RecordFamily::ALL
            .into_iter()
            .find(|family| family.as_str() == key.kind.name())
            .ok_or_else(|| LibraryManifestError::Invalid("unregistered executable declaration kind".into()))?;
        let (references, body_digest) = facts.selected(identity);
        let (signature, positioned_signature) = match facts.api_declaration(identity) {
            Some(declaration) => split_positioned_signature(declaration)?,
            None => (Vec::new(), None),
        };
        let value = encode_library_declaration(
            &key,
            LibraryDeclarationRow {
                language: "incan".to_owned(),
                library: library.to_owned(),
                exported,
                signature,
                positioned_signature,
                storage: None,
                references,
                body_digest,
            },
        )
        .map_err(LibraryManifestError::Serialize)?;
        records.push(CompilerRecord {
            family,
            index: REACHABLE_DECLARATION_ORDINAL,
            name: key.identity,
            value,
        });
    }
    Ok(())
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
            let value = json!({ "enum": exported.name.as_str(), "variant": variant });
            records.push(record(RecordFamily::EnumVariant, index, name, &value)?);
            index += 1;
        }
    }
    Ok(())
}

/// Project named declaration, namespace and type-scope values in the order their producer declares them.
fn api_records(
    contract: &super::LibraryContractMetadata,
    name: &str,
) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    let Some(api) = &contract.api else {
        return Ok(Vec::new());
    };
    let mut records = declaration_fact_records(api)?;
    records.extend(namespace_records(api, &contract.identity_graph, name)?);
    records.extend(type_scope_records(api, &contract.identity_graph, name)?);
    Ok(records)
}

/// One record per declaration fact of `api`, numbered within its family in declaration order.
fn declaration_fact_records(
    api: &crate::api_metadata::CheckedApiMetadataPackage,
) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    let facts = declaration_facts(api).map_err(|error| LibraryManifestError::Serialize(error.to_string()))?;
    let mut ordinals = std::collections::BTreeMap::new();
    let mut records = Vec::with_capacity(facts.len());
    for fact in facts {
        let family = RecordFamily::of_declaration(fact.facet);
        let ordinal = ordinals.entry(family.as_str()).or_insert(0usize);
        records.push(record(family, *ordinal, &fact.name, &fact.value)?);
        *ordinal += 1;
    }
    Ok(records)
}

/// One record per public namespace of the documentation-free `api`, named by its path: its members, its child modules
/// and the identities of the public paths directly under it, and what its parent publishes under its name, so a
/// consumer resolves an import of it from that record.
fn namespace_records(
    api: &crate::api_metadata::CheckedApiMetadataPackage,
    graph: &super::LibraryIdentityGraph,
    package: &str,
) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    let mut records = Vec::with_capacity(api.public_namespaces.len());
    for (index, namespace) in api.public_namespaces.iter().enumerate() {
        let prefix = std::iter::once(package.to_owned())
            .chain(namespace.path.iter().cloned())
            .collect::<Vec<_>>();
        let identities = graph
            .exports
            .iter()
            .filter(|export| export.public_path.len() == prefix.len() + 1 && export.public_path.starts_with(&prefix))
            .collect::<Vec<_>>();
        let mut value = json!({
            "path": namespace.path,
            "members": namespace.members,
            "child_modules": namespace.child_modules,
            "identities": identities,
        });
        // What the parent namespace publishes under this namespace's name, so a consumer importing this namespace from
        // its parent reads this record alone, never the parent's, which carries every member of its child modules.
        if let Some((name, parent)) = namespace.path.split_last()
            && !parent.is_empty()
            && let Some(parent) = api
                .public_namespaces
                .iter()
                .find(|candidate| candidate.path.as_slice() == parent)
        {
            let named = parent
                .members
                .iter()
                .filter(|member| member.name == *name)
                .collect::<Vec<_>>();
            value["parent_members"] = json!(named);
        }
        records.push(record(
            RecordFamily::PublicNamespace,
            index,
            &namespace.path.join("::"),
            &value,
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
    module_type_scopes(api, graph, package)
        .iter()
        .enumerate()
        .map(|(index, scope)| record(RecordFamily::TypeScope, index, &scope.module.join("::"), scope))
        .collect()
}

/// Encode one checked value under the library fact schema.
fn record<T: Serialize>(
    family: RecordFamily,
    index: usize,
    name: &str,
    value: &T,
) -> Result<CompilerRecord, LibraryManifestError> {
    Ok(CompilerRecord {
        family,
        index,
        name: name.to_owned(),
        value: crate::library_manifest::fact_value::encode(value)?,
    })
}

/// Build one independently addressed documentation record from the checked API's documentable slot.
pub(crate) fn documentation_record(
    item: crate::api_metadata::ApiDocumentation,
) -> Result<CompilerRecord, LibraryManifestError> {
    let sections = item
        .docstring_sections
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| LibraryManifestError::Serialize(error.to_string()))?;
    let value = encode_library_documentation(LibraryDocumentation {
        anchor: item.anchor.clone(),
        position: item.position,
        text: item.docstring,
        sections,
    })
    .map_err(LibraryManifestError::Serialize)?;
    Ok(CompilerRecord {
        family: RecordFamily::Documentation,
        index: item.position,
        name: item.anchor,
        value,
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
    Ok([key, family.model_description_hash(), sha256_hex(value)])
}

/// The record-content and semantic facts digests of the library's complete set.
fn digests(records: &[CompilerRecord]) -> Result<FactDigests, LibraryManifestError> {
    let mut content = Vec::with_capacity(records.len());
    let mut semantic = Vec::new();
    for record in records {
        content.push(content_member(record.key(), record.family, &record.value)?);
        if matches!(
            record.family,
            RecordFamily::Documentation | RecordFamily::ExecutableRangeSet | RecordFamily::ExecutableRange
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
            let (schema, hash) =
                library_declaration_hash(kind, &key, &record.value, true).map_err(LibraryManifestError::Parse)?;
            semantic.push([key, hex::encode(schema), hex::encode(hash)]);
            continue;
        }
        // The retained Rust ABI holds signatures and type facts without Incan source positions.
        if record.family == RecordFamily::RustAbi {
            semantic.push(semantic_entry(record, &record.value));
            continue;
        }
        semantic.push(semantic_entry(record, &canonical_value(record.family, &record.value)?));
    }
    content.sort();
    semantic.sort();
    Ok(FactDigests {
        record_content: facts_digest(b"incan.library.record-content/1", &content)?,
        semantic_facts: facts_digest(b"incan.library.semantic-facts/1", &semantic)?,
    })
}

/// The bytes a record's canonical hash covers, excluding source positions and publication fields.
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
fn canonical_value(family: RecordFamily, value: &[u8]) -> Result<Cow<'_, [u8]>, LibraryManifestError> {
    let mut decoded = read_value(value).map_err(LibraryManifestError::Parse)?;
    let mut changed = without_positions(&mut decoded);
    let descriptor = match family {
        RecordFamily::ExecutableDescriptor => Some(&mut decoded),
        RecordFamily::ContractMetadata => {
            // The install record already contributes its normalized value. Its byte address can include positions.
            changed |= remove_fields(&mut decoded, &["install_record_digest"]);
            // These are two views of the publishing package. Dependency versions elsewhere still identify the
            // selected dependencies that the checker observed.
            for name in ["api", "registry"] {
                if let Some(package) = named_field(&mut decoded, name).and_then(|value| named_field(value, "package")) {
                    changed |= remove_fields(package, &["version"]);
                }
            }
            named_field(&mut decoded, "executable_representation")
        }
        _ => None,
    };
    if let Some(descriptor) = descriptor {
        changed |= remove_fields(descriptor, &[BODIES_DIGEST_FIELD, "receiver_section"]);
    }
    if family == RecordFamily::InstallRecord {
        // The exact lookup-byte receipt includes source positions. Its semantic rows each carry their own hash.
        changed |= remove_fields(&mut decoded, &["path_lookup_digest", "indexed_rust_reexports"]);
    }
    if !changed {
        return Ok(Cow::Borrowed(value));
    }
    encode_value(&decoded)
        .map(Cow::Owned)
        .map_err(LibraryManifestError::Serialize)
}

/// Remove source locations in place while preserving all fields of the typed projection needed for semantics.
fn without_positions(value: &mut Metadata) -> bool {
    let mut changed = false;
    match value {
        Metadata::Map(fields) => {
            let original = fields.len();
            fields.retain(|field| !POSITION_FIELDS.contains(&field.key.as_str()) && !is_span(&field.value));
            changed = fields.len() != original;
            for field in fields {
                changed |= without_positions(&mut field.value);
            }
        }
        Metadata::List(items) => {
            for item in items {
                changed |= without_positions(item);
            }
        }
        _ => {}
    }
    changed
}

/// Whether a checked value is the compiler's exact three-field source-span model.
fn is_span(value: &Metadata) -> bool {
    matches!(value, Metadata::Map(fields) if fields.len() == 3
        && ["start", "end", "expansion"].iter().all(|key| fields.iter().any(|field| field.key == *key)))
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
fn semantic_entry(record: &CompilerRecord, canonical: &[u8]) -> [String; 3] {
    [
        record.key(),
        record.family.model_description_hash(),
        sha256_hex(canonical),
    ]
}

/// Bind the sorted keys and their model and value hashes under an independent domain for each projection.
fn facts_digest(domain: &[u8], entries: &[[String; 3]]) -> Result<String, LibraryManifestError> {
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
