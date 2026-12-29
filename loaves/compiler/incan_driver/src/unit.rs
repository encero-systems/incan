//! The unit description: what the compiler knows about one unit, as Oven describes it (DD-0008).
//!
//! Oven reads a project's manifest once and describes each unit it compiles, checks or analyzes. The compiler reads
//! no manifest: everything a session needs about the project arrives here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use internal_models_native::UnitRecord;
mod record;
mod search_index;
use search_index::read_search_index;

use crate::error::{CliError, CliResult};

/// The compatibility schema of JSON search indexes published by an earlier compiler generation.
pub const SEARCH_INDEX_SCHEMA: &str = "incan.search-index/1";

/// The entry contract of a compilation unit; all kinds share source analysis and Body IR lowering.
///
/// A native worker's handoff carries it in its own bytes, so it serializes; the unit record spells it as text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UnitKind {
    /// A native executable with an authored main.
    #[default]
    Program,
    /// A Loaf exporting its declarations as an rlib.
    Library,
    /// A native test executable whose entries come from session test collection.
    Test,
}

impl UnitKind {
    /// Whether a native unit executes entry points rather than publishing a library. Programs and test harnesses
    /// share resident source-body custody; their invocation-owned entry selections are removed before retention.
    pub fn is_executable(self) -> bool {
        matches!(self, Self::Program | Self::Test)
    }

    /// The kind spelling shared with Incan lowering and Oven's unit description.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Program => "program",
            Self::Library => "library",
            Self::Test => "test",
        }
    }
}

/// The process-entry validation selected by one analysis request, independent of the unit's source and native kind.
/// Source-module checks do not select a process ABI; this choice is never retained in a session or unit record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProgramEntryCheck {
    /// Validate the program entries the unit description selects, including restored signatures.
    #[default]
    Selected,
    /// Treat every source declaration as an ordinary callable, including a function named `main`.
    SourceModule,
    /// Validate the requested program source even when its declarations belong to a library unit.
    Program(std::sync::Arc<PathBuf>),
}

/// One unit: its source, its package and every Loaf it reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitDescription {
    /// The unit's entry source: a program's entry file, a Loaf's `lib.incn` or a test module.
    pub source: PathBuf,
    /// Request-local source bytes admitted by Oven. The compiler invocation, not its durable unit, selects them.
    pub captured_sources: Option<PathBuf>,
    /// Oven's activation-local authored file proofs, before the checker associates them with modules.
    pub authored_source_inputs: Option<std::sync::Arc<BTreeMap<String, [u8; 32]>>>,
    /// The entry contract; descriptions predating explicit kinds describe programs.
    pub kind: UnitKind,
    /// Additional program entry sources, in selector order. Each must be a collected source module with a main.
    pub program_entries: Vec<PathBuf>,
    /// Further test modules a test unit compiles beside its entry module, in run order: the modules that share a plain
    /// session-scoped `conftest.incn` fixture with it, whose tests run in one process so the fixture is set up once.
    pub test_batch: Vec<PathBuf>,
    /// The dependency key under which a test or program unit's `loaves` bind its project's shared library unit. That
    /// library holds every module of the source root but `excluded_sources`, library and program entry modules
    /// included, so a project-local import of any of them names the library: the unit compiles only its own
    /// modules, and the rest compile once.
    pub project_library: Option<String>,
    /// Source files the project's shared library leaves out: its test modules. The library unit omits them from its
    /// module set, and a test unit naming `project_library` compiles them as its own modules.
    pub excluded_sources: Vec<PathBuf>,
    /// Check a library unit as its project's program is checked: a project's shared library is no published API, so
    /// it skips the publication-only API docstring check.
    pub program_checks: bool,
    /// The package's root directory, which package-relative paths are spelled against.
    pub project_root: PathBuf,
    /// The package's source root, which module paths are spelled against.
    pub source_root: PathBuf,
    /// The package name, which is also the package identity of a library unit's declarations.
    pub package: String,
    /// The native crate this unit is compiled as, as Oven's description records it.
    pub native_crate: String,
    /// Oven selected a standalone source outside a Loaf manifest.
    pub standalone_script: bool,
    /// Registry declared by this package's own manifest. Absence does not synthesize a default root key.
    pub registry_id: Option<String>,
    /// The package version.
    pub version: String,
    /// The build profile whose Loaf artifacts the unit reads.
    pub profile: String,
    /// Source-independent semantic context of private callable products, owned and reconciled by Oven.
    pub checked_context: Option<String>,
    /// Explicit private item-product directory for independently validated scalar declarations.
    pub checked_products: Option<PathBuf>,
    /// Every feature the package declares, which `when feature(...)` may name.
    pub declared_features: BTreeSet<String>,
    /// The features active for this unit.
    pub active_features: BTreeSet<String>,
    /// Every Loaf the unit reaches, transitive ones and the standard packages included (DD-0007).
    pub loaves: Vec<UnitLoaf>,
    /// The Rust crates the package declares, which `rust::` imports may name.
    pub rust_crates: BTreeSet<String>,
    /// The package's contract model bundle files, package-relative.
    pub contract_models: Vec<String>,
    /// The C headers the package declares, package-relative, which checked C bindings may name.
    pub c_headers: Vec<String>,
    /// The Cloves (C-library Loaves, RFC 159) the unit reaches, each configuration compiled by Oven; a
    /// `c.loaf_library` binding verifies against one and links its archive.
    pub cloves: Vec<UnitClove>,
    /// The declared `[[interop.c.targets]]` entry checked C bindings verify against instead of the host
    /// (`--interop-target`).
    pub c_abi_target: Option<UnitCAbiTarget>,
    /// Producer registration prepared by Oven, in the existing versioned vocabulary descriptor format.
    pub vocab: Option<PathBuf>,
    /// Project-relative authored entry, used to check the registration export in a vocabulary unit.
    pub vocab_entry: Option<PathBuf>,
    /// This native unit registers vocabulary and must not activate its own surfaces through its imports.
    pub vocabulary: bool,
    /// Exact vocabulary worker unit identities admitted after Oven locks the resolved provider artifacts.
    pub vocab_admissions: Vec<String>,
    /// Policy that admitted or denied the vocabulary identities in this unit's resolved provider lock.
    pub vocab_policy: String,
    /// This vocabulary unit is the generated adapter for the required public desugar export.
    pub vocab_desugarer: bool,
    /// Stable authority labels covering each selected Loaf whose compile-time code may run for this unit.
    pub covered_by: BTreeMap<String, String>,
    /// Selected Loaves unavailable to code-free analysis because preparing them would run untrusted code.
    pub not_prepared_loaves: Vec<String>,
    /// Local Rust crates whose facts checked metadata may not read, each with why: Oven found no build of the project
    /// that admitted them, or an input of the crate's library changed since. The checker refuses their imported items.
    pub unadmitted_rust: Vec<incan_frontend::unadmitted_rust::UnadmittedRustCrate>,
    /// Stable missing-trust stop retained for editor presentation while code-free analysis continues.
    pub trust_stop: String,
    /// The exact Rust libraries this unit links, including its toolchain and reached Loaves.
    pub externs: Vec<UnitNativeCrate>,
    /// Directories containing the transitive dependencies of the named libraries. Once read, this also holds the
    /// directories of the search index, sorted by their bytes without repeats.
    pub search: Vec<PathBuf>,
    /// The toolchain generation's content-named search index (Crumb v2 or legacy JSON v1): the directories of the
    /// toolchain's crates and of its compiled registry, published once by Oven and named by the SHA-256 of its
    /// content. The description lists in `search` only the directories beyond it.
    pub search_index: Option<PathBuf>,
    /// Rust ABI caches supplied by the toolchain for this unit.
    pub rust_abi: Vec<PathBuf>,
    /// The selected graph's bounded Rust declaration set. When present it supplies the extraction for this
    /// activation, including the absent import slots.
    pub graph_rust_demand: Option<PathBuf>,
    /// The rustc-internal access the unit's Loaf declares; a description names it only when there is some, and the
    /// compiler grants nothing else.
    pub toolchain_access: ToolchainAccess,
    /// The `search` directories the description itself lists, without the index's. A library unit's native closure
    /// publishes these; a consumer of the same toolchain generation adds the index through its own description.
    pub own_search: Vec<PathBuf>,
}

/// The rustc-internal access a Loaf declares (`[build]`), which Oven admitted against the pinned toolchain and bound
/// into the description: its sysroot dependencies are among the unit's `externs`. A native worker's handoff carries it
/// in its own bytes, so it serializes.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolchainAccess {
    /// Unstable features of the pinned compiler the unit's crate enables, such as `rustc_private`.
    pub unstable_features: Vec<String>,
    /// Components of the pinned toolchain the unit requires, such as `rustc-dev`.
    pub toolchain_components: Vec<String>,
    /// Libraries of the pinned toolchain the unit links, such as `rustc_driver`.
    pub sysroot_dependencies: Vec<String>,
}

impl ToolchainAccess {
    /// Whether the unit declares no access at all.
    pub fn is_empty(&self) -> bool {
        self.unstable_features.is_empty()
            && self.toolchain_components.is_empty()
            && self.sysroot_dependencies.is_empty()
    }

    /// Whether an executable of the unit loads toolchain libraries at run time.
    pub fn links_sysroot(&self) -> bool {
        !self.sysroot_dependencies.is_empty()
    }
}

/// One exact native artifact bound to the crate alias the unit names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitNativeCrate {
    /// The Rust crate alias, with hyphens normalized to underscores.
    pub name: String,
    /// The library artifact; the compiler never chooses it from a directory.
    pub path: PathBuf,
}

/// One Clove a unit reaches: its library, the headers it exposes and its compiled configurations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitClove {
    /// The Clove's Loaf name, which `c.loaf_library` names.
    pub name: String,
    /// The Clove's root directory, which its public headers and include roots are relative to.
    pub root: PathBuf,
    /// The archive's link name: `lib<library>.a`.
    pub library: String,
    /// The headers a binding may name, Clove-relative.
    pub public_headers: Vec<String>,
    /// The Clove's include roots, absolute.
    pub include: Vec<PathBuf>,
    /// Whether the archive holds C++ objects, whose runtime library the final link adds.
    pub cplusplus: bool,
    /// The compiler identity that built the archives; `host:` marks the non-portable local override.
    pub compiler: String,
    /// Every compiled configuration.
    pub configurations: Vec<UnitCloveConfiguration>,
}

/// One compiled configuration of a Clove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitCloveConfiguration {
    /// The configuration name.
    pub name: String,
    /// Its resolved preprocessor definitions, `NAME=VALUE`.
    pub definitions: Vec<String>,
    /// The static archive Oven compiled for it.
    pub archive: PathBuf,
    /// The archive's content identity.
    pub identity: String,
}

/// The declared `[[interop.c.targets]]` entry a unit's checked C bindings verify against instead of the host
/// (`--interop-target`): its ABI facts, definitions and capability requirements. Verification only; nothing is
/// cross-compiled for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitCAbiTarget {
    /// The declared target triple.
    pub target: String,
    /// An Android target's API level.
    pub api_level: Option<u32>,
    /// An iOS target's minimum deployment target, `major.minor`.
    pub deployment_target: Option<String>,
    /// The target's preprocessor definitions, `NAME` or `NAME=VALUE`.
    pub definitions: Vec<String>,
    /// The compatible toolchain capability the selected compiler must provide.
    pub toolchain: Option<UnitCapabilityRequirement>,
    /// The compatible SDK capability the selected SDK must provide.
    pub sdk: Option<UnitCapabilityRequirement>,
}

/// A declared toolchain or SDK capability and its semantic-version requirement, empty for any version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitCapabilityRequirement {
    /// The capability's name.
    pub capability: String,
    /// The compatible versions, empty for any.
    pub version: String,
}

/// One Loaf a unit reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitLoaf {
    /// The key the unit names it by: its dependency key, or a standard package's name.
    pub key: String,
    /// The Loaf's package name, which names its artifact files.
    pub name: String,
    /// Its artifact directory for the unit's profile.
    pub dir: PathBuf,
    /// Whether it is a standard package, which owns `std.*` roots rather than `pub::<key>`.
    pub standard: bool,
    /// Whether the toolchain supplies this facade rather than the project declaring it as a dependency.
    pub toolchain_provided: bool,
    /// Optional authored source root selected by Oven; editor locations never infer it from artifact placement.
    pub source_root: Option<PathBuf>,
    /// Whether its source is a copy Oven admitted from a local directory, which `oven update` refreshes.
    pub admitted_copy: bool,
    /// The native crate its producer compiled its library as, which the unit binds and names its items by.
    pub native_crate: String,
}

impl UnitDescription {
    /// The declared package whose source this unit compiles. A manifest-owned program and a library check the same
    /// source declarations under the same owner. Standalone scripts own module declarations; a unit linking its
    /// project library still needs that library's artifact rather than claiming its declarations as source.
    pub fn source_package(&self) -> Option<&str> {
        (self.kind == UnitKind::Library
            || self.kind == UnitKind::Program && !self.standalone_script && self.project_library.is_none())
        .then_some(self.package.as_str())
    }

    /// The module path of this program's entry when the project's shared library provides that module and `file` is
    /// the entry: a program unit naming a project library, without explicit program entries, whose entry file is under
    /// the source root and not excluded. Such a program compiles none of its own source; its root binds the entry's
    /// `main` from the library, and only its entry module may (DD-0007).
    ///
    /// Collection and checking ask this for every module, and only the entry can answer, so a file is first matched
    /// against the entry: the source root and the excluded sources are resolved only for the entry itself.
    pub fn library_entry_module(&self, file: &Path) -> Option<Vec<String>> {
        if self.kind != UnitKind::Program || !self.program_entries.is_empty() || self.project_library.is_none() {
            return None;
        }
        let canonical = |path: &Path| path.canonicalize().ok();
        let file = canonical(file)?;
        if canonical(&self.source).as_ref() != Some(&file) {
            return None;
        }
        let root = canonical(&self.source_root)?;
        if !file.starts_with(&root)
            || self
                .excluded_sources
                .iter()
                .any(|source| canonical(source).as_ref() == Some(&file))
        {
            return None;
        }
        incan_frontend::module::logical_module_segments_from_file(&root, &file)
    }

    /// Hold this unit's map from each package it compiles or links to the native crate its producer recorded, for
    /// the rest of the unit's compile: the unit's own package first, then each Loaf, so a project's shared library
    /// names the crate the unit links for the package they share. A record that names no crate adds no entry.
    pub fn enter_linked_crates(&self) -> incan_loaf_names::LinkedCrates {
        let own = std::iter::once((&self.package, &self.native_crate));
        let loaves = self.loaves.iter().map(|loaf| (&loaf.name, &loaf.native_crate));
        incan_loaf_names::LinkedCrates::enter(
            own.chain(loaves)
                .filter(|(package, native)| !package.is_empty() && !native.is_empty())
                .map(|(package, native)| (package.clone(), native.clone()))
                .collect(),
        )
    }

    /// Read a unit description Oven wrote.
    pub fn read(path: &Path) -> CliResult<Self> {
        Self::read_with_bytes(path).map(|(unit, _)| unit)
    }

    /// Admit the unit and retain its exact input bytes for a compiler handoff's descriptor witness.
    pub fn read_with_bytes(path: &Path) -> CliResult<(Self, Vec<u8>)> {
        let bytes = internal_models_native::read_unit_document_bytes(path).map_err(|error| {
            CliError::failure(format!("cannot read the unit description {}: {error}", path.display()))
        })?;
        let unit = Self::parse(&bytes, path)?;
        Ok((unit, bytes))
    }

    /// Decode and validate a description, retaining its origin in schema and registration failures. Oven hands a
    /// compile the record's Crumb bytes; `oven describe-unit` prints the same record as COMIC text, which tools and
    /// tests pass on. Every client receives the same search-index merge and prepared-vocabulary admission checks.
    pub fn parse(bytes: &[u8], origin: &Path) -> CliResult<Self> {
        let record = if bytes.starts_with(b"CRMB") {
            internal_models_native::decode_unit_document(bytes)
        } else {
            std::str::from_utf8(bytes)
                .map_err(|error| error.to_string())
                .and_then(internal_models_native::read_unit_document_text)
        }
        .map_err(|error| CliError::failure(format!("{} is not a unit description: {error}", origin.display())))?;
        Self::from_record(record, origin)
    }

    /// Admit one decoded unit record: take its fields as the compiler's types, then validate and merge it.
    pub fn from_record(record: UnitRecord, origin: &Path) -> CliResult<Self> {
        let invalid = |error: String| CliError::failure(format!("{}: {error}", origin.display()));
        let mut unit = Self::taken(record).map_err(invalid)?;
        if let Some(registry) = &unit.registry_id {
            incan_semantics_core::record_identity::validate_record_registry_id(registry)
                .map_err(|error| CliError::failure(format!("{}: {error}", origin.display())))?;
        }
        if let Some(identity) = unit.record_package_identity() {
            identity
                .validate()
                .map_err(|error| CliError::failure(format!("{}: {error}", origin.display())))?;
        }
        unit.merge_search_index()?;
        if let Some(registration) = crate::loaf_publication::vocab::prepared_registration(&unit)? {
            registration
                .validate_descriptors()
                .map_err(|error| CliError::failure(error.to_string()))?;
        }
        Ok(unit)
    }

    /// Retain a persistent record namespace only when the unit declares both a registry and a scoped name.
    /// Scripts and packages without the released default registry key keep ordinary reflection without a selector.
    pub fn record_package_identity(&self) -> Option<incan_semantics_core::record_identity::RecordPackageIdentity> {
        if self.standalone_script || !self.package.contains('/') {
            return None;
        }
        Some(incan_semantics_core::record_identity::RecordPackageIdentity {
            registry_id: self.registry_id.as_ref()?.clone(),
            scoped_name: self.package.clone(),
        })
    }

    /// Explain why the admitted unit cannot supply a persistent declaration namespace.
    pub fn record_identity_absence(&self) -> Option<incan_semantics_core::record_identity::RecordIdentityAbsence> {
        use incan_semantics_core::record_identity::RecordIdentityAbsence;
        if self.standalone_script {
            Some(RecordIdentityAbsence::Script)
        } else if !self.package.contains('/') {
            Some(RecordIdentityAbsence::UnscopedPackage)
        } else if self.registry_id.is_none() {
            Some(RecordIdentityAbsence::MissingRegistryId)
        } else {
            None
        }
    }

    /// Keep the description's own directories in `own_search` and merge the search index it names into `search`.
    /// The merged list is sorted by its bytes without repeats, the order Oven writes a description's directories in.
    /// [`UnitDescription::read`] does this; a caller that decodes a description itself does it once afterward.
    pub fn merge_search_index(&mut self) -> CliResult<()> {
        self.own_search = self.search.clone();
        let Some(index) = &self.search_index else {
            return Ok(());
        };
        let mut merged = read_search_index(index)?;
        merged.extend(self.own_search.iter().cloned());
        merged.sort_by(|left, right| {
            left.as_os_str()
                .as_encoded_bytes()
                .cmp(right.as_os_str().as_encoded_bytes())
        });
        merged.dedup();
        self.search = merged;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::UnitDescription;

    /// Refuse a sparse unit file at the intake boundary before attempting to decode its contents.
    #[test]
    fn oversized_unit_file_is_refused_before_decoding() -> Result<(), Box<dyn std::error::Error>> {
        assert!(super::UnitKind::Program.is_executable());
        assert!(super::UnitKind::Test.is_executable());
        assert!(!super::UnitKind::Library.is_executable());
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("unit.crumb");
        std::fs::File::create(&path)?.set_len(65 * 1024 * 1024)?;
        let error = UnitDescription::read(&path)
            .err()
            .ok_or("oversized unit description was accepted")?;
        assert!(
            error.message.contains("unit description exceeds its byte limit"),
            "{}",
            error.message
        );
        Ok(())
    }
}
