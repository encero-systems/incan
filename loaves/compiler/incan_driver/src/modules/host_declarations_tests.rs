//! An executable of the host-authority package compiled from its own sources checks the host declarations of those
//! sources.

use std::fs;
use std::path::Path;

use incan_lang::lang::stdlib::{HOST_AUTHORITY_PACKAGE, HostCapability};
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::authority::host_capability;

use super::collect_source_graph_reads;
use crate::session::CompilationSession;
use crate::unit::{UnitDescription, UnitKind};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A test unit of `package` whose entry is `src/main.incn` under `project`.
fn test_unit(project: &Path, package: &str) -> Result<UnitDescription, Box<dyn std::error::Error>> {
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
    let unit = test_unit(project, package)?;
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
    fs::write(
        sources.join("runtime/host/fs.incn"),
        "pub capability read:\n    description = \"Read files\"\n",
    )?;
    for (package, import) in [
        (HOST_AUTHORITY_PACKAGE, "from runtime.host.fs import read as file_read"),
        (
            HOST_AUTHORITY_PACKAGE,
            "from std.runtime.host.fs import read as file_read",
        ),
        ("app", "from runtime.host.fs import read as file_read"),
    ] {
        fs::write(
            sources.join("main.incn"),
            format!(
                r#"{import}

capability inspect:
    description = "Inspect files"
    requires = [file_read]

def main() -> None:
    pass
"#
            ),
        )?;
        for kind in [UnitKind::Program, UnitKind::Test] {
            check_host_identity(root.path(), package, kind)?;
        }
    }
    Ok(())
}

/// The selected source owner survives checking and an alias reference, while a foreign module spelling supplies no
/// reserved host identity. Ordinary entry declarations keep executable-local origins in either package.
fn check_host_identity(project: &Path, package: &str, kind: UnitKind) -> TestResult {
    let mut unit = test_unit(project, package)?;
    unit.kind = kind;
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    let (_, modules) = collect_source_graph_reads(unit.source.clone(), &session);
    let modules = modules.map_err(|failure| failure.render_human())?;
    let mut read = None;
    let mut required = None;
    let mut main = None;
    session
        .analyze_unit(&modules, None, &mut |_, checker| {
            for capability in checker.type_info().declarations.capabilities.values() {
                if capability.capability.declaration_name == "read" {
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
        .map_err(|failure| failure.render_human())?;
    let read = read.ok_or("the checked source has no read capability")?;
    assert_eq!(Some(&read), required.as_ref(), "an alias lost its declaration owner");
    assert_eq!(
        host_capability(&read),
        (package == HOST_AUTHORITY_PACKAGE).then_some(HostCapability::FileRead),
        "only the standard source owner supplies the reserved capability",
    );
    assert!(matches!(
        main.ok_or("the entry lost its local main")?.origin,
        SymbolOrigin::Module(_)
    ));
    Ok(())
}
