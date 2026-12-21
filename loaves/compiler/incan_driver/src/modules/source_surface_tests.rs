//! Source graph receipt tests exercise the compiler’s ordinary module collection.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tracing::Subscriber;
use tracing::span::{Attributes, Id};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

use super::{
    SourceFileSurface, collect_document_modules, collect_source_graph_reads, source_file_surface, source_identity_key,
};
use crate::session::CompilationSession;
use crate::unit::UnitDescription;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Count actual physical source-identity lookups in just this collection.
struct SourceIdentityQueries(Arc<AtomicUsize>);

impl<S: Subscriber> Layer<S> for SourceIdentityQueries {
    fn on_new_span(&self, attributes: &Attributes<'_>, _: &Id, _: Context<'_, S>) {
        if attributes.metadata().name() == "incan_driver::source_identity_key" {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A program unit whose entry is `src/main.incn` under `project`, reaching no Loaf.
pub(crate) fn unit(project: &Path) -> Result<UnitDescription, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "incan.unit/1",
        "source": project.join("src/main.incn"),
        "project_root": project,
        "source_root": project.join("src"),
        "package": "app",
        "version": "0.1.0",
        "profile": "debug",
        "declared_features": [],
        "active_features": [],
        "loaves": [],
        "rust_crates": [],
        "contract_models": [],
        "c_headers": [],
        "externs": [],
        "search": [],
        "rust_abi": [],
    }))?)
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
/// imports, and a different one after an edit that changes them.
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
    let identity_queries = Arc::new(AtomicUsize::new(0));
    let observer = tracing_subscriber::registry().with(SourceIdentityQueries(Arc::clone(&identity_queries)));
    let (reads, collected) =
        tracing::subscriber::with_default(observer, || collect_source_graph_reads(unit.source.clone(), &session));
    collected.map_err(|failure| failure.render_human())?;
    assert_eq!(reads.surfaces.len(), reads.read.len());
    let helper = recorded(&reads.surfaces, "helper.incn")?.clone();
    let entry = recorded(&reads.surfaces, "main.incn")?;
    assert_eq!(entry.modules.len(), 2);
    assert!(entry.modules[0].ends_with("helper.incn"));
    assert_eq!(entry.modules[0], entry.modules[1]);
    assert!(helper.modules.is_empty());
    let lookups = identity_queries.load(Ordering::Relaxed);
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
    assert_eq!(source_identity_key(&entry.to_string_lossy()), entry.to_string_lossy());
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
