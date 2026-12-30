//! An executable of the host-authority package compiled from its own sources checks the host declarations of those
//! sources. Declaration policy paths under the reserved host namespace are refused for other owners.

use std::fs;
use std::path::Path;

use incan_lang::lang::stdlib::{HOST_AUTHORITY_PACKAGE, HostCapability};
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::authority::{
    CapabilityGrantDeclaration, GrantCatalog, capability_policy_path, host_capability,
};

use super::collect_source_graph_reads;
use crate::session::CompilationSession;
use crate::unit::{UnitDescription, UnitKind};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A test unit of `package` whose entry is `src/main.incn` under `project`.
fn host_unit(project: &Path, package: &str) -> Result<UnitDescription, Box<dyn std::error::Error>> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let record = internal_models_native::UnitRecord {
        kind: "test".into(),
        source: text(&project.join("src/main.incn")),
        project_root: text(project),
        source_root: text(&project.join("src")),
        package: package.into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        ..Default::default()
    };
    Ok(UnitDescription::from_record(record, &project.join("main.unit"))?)
}

/// The host declaration module the collection of `package`'s entry admitted, as module segments, if any.
fn collected_host_module(project: &Path, package: &str) -> Result<Option<Vec<String>>, Box<dyn std::error::Error>> {
    let unit = host_unit(project, package)?;
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    let (reads, collected) = collect_source_graph_reads(unit.source.clone(), &session);
    let modules = collected.map_err(|failure| failure.render_human())?;
    let host = project.join("src/runtime/host/fs.incn");
    let found = modules.iter().find(|module| module.file_path == host);
    if let Some(module) = found {
        assert!(
            module.source.contains("checkout_only"),
            "the collected module is not the checkout's source"
        );
        assert!(
            reads.read.contains(&host),
            "the host module's read is not part of the graph's identity"
        );
    }
    Ok(found.map(|module| module.path_segments.clone()))
}

/// The entry imports no host module, and the checkout's `host.fs` declares a capability no installed package has: the
/// test unit of the host-authority package checks that module from these sources, a unit of any other package does
/// not reach it.
#[test]
fn a_host_package_test_checks_the_host_declarations_of_its_own_sources() -> TestResult {
    let root = tempfile::tempdir()?;
    let sources = root.path().join("src");
    fs::create_dir_all(sources.join("runtime/host"))?;
    fs::write(sources.join("main.incn"), "def main() -> None:\n    println(\"one\")\n")?;
    fs::write(
        sources.join("runtime/host/fs.incn"),
        "pub capability checkout_only:\n    description = \"Only in this checkout\"\n",
    )?;
    let segments = collected_host_module(root.path(), HOST_AUTHORITY_PACKAGE)?;
    assert_eq!(
        segments,
        Some(vec!["runtime".to_owned(), "host".to_owned(), "fs".to_owned()])
    );
    assert_eq!(collected_host_module(root.path(), "app")?, None);

    // ---- Checked identities and imported references ----
    fs::write(sources.join("runtime.incn"), "\"\"\"Runtime modules.\"\"\"\n")?;
    fs::write(
        sources.join("runtime/host.incn"),
        "\"\"\"Host capability modules.\"\"\"\n",
    )?;
    fs::write(
        sources.join("runtime/host/fs.incn"),
        "pub capability read:\n    description = \"Read files\"\n",
    )?;
    check_reference_routes(root.path())?;
    check_reference_shadow(root.path())?;
    check_reserved_paths(root.path())?;
    check_reference_refusals(root.path())?;
    Ok(())
}

/// Imported namespace aliases and source re-export links all select the declaring capability for both executable units.
fn check_reference_routes(project: &Path) -> TestResult {
    let sources = project.join("src");
    fs::write(
        sources.join("runtime/bridge.incn"),
        "pub from runtime.host.fs import read\n",
    )?;
    let mut reference_errors = Vec::new();
    for (package, import, requirement) in [
        (
            HOST_AUTHORITY_PACKAGE,
            "from runtime.host.fs import read as file_read",
            "file_read",
        ),
        (
            HOST_AUTHORITY_PACKAGE,
            "from std.runtime.host.fs import read as file_read",
            "file_read",
        ),
        ("app", "from runtime.host.fs import read as file_read", "file_read"),
        ("std/web", "from runtime.host.fs import read as file_read", "file_read"),
        (HOST_AUTHORITY_PACKAGE, "from runtime import host", "host.fs.read"),
        (HOST_AUTHORITY_PACKAGE, "from std.runtime import host", "host.fs.read"),
        (HOST_AUTHORITY_PACKAGE, "import runtime.host.fs", "runtime.host.fs.read"),
        (
            HOST_AUTHORITY_PACKAGE,
            "import std.runtime.host.fs",
            "std.runtime.host.fs.read",
        ),
        (HOST_AUTHORITY_PACKAGE, "from runtime import host as h", "h.fs.read"),
        (HOST_AUTHORITY_PACKAGE, "from std.runtime import host as h", "h.fs.read"),
        (
            HOST_AUTHORITY_PACKAGE,
            "from std.runtime.prelude import host as h",
            "h.fs.read",
        ),
        (
            HOST_AUTHORITY_PACKAGE,
            "import std.runtime.prelude as rt",
            "rt.host.fs.read",
        ),
        ("app", "from runtime import host as h", "h.fs.read"),
        ("std/web", "from runtime import host as h", "h.fs.read"),
        (HOST_AUTHORITY_PACKAGE, "import runtime as rt", "rt.host.fs.read"),
        (HOST_AUTHORITY_PACKAGE, "import std.runtime as rt", "rt.host.fs.read"),
        ("app", "import runtime as rt", "rt.host.fs.read"),
        (HOST_AUTHORITY_PACKAGE, "import runtime.host as h", "h.fs.read"),
        ("app", "import runtime.host as h", "h.fs.read"),
        (
            HOST_AUTHORITY_PACKAGE,
            "from runtime.host import fs as files",
            "files.read",
        ),
        ("app", "from runtime.host import fs as files", "files.read"),
        (HOST_AUTHORITY_PACKAGE, "import runtime.host.fs as files", "files.read"),
        (
            HOST_AUTHORITY_PACKAGE,
            "from runtime import bridge as files",
            "files.read",
        ),
        ("app", "from runtime import bridge as files", "files.read"),
    ] {
        fs::write(
            sources.join("main.incn"),
            format!(
                r#"{import}

capability inspect:
    description = "Inspect files"
    requires = [{requirement}]

def main() -> None:
    pass
"#
            ),
        )?;
        for kind in [UnitKind::Program, UnitKind::Test] {
            if let Err(error) = check_host_identity(project, package, kind) {
                reference_errors.push(format!("{import}; {requirement}; {package}; {kind:?}: {error}"));
            }
        }
    }
    if reference_errors.is_empty() {
        Ok(())
    } else {
        Err(reference_errors.join("\n").into())
    }
}

/// A lexical module alias wins over another collected module with the same spelling.
fn check_reference_shadow(project: &Path) -> TestResult {
    let sources = project.join("src");
    fs::create_dir(sources.join("h"))?;
    fs::write(
        sources.join("h/fs.incn"),
        "pub capability read:\n    description = \"Another owner\"\n",
    )?;
    fs::write(
        sources.join("main.incn"),
        r#"from runtime import host as h
import h.fs as other

capability inspect:
    description = "Inspect files"
    requires = [h.fs.read]

def main() -> None:
    pass
"#,
    )?;
    for kind in [UnitKind::Program, UnitKind::Test] {
        check_host_identity(project, HOST_AUTHORITY_PACKAGE, kind)?;
    }
    Ok(())
}

/// The canonical policy prefix is reserved, while a folder named host within another owner is ordinary source.
fn check_reserved_paths(project: &Path) -> TestResult {
    let sources = project.join("src");
    // ---- Only the actual policy namespace is reserved ----
    fs::create_dir_all(sources.join("host"))?;
    fs::write(
        sources.join("host/fs.incn"),
        "pub capability read:\n    description = \"Read files\"\n",
    )?;
    fs::write(
        sources.join("main.incn"),
        "from host.fs import read\n\ndef main() -> None:\n    pass\n",
    )?;
    for (kind, package, standalone, reserved_path) in [
        (UnitKind::Program, "app", false, None),
        (UnitKind::Program, "app", true, Some("host.fs.read")),
        (UnitKind::Program, "host", false, Some("host.host.fs.read")),
        (UnitKind::Test, "app", false, Some("host.fs.read")),
        (UnitKind::Library, "host", false, Some("host.host.fs.read")),
        (UnitKind::Library, "foreign", false, None),
        (UnitKind::Library, "hosted", false, None),
    ] {
        let mut unit = host_unit(project, package)?;
        unit.kind = kind;
        unit.standalone_script = standalone;
        let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
        let (_, modules) = collect_source_graph_reads(unit.source.clone(), &session);
        let modules = modules.map_err(|failure| failure.render_human())?;
        let owner = (kind == UnitKind::Library).then_some(package);
        let mut declaration = None;
        let result = session.analyze_unit(&modules, owner, &mut |module, checker| {
            if module.path_segments == ["host", "fs"] {
                declaration = checker
                    .type_info()
                    .declarations
                    .capabilities
                    .values()
                    .find(|capability| capability.capability.declaration_name == "read")
                    .map(|capability| capability.capability.clone());
            }
        });
        if let Some(path) = reserved_path {
            let failure = match result {
                Ok(_) => return Err("a foreign declaration under host.* was accepted".into()),
                Err(failure) => failure.render_human(),
            };
            assert!(failure.contains(path), "{failure}");
            assert!(failure.contains("reserved"), "{failure}");
        } else {
            result.map_err(|failure| failure.render_human())?;
            if kind == UnitKind::Program && package == "app" && !standalone {
                let identity = declaration.ok_or("the program lost its host/fs read declaration")?;
                assert_eq!(capability_policy_path(&identity), "app.host.fs.read");
                assert_eq!(host_capability(&identity), None);
                let mut catalog = GrantCatalog::default();
                catalog.insert(CapabilityGrantDeclaration {
                    identity,
                    scope: Default::default(),
                })?;
                assert!(catalog.resolve("app.host.fs.read", project).is_ok());
                assert!(catalog.resolve("host.fs.read", project).is_err());
            }
        }
    }
    Ok(())
}

/// Missing modules, missing members and ordinary values fail closed at the checked requirement reference.
fn check_reference_refusals(project: &Path) -> TestResult {
    let sources = project.join("src");
    fs::write(sources.join("runtime/host/fs.incn"), "pub const value: int = 1\n")?;
    fs::write(
        sources.join("h/fs.incn"),
        "pub capability missing:\n    description = \"Another owner\"\n",
    )?;
    for requirement in ["h.missing.read", "h.fs.missing", "h.fs.value"] {
        fs::write(
            sources.join("main.incn"),
            format!(
                "from runtime import host as h\nimport h.fs as other\n\ncapability inspect:\n    description = \"Inspect files\"\n    requires = [{requirement}]\n\ndef main() -> None:\n    pass\n"
            ),
        )?;
        for kind in [UnitKind::Program, UnitKind::Test] {
            let mut unit = host_unit(project, HOST_AUTHORITY_PACKAGE)?;
            unit.kind = kind;
            let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
            let (_, modules) = collect_source_graph_reads(unit.source.clone(), &session);
            let modules = modules.map_err(|failure| failure.render_human())?;
            let Err(failure) = session.analyze_unit(&modules, None, &mut |_, _| {}) else {
                return Err(format!("{requirement}: an invalid capability reference was accepted").into());
            };
            let rendered = failure.render_human();
            assert!(rendered.contains(requirement), "{rendered}");
            assert!(rendered.contains("capability"), "{rendered}");
        }
    }
    Ok(())
}

/// The selected source owner survives each reference route, while a foreign module spelling supplies no
/// reserved host identity. Manifest source programs retain their declared package, while test entries stay local.
fn check_host_identity(project: &Path, package: &str, kind: UnitKind) -> TestResult {
    let mut unit = host_unit(project, package)?;
    unit.kind = kind;
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    let (_, modules) = collect_source_graph_reads(unit.source.clone(), &session);
    let modules = modules.map_err(|failure| failure.render_human())?;
    let mut read = None;
    let mut required = None;
    let mut main = None;
    let mut namespace_context = String::new();
    session
        .analyze_unit(&modules, None, &mut |module, checker| {
            if module.file_path == unit.source {
                let host = checker.symbols.lookup("host").and_then(|id| checker.symbols.get(id));
                namespace_context = format!(
                    "host={host:?}; capability modules={:?}",
                    checker.dependency_direct_member_identities.keys(),
                );
            }
            for capability in checker.type_info().declarations.capabilities.values() {
                if capability.capability.declaration_name == "read" && module.path_segments == ["runtime", "host", "fs"]
                {
                    read = Some(capability.capability.clone());
                } else if capability.capability.declaration_name == "inspect" {
                    required = capability.requires.first().cloned();
                }
            }
            for (_, identity) in checker.symbols.local_declaration_identities() {
                if identity.declaration_name == "main" {
                    main = Some(identity.clone());
                }
            }
        })
        .map_err(|failure| format!("{}; {namespace_context}", failure.render_human()))?;
    let read = read.ok_or("the checked source has no read capability")?;
    assert_eq!(
        Some(&read),
        required.as_ref(),
        "a capability reference lost its declaration owner"
    );
    assert_eq!(
        host_capability(&read),
        (package == HOST_AUTHORITY_PACKAGE).then_some(HostCapability::FileRead),
        "only the standard source owner supplies the reserved capability",
    );
    if package == "std/web" {
        assert!(matches!(read.origin, SymbolOrigin::Package { ref library, .. } if library == package));
    }
    let main = main.ok_or("the entry lost its local main")?;
    match kind {
        UnitKind::Program => assert!(matches!(main.origin,
            SymbolOrigin::Package { library, module_path } if library == package && module_path == ["main"])),
        UnitKind::Test => assert!(matches!(main.origin, SymbolOrigin::Module(path) if path == ["main"])),
        UnitKind::Library => return Err("host reference fixture selected a library entry".into()),
    }
    Ok(())
}
