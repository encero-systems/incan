//! What installing a compiled Loaf reads of it (DD-0015 §9, step 2), as one compact record of the Loaf.
//!
//! A consumer's checker installs a compiled Loaf a dependency interface names. Installing reads the Loaf's nominal
//! public types with their declarations' identities, its root exports by kind and the foreign type origins its
//! signatures carry; every layout is built later, by name. The library compile writes this record beside the Loaf's
//! declaration records so that installing reads it instead of decoding the whole manifest. The record is in the
//! manifest's own published forms: names, paths, canonical identities and type origins.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use incan_semantics_core::body_ir::RuntimeCallableBinding;
use internal_models_native::library_fact_archive::decode_documentation_sections;
use internal_models_native::library_fact_values::{Metadata, project};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::compiler_records::{CompilerRecord, RecordFamily, record_address, scoped_record_address};
use super::executable_surface::ExecutableSurface;
use super::fact_set::{PathLookup, PublishedFactSet};
use super::{
    AliasExport, CanonicalIdentityExport, LibraryIdentityGraph, LibraryManifestError, NominalTypeOriginExport,
    TypeParamExport, TypeRef,
};
use crate::typechecker::install_projection;

/// The legacy spelling of the install value, also used to preserve existing semantic receipts.
#[derive(Serialize, Deserialize)]
struct InstallValue {
    #[serde(flatten)]
    record: LoafInstallRecord,
    path_lookup_digest: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    indexed_rust_reexports: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    rust_reexport_manifest_format: Option<u32>,
}

impl InstallValue {
    /// Admit only the current typed install model; a selected predecessor is a format error.
    fn read(bytes: &[u8]) -> Result<Self, LibraryManifestError> {
        Self::read_typed(bytes)
            .map_err(LibraryManifestError::Parse)?
            .ok_or_else(|| unsupported_install_form(bytes))
    }

    /// Decode the selected typed receipt without materializing a generic record on the path-build route.
    fn read_typed(bytes: &[u8]) -> Result<Option<Self>, String> {
        Ok(install_projection::decode(bytes)?.map(|value| Self {
            record: value.record,
            path_lookup_digest: hex::encode(value.path_lookup_digest),
            indexed_rust_reexports: value.indexed_rust_reexports,
            rust_reexport_manifest_format: value.rust_reexport_manifest_format,
        }))
    }
}

/// Store the checked install data and the named-record authority in their typed model.
pub(super) fn write_install_value(
    install: &LoafInstallRecord,
    path_lookup_digest: &str,
    indexed_rust_reexports: bool,
    rust_reexport_manifest_format: Option<u32>,
) -> Result<Vec<u8>, LibraryManifestError> {
    let mut digest = [0; 32];
    hex::decode_to_slice(path_lookup_digest, &mut digest)
        .map_err(|error| LibraryManifestError::Invalid(error.to_string()))?;
    install_projection::encode(install, digest, indexed_rust_reexports, rust_reexport_manifest_format)
        .map_err(LibraryManifestError::Serialize)
}

/// Restore the selected install record in the predecessor projection used by semantic and generic readers.
pub(super) fn project_typed_install_value(bytes: &[u8]) -> Result<Option<Metadata>, String> {
    InstallValue::read_typed(bytes)?.as_ref().map(project).transpose()
}

/// Open the exact install row identified by the library publication and its authenticated record directory.
pub fn read_published_install_record(
    manifest_path: &Path,
    name: &str,
    manifest_digest: &str,
    expected_digest: &str,
) -> Result<CompilerRecord, LibraryManifestError> {
    open_install(manifest_path, name, manifest_digest, expected_digest).map(|(record, _)| record)
}

/// Bind the install row and the authenticated directory from the same immutable publication.
fn open_install(
    manifest_path: &Path,
    name: &str,
    manifest_digest: &str,
    expected_digest: &str,
) -> Result<(CompilerRecord, PublishedFactSet), LibraryManifestError> {
    let manifest_digest = manifest_digest.strip_prefix("sha256:").unwrap_or(manifest_digest);
    let (mut set, _) = PublishedFactSet::open_for_read(manifest_path, manifest_digest)?;
    let key = record_address(RecordFamily::InstallRecord, 0, name);
    let invalid = |reason: &str| LibraryManifestError::Invalid(format!("install record `{key}`: {reason}"));
    let value = set
        .read_at_revision(&key, expected_digest)
        .map_err(|error| invalid(&error.to_string()))?
        .ok_or_else(|| invalid("missing from its admitted record set"))?;
    let record = CompilerRecord {
        family: RecordFamily::InstallRecord,
        index: 0,
        name: name.to_owned(),
        value,
    };
    Ok((record, set))
}

/// A checked path publication's named values and optional compilation install record.
#[derive(Debug)]
pub(crate) struct PathInstallFacts {
    pub(crate) record: Option<Arc<LoafInstallRecord>>,
    /// The producer's authenticated ABI index also answers explicit Rust re-exports.
    pub(crate) indexed_rust_reexports: bool,
    /// The manifest format covered by the Rust re-export index and a complete public namespace directory.
    pub(crate) rust_reexport_manifest_format: Option<u32>,
    lookup: PathLookup,
    /// Anchor digests and their authenticated slots. A duplicate anchor has no unambiguous slot.
    documentation: OnceLock<HashMap<[u8; 32], Option<usize>>>,
    set: Mutex<PublishedFactSet>,
}

/// Index the anchor digests already authenticated by this archive's directory receipt.
fn documentation_slots(set: &PublishedFactSet) -> HashMap<[u8; 32], Option<usize>> {
    let family = RecordFamily::Documentation.as_str();
    let mut slots = HashMap::new();
    for (slot, key) in set.keys().enumerate() {
        let Some((kind, address)) = key.split_once('/') else {
            continue;
        };
        if kind != family {
            continue;
        }
        let Some((_, name)) = address.split_once('/') else {
            continue;
        };
        let mut digest = [0; 32];
        if hex::decode_to_slice(name, &mut digest).is_ok() {
            slots
                .entry(digest)
                .and_modify(|previous| *previous = None)
                .or_insert(Some(slot));
        }
    }
    slots
}

/// Authenticated path values that executable resolution and native lowering open separately.
pub(crate) struct PathExecutableValues<'a> {
    facts: &'a PathInstallFacts,
    descriptor: Option<usize>,
    identities: usize,
    bindings: usize,
}

impl PathExecutableValues<'_> {
    /// Decode the Loaf's executable resolution surface, with its name and version from the admitted inventory.
    pub(crate) fn surface(&self, name: &str, version: &str) -> Result<ExecutableSurface, LibraryManifestError> {
        Ok(ExecutableSurface {
            name: name.to_owned(),
            version: version.to_owned(),
            descriptor: self
                .descriptor
                .map(|record| self.facts.decode_lookup_value(record))
                .transpose()?,
            public_identities: self.facts.decode_lookup_value(self.identities)?,
        })
    }

    /// Decode just the Loaf's runtime callable bindings.
    pub(crate) fn runtime_bindings(&self) -> Result<Vec<RuntimeCallableBinding>, LibraryManifestError> {
        self.facts.decode_lookup_value(self.bindings)
    }
}

impl PathInstallFacts {
    /// Derive the checked lookup from its directory. Compiled publications additionally bind it to their install row.
    pub(crate) fn read(
        manifest_path: &Path,
        name: &str,
        manifest_digest: &str,
        expected_digest: Option<&str>,
    ) -> Result<Self, LibraryManifestError> {
        let (install, set): (Option<InstallValue>, _) = if let Some(expected_digest) = expected_digest {
            let (value, set) = open_install(manifest_path, name, manifest_digest, expected_digest)?;
            tracing::trace!(target: "incan::invocation", phase = "path_install_record",
                loaf = name, key = %value.key(), revision = expected_digest, bytes = value.value.len());
            (Some(InstallValue::read(&value.value)?), set)
        } else {
            let digest = manifest_digest.strip_prefix("sha256:").unwrap_or(manifest_digest);
            let (set, _) = PublishedFactSet::open_for_read(manifest_path, digest)?;
            (None, set)
        };
        let (lookup, digest) = set.named_lookup().map_err(LibraryManifestError::Invalid)?;
        let (record, indexed_rust_reexports, rust_reexport_manifest_format) = match install {
            Some(install) if install.path_lookup_digest == digest => {
                if install.record.schema != INSTALL_RECORD_SCHEMA {
                    return Err(LibraryManifestError::Invalid(
                        "unsupported install record schema".into(),
                    ));
                }
                (
                    Some(Arc::new(install.record)),
                    install.indexed_rust_reexports,
                    install.rust_reexport_manifest_format,
                )
            }
            Some(_) => {
                return Err(LibraryManifestError::Invalid(format!(
                    "named records of `{name}` disagree with their selected content identity"
                )));
            }
            None => (None, false, None),
        };
        Ok(Self {
            record,
            indexed_rust_reexports,
            rust_reexport_manifest_format,
            lookup,
            documentation: OnceLock::new(),
            set: Mutex::new(set),
        })
    }

    /// Read only the payload matching an anchor, keeping the path archive's directory and anchor index shared.
    pub(crate) fn docstring(&self, anchor: &str) -> Result<Option<String>, LibraryManifestError> {
        let mut set = self
            .set
            .lock()
            .map_err(|_| LibraryManifestError::Invalid("record directory lock failed".into()))?;
        let lookup = self.documentation.get_or_init(|| documentation_slots(&set));
        let digest: [u8; 32] = Sha256::digest(anchor.as_bytes()).into();
        let slot = match lookup.get(&digest) {
            None => return Ok(None),
            Some(None) => {
                return Err(LibraryManifestError::Invalid(format!(
                    "ambiguous documentation anchor '{anchor}'"
                )));
            }
            Some(Some(slot)) => *slot,
        };
        let bytes = set
            .read_slot(slot)
            .map_err(|error| LibraryManifestError::Invalid(error.to_string()))?;
        drop(set);
        decode_documentation_sections(&bytes, anchor).map_err(LibraryManifestError::Invalid)
    }

    /// Decode only the named values requested by this checker.
    pub(crate) fn lookup<T: serde::de::DeserializeOwned>(
        &self,
        family: &str,
        name: &str,
    ) -> Result<Option<Vec<T>>, LibraryManifestError> {
        let Some(values) = self.named_values(family, name) else {
            return Ok(None);
        };
        values
            .iter()
            .map(|&slot| {
                let bytes = self.read_lookup_value(slot)?;
                super::fact_value::decode_named(family, name, &bytes)
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }

    /// Fetch only the authenticated scoped declaration named by the checked consumer.
    pub(crate) fn scoped_declaration(
        &self,
        key: &internal_models_native::library_declaration_rows::LibraryDeclarationKey,
    ) -> Result<Option<crate::api_metadata::ApiDeclaration>, LibraryManifestError> {
        let address = scoped_record_address(key);
        let mut set = self
            .set
            .lock()
            .map_err(|_| LibraryManifestError::Invalid("record directory lock failed".into()))?;
        let bytes = set
            .read(&address)
            .map_err(|error| LibraryManifestError::Invalid(error.to_string()))?;
        drop(set);
        bytes
            .map(|value| super::fact_value::decode_scoped(key, &value))
            .transpose()
    }

    /// Select the complete path executable product, or recognize a preceding publisher that supplied none of it.
    pub(crate) fn executable_values(
        &self,
        name: &str,
    ) -> Result<Option<PathExecutableValues<'_>>, LibraryManifestError> {
        let rows = |family: RecordFamily| self.named_values(family.as_str(), name);
        match (
            rows(RecordFamily::ExecutableDescriptor),
            rows(RecordFamily::PublicIdentities),
            rows(RecordFamily::RuntimeBindings),
        ) {
            (None, None, None) => Ok(None),
            (descriptor @ (None | Some([_])), Some([identities]), Some([bindings])) => Ok(Some(PathExecutableValues {
                facts: self,
                descriptor: descriptor.and_then(|values| values.first().copied()),
                identities: *identities,
                bindings: *bindings,
            })),
            _ => Err(LibraryManifestError::Invalid(format!(
                "executable records of `{name}` are incomplete or ambiguous"
            ))),
        }
    }

    /// Access the authenticated addresses of one named path record.
    fn named_values(&self, family: &str, name: &str) -> Option<&[usize]> {
        let digest: [u8; 32] = Sha256::digest(name.as_bytes()).into();
        self.lookup.get(family)?.get(&digest).map(Vec::as_slice)
    }

    /// Load and authenticate exactly one requested value before decoding its compiler projection.
    fn decode_lookup_value<T: DeserializeOwned>(&self, slot: usize) -> Result<T, LibraryManifestError> {
        super::fact_value::decode(&self.read_lookup_value(slot)?)
    }

    /// Fetch one checked directory range without holding the archive lock across value decoding.
    fn read_lookup_value(&self, slot: usize) -> Result<Vec<u8>, LibraryManifestError> {
        let invalid = |reason: &str| LibraryManifestError::Invalid(reason.to_owned());
        let mut set = self.set.lock().map_err(|_| invalid("record directory lock failed"))?;
        set.read_slot(slot).map_err(|error| invalid(&error.to_string()))
    }

    /// Check a complete named API family without opening any value. Other families still use their prior authority.
    pub(crate) fn names(&self, families: &[&str], name: Option<&str>) -> Option<bool> {
        if !families.iter().all(|family| Self::supports(family)) {
            return None;
        }
        let digest: Option<[u8; 32]> = name.map(|value| Sha256::digest(value.as_bytes()).into());
        Some(families.iter().any(|family| {
            self.lookup
                .get(*family)
                .is_some_and(|records| digest.map_or(!records.is_empty(), |key| records.contains_key(&key)))
        }))
    }

    /// Whether this producer publishes an exhaustive index for the named API family.
    pub(crate) fn supports(family: &str) -> bool {
        internal_models_native::library_declaration_rows::LibraryDeclarationKind::from_name(family).is_some()
            || matches!(family, "public-namespace" | "declaration-source" | "type-scope")
    }
}

/// Schema of the install record.
pub const INSTALL_RECORD_SCHEMA: u32 = 1;

/// What installing one compiled Loaf reads of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LoafInstallRecord {
    pub schema: u32,
    /// Each unique top-level public name of the Loaf that names a nominal type, in identity-graph order: the public
    /// name, the source path of the declaration it names and that declaration's canonical identity. A consumer binds
    /// each under its own canonical spelling and provider.
    pub canonical_types: Vec<InstallCanonicalType>,
    /// The Loaf's root exports by kind, in manifest order.
    pub root_exports: InstallRootExports,
    /// The foreign nominal type origins the Loaf's published signatures carry, in binding-key order.
    pub type_origins: Vec<NominalTypeOriginExport>,
    /// Each checked API module with its model, class, enum, newtype, type alias and trait declarations, in module
    /// and declaration order. A consumer registers them under its declaration keys and replays their lexical scopes.
    pub modules: Vec<InstallModule>,
    /// The Loaf's identity graph, as its manifest publishes it. Install lays out each nominal export under its
    /// canonical spelling, and the foreign preparation of a Loaf that reaches this one reads it.
    pub identity_graph: LibraryIdentityGraph,
    /// For each public name the identity graph publishes, in first-occurrence order, the kind of root export the
    /// manifest gives that name first, in the order install searches the root exports.
    pub export_kinds: Vec<InstallNamedExport>,
    /// The Loaf's root alias exports, which install resolves when it lays them out.
    pub aliases: Vec<AliasExport>,
    /// Nested identity-graph sources that describe a type layout or a type alias.
    pub nested_layouts: Vec<InstallNestedLayout>,
}

impl LoafInstallRecord {
    /// The kind of root export each public name the identity graph publishes finds first, by name.
    pub fn export_kinds_by_name(&self) -> std::collections::HashMap<&str, Option<InstallExportKind>> {
        self.export_kinds
            .iter()
            .map(|named| (named.public_name.as_str(), named.kind))
            .collect()
    }
}

/// Whether a root export of this kind is a model, class, enum or newtype.
pub fn is_nominal_export(kind: Option<InstallExportKind>) -> bool {
    matches!(
        kind,
        Some(
            InstallExportKind::Model | InstallExportKind::Class | InstallExportKind::Enum | InstallExportKind::Newtype
        )
    )
}

/// The kind of root export a public name finds first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallNamedExport {
    pub public_name: String,
    /// `None` when no root export has the name.
    pub kind: Option<InstallExportKind>,
}

/// The kinds of a manifest's root exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallExportKind {
    Alias,
    Model,
    Class,
    Function,
    Partial,
    Trait,
    Enum,
    EnumVariant,
    TypeAlias,
    Newtype,
    Const,
    Static,
}

/// One checked API module of a compiled Loaf and the nominal declarations install registers from it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstallModule {
    pub module_path: Vec<String>,
    pub declarations: Vec<InstallDeclaration>,
    /// Spellings in this module that resolve through a declaration rather than a root export.
    pub type_scope: BTreeMap<String, InstallScopeTarget>,
}

/// A declaration reached by a spelling in a checked module's type scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallScopeTarget {
    /// The declaring module's authored path within the package.
    pub module: Vec<String>,
    /// The declaration's name in its module.
    pub name: String,
}

/// The layout recipe available at one nested identity export's source path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstallNestedLayout {
    /// The checked declaration path named by the identity graph.
    pub source_path: Vec<String>,
    /// How this declaration yields a type layout.
    pub kind: InstallNestedLayoutKind,
}

/// How a nested export describes a type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum InstallNestedLayoutKind {
    /// A model, class, enum or newtype whose fields and methods are read on demand.
    Nominal,
    /// A checked type alias.
    TypeAlias,
    /// A forwarded type whose projection identifies the type it names.
    Forwarded(TypeRef),
}

/// One model, class, enum, newtype, type alias or trait of a checked API module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstallDeclaration {
    /// Its position among the module's checked declarations, where its layout is built from.
    pub position: usize,
    pub name: String,
    pub kind: InstallDeclarationKind,
    /// The canonical identity the Loaf's identity graph publishes at the declaration's public path.
    pub canonical: Option<CanonicalIdentityExport>,
    /// A type alias's target.
    pub alias_target: Option<TypeRef>,
    /// The type parameters of a type alias, model or class.
    pub type_params: Vec<TypeParamExport>,
}

/// The kinds of declaration install registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallDeclarationKind {
    Model,
    Class,
    Enum,
    Newtype,
    TypeAlias,
    Trait,
}

/// One nominal public type of a compiled Loaf.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallCanonicalType {
    pub public_name: String,
    pub source_path: Vec<String>,
    pub canonical: Option<CanonicalIdentityExport>,
}

/// The names of a compiled Loaf's root exports by kind, in manifest order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRootExports {
    pub models: Vec<String>,
    pub classes: Vec<String>,
    pub enums: Vec<String>,
    pub newtypes: Vec<String>,
    pub traits: Vec<String>,
}

/// Name both selected and supported forms when an install reader is explicitly given another representation.
pub(super) fn unsupported_install_form(bytes: &[u8]) -> LibraryManifestError {
    match internal_models_native::library_install_record::schema() {
        Ok((expected, _)) => LibraryManifestError::Parse(format!(
            "install record selected form {} differs from supported form {}",
            hex::encode(&bytes[..bytes.len().min(32)]),
            hex::encode(expected),
        )),
        Err(reason) => LibraryManifestError::Parse(reason),
    }
}
