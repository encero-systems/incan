//! The package-internal declaration family of a project's shared library (DD-0007).
//!
//! A project's shared library holds every module of its source root but its tests and root entry files, and only the
//! units of that same project link it: its programs and its tests. Those units are the library's own package, and a
//! caller in another module of the same package receives every default, private name and field a whole-program
//! compile gives it. The public family of the library's manifest carries what another package may see, as for any
//! Loaf; this family carries, beside it, what only the same package may see. It is written only for a project's shared
//! library and opened only by a unit that names that library as its project library, so another package's view of any
//! Loaf is unchanged, and a manifest without it is byte for byte what it was before the family existed.

use incan_semantics_core::CanonicalSymbolId;
use serde::{Deserialize, Serialize};

use super::{CanonicalIdentityExport, param_default_from_checked};
use crate::ast::{Declaration, MethodPartialDecl, Program, Spanned};
use crate::library_exports::{CheckedExportKind, CheckedMethod, CheckedNamedExport};
use crate::numeric_conversions::table_position;

/// Stable schema version of the package-internal section.
pub const PACKAGE_INTERNAL_SCHEMA_VERSION: u32 = 1;

/// What a project's shared library publishes for the units of its own package alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInternalExports {
    pub schema_version: u32,
    /// The parameters a unit of the same package may omit although the public family leaves them required.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_defaults: Vec<SourceDefaultExport>,
    /// The member partials of the library's classes and models; a member partial is never public, so the public
    /// family has no record of it, and a unit of the same package may still call it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_partials: Vec<MemberPartialExport>,
}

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
        }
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

    /// An empty package-only section omits its default inventory in the typed projection.
    #[test]
    fn a_section_without_source_defaults_serializes_as_the_empty_frame() -> Result<(), Box<dyn std::error::Error>> {
        let bytes = crate::library_manifest::fact_value::encode(&PackageInternalExports::new())?;
        let projected: serde_json::Value = crate::library_manifest::fact_value::decode(&bytes)?;
        assert!(projected.get("source_defaults").is_none());
        Ok(())
    }
}
