//! Take a decoded unit record's fields as the compiler's own types: paths as paths, kinds and reasons as enums.

use std::path::PathBuf;

use incan_frontend::unadmitted_rust::{RustInputKind, UnadmittedRustCrate, UnadmittedRustReason};
use internal_models_native::{
    UnitCapabilityRecord, UnitCloveRecord, UnitLoafRecord, UnitRecord, UnitRustRefusalRecord, UnitTargetRecord,
};

use super::{
    ToolchainAccess, UnitCAbiTarget, UnitCapabilityRequirement, UnitClove, UnitCloveConfiguration, UnitDescription,
    UnitKind, UnitLoaf, UnitNativeCrate,
};

/// A stored path string as the unit authors it: its own text with the host's separator between its components, so
/// that a root and the names the compiler joins to it are spelled alike and no diagnostic mixes separators.
fn path(value: String) -> PathBuf {
    incan_loaf_names::authored(PathBuf::from(value))
}

/// The stored path strings as paths, in their order.
fn paths(values: Vec<String>) -> Vec<PathBuf> {
    values.into_iter().map(path).collect()
}

impl UnitKind {
    /// The kind a unit record spells.
    fn from_spelling(spelling: &str) -> Result<Self, String> {
        [Self::Program, Self::Library, Self::Test]
            .into_iter()
            .find(|kind| kind.as_str() == spelling)
            .ok_or_else(|| format!("unknown unit kind `{spelling}`"))
    }
}

impl UnitDescription {
    /// The record's facts as the compiler reads them. The request-local fields start empty, and the search
    /// directories become the description's own when the search index is merged.
    pub(super) fn taken(record: UnitRecord) -> Result<Self, String> {
        Ok(Self {
            source: path(record.source),
            captured_sources: None,
            authored_source_inputs: None,
            kind: UnitKind::from_spelling(&record.kind)?,
            program_entries: paths(record.program_entries),
            test_batch: paths(record.test_batch),
            project_library: record.project_library,
            excluded_sources: paths(record.excluded_sources),
            program_checks: record.program_checks,
            project_root: path(record.project_root),
            source_root: path(record.source_root),
            package: record.package,
            native_crate: record.native_crate,
            standalone_script: record.standalone_script,
            registry_id: record.registry_id,
            version: record.version,
            profile: record.profile,
            checked_context: record.checked_context,
            checked_products: record.checked_products.map(path),
            declared_features: record.declared_features.into_iter().collect(),
            active_features: record.active_features.into_iter().collect(),
            loaves: record.loaves.into_iter().map(UnitLoaf::taken).collect(),
            rust_crates: record.rust_crates.into_iter().collect(),
            contract_models: record.contract_models,
            c_headers: record.c_headers,
            cloves: record.cloves.into_iter().map(UnitClove::taken).collect(),
            c_abi_target: record.c_abi_target.map(UnitCAbiTarget::taken).transpose()?,
            vocab: record.vocab.map(path),
            vocab_entry: record.vocab_entry.map(path),
            vocabulary: record.vocabulary,
            vocab_admissions: record.vocab_admissions,
            vocab_policy: record.vocab_policy,
            vocab_desugarer: record.vocab_desugarer,
            covered_by: record
                .covered_by
                .into_iter()
                .map(|coverage| (coverage.loaf, coverage.authority))
                .collect(),
            not_prepared_loaves: record.not_prepared_loaves,
            unadmitted_rust: record
                .rust_admission_refusals
                .into_iter()
                .map(taken_refusal)
                .collect::<Result<_, _>>()?,
            trust_stop: record.trust_stop,
            externs: record
                .externs
                .into_iter()
                .map(|native| UnitNativeCrate {
                    name: native.name,
                    path: path(native.path),
                })
                .collect(),
            search: paths(record.search),
            search_index: record.search_index.map(path),
            rust_abi: paths(record.rust_abi),
            graph_rust_demand: record.graph_rust_demand.map(path),
            toolchain_access: ToolchainAccess {
                unstable_features: record.toolchain_access.unstable_features,
                toolchain_components: record.toolchain_access.toolchain_components,
                sysroot_dependencies: record.toolchain_access.sysroot_dependencies,
            },
            own_search: Vec::new(),
        })
    }
}

impl UnitLoaf {
    /// The Loaf a unit record names, taking the record's fields.
    fn taken(record: UnitLoafRecord) -> Self {
        Self {
            key: record.key,
            name: record.name,
            dir: path(record.dir),
            standard: record.standard,
            toolchain_provided: record.toolchain_provided,
            source_root: record.source_root.map(path),
            admitted_copy: record.admitted_copy,
            native_crate: record.native_crate,
        }
    }
}

impl UnitClove {
    /// The C library (clove) a unit record names, with its include paths and configurations taken from the record.
    fn taken(record: UnitCloveRecord) -> Self {
        Self {
            name: record.name,
            root: path(record.root),
            library: record.library,
            public_headers: record.public_headers,
            include: paths(record.include),
            cplusplus: record.cplusplus,
            compiler: record.compiler,
            configurations: record
                .configurations
                .into_iter()
                .map(|configuration| UnitCloveConfiguration {
                    name: configuration.name,
                    definitions: configuration.definitions,
                    archive: path(configuration.archive),
                    identity: configuration.identity,
                })
                .collect(),
        }
    }
}

impl UnitCAbiTarget {
    /// The C ABI target a unit record names; refuses an API level outside `u32`.
    fn taken(record: UnitTargetRecord) -> Result<Self, String> {
        Ok(Self {
            target: record.target,
            api_level: record
                .api_level
                .map(|level| u32::try_from(level).map_err(|_| format!("API level {level} is outside u32")))
                .transpose()?,
            deployment_target: record.deployment_target,
            definitions: record.definitions,
            toolchain: record.toolchain.map(capability),
            sdk: record.sdk.map(capability),
        })
    }
}

/// The toolchain or SDK capability a unit record requires, with its version.
fn capability(record: UnitCapabilityRecord) -> UnitCapabilityRequirement {
    UnitCapabilityRequirement {
        capability: record.capability,
        version: record.version,
    }
}

/// A Rust admission refusal, its reason and changed inputs spelled as Oven writes them.
fn taken_refusal(record: UnitRustRefusalRecord) -> Result<UnadmittedRustCrate, String> {
    Ok(UnadmittedRustCrate {
        crate_name: record.krate,
        reason: UnadmittedRustReason::from_spelling(&record.reason)?,
        changed: record
            .changed
            .iter()
            .map(|kind| RustInputKind::from_spelling(kind))
            .collect::<Result<_, _>>()?,
        linked: record.linked,
    })
}
