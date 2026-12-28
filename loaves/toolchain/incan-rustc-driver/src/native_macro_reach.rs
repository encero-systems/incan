//! Read the pinned compiler's crate metadata without registering a crate or loading a macro library.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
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

/// Make the summaries usable again after a request failed. The map only ever holds complete entries, and no metadata
/// read runs while it is locked.
pub(crate) fn recover() {
    SUMMARIES.clear_poison();
}

/// Decoder and candidate index for a pinned, host-native rustc session.
struct MetadataReader {
    target: Target,
    loader: Box<MetadataLoaderDyn>,
    version: &'static str,
    search: Vec<SearchPath>,
    sysroot: PathBuf,
    /// The sysroot's physical directory: an installation names it through a link, its search paths may not.
    physical_sysroot: PathBuf,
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
        let mut reader = MetadataReader {
            target,
            loader,
            version,
            search: Vec::new(),
            sysroot: sysroot.to_owned(),
            physical_sysroot: sysroot.canonicalize().unwrap_or_else(|_| sysroot.to_owned()),
        };
        // Pinned toolchain libraries never enter the walk, so their directories offer no candidates. Their rlibs carry
        // only a metadata stub that rustc's file listing cannot decode.
        reader.search = crate::native_search::dependencies(externs, search)
            .into_iter()
            .filter(|path| !reader.in_sysroot(&path.dir))
            .collect();
        rustc_span::create_session_if_not_set_then(rustc_span::edition::Edition::Edition2024, |_| reader.walk(roots))
    }

    /// The reach one unit's compile is governed by. A unit that expands a macro keeps every macro library governed,
    /// the toolchain's own included: the expansion is the unit's compile-time code. Otherwise registration decides.
    pub(crate) fn for_unit(self, expands_macros: bool, toolchain: Option<&Path>) -> Self {
        if expands_macros {
            return self;
        }
        self.for_registration(toolchain)
    }

    /// A unit that expands no macro still has rustc load the macro libraries of the crates it registers. When the
    /// installed toolchain ships every one of them, they are the toolchain's own code, as the pinned sysroot is, and
    /// the unit needs no governed compiler. One macro library from anywhere else keeps the whole reach governed. Both
    /// sides are compared physically, so a link under the toolchain to a library elsewhere is not the toolchain's own.
    pub(crate) fn for_registration(mut self, toolchain: Option<&Path>) -> Self {
        let toolchain = toolchain.and_then(|root| root.canonicalize().ok());
        let shipped = |artifact: &PathBuf| {
            toolchain
                .as_ref()
                .is_some_and(|root| artifact.canonicalize().is_ok_and(|physical| physical.starts_with(root)))
        };
        if self.macros.iter().all(shipped) {
            self.macros.clear();
        }
        self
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
            if self.in_sysroot(&artifact) || !reach.artifacts.insert(artifact.clone()) {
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
        for (prefix, suffix) in artifact_forms(&self.target) {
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

    /// Whether an artifact is a pinned toolchain library, whichever spelling names it.
    fn in_sysroot(&self, artifact: &Path) -> bool {
        artifact.starts_with(&self.sysroot)
            || artifact.starts_with(&self.physical_sysroot)
            || artifact
                .canonicalize()
                .is_ok_and(|physical| physical.starts_with(&self.physical_sysroot))
    }

    /// Validate a metadata summary against its file observation before returning or retaining it.
    fn metadata(&self, path: &Path) -> Result<Arc<Metadata>, String> {
        let identity = crate::native_search::file_identity(path)
            .ok_or_else(|| format!("cannot observe selected native input {}", path.display()))?;
        let key = (path.to_path_buf(), identity);
        if let Some(summary) = SUMMARIES.lock().map_err(|error| error.to_string())?.get(&key) {
            return Ok(Arc::clone(summary));
        }
        let mut bytes = Vec::new();
        // rustc's decoder panics on metadata it cannot read; that refuses this artifact, not the resident process.
        catch_unwind(AssertUnwindSafe(|| {
            rustc_metadata::locator::list_file_metadata(
                &self.target,
                path,
                &*self.loader,
                &mut bytes,
                &["root".into()],
                self.version,
            )
        }))
        .map_err(|_| format!("rustc cannot read the crate metadata of {}", path.display()))?
        .map_err(|error| error.to_string())?;
        let body = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
        let summary = Arc::new(parse_metadata(body).map_err(|error| format!("{}: {error}", path.display()))?);
        if crate::native_search::file_identity(path).as_deref() != Some(&key.1) {
            return Err(format!(
                "selected native input changed while reading {}",
                path.display()
            ));
        }
        let mut summaries = SUMMARIES.lock().map_err(|error| error.to_string())?;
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

/// The prefix and suffix of each file form a dependency can have for `target`: its archive and metadata, which keep the
/// `lib` prefix everywhere, and its dynamic library, named as the target names one (`lib<stem>.so`,
/// `lib<stem>.dylib`, `<stem>.dll`).
fn artifact_forms(target: &Target) -> [(&str, &str); 3] {
    [
        ("lib", ".rlib"),
        ("lib", ".rmeta"),
        (target.options.dll_prefix.as_ref(), target.options.dll_suffix.as_ref()),
    ]
}

#[cfg(test)]
mod tests {
    use super::{Metadata, SUMMARIES, artifact_forms};
    use rustc_target::spec::{Target, TargetTuple};
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A Windows macro library is `<stem>.dll`, with no `lib` prefix; Unix targets keep `lib<stem>` and their suffix.
    #[test]
    fn a_dependency_library_is_named_as_its_target_names_one() {
        for (tuple, expected) in [
            ("x86_64-pc-windows-msvc", ("", ".dll")),
            ("x86_64-unknown-linux-gnu", ("lib", ".so")),
            ("aarch64-apple-darwin", ("lib", ".dylib")),
        ] {
            let target = Target::expect_builtin(&TargetTuple::from_tuple(tuple));
            assert_eq!(artifact_forms(&target)[2], expected, "{tuple}");
        }
    }

    /// A request that panicked while holding the summaries leaves them usable for the next request once the resident
    /// driver recovers from the failure, as it does after every failed request.
    /// Recovery clears a poisoned summary lock before it serves another request.
    #[test]
    fn a_failed_request_leaves_the_metadata_summaries_usable() -> Result<(), String> {
        let failed = std::thread::spawn(|| {
            let _held = SUMMARIES.lock();
            panic!("a request failed while reading crate metadata");
        })
        .join();
        assert!(failed.is_err());
        assert!(SUMMARIES.lock().is_err());
        crate::adapter::recover();
        let key = (PathBuf::from("libserved.rlib"), "identity".to_owned());
        let summary = Arc::new(Metadata {
            hash: "served".into(),
            is_macro: false,
            dependencies: Vec::new(),
        });
        SUMMARIES
            .lock()
            .map_err(|error| error.to_string())?
            .insert(key.clone(), summary);
        let served = SUMMARIES
            .lock()
            .map_err(|error| error.to_string())?
            .get(&key)
            .map(|value| value.hash.clone());
        assert_eq!(served, Some("served".into()));
        Ok(())
    }

    /// Registering only the toolchain's own macro libraries needs no governed compiler; one other macro library keeps
    /// every macro in the governed reach, and without a named toolchain nothing is exempt.
    #[test]
    fn registration_exempts_only_a_reach_of_toolchain_macros() -> Result<(), String> {
        let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
        let toolchain = scratch.path().join("toolchain");
        let project = scratch.path().join("project");
        for directory in [&toolchain, &project] {
            std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        }
        let shipped = toolchain.join("libshipped_macros.dylib");
        let authored = project.join("libauthored_macros.dylib");
        for library in [&shipped, &authored] {
            std::fs::write(library, b"").map_err(|error| error.to_string())?;
        }
        let reach = |macros: &[&PathBuf]| super::NativeMacroReach {
            artifacts: macros.iter().map(|path| (*path).clone()).collect(),
            macros: macros.iter().map(|path| (*path).clone()).collect(),
        };
        assert!(reach(&[&shipped]).for_registration(Some(&toolchain)).macros.is_empty());
        let mixed = reach(&[&shipped, &authored]).for_registration(Some(&toolchain));
        assert_eq!(mixed.macros.len(), 2);
        assert_eq!(reach(&[&shipped]).for_registration(None).macros.len(), 1);
        Ok(())
    }

    /// Make `link` lead to the folder `target`.
    #[cfg(unix)]
    fn link_folder(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    /// Make `link` lead to the folder `target`, as a junction: a symbolic link needs a privilege on Windows.
    #[cfg(windows)]
    fn link_folder(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([link, target])
            .output()?;
        if made.status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("mklink /J ended with {}", made.status)))
        }
    }

    /// The toolchain's own library is the one that physically lies in it: a link under the toolchain to a library
    /// elsewhere stays governed, a link to the toolchain itself does not change what is shipped, and a unit that
    /// expands a macro is governed even when every library is the toolchain's. Windows makes such links only with a
    /// privilege that ordinary users lack.
    #[cfg(unix)]
    #[test]
    fn only_a_physical_toolchain_library_is_exempt() -> Result<(), String> {
        use std::collections::BTreeSet;

        let failed = |error: std::io::Error| error.to_string();
        let scratch = tempfile::tempdir().map_err(failed)?;
        let toolchain = scratch.path().join("toolchain");
        let elsewhere = scratch.path().join("elsewhere");
        for directory in [&toolchain, &elsewhere] {
            std::fs::create_dir_all(directory).map_err(failed)?;
        }
        let shipped = toolchain.join("libshipped_macros.dylib");
        let outside = elsewhere.join("libauthored_macros.dylib");
        for library in [&shipped, &outside] {
            std::fs::write(library, b"").map_err(failed)?;
        }
        // The links name folders, which Windows can link without a privilege, as a junction.
        let planted_folder = toolchain.join("planted");
        link_folder(&elsewhere, &planted_folder).map_err(failed)?;
        let planted = planted_folder.join("libauthored_macros.dylib");
        let linked_root = scratch.path().join("selected");
        link_folder(&toolchain, &linked_root).map_err(failed)?;
        let reach = |macro_library: &PathBuf| super::NativeMacroReach {
            artifacts: BTreeSet::from([macro_library.clone()]),
            macros: BTreeSet::from([macro_library.clone()]),
        };
        assert_eq!(reach(&planted).for_unit(false, Some(&toolchain)).macros.len(), 1);
        assert_eq!(reach(&planted).for_unit(false, Some(&linked_root)).macros.len(), 1);
        assert!(reach(&shipped).for_unit(false, Some(&linked_root)).macros.is_empty());
        assert!(
            reach(&linked_root.join("libshipped_macros.dylib"))
                .for_unit(false, Some(&toolchain))
                .macros
                .is_empty()
        );
        assert_eq!(reach(&shipped).for_unit(true, Some(&toolchain)).macros.len(), 1);
        Ok(())
    }
}
