//! Source graph receipt tests exercise the compiler’s ordinary module collection.

use super::{
    SourceFileSurface, collect_document_modules, collect_source_graph_reads, source_file_surface, source_identity_key,
};
use crate::session::CompilationSession;
use crate::unit::UnitDescription;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A program unit whose entry is `src/main.incn` under `project`, reaching no Loaf.
pub(crate) fn unit(project: &Path) -> Result<UnitDescription, Box<dyn std::error::Error>> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let record = internal_models_native::UnitRecord {
        kind: "program".into(),
        source: text(&project.join("src/main.incn")),
        project_root: text(project),
        source_root: text(&project.join("src")),
        package: "app".into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        ..Default::default()
    };
    Ok(UnitDescription::from_record(record, &project.join("main.unit"))?)
}

/// The surface a collection recorded for the file named `name`.
fn recorded<'a>(surfaces: &'a [SourceFileSurface], name: &str) -> Result<&'a SourceFileSurface, String> {
    surfaces
        .iter()
        .find(|surface| surface.path.ends_with(name))
        .ok_or_else(|| format!("the collection recorded no surface for {name}"))
}

/// A file's surface is what its graph's collection found for it: the modules its imports resolved to and the paths
/// their lookups probed. Collecting the one file again finds the same surface, also after an edit that keeps its
/// imports, and a different one after an edit that changes them. Standard namespace children must also remain in the
/// checking dependency graph that discovery admitted.
#[test]
fn a_file_s_surface_is_what_its_collection_found_and_survives_a_body_edit() -> TestResult {
    let root = tempfile::tempdir()?;
    let sources = root.path().join("src");
    fs::create_dir_all(&sources)?;
    fs::write(
        sources.join("main.incn"),
        "from helper import value\nfrom helper import value as same_value\n\ndef main() -> None:\n    println(\"one\")\n",
    )?;
    fs::write(sources.join("helper.incn"), "def value() -> int:\n    return 1\n")?;
    fs::write(sources.join("other.incn"), "def thing() -> int:\n    return 0\n")?;
    let unit = unit(root.path())?;
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    super::SOURCE_IDENTITY_QUERIES.with(|queries| queries.set(0));
    let (reads, collected) = collect_source_graph_reads(unit.source.clone(), &session);
    collected.map_err(|failure| failure.render_human())?;
    assert_eq!(reads.surfaces.len(), reads.read.len());
    let helper = recorded(&reads.surfaces, "helper.incn")?.clone();
    let entry = recorded(&reads.surfaces, "main.incn")?;
    assert_eq!(entry.modules.len(), 2);
    assert!(entry.modules[0].ends_with("helper.incn"));
    assert_eq!(entry.modules[0], entry.modules[1]);
    assert!(helper.modules.is_empty());
    let lookups = super::SOURCE_IDENTITY_QUERIES.with(std::cell::Cell::get);
    assert!(
        (1..=reads.read.len()).contains(&lookups),
        "collection read {} distinct sources and queried {lookups} physical identities",
        reads.read.len()
    );
    let collect =
        |path: &Path| source_file_surface(path.to_path_buf(), &session).map_err(|failure| failure.render_human());
    assert_eq!(collect(&helper.path)?.0, helper);
    fs::write(&helper.path, "def value() -> int:\n    return 2\n")?;
    assert_eq!(collect(&helper.path)?.0, helper, "a body edit changed the surface");
    fs::write(
        &helper.path,
        "from other import thing\n\ndef value() -> int:\n    return thing()\n",
    )?;
    let changed = collect(&helper.path)?.0;
    assert_ne!(changed, helper, "a new import kept the surface");
    assert!(changed.modules[0].ends_with("other.incn"));

    // ---- Standard namespace checking dependencies ----
    // Namespace and direct member imports keep the same child provider; a mixed import also needs its facade.
    let compression = sources.join("compression");
    fs::create_dir(&compression)?;
    fs::write(compression.join("prelude.incn"), "pub const VALUE: int = 1\n")?;
    fs::write(
        compression.join("brotli.incn"),
        "pub def value() -> int:\n    return 2\n",
    )?;
    let mut standard = unit;
    standard.package = incan_lang::lang::stdlib::find_namespace("compression")
        .and_then(|namespace| namespace.package)
        .ok_or("compression has no owning standard package")?
        .to_owned();
    let session = CompilationSession::for_formatting(&standard).map_err(|error| error.message)?;
    for (imports, call, expected) in [
        ("from std.compression import brotli\n", "brotli.value()", 1),
        ("from std.compression import VALUE, brotli\n", "brotli.value()", 2),
        ("from std.compression import brotli as codec\n", "codec.value()", 1),
        (
            "from std.compression import VALUE, brotli as codec\n",
            "codec.value()",
            2,
        ),
        ("from std.compression.brotli import value\n", "value()", 1),
    ] {
        fs::write(
            sources.join("main.incn"),
            format!("{imports}\ndef main() -> int:\n    return {call}\n"),
        )?;
        let (_, collected) = collect_source_graph_reads(standard.source.clone(), &session);
        let modules = collected.map_err(|failure| failure.render_human())?;
        let entry = modules
            .iter()
            .position(|module| module.path_segments == ["main"])
            .ok_or("the standard test has no entry module")?;
        let dependencies = super::SourceModuleImports::new(&modules, session.own_standard_package());
        let direct = &dependencies.direct_edges()[entry];
        assert_eq!(direct.len(), expected);
        assert!(
            direct
                .iter()
                .any(|index| modules[*index].path_segments == ["compression", "brotli"])
        );
        assert_eq!(
            direct
                .iter()
                .any(|index| modules[*index].path_segments == ["compression"]),
            expected == 2,
            "a child-only import read the parent facade, or a mixed import dropped it"
        );
    }
    check_requirement_surface(root.path())?;
    Ok(())
}

/// Requirement providers are ordinary graph inputs, and a missing provider remains an invalidation probe.
fn check_requirement_surface(project: &Path) -> TestResult {
    let sources = project.join("src");
    fs::create_dir_all(sources.join("runtime/host"))?;
    for module in ["runtime.incn", "runtime/host.incn"] {
        fs::write(sources.join(module), "\"\"\"Namespace.\"\"\"\n")?;
    }
    fs::write(
        sources.join("runtime/host/fs.incn"),
        "pub capability read:\n    description = \"Read files\"\n",
    )?;
    let entry = sources.join("main.incn");
    let source = |requirement: &str| {
        format!(
            "from runtime import host as h\n\ncapability inspect:\n    description = \"Inspect files\"\n    requires = [{requirement}, {requirement}]\n\ndef main() -> None:\n    pass\n"
        )
    };
    fs::write(&entry, source("h.fs.read"))?;
    let unit = unit(project)?;
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    let (reads, modules) = collect_source_graph_reads(unit.source.clone(), &session);
    let modules = modules.map_err(|failure| failure.render_human())?;
    let surface = recorded(&reads.surfaces, "main.incn")?;
    assert_eq!(
        surface.modules.len(),
        3,
        "a repeated requirement repeated a provider lookup"
    );
    assert!(
        surface
            .modules
            .iter()
            .any(|path| path.ends_with("runtime/host/fs.incn"))
    );
    let dependencies = super::SourceModuleImports::new(&modules, session.own_standard_package());
    let entry_index = modules
        .iter()
        .position(|module| module.file_path == entry)
        .ok_or("the graph lost its entry")?;
    assert_eq!(dependencies.direct_edges()[entry_index].len(), 3);
    let collect = || {
        source_file_surface(entry.clone(), &session)
            .map(|result| result.0)
            .map_err(|failure| failure.render_human())
    };
    assert_eq!(collect()?, *surface);
    fs::write(
        sources.join("runtime/host/fs.incn"),
        "pub capability read:\n    description = \"Read edited files\"\n",
    )?;
    assert_eq!(
        collect()?,
        *surface,
        "an unchanged requirement lost source-surface reuse"
    );
    fs::write(&entry, source("h.missing.read"))?;
    let absent = collect()?;
    assert_ne!(absent, *surface);
    assert!(
        absent
            .absent
            .iter()
            .any(|path| path.ends_with("runtime/host/missing.incn"))
    );
    fs::write(
        sources.join("runtime/host/missing.incn"),
        "pub capability read:\n    description = \"Now present\"\n",
    )?;
    let found = collect()?;
    assert_ne!(found, absent);
    assert!(
        found
            .modules
            .iter()
            .any(|path| path.ends_with("runtime/host/missing.incn"))
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_entry_symlink_keeps_its_spelling_and_canonical_cycle() -> TestResult {
    let root = tempfile::tempdir()?;
    let sources = root.path().join("src");
    fs::create_dir_all(&sources)?;
    let main = sources.join("main.incn");
    let helper = sources.join("helper.incn");
    let entry = sources.join("entry.incn");
    fs::write(
        &main,
        "from helper import value\n\ndef run() -> int:\n    return value()\n",
    )?;
    fs::write(
        &helper,
        "from main import run\n\ndef value() -> int:\n    return run()\n",
    )?;
    std::os::unix::fs::symlink(&main, &entry)?;
    let session = CompilationSession::for_formatting(&unit(root.path())?).map_err(|error| error.message)?;

    let (reads, modules) = collect_source_graph_reads(entry.clone(), &session);
    let modules = modules.map_err(|failure| failure.render_human())?;
    assert_eq!(reads.read, [entry.clone(), helper.clone()]);
    assert_eq!(recorded(&reads.surfaces, "helper.incn")?.modules, [main]);
    assert_eq!(modules.len(), 2);
    assert_eq!(modules[0].file_path, helper);
    assert_eq!(modules[1].file_path, entry);
    assert_eq!(modules[1].path_segments, ["entry"]);
    Ok(())
}

#[test]
fn an_open_document_without_a_file_keeps_its_path_and_missing_read_error() -> TestResult {
    let root = tempfile::tempdir()?;
    let sources = root.path().join("src");
    fs::create_dir_all(&sources)?;
    let entry = sources.join("./virtual.incn");
    assert!(entry.canonicalize().is_err());
    assert_eq!(source_identity_key(&entry.to_string_lossy())?, entry.to_string_lossy());
    fs::write(sources.join("helper.incn"), "def value() -> int:\n    return 1\n")?;
    let session = CompilationSession::for_formatting(&unit(root.path())?).map_err(|error| error.message)?;
    let collect =
        |buffers: &HashMap<_, _>| collect_document_modules(entry.clone(), &session, vec!["virtual".into()], buffers);
    let buffers = HashMap::from([(
        entry.clone(),
        "from helper import value\n\ndef run() -> int:\n    return value()\n".into(),
    )]);
    let modules = collect(&buffers).map_err(|failure| failure.render_human())?;
    assert_eq!(modules.len(), 2);
    assert!(modules[0].file_path.ends_with("helper.incn"));
    assert_eq!(modules[1].file_path.as_os_str(), entry.as_os_str());
    let Err(failure) = collect(&HashMap::new()) else {
        return Err("collection read a missing file with no open buffer".into());
    };
    assert!(failure.render_human().contains("virtual.incn"));
    Ok(())
}
