//! The package-internal declaration family of a project's shared library (DD-0007).
//!
//! A project's shared library holds every module of its source root but its tests and its root `lib.incn`, and only the
//! units of that same project link it: its programs and its tests. Those units are the library's own package, and a
//! caller in another module of the same package receives every default, private name and field a whole-program
//! compile gives it. The public family of the library's manifest carries what another package may see, as for any
//! Loaf; this family carries, beside it, what only the same package may see. It is written only for a project's shared
//! library and opened only by a unit that names that library as its project library, so another package's view of any
//! Loaf is unchanged, and a manifest without it is byte for byte what it was before the family existed.
//!
//! The family also lists the library's program entries: the `main` of each module that has one, with or without
//! `pub`. A program of the package whose entry module the library holds binds its entry's `main` from this list, and
//! only that program may; the name is no public export and no other module can import it.

use incan_semantics_core::CanonicalSymbolId;
use serde::{Deserialize, Serialize};

use super::{CanonicalIdentityExport, param_default_from_checked};
use crate::api_metadata::ApiFunction;
use crate::ast::{Declaration, MethodPartialDecl, Program, Spanned};
use crate::library_exports::{CheckedExportKind, CheckedMethod, CheckedNamedExport};
use crate::numeric_conversions::table_position;

/// Stable package-internal section schema. Version 3 retains literal exit-status refusals for linked entries.
pub const PACKAGE_INTERNAL_SCHEMA_VERSION: u32 = 3;

/// The first section version whose program entries certify literal exit-status validation. Older libraries rebuild.
pub const PROGRAM_ENTRIES_SCHEMA_VERSION: u32 = 3;

/// What a project's shared library publishes for the units of its own package alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageInternalExports {
    pub schema_version: u32,
    /// The parameters a unit of the same package may omit although the public family leaves them required.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_defaults: Vec<SourceDefaultExport>,
    /// The member partials of the library's classes and models; a member partial is never public, so the public
    /// family has no record of it, and a unit of the same package may still call it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_partials: Vec<MemberPartialExport>,
    /// The program entry of each library module that declares one, in module order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub program_entries: Vec<ProgramEntryExport>,
}

/// One module's program entry, its module-level `main`: the module, the checked identity of `main` and its
/// signature, declared as a public function's is, so the program that runs it types it as it types any linked call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgramEntryExport {
    pub module_path: Vec<String>,
    pub identity: CanonicalIdentityExport,
    pub function: ApiFunction,
    /// An out-of-range literal status in this entry; selection refuses it without reading its executable body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_exit_status: Option<i64>,
}

/// The refusal of a program whose selected entry module declares no `main`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("selected program has no main entrypoint")]
pub struct MissingProgramEntry;

/// One member partial, `capped = partial add(n=COUNT)` inside a class: the owner it belongs to, its name and identity,
/// the method it presets, and the indices of that method's parameters it presets. A unit of the same package binds it
/// as the target method with those parameters defaulted; each preset runs from the owner's retained partial frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberPartialExport {
    pub owner: CanonicalIdentityExport,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<CanonicalIdentityExport>,
    pub target: String,
    pub presets: Vec<u32>,
}

/// A default outside the compact expression vocabulary, such as an expression reading its module's static.
/// Current public omission flags retain these declaration-owned defaults too. This inventory also restores source
/// defaults when opening an older same-package contract that published them as required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDefaultExport {
    pub callable: CanonicalIdentityExport,
    pub parameter: u32,
}

impl PackageInternalExports {
    /// The section a project's shared library writes, before any package-internal fact is added to it.
    pub fn new() -> Self {
        Self {
            schema_version: PACKAGE_INTERNAL_SCHEMA_VERSION,
            source_defaults: Vec::new(),
            member_partials: Vec::new(),
            program_entries: Vec::new(),
        }
    }

    /// Add each module's program entry, in the order `entries` gives the modules.
    pub fn with_program_entries<'a>(mut self, entries: impl IntoIterator<Item = &'a ProgramEntryExport>) -> Self {
        self.program_entries.extend(entries.into_iter().cloned());
        self
    }

    /// The program entry of the library module `module_path`, if the library lists one. A section written before
    /// program entries existed lists none.
    pub fn program_entry(&self, module_path: &[String]) -> Option<&ProgramEntryExport> {
        self.program_entries
            .iter()
            .find(|entry| entry.module_path == module_path)
    }

    /// The program entry of the library module `module_path`, or the refusal a program whose entry module declares no
    /// `main` receives. A library check of a requested entry and the build of the program that links the library both
    /// ask this, so both refuse with the same words, which carry no source position.
    pub fn required_program_entry(&self, module_path: &[String]) -> Result<&ProgramEntryExport, MissingProgramEntry> {
        self.program_entry(module_path).ok_or(MissingProgramEntry)
    }

    /// The checked identity of each listed program entry. The library's executable surface publishes each one's frame
    /// beside its public declarations, outside its public index, so only the program that binds it reads it.
    pub fn program_entry_identities(&self) -> impl Iterator<Item = CanonicalSymbolId> + '_ {
        self.program_entries.iter().filter_map(|entry| entry.identity.hydrate())
    }

    /// Inventory source defaults outside the compact expression vocabulary for same-package contract compatibility.
    /// Current public omission flags do not depend on this inventory.
    pub fn with_source_defaults(mut self, package: &str, exports: &[CheckedNamedExport]) -> Self {
        for export in exports {
            let CheckedExportKind::Function(function) = &export.kind else {
                continue;
            };
            let Some(callable) = export
                .identity
                .canonical
                .as_ref()
                .and_then(|identity| CanonicalIdentityExport::from_canonical(package, identity))
            else {
                continue;
            };
            if function.param_defaults.is_empty() {
                continue;
            }
            for (index, param) in function.params.iter().enumerate() {
                let carried = function
                    .param_defaults
                    .get(index)
                    .and_then(Option::as_ref)
                    .and_then(param_default_from_checked);
                if param.has_default && carried.is_none() {
                    // The section records a parameter in 32 bits, and no callable has a parameter past that range.
                    let Ok(parameter) = u32::try_from(index) else {
                        break;
                    };
                    self.source_defaults.push(SourceDefaultExport {
                        callable: callable.clone(),
                        parameter,
                    });
                }
            }
        }
        self
    }

    /// Add each member partial of `program`'s classes and models whose owner `exports` publishes.
    pub fn with_member_partials(mut self, package: &str, program: &Program, exports: &[CheckedNamedExport]) -> Self {
        for declaration in &program.declarations {
            let (owner, partials) = match &declaration.node {
                Declaration::Class(class) => (&class.name, &class.method_partials),
                Declaration::Model(model) => (&model.name, &model.method_partials),
                _ => continue,
            };
            let Some((identity, methods)) = exports.iter().find_map(|export| match &export.kind {
                CheckedExportKind::Class(class) if &class.name == owner => {
                    Some((export.identity.canonical.as_ref()?, &class.methods))
                }
                CheckedExportKind::Model(model) if &model.name == owner => {
                    Some((export.identity.canonical.as_ref()?, &model.methods))
                }
                _ => None,
            }) else {
                continue;
            };
            let Some(owner) = CanonicalIdentityExport::from_canonical(package, identity) else {
                continue;
            };
            for partial in partials {
                if let Some(record) = member_partial(package, &owner, methods, partial) {
                    self.member_partials.push(record);
                }
            }
        }
        self
    }

    /// The parameters of the callable `identity` a unit of the same package may omit.
    pub fn omittable_parameters<'a>(&'a self, identity: &'a CanonicalSymbolId) -> impl Iterator<Item = usize> + 'a {
        self.source_defaults
            .iter()
            .filter(|default| default.callable.represents(identity))
            .map(|default| table_position(default.parameter))
    }

    /// Whether a consuming unit may open the package-internal section of the library named `library`: only a unit
    /// whose project library is that library, which is to say a unit of the same package.
    pub fn opened_by(consumer_project_library: Option<&str>, library: &str) -> bool {
        consumer_project_library == Some(library)
    }
}

/// The record of one member partial of `owner`, from its target among the owner's checked `methods`.
fn member_partial(
    package: &str,
    owner: &CanonicalIdentityExport,
    methods: &[CheckedMethod],
    partial: &Spanned<MethodPartialDecl>,
) -> Option<MemberPartialExport> {
    let target = methods.iter().find(|method| method.name == partial.node.target)?;
    let presets = partial
        .node
        .args
        .iter()
        .map(|arg| {
            target
                .params
                .iter()
                .position(|param| param.name.as_deref() == Some(arg.name.as_str()))
                .and_then(|index| u32::try_from(index).ok())
        })
        .collect::<Option<Vec<_>>>()?;
    let identity = methods
        .iter()
        .find(|method| method.name == partial.node.name)
        .or(Some(target))
        .and_then(|method| method.canonical.as_ref())
        .and_then(|identity| CanonicalIdentityExport::from_canonical(package, identity));
    Some(MemberPartialExport {
        owner: owner.clone(),
        name: partial.node.name.clone(),
        identity,
        target: partial.node.target.clone(),
        presets,
    })
}

impl Default for PackageInternalExports {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::PackageInternalExports;
    use crate::library_manifest::LibraryManifest;

    /// Omitted package internals remain absent after a compiled interface's checked facts are admitted.
    #[test]
    fn a_publication_without_package_internals_stays_public() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = LibraryManifest::new("provider", "0.1.0");
        assert!(manifest.round_trip_checked_interface()?.package_internal.is_none());
        Ok(())
    }

    /// Retain the package-only section alongside the same public export surface.
    #[test]
    fn a_project_library_section_round_trips_and_leaves_the_public_part_unchanged()
    -> Result<(), Box<dyn std::error::Error>> {
        let public = LibraryManifest::new("demo_project_library", "0.1.0");
        let mut internal = public.clone();
        internal.package_internal = Some(PackageInternalExports::new());
        let read = internal.round_trip_checked_interface()?;
        assert_eq!(read.package_internal, Some(PackageInternalExports::new()));
        assert_eq!(read.exports, public.exports);
        Ok(())
    }

    #[test]
    fn only_a_unit_of_the_same_package_opens_the_section() {
        let library = "demo_project_library";
        let opened = [Some(library), None, Some("other_project_library")]
            .iter()
            .filter(|consumer| PackageInternalExports::opened_by(**consumer, library))
            .count();
        assert_eq!(opened, 1);
    }

    /// Check `source` as the module `helpers` of the project library `demo_project_library` and collect its exports.
    fn checked_exports(source: &str) -> Vec<crate::library_exports::CheckedNamedExport> {
        let tokens = crate::lexer::lex(source).unwrap_or_default();
        let program = crate::parser::parse(&tokens).ok();
        let mut checker = crate::typechecker::TypeChecker::new();
        checker.set_current_package_identity(Some("demo_project_library".into()));
        checker.set_current_module_path(Some(vec!["helpers".to_owned()]));
        let Some(program) = program.filter(|program| checker.check_test_program(program).is_ok()) else {
            return Vec::new();
        };
        crate::library_exports::collect_checked_public_exports(&program, &checker)
    }

    /// Round-trip the source-only defaults through the typed shared-library contract.
    #[test]
    fn a_project_library_lists_each_default_its_public_family_leaves_required_and_no_other() -> Result<(), String> {
        let exports = checked_exports(
            "pub static ITEMS: list[int] = [1, 2]\n\n\npub def has(flag: bool = ITEMS.contains(2)) -> bool:\n    return flag\n\n\npub def size(n: int = len(ITEMS)) -> int:\n    return n\n\n\npub def take(n: int = 3, m: int = 4) -> int:\n    return n + m\n",
        );
        assert!(!exports.is_empty());
        let section = PackageInternalExports::new().with_source_defaults("demo_project_library", &exports);
        let listed = section
            .source_defaults
            .iter()
            .map(|default| (default.callable.declaration_name.as_str(), default.parameter))
            .collect::<Vec<_>>();
        assert_eq!(listed, [("has", 0), ("size", 0)]);
        let has = exports
            .iter()
            .find(|export| export.name == "has")
            .and_then(|export| export.identity.canonical.clone());
        assert!(has.is_some_and(|identity| section.omittable_parameters(&identity).count() == 1));
        let metadata = crate::library_manifest::LibraryContractMetadata::default();
        let contract = crate::typechecker::contract_projection::encode(&metadata, Some(&section))?;
        let decoded = crate::typechecker::contract_projection::decode(&contract)?.ok_or("missing typed contract")?;
        assert_eq!(decoded.package_internal, Some(section));
        Ok(())
    }

    #[test]
    fn a_project_library_lists_each_member_partial_of_its_classes_with_its_presets() {
        let source = "pub static COUNT: int = 3\n\n\npub class Box:\n    pub v: int\n\n    pub def add(self, n: int, m: int = 1) -> int:\n        return n + m + self.v\n\n    capped = partial add(n=COUNT)\n";
        let tokens = crate::lexer::lex(source).unwrap_or_default();
        let program = crate::parser::parse(&tokens).ok();
        assert!(program.is_some());
        let exports = checked_exports(source);
        let section = program.map(|program| {
            PackageInternalExports::new().with_member_partials("demo_project_library", &program, &exports)
        });
        let listed = section
            .iter()
            .flat_map(|section| section.member_partials.iter())
            .map(|partial| {
                (
                    partial.owner.declaration_name.as_str(),
                    partial.name.as_str(),
                    partial.target.as_str(),
                    partial.presets.clone(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(listed, [("Box", "capped", "add", vec![0])]);
        let manifest =
            crate::library_manifest::LibraryManifest::from_checked_exports("demo_project_library", "0.1.0", &exports);
        let flags = manifest
            .exports
            .classes
            .iter()
            .find(|class| class.name == "Box")
            .and_then(|class| class.methods.iter().find(|method| method.name == "capped"))
            .map(|method| {
                method
                    .params
                    .iter()
                    .map(|parameter| parameter.has_default)
                    .collect::<Vec<_>>()
            });
        assert_eq!(flags, Some(vec![false, true]));
    }

    /// A module's `main` without `pub` is the library's program entry for that module, and still no public export
    /// and no API declaration.
    #[test]
    fn a_project_library_lists_a_private_main_as_its_modules_program_entry_and_publishes_it_nowhere_else()
    -> Result<(), String> {
        let source = "pub def shown() -> int:\n    return 1\n\n\ndef main() -> None:\n    println(shown())\n";
        let tokens = crate::lexer::lex(source).unwrap_or_default();
        let program = crate::parser::parse(&tokens).map_err(|_| "unparsed entry module")?;
        let mut checker = crate::typechecker::TypeChecker::new();
        checker.set_current_package_identity(Some("demo_project_library".into()));
        checker.set_current_module_path(Some(vec!["app".to_owned()]));
        checker
            .check_test_program(&program)
            .map_err(|_| "unchecked entry module")?;
        let exports = crate::library_exports::collect_checked_public_exports(&program, &checker);
        let names = exports.iter().map(|export| export.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names, ["shown"]);
        let api = crate::api_metadata::collect_checked_api_metadata(&program, &checker, vec!["app".to_owned()]);
        assert_eq!(api.declarations.len(), 1);
        let entry = crate::api_metadata::checked_program_entry(
            &program,
            &checker,
            "demo_project_library",
            vec!["app".to_owned()],
        )
        .ok_or("no program entry")?;
        assert_eq!(
            (entry.function.name.as_str(), entry.identity.declaration_name.as_str()),
            ("main", "main")
        );
        let mut entry = entry;
        entry.invalid_exit_status = Some(4294967296);
        let section = PackageInternalExports::new().with_program_entries([&entry]);
        assert!(section.program_entry(&["app".to_owned()]).is_some());
        assert!(section.program_entry(&["other".to_owned()]).is_none());
        let metadata = crate::library_manifest::LibraryContractMetadata::default();
        let contract = crate::typechecker::contract_projection::encode(&metadata, Some(&section))?;
        let decoded = crate::typechecker::contract_projection::decode(&contract)?.ok_or("missing typed contract")?;
        assert_eq!(decoded.package_internal, Some(section));
        Ok(())
    }

    /// Publish the project library `demo_project_library` holding the entry module `app`, whose `main` has no `pub`,
    /// with `section_version` as its package-internal section's version, and index it in `directory`.
    fn indexed_entry_library(
        directory: &std::path::Path,
        section_version: u32,
    ) -> Result<std::sync::Arc<crate::loaf_index::LoafIndex>, Box<dyn std::error::Error>> {
        let library = "demo_project_library";
        let module = vec!["app".to_owned()];
        let source = "pub def shown() -> int:\n    return 1\n\n\ndef main() -> None:\n    println(shown())\n";
        let program = crate::parser::parse(&crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?)
            .map_err(|errors| format!("{errors:?}"))?;
        let mut checker = crate::typechecker::TypeChecker::new();
        checker.set_current_package_identity(Some(library.into()));
        checker.set_current_module_path(Some(module.clone()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let exports = crate::library_exports::collect_checked_public_exports(&program, &checker);
        let mut api = crate::api_metadata::CheckedApiMetadataPackage {
            schema_version: crate::api_metadata::CHECKED_API_METADATA_SCHEMA_VERSION,
            package: None,
            modules: vec![crate::api_metadata::collect_checked_api_metadata(
                &program,
                &checker,
                module.clone(),
            )],
            public_namespaces: Vec::new(),
        };
        crate::api_metadata::materialize_checked_api_public_namespaces(&mut api)?;
        let entry = crate::api_metadata::checked_program_entry(&program, &checker, library, module.clone())
            .ok_or("no program entry")?;
        let mut manifest = LibraryManifest::new(library, "0.1.0");
        manifest
            .contract_metadata
            .identity_graph
            .extend_checked_api_exports(library, &api, &[(module, exports)])?;
        manifest.contract_metadata.api = Some(api);
        let mut section = PackageInternalExports::new();
        section.schema_version = section_version;
        if section_version >= super::PROGRAM_ENTRIES_SCHEMA_VERSION {
            section = section.with_program_entries([&entry]);
        }
        manifest.package_internal = Some(section);
        let stem = incan_loaf_names::artifact_stem(library);
        manifest.write_checked_interface(&directory.join(format!("{stem}.incnlib")))?;
        Ok(std::sync::Arc::new(crate::loaf_index::LoafIndex::deferred([(
            library.to_owned(),
            library.to_owned(),
            directory.to_owned(),
            false,
        )])?))
    }

    /// Check the generated root of a program whose entry is `app`, as a unit naming `project_library`, against the
    /// library in `loaves`, and return the refusals.
    fn check_program_root(
        loaves: &std::sync::Arc<crate::loaf_index::LoafIndex>,
        project_library: Option<&str>,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let source = "from pub::demo_project_library.app import main\n";
        let program = crate::parser::parse(&crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?)
            .map_err(|errors| format!("{errors:?}"))?;
        let mut checker = crate::typechecker::TypeChecker::new();
        checker.set_current_package_identity(Some("demo_program".into()));
        checker.set_current_module_path(Some(vec!["app".to_owned()]));
        checker.set_project_library(project_library.map(str::to_owned));
        checker.set_program_entry_module(Some(vec!["app".to_owned()]));
        checker.set_loaves(std::sync::Arc::clone(loaves));
        Ok(match checker.check_test_program(&program) {
            Ok(_) => Vec::new(),
            Err(errors) => errors.iter().map(|error| format!("{error:?}")).collect(),
        })
    }

    /// Only a program of the library's own package binds its entry's `main` without `pub`; a program of another package
    /// is refused with the ordinary message, and a library built before it listed program entries is refused with the
    /// advice to rebuild it.
    #[test]
    fn a_program_binds_its_private_entry_main_from_its_own_project_library_only()
    -> Result<(), Box<dyn std::error::Error>> {
        let current = tempfile::tempdir()?;
        let loaves = indexed_entry_library(current.path(), super::PACKAGE_INTERNAL_SCHEMA_VERSION)?;
        assert_eq!(
            check_program_root(&loaves, Some("demo_project_library"))?,
            Vec::<String>::new()
        );
        let foreign = check_program_root(&loaves, None)?;
        assert!(
            foreign.iter().any(|error| error.contains("is not exported by")),
            "{foreign:?}"
        );
        let older = tempfile::tempdir()?;
        let loaves = indexed_entry_library(older.path(), 1)?;
        let stale = check_program_root(&loaves, Some("demo_project_library"))?;
        assert!(
            stale.iter().any(|error| error.contains("Rebuild the project library")),
            "{stale:?}"
        );
        Ok(())
    }

    /// A section written before program entries existed reads as one that lists none.
    #[test]
    fn a_version_one_section_lists_no_program_entries() -> Result<(), String> {
        let mut section = PackageInternalExports::new();
        section.schema_version = 1;
        let metadata = crate::library_manifest::LibraryContractMetadata::default();
        let contract = crate::typechecker::contract_projection::encode(&metadata, Some(&section))?;
        let decoded = crate::typechecker::contract_projection::decode(&contract)?
            .and_then(|contract| contract.package_internal)
            .ok_or("missing package-internal section")?;
        assert_eq!(decoded.schema_version, 1);
        assert!(decoded.program_entry(&["main".to_owned()]).is_none());
        Ok(())
    }

    /// An empty package-only section omits its default inventory in the typed projection.
    #[test]
    fn a_section_without_source_defaults_projects_no_default_inventory() -> Result<(), Box<dyn std::error::Error>> {
        let fields = internal_models_native::library_fact_values::project(&PackageInternalExports::new())?;
        let projected: serde_json::Value = internal_models_native::library_fact_values::restore(fields)?;
        assert!(projected.get("source_defaults").is_none());
        Ok(())
    }
}
