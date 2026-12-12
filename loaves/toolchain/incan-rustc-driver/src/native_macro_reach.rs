//! Read the pinned compiler's crate metadata without registering a crate or loading a macro library.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rustc_metadata::creader::MetadataLoaderDyn;
use rustc_session::config::{ErrorOutputType, Sysroot};
use rustc_session::search_paths::SearchPath;
use rustc_target::spec::{Target, TargetTuple};
use serde::{Deserialize, Serialize};

/// A pre-expansion native compiler's exact artifact selection, with macro libraries called out separately.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct NativeMacroReach {
    /// The stable names rustc uses to find selected libraries, including aliases for Bakery payloads.
    pub(crate) artifacts: BTreeSet<PathBuf>,
    /// The dynamic libraries whose native code rustc can load while registering these crates.
    pub(crate) macros: BTreeSet<PathBuf>,
}

/// A private metadata summary for an immutable artifact. It holds no mapped sections or rustc session values.
struct Metadata {
    hash: String,
    is_macro: bool,
    dependencies: Vec<Dependency>,
}

/// The metadata hash disambiguates different bindings with the same rustc filename.
struct Dependency {
    stem: String,
    hash: String,
    macro_only: bool,
}

/// Keep only a bounded index of summaries under the complete followed file observation.
const MAX_SUMMARIES: usize = 1024;
type Summaries = BTreeMap<(PathBuf, String), Arc<Metadata>>;
static SUMMARIES: Mutex<Summaries> = Mutex::new(BTreeMap::new());

/// Decoder and candidate index for a pinned, host-native rustc session.
struct MetadataReader {
    target: Target,
    loader: Box<MetadataLoaderDyn>,
    version: &'static str,
    search: Vec<SearchPath>,
    sysroot: PathBuf,
}

impl NativeMacroReach {
    /// Walk the metadata selected by the native aliases, using the same dependency directories as rustc. An extern
    /// offered to a session is a candidate. Only aliases the native declarations name become roots here.
    pub(crate) fn select(
        roots: impl IntoIterator<Item = PathBuf>,
        externs: &[(String, PathBuf)],
        search: &[PathBuf],
        sysroot: &Path,
        host: &str,
    ) -> Result<Self, String> {
        let mut roots = roots.into_iter().peekable();
        if roots.peek().is_none() {
            return Ok(Self {
                artifacts: BTreeSet::new(),
                macros: BTreeSet::new(),
            });
        }
        let target = Target::expect_builtin(&TargetTuple::from_tuple(host));
        let rustc_sysroot = Sysroot::new(Some(sysroot.to_owned()));
        let loader = rustc_interface::util::get_codegen_backend(
            &rustc_session::EarlyDiagCtxt::new(ErrorOutputType::default()),
            &rustc_sysroot,
            None,
            &target,
        )
        .metadata_loader();
        let version = option_env!("INCAN_DRIVER_RUSTC_IDENTITY")
            .and_then(|identity| identity.lines().next())
            .and_then(|line| line.strip_prefix("rustc "))
            .ok_or("native macro selection requires the pinned rustc version")?;
        let reader = MetadataReader {
            target,
            loader,
            version,
            search: crate::native_search::dependencies(externs, search),
            sysroot: sysroot.to_owned(),
        };
        rustc_span::create_session_if_not_set_then(rustc_span::edition::Edition::Edition2024, |_| reader.walk(roots))
    }
}

impl MetadataReader {
    /// Each selected artifact enters the traversal once. Pinned sysroot dependencies are already part of the grant.
    fn walk(&self, roots: impl IntoIterator<Item = PathBuf>) -> Result<NativeMacroReach, String> {
        let mut reach = NativeMacroReach {
            artifacts: BTreeSet::new(),
            macros: BTreeSet::new(),
        };
        let mut pending = roots.into_iter().collect::<VecDeque<_>>();
        let mut resolved = BTreeSet::new();
        while let Some(artifact) = pending.pop_front() {
            if artifact.starts_with(&self.sysroot) || !reach.artifacts.insert(artifact.clone()) {
                continue;
            }
            let metadata = self.metadata(&artifact)?;
            if metadata.is_macro {
                reach.macros.insert(artifact);
                continue;
            }
            for dependency in &metadata.dependencies {
                if resolved.insert((dependency.stem.clone(), dependency.hash.clone())) {
                    let artifacts = self.artifacts(dependency)?;
                    if dependency.macro_only && artifacts.is_empty() {
                        return Err(format!(
                            "missing selected native macro {} ({})",
                            dependency.stem, dependency.hash
                        ));
                    }
                    pending.extend(artifacts);
                }
            }
        }
        Ok(reach)
    }

    /// Match rustc's dependency by name and crate hash. The extra filename is already part of `stem`.
    fn artifacts(&self, dependency: &Dependency) -> Result<Vec<PathBuf>, String> {
        let mut selected = Vec::new();
        let dynamic = self.target.options.dll_suffix.as_ref();
        for (prefix, suffix) in [("lib", ".rlib"), ("lib", ".rmeta"), ("lib", dynamic)] {
            if dependency.macro_only && suffix != dynamic {
                continue;
            }
            let stem = format!("{prefix}{}", dependency.stem);
            for directory in &self.search {
                let Some(files) = directory.files.query(&stem, suffix) else {
                    continue;
                };
                for (extra, file) in files {
                    if !extra.is_empty() {
                        continue;
                    }
                    let path = file.path(&directory.dir);
                    if self.metadata(&path)?.hash == dependency.hash {
                        selected.push(path);
                    }
                }
            }
        }
        Ok(selected)
    }

    /// Validate a metadata summary against its file observation before returning or retaining it.
    fn metadata(&self, path: &Path) -> Result<Arc<Metadata>, String> {
        let identity = crate::native_search::file_identity(path)
            .ok_or_else(|| format!("cannot observe selected native input {}", path.display()))?;
        let key = (path.to_path_buf(), identity);
        let mut summaries = SUMMARIES.lock().map_err(|error| error.to_string())?;
        if let Some(summary) = summaries.get(&key) {
            return Ok(Arc::clone(summary));
        }
        let mut bytes = Vec::new();
        rustc_metadata::locator::list_file_metadata(
            &self.target,
            path,
            &*self.loader,
            &mut bytes,
            &["root".into()],
            self.version,
        )
        .map_err(|error| error.to_string())?;
        let body = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
        let summary = Arc::new(parse_metadata(body).map_err(|error| format!("{}: {error}", path.display()))?);
        if crate::native_search::file_identity(path).as_deref() != Some(&key.1) {
            return Err(format!(
                "selected native input changed while reading {}",
                path.display()
            ));
        }
        if summaries.len() == MAX_SUMMARIES {
            summaries.clear();
        }
        summaries.insert(key, Arc::clone(&summary));
        Ok(summary)
    }
}

/// Project the pinned rustc metadata listing. Refuse an unreadable artifact or a different listing format.
fn parse_metadata(text: &str) -> Result<Metadata, String> {
    let (header, dependencies) = text
        .split_once("\n=External Dependencies=\n")
        .ok_or_else(|| format!("cannot read pinned rustc crate metadata: {}", text.trim()))?;
    let hash = header
        .lines()
        .find_map(|line| line.strip_prefix("hash ")?.split_whitespace().next())
        .ok_or("pinned rustc metadata is missing its crate hash")?;
    let is_macro = match header.lines().find_map(|line| line.strip_prefix("proc_macro ")) {
        Some("true") => true,
        Some("false") => false,
        _ => return Err("pinned rustc metadata is missing its macro kind".into()),
    };
    let dependencies = dependencies
        .lines()
        .filter(|line| !line.is_empty())
        .map(parse_dependency)
        .collect::<Result<_, _>>()?;
    Ok(Metadata {
        hash: hash.to_owned(),
        is_macro,
        dependencies,
    })
}

/// Read a selected dependency's rustc filename, crate hash and registration kind.
fn parse_dependency(line: &str) -> Result<Dependency, String> {
    let mut fields = line.split_whitespace();
    let [Some(_), Some(stem), Some("hash"), Some(hash)] = std::array::from_fn(|_| fields.next()) else {
        return Err(format!("invalid rustc dependency metadata: {line}"));
    };
    let kind = fields
        .skip_while(|field| *field != "kind")
        .nth(1)
        .ok_or_else(|| format!("rustc dependency metadata has no kind: {line}"))?;
    Ok(Dependency {
        stem: stem.to_owned(),
        hash: hash.to_owned(),
        macro_only: kind == "MacrosOnly",
    })
}
