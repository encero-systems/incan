//! Reading a unit's sources: bounded source reads and authored-file discovery.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::diagnostics::CliDiagnosticFailure;
use crate::error::{CliError, CliResult};
use crate::unit::UnitLoaf;
use incan_frontend::ast::Span;
use incan_frontend::diagnostics;
use incan_loaf_names::{physical, physical_or_unresolved};
use incan_semantics_core::source_modules::{is_incan_source, source_module_candidates};
use sha2::{Digest, Sha256};

/// Maximum source file size (100 MB)
///
/// Files larger than this are rejected to prevent out-of-memory conditions during compilation.
const MAX_SOURCE_SIZE: u64 = 100 * 1024 * 1024;

/// Owned source texts left by import discovery under one Oven capture's private directory lease.
struct ImportCapture {
    directory: PathBuf,
    texts: BTreeMap<String, String>,
}

/// Import discovery and checking can use different threads in the same resident.
static IMPORT_CAPTURE: Mutex<Option<ImportCapture>> = Mutex::new(None);

/// Move discovery's already read module texts into the resident transfer slot. The next collection can consume
/// them only under the same capture. Retention is bounded by the maximum size of one ordinary source read.
pub fn retain_import_capture(directory: &Path, texts: impl IntoIterator<Item = (String, String)>) -> CliResult<()> {
    let mut remaining = MAX_SOURCE_SIZE;
    let texts = texts
        .into_iter()
        .filter(|(_, text)| {
            let Ok(size) = u64::try_from(text.len()) else {
                return false;
            };
            if size > remaining {
                return false;
            }
            remaining -= size;
            true
        })
        .collect();
    let mut capture = IMPORT_CAPTURE
        .lock()
        .map_err(|_| CliError::failure("resident import capture is poisoned"))?;
    *capture = Some(ImportCapture {
        directory: directory.to_path_buf(),
        texts,
    });
    Ok(())
}

/// End the transfer when the resident finishes the consuming activation or enters idle retirement.
pub fn discard_import_capture() {
    if let Ok(mut capture) = IMPORT_CAPTURE.lock() {
        *capture = None;
    }
}

/// Consume the previous import reading by private capture and logical path, without copying its source text.
fn take_import_capture(directory: &Path, logical: &str) -> CliResult<Option<String>> {
    let mut current = IMPORT_CAPTURE
        .lock()
        .map_err(|_| CliError::failure("resident import capture is poisoned"))?;
    if current.as_ref().is_some_and(|capture| capture.directory != directory) {
        *current = None;
    }
    Ok(current.as_mut().and_then(|capture| capture.texts.remove(logical)))
}

#[derive(Debug, Clone)]
struct SourceReadFailure {
    message: String,
}

/// Read one source file.
///
/// ## Errors
///
/// Returns an error if:
/// - The file cannot be read (I/O error)
/// - The file exceeds `MAX_SOURCE_SIZE` (100 MB)
pub fn read_source(file_path: &str) -> CliResult<String> {
    read_source_checked(file_path).map_err(|failure| CliError::failure(failure.message))
}

/// Read source for the stable diagnostic path, converting file-system failures into tooling diagnostics.
pub fn read_source_for_diagnostics(file_path: &str) -> Result<String, CliDiagnosticFailure> {
    read_source_checked(file_path).map_err(|failure| {
        CliDiagnosticFailure::single(
            file_path,
            "",
            diagnostics::CompileError::new(failure.message, Span::default()),
            diagnostics::DiagnosticPhase::Tooling,
        )
    })
}

/// Locate the source of a published module under its declared source root, as the file system spells it.
pub(crate) fn package_source_path(root: &Path, module_path: &[String]) -> Option<PathBuf> {
    package_source_file(root, module_path).and_then(|path| physical_or_unresolved(&path).ok())
}

/// Locate the source of a published module under its declared source root, spelled as `root` is spelled, joined with
/// the module's folders and the file the import order finds first.
pub(crate) fn package_source_file(root: &Path, module_path: &[String]) -> Option<PathBuf> {
    let joined = module_path
        .iter()
        .fold(root.to_path_buf(), |path, segment| path.join(segment));
    source_module_candidates(&joined)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Read a diagnostic excerpt's producer file from the workspace source root or selected standard installation.
/// A producer-relative path is evidence of location only and cannot authorize reading an unrelated file.
pub fn published_loaf_source(
    loaf: &UnitLoaf,
    version: &str,
    module_path: &[String],
    relative: &Path,
) -> Option<String> {
    if !relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    let (root, path) = if let Some(root) = &loaf.source_root {
        let path = package_source_path(root, module_path)?;
        (physical(root).ok()?, path)
    } else if loaf.standard {
        let root = physical(&installed_standard_source_root(loaf, version)?).ok()?;
        let path = physical(&root.join(relative)).ok()?;
        (root, path)
    } else {
        return None;
    };
    if !path.starts_with(root) || !path.ends_with(relative) {
        return None;
    }
    read_source(path.to_str()?).ok()
}

/// Identify the standard Loaf's project directory by its manifest inside the generation that supplied its artifact.
fn installed_standard_source_root(loaf: &UnitLoaf, version: &str) -> Option<PathBuf> {
    let artifacts = loaf.dir.parent()?.parent()?;
    if artifacts.file_name()? != "loaves" {
        return None;
    }
    let stdlib = artifacts.parent()?.join("stdlib");
    let mut matching = fs::read_dir(stdlib).ok()?.filter_map(|entry| {
        let root = entry.ok()?.path();
        let manifest = read_source(root.join("loaf.toml").to_str()?).ok()?;
        let document = toml::from_str::<toml::Value>(&manifest).ok()?;
        let project = document.get("project")?;
        (project.get("name")?.as_str()? == loaf.name && project.get("version")?.as_str()? == version).then_some(root)
    });
    let root = matching.next()?;
    matching.next().is_none().then_some(root)
}

/// Why an activation's `--captured-sources` option names no usable request directory.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CapturedSourcesError {
    /// The named directory is relative or is not an existing directory.
    #[error("invalid captured source directory: {}", .0.display())]
    InvalidDirectory(PathBuf),
    /// The option ends the arguments without naming a directory.
    #[error("--captured-sources requires a request directory")]
    MissingDirectory,
}

/// Take the optional captured-source directory from an activation's private arguments. Durable caller descriptions
/// never point into another request's temporary directory.
pub fn captured_source_options(arguments: &[String]) -> Result<(Option<&Path>, &[String]), CapturedSourcesError> {
    match arguments {
        [flag, directory, rest @ ..] if flag == "--captured-sources" => {
            let directory = Path::new(directory);
            if !directory.is_absolute() || !directory.is_dir() {
                return Err(CapturedSourcesError::InvalidDirectory(directory.to_path_buf()));
            }
            Ok((Some(directory), rest))
        }
        [flag] if flag == "--captured-sources" => Err(CapturedSourcesError::MissingDirectory),
        _ => Ok((None, arguments)),
    }
}

/// Read the snapshot for one logical source path from this activation's private directory. Only paths the engine
/// already read have snapshots; a missing member leaves the ordinary source reader in charge of that path.
pub fn read_captured_source(directory: &Path, logical: &str) -> CliResult<Option<String>> {
    if let Some(source) = take_import_capture(directory, logical)? {
        return Ok(Some(source));
    }
    let name = captured_source_name(logical, std::path::MAIN_SEPARATOR);
    let file = match fs::File::open(directory.join(name)) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CliError::failure(format!(
                "cannot open captured source {logical}: {error}"
            )));
        }
    };
    let _span =
        tracing::trace_span!(target: "incan::invocation", "incan_driver::read_captured_source", input = logical)
            .entered();
    let mut source = String::new();
    let bytes = file
        .take(MAX_SOURCE_SIZE + 1)
        .read_to_string(&mut source)
        .map_err(|error| CliError::failure(format!("cannot read captured source {logical}: {error}")))?;
    if !u64::try_from(bytes).is_ok_and(|bytes| bytes <= MAX_SOURCE_SIZE) {
        return Err(CliError::failure(format!(
            "captured source {logical} exceeds {MAX_SOURCE_SIZE} bytes"
        )));
    }
    Ok(Some(source))
}

/// The snapshot file of one logical source path: the SHA-256 of the path spelled with `/` between components, so a
/// path that resolution spelled with a mix of `\` and `/` on Windows finds the snapshot of the same file. The engine
/// names each snapshot by the same spelling. Where the separator is `/` the path text is hashed as it is.
fn captured_source_name(logical: &str, separator: char) -> String {
    let spelled = incan_loaf_names::path_spelling::portable_spelling(logical, separator);
    format!("{:x}.source", Sha256::digest(spelled.as_bytes()))
}

/// Read source once behind both legacy text errors and structured diagnostic reporting.
fn read_source_checked(file_path: &str) -> Result<String, SourceReadFailure> {
    let _span =
        tracing::trace_span!(target: "incan::invocation", "incan_driver::read_authored_source", input = file_path)
            .entered();
    let metadata = fs::metadata(file_path).map_err(|error| SourceReadFailure {
        message: format!("Cannot access file '{}': {}", file_path, error),
    })?;
    if metadata.len() > MAX_SOURCE_SIZE {
        return Err(SourceReadFailure {
            message: format!(
                "Source file '{}' is too large ({} bytes, max {} bytes)",
                file_path,
                metadata.len(),
                MAX_SOURCE_SIZE
            ),
        });
    }
    fs::read_to_string(file_path).map_err(|error| SourceReadFailure {
        message: format!("Error reading file '{}': {}", file_path, error),
    })
}

/// Recursively collect authored Incan source files without following directory symlinks.
pub fn collect_incan_source_files(directory: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    collect_incan_source_files_with_directories(directory, files, &mut Vec::new(), &mut false)
}

/// Discover the same authored files while retaining traversed directories for source-graph generation guards.
/// Directory observations detect transient added/removed import candidates even when the final file list agrees.
pub(crate) fn collect_incan_source_files_with_directories(
    directory: &Path,
    files: &mut Vec<PathBuf>,
    directories: &mut Vec<PathBuf>,
    contains_symlinks: &mut bool,
) -> std::io::Result<()> {
    directories.push(directory.to_path_buf());
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            let name = entry.file_name();
            let name = name.to_str().unwrap_or("");
            // Broad source collection is used for package libraries and test units. Compiler, editor and user tools
            // all place non-source state below hidden directories, and a directory such as `.incan` is no valid
            // module name. A directory with its own `loaf.toml` is another project: its modules are that project's,
            // compiled against its dependencies, so collection stops at it.
            if !name.starts_with('.')
                && name != "target"
                && name != "node_modules"
                && !entry.path().join("loaf.toml").is_file()
            {
                collect_incan_source_files_with_directories(&entry.path(), files, directories, contains_symlinks)?;
            }
        } else if file_type.is_file() && is_incan_source(&entry.path()) {
            files.push(entry.path());
        } else if file_type.is_symlink() {
            *contains_symlinks = true;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{captured_source_name, collect_incan_source_files, package_source_file, package_source_path, physical};
    use std::{fs, io};

    /// An editor document names a published module through its source root as the unit spells it, the form its
    /// collected modules take, while a source read resolves the file through the link.
    #[cfg(unix)]
    #[test]
    fn a_published_module_keeps_its_root_spelling_for_the_editor() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let package = scratch.path().join("package");
        fs::create_dir(&package)?;
        fs::write(package.join("helper.incn"), "")?;
        let linked = scratch.path().join("linked");
        std::os::unix::fs::symlink(&package, &linked)?;
        let module = ["helper".to_owned()];
        assert_eq!(package_source_file(&linked, &module), Some(linked.join("helper.incn")));
        assert_eq!(
            package_source_path(&linked, &module),
            Some(physical(&package.join("helper.incn"))?)
        );
        Ok(())
    }

    /// Every spelling of one Windows source path names one snapshot, and a Unix path is hashed as it is.
    #[test]
    fn a_captured_source_is_named_by_one_spelling_of_its_path() {
        let windows = captured_source_name("C:/x/src/a/b.incn", '\\');
        for spelled in [r"C:\x\src\a\b.incn", r"C:/x/src\a\b.incn", r"\\?\C:\x\src\a\b.incn"] {
            assert_eq!(captured_source_name(spelled, '\\'), windows, "{spelled}");
        }
        let unix = format!("{:x}.source", <sha2::Sha256 as sha2::Digest>::digest(b"/x/src\\b.incn"));
        assert_eq!(captured_source_name(r"/x/src\b.incn", '/'), unix);
    }

    /// Published lookup follows the import order, and the library walk admits sources of either suffix.
    #[test]
    fn published_module_uses_the_authored_source_search_order() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        fs::create_dir(root.join("helper"))?;
        let candidates = [
            "helper.incn",
            "helper.incan",
            "helper/mod.incn",
            "helper/mod.incan",
            "helper/__init__.incn",
            "helper/__init__.incan",
        ];
        for name in candidates {
            fs::write(root.join(name), "")?;
        }
        let mut inventory = Vec::new();
        collect_incan_source_files(root, &mut inventory)?;
        assert_eq!(inventory.len(), candidates.len());

        let module = ["helper".to_owned()];
        for name in candidates {
            let path = root.join(name);
            assert_eq!(package_source_path(root, &module), Some(physical(&path)?));
            fs::remove_file(path)?;
        }
        assert_eq!(package_source_path(root, &module), None);
        Ok(())
    }

    /// A published `main` module is the package's `main.incn`, an ordinary module; `lib` is the library root.
    #[test]
    fn published_main_module_is_main_incn_beside_the_library_root() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        fs::write(root.join("lib.incn"), "")?;
        fs::write(root.join("main.incn"), "")?;
        let main = package_source_path(root, &["main".to_owned()]);
        assert_eq!(main, Some(physical(&root.join("main.incn"))?));
        let library = package_source_path(root, &["lib".to_owned()]);
        assert_eq!(library, Some(physical(&root.join("lib.incn"))?));
        Ok(())
    }
}
