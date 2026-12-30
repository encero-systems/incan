//! Source module import resolution, source roots, and logical module paths.

use incan_lang::lang::keywords::LOAF_IMPORT_ROOT;
use incan_loaf_names::{physical, physical_or_unresolved};
use incan_semantics_core::source_modules::source_module_candidates;

use super::{
    Declaration, ImportDecl, ImportKind, ImportPath, MissingSourceModule, Path, PathBuf, Program,
    ResolvedProgramSourceImport, SourceModuleImportResolution, SourceModuleRef, stdlib,
};

/// Resolve imports and source providers demanded by capability requirements through the canonical module resolver.
///
/// `base_dir` is the directory of `program`'s source file. `source_root` is optional but should be supplied by CLI and
/// test-runner flows that already resolved the project source root; when it is absent, manifest/layout discovery is
/// used for explicit source-root imports and as a fallback for bare imports.
///
/// `from std.<namespace> import <item>, ...` depends on each item that is a stdlib submodule, and on the namespace's
/// own module only when some item is not a submodule. An import of submodules alone reads nothing from the namespace's
/// own module, and a namespace such as `std.derives` has none: `from std.derives import comparison` names
/// `std.derives.comparison` only.
pub fn resolve_program_source_imports(
    program: &Program,
    base_dir: &Path,
    source_root: Option<&Path>,
) -> Vec<ResolvedProgramSourceImport> {
    let current_source_file = program.source_path.as_deref().map(Path::new);
    program
        .declarations
        .iter()
        .flat_map(|decl| {
            let Declaration::Import(import) = &decl.node else {
                return Vec::new();
            };
            let StdlibNamespaceItems {
                submodules,
                only_submodules,
            } = stdlib_namespace_items(import);
            // The module the import names, unless it names only submodules of a stdlib namespace.
            let named_module = (!only_submodules).then(|| {
                let mut probed = Vec::new();
                let resolution = resolve_source_module_import_probing(
                    base_dir,
                    source_root,
                    current_source_file,
                    import,
                    &mut probed,
                );
                ResolvedProgramSourceImport {
                    span: decl.span,
                    resolution,
                    probed,
                }
            });
            named_module
                .into_iter()
                .chain(submodules.into_iter().map(|module_path| ResolvedProgramSourceImport {
                    span: decl.span,
                    resolution: SourceModuleImportResolution::Stdlib { module_path },
                    probed: Vec::new(),
                }))
                .collect()
        })
        .chain(super::source_requirements::resolve_requirement_modules(
            program,
            base_dir,
            source_root,
        ))
        .collect()
}

/// The items of one import that are stdlib submodules of the namespace it imports from.
pub struct StdlibNamespaceItems {
    /// The module path of each item of `from std.<namespace> import ...` that is a submodule of that namespace, in
    /// item order; empty for any other import.
    pub submodules: Vec<Vec<String>>,
    /// Whether the import names submodules and nothing else, so it does not depend on the namespace's own module.
    pub only_submodules: bool,
}

/// Classify standard namespace imports for both source discovery and the checking dependency graph.
/// Each recognized child retains its registry module path; an import of children alone reads no parent facade.
pub fn stdlib_namespace_items(import: &ImportDecl) -> StdlibNamespaceItems {
    let ImportKind::From { module, items } = &import.kind else {
        return StdlibNamespaceItems {
            submodules: Vec::new(),
            only_submodules: false,
        };
    };
    if module.parent_levels != 0
        || module.is_absolute
        || module.segments.first().map(String::as_str) != Some(stdlib::STDLIB_ROOT)
    {
        return StdlibNamespaceItems {
            submodules: Vec::new(),
            only_submodules: false,
        };
    }
    let submodules = items
        .iter()
        .map(|item| {
            let mut item_module_path = module.segments.clone();
            item_module_path.push(item.name.clone());
            item_module_path
        })
        .filter(|item_module_path| stdlib::is_known_stdlib_module(item_module_path))
        .map(|item_module_path| stdlib_module_named_by(&item_module_path))
        .collect::<Vec<_>>();
    let only_submodules = !submodules.is_empty() && submodules.len() == items.len();
    StdlibNamespaceItems {
        submodules,
        only_submodules,
    }
}

/// Return the stdlib module a `std...` import path names: a namespace's `prelude` path (`std.async.prelude`) names the
/// namespace's own module (`std.async`), as the checker, the provider module-use set and lowering read it (#1561).
///
/// A source graph collects the module under that one identity, so a compiled SDK that claims `std.async` serves an
/// import of `std.async.prelude` instead of the graph mounting `async/prelude.incn` from source beside the SDK crate.
pub(super) fn stdlib_module_named_by(path: &[String]) -> Vec<String> {
    stdlib::stdlib_prelude_module_namespace(path).map_or_else(|| path.to_vec(), <[String]>::to_vec)
}

/// Resolve one import declaration into local source, stdlib source, or external/non-source classification.
pub fn resolve_source_module_import(
    base_dir: &Path,
    source_root: Option<&Path>,
    import: &ImportDecl,
) -> SourceModuleImportResolution {
    resolve_source_module_import_from_source_file(base_dir, source_root, None, import)
}

/// Resolve one import declaration while retaining the importing source-file identity when it is known.
///
/// A located local module that is the importing file is classified as [`SourceModuleImportResolution::SelfImport`].
/// This keeps accidental self imports from entering the source graph and becoming a recursive module. A source path
/// that names no file in any directory it resolves from is [`SourceModuleImportResolution::Missing`].
pub fn resolve_source_module_import_from_source_file(
    base_dir: &Path,
    source_root: Option<&Path>,
    current_source_file: Option<&Path>,
    import: &ImportDecl,
) -> SourceModuleImportResolution {
    resolve_source_module_import_probing(base_dir, source_root, current_source_file, import, &mut Vec::new())
}

/// Resolve one import as [`resolve_source_module_import_from_source_file`] does, appending to `probes` every path it
/// looked for and found absent, in lookup order.
///
/// Those paths are inputs of the resolution as much as the file it found: a file created at one of them changes what
/// the import names, or makes a missing module exist.
pub fn resolve_source_module_import_probing(
    base_dir: &Path,
    source_root: Option<&Path>,
    current_source_file: Option<&Path>,
    import: &ImportDecl,
    probes: &mut Vec<PathBuf>,
) -> SourceModuleImportResolution {
    let Some((path, candidates)) = source_import_candidates(import) else {
        return SourceModuleImportResolution::External;
    };

    if path.parent_levels == 0
        && !path.is_absolute
        && path
            .segments
            .first()
            .is_some_and(|segment| segment == stdlib::STDLIB_ROOT)
    {
        return SourceModuleImportResolution::Stdlib {
            module_path: stdlib_module_named_by(&path.segments),
        };
    }

    let identity_root = source_root.map(Path::to_path_buf);
    let can_use_root_import = !path.is_absolute && path.parent_levels == 0;

    let primary_base = primary_import_base_dir(base_dir, source_root, path);
    match parent_import_above_source_root(base_dir, source_root, path, &primary_base) {
        Ok(Some(spelling)) => return SourceModuleImportResolution::OutsideSourceRoot { spelling },
        Ok(None) => {}
        Err(error) => return unaddressable_import(&error),
    }
    if let Some(found) = resolve_first_source_candidate(&primary_base, identity_root.as_deref(), &candidates, probes) {
        return match found {
            Ok(module_ref) => {
                classify_local_source_import(module_ref, current_source_file, &path.segments, can_use_root_import)
            }
            Err(error) => unaddressable_import(&error),
        };
    }

    let mut bases = vec![primary_base.clone()];
    if !path.is_absolute
        && path.parent_levels == 0
        && let Some(root) = identity_root
        && root != primary_base
    {
        if let Some(found) = resolve_first_source_candidate(&root, Some(&root), &candidates, probes) {
            return match found {
                Ok(module_ref) => {
                    classify_local_source_import(module_ref, current_source_file, &path.segments, can_use_root_import)
                }
                Err(error) => unaddressable_import(&error),
            };
        }
        bases.push(root);
    }

    if is_zen_import(import) {
        return SourceModuleImportResolution::External;
    }
    SourceModuleImportResolution::Missing(missing_source_module(path, &bases))
}

/// The resolution of an import whose file Windows cannot address without the verbatim prefix.
fn unaddressable_import(error: &std::io::Error) -> SourceModuleImportResolution {
    SourceModuleImportResolution::Unaddressable {
        message: error.to_string(),
    }
}

/// Whether `import` is `import this`, which names the compiler's own Zen module rather than a source file when the
/// program has no `this` module of its own.
pub(super) fn is_zen_import(import: &ImportDecl) -> bool {
    matches!(
        &import.kind,
        ImportKind::Module(path)
            if path.parent_levels == 0 && !path.is_absolute && path.segments.as_slice() == [stdlib::STDLIB_THIS]
    )
}

/// Describe a source import that resolved in none of `bases`, the directories it resolves from in resolution order.
pub(super) fn missing_source_module(path: &ImportPath, bases: &[PathBuf]) -> MissingSourceModule {
    let mut spelling = if path.is_absolute {
        format!("{LOAF_IMPORT_ROOT}.")
    } else if path.parent_levels > 0 {
        ".".repeat(path.parent_levels + 1)
    } else {
        String::new()
    };
    spelling.push_str(&path.segments.join("."));
    let standard_path = std::iter::once(stdlib::STDLIB_ROOT.to_string())
        .chain(path.segments.iter().cloned())
        .collect::<Vec<_>>();
    let standard_module =
        (!path.is_absolute && path.parent_levels == 0 && stdlib::is_known_stdlib_module(&standard_path))
            .then(|| standard_path.join("."));
    let mut module_files: Vec<PathBuf> = Vec::new();
    for base in bases {
        // A base Windows cannot address plainly names no file this message could show.
        let Ok(base) = physical_or_unresolved(base) else {
            continue;
        };
        let module = path
            .segments
            .iter()
            .fold(base, |directory, segment| directory.join(segment));
        let file = if module.is_dir() {
            module.join("mod.incn")
        } else {
            module.with_extension("incn")
        };
        if !module_files.contains(&file) {
            module_files.push(file);
        }
    }
    MissingSourceModule {
        spelling,
        standard_module,
        module_files,
    }
}

/// Classify a located source module while enforcing the no-self-import invariant.
pub(super) fn classify_local_source_import(
    module_ref: SourceModuleRef,
    current_source_file: Option<&Path>,
    import_path: &[String],
    can_use_root_import: bool,
) -> SourceModuleImportResolution {
    if current_source_file.is_some_and(|source_file| {
        source_file == module_ref.file_path
            || physical(source_file).is_ok_and(|resolved| resolved == module_ref.physical_path)
    }) {
        return SourceModuleImportResolution::SelfImport {
            module_ref,
            import_path: import_path.to_vec(),
            can_use_root_import,
        };
    }
    SourceModuleImportResolution::Local(module_ref)
}

/// Render the common diagnostic for an accidental source-module self import.
pub fn self_import_diagnostic_message(
    module_ref: &SourceModuleRef,
    import_path: &[String],
    can_use_root_import: bool,
) -> String {
    let message = format!(
        "module `{}` imports itself; remove this import",
        module_ref.path_segments.join(".")
    );
    if can_use_root_import && module_ref.path_segments != import_path {
        format!(
            "{message} or use `{LOAF_IMPORT_ROOT}.{}` to import a project-root module",
            import_path.join(".")
        )
    } else {
        message
    }
}

/// Resolve an `import` / `from ... import ...` into an on-disk Incan module file path.
///
/// This compatibility wrapper returns only local source files. New orchestration code should prefer
/// [`resolve_source_module_import`] or [`resolve_program_source_imports`] so stdlib and external imports are classified
/// explicitly.
pub fn resolve_import_path(base_dir: &Path, import: &ImportDecl) -> Option<PathBuf> {
    match resolve_source_module_import(base_dir, None, import) {
        SourceModuleImportResolution::Local(module_ref) => Some(module_ref.physical_path),
        SourceModuleImportResolution::SelfImport { .. }
        | SourceModuleImportResolution::Stdlib { .. }
        | SourceModuleImportResolution::Missing(_)
        | SourceModuleImportResolution::OutsideSourceRoot { .. }
        | SourceModuleImportResolution::Unaddressable { .. }
        | SourceModuleImportResolution::External => None,
    }
}

/// Return import path metadata plus candidate source-module paths for an import.
///
/// `from a.b import C` has one source module candidate, `a.b`. `import a.b.C` is ambiguous in existing syntax because
/// it can mean a module import or an item-style import; try the full path first, then the parent module. Keeping both
/// candidates here prevents CLI, LSP, and test-runner paths from drifting on that ambiguity.
pub(super) fn source_import_candidates(import: &ImportDecl) -> Option<(&ImportPath, Vec<Vec<String>>)> {
    match &import.kind {
        ImportKind::From { module, .. } if !module.segments.is_empty() => Some((module, vec![module.segments.clone()])),
        ImportKind::Module(path) if !path.segments.is_empty() => {
            let mut candidates = vec![path.segments.clone()];
            if path.segments.len() > 1 {
                let parent = path.segments[..path.segments.len() - 1].to_vec();
                if parent != path.segments {
                    candidates.push(parent);
                }
            }
            Some((path, candidates))
        }
        ImportKind::RustCrate { .. }
        | ImportKind::RustFrom { .. }
        | ImportKind::PubLibrary { .. }
        | ImportKind::PubFrom { .. }
        | ImportKind::Python(_)
        | ImportKind::Module(_)
        | ImportKind::From { .. } => None,
    }
}

/// Determine the primary base directory for resolving an import path.
pub(super) fn primary_import_base_dir(base_dir: &Path, source_root: Option<&Path>, path: &ImportPath) -> PathBuf {
    if path.is_absolute {
        return source_root
            .map(Path::to_path_buf)
            .unwrap_or_else(|| discover_source_root_from_layout(base_dir));
    }

    let mut base = base_dir.to_path_buf();
    for _ in 0..path.parent_levels {
        base = base.parent().map(Path::to_path_buf).unwrap_or(base);
    }
    base
}

/// The written spelling of a parent-relative import from a module under `source_root` whose directory, `primary_base`,
/// lies above that root (#3868).
fn parent_import_above_source_root(
    base_dir: &Path,
    source_root: Option<&Path>,
    path: &ImportPath,
    primary_base: &Path,
) -> std::io::Result<Option<String>> {
    let Some(root) = source_root.filter(|_| path.parent_levels > 0 && !path.is_absolute) else {
        return Ok(None);
    };
    if base_dir.starts_with(root) {
        return Ok((!primary_base.starts_with(root)).then(|| missing_source_module(path, &[]).spelling));
    }
    let root = physical_or_unresolved(root)?;
    let inside = physical_or_unresolved(base_dir)?.starts_with(&root);
    Ok((inside && !physical_or_unresolved(primary_base)?.starts_with(&root))
        .then(|| missing_source_module(path, &[]).spelling))
}

/// Infer a source root from conventional project layout when no manifest-driven root is available.
pub(super) fn discover_source_root_from_layout(base_dir: &Path) -> PathBuf {
    let mut project_root = base_dir.to_path_buf();
    while !project_root.join("loaf.toml").exists() && !project_root.join("src").exists() {
        if !project_root.pop() {
            break;
        }
    }
    if project_root.join("src").exists() {
        project_root.join("src")
    } else {
        project_root
    }
}

/// Resolve one of a standard package's own modules under its physical source root.
///
/// The caller checks namespace ownership and strips `std`. A directory's standard prelude and the namespace it
/// defines share one logical module identity. Record each absent candidate before the chosen file.
pub fn resolve_standard_source_module(
    source_root: &Path,
    segments: &[String],
    probes: &mut Vec<PathBuf>,
) -> Option<std::io::Result<SourceModuleRef>> {
    let mut candidates = vec![segments.to_vec()];
    if !segments.is_empty() && segments != [stdlib::STDLIB_PRELUDE_SEGMENT] {
        let mut prelude = segments.to_vec();
        prelude.push(stdlib::STDLIB_PRELUDE_SEGMENT.to_owned());
        candidates.push(prelude);
    }
    resolve_first_source_candidate(source_root, Some(source_root), &candidates, probes)
}

/// Resolve the first candidate path that exists under `base`, appending each absent path looked for to `probes`. Its
/// file is refused when Windows cannot address it without the verbatim prefix.
pub(super) fn resolve_first_source_candidate(
    base: &Path,
    identity_root: Option<&Path>,
    candidates: &[Vec<String>],
    probes: &mut Vec<PathBuf>,
) -> Option<std::io::Result<SourceModuleRef>> {
    for candidate in candidates {
        if candidate.is_empty() {
            continue;
        }
        if let Some(file_path) = resolve_module_path_from_base(base, candidate, probes) {
            let rooted_segments = identity_root.and_then(|root| logical_module_segments_from_file(root, &file_path));
            let in_source_root = rooted_segments.is_some();
            let logical_segments = rooted_segments
                .or_else(|| logical_module_segments_from_file(base, &file_path))
                .unwrap_or_else(|| candidate.clone());
            return Some(
                SourceModuleRef::new(file_path, logical_segments, in_source_root)
                    .and_then(|module| named_as_on_disk(base, module)),
            );
        }
    }
    None
}

/// Canonicalize source-module path segments.
///
/// `mod`, `__init__`, and directory-local `prelude` files are file-layout entrypoints for directory-backed modules,
/// not semantic module names. Normalize them away so the logical module identity stays consistent anywhere the
/// compiler converts source-backed module paths into logical module IDs. A root-level `prelude.incn` remains a
/// distinct module.
pub fn canonicalize_source_module_segments(segments: &[String]) -> Vec<String> {
    match segments.last().map(String::as_str) {
        Some("mod" | "__init__") => segments[..segments.len().saturating_sub(1)].to_vec(),
        Some("prelude") if segments.len() > 1 => segments[..segments.len().saturating_sub(1)].to_vec(),
        _ => segments.to_vec(),
    }
}

/// Return logical module identities for one source import in source-resolution order.
///
/// Bare imports first resolve beside the importing module and then from the source root. Absolute imports resolve from
/// the root, while relative imports walk upward from the importing module's directory. Keeping this identity-only
/// projection beside the on-disk resolver lets typechecking and later compiler stages consume the same module graph
/// without reopening the filesystem.
pub fn logical_source_import_candidates(current_module_path: &[String], path: &ImportPath) -> Vec<Vec<String>> {
    logical_source_path_candidates(
        current_module_path,
        &path.segments,
        path.is_absolute,
        path.parent_levels,
    )
}

/// Return logical source identities from qualifier components shared by AST and lowered IR imports.
pub fn logical_source_path_candidates(
    current_module_path: &[String],
    path_segments: &[String],
    is_absolute: bool,
    parent_levels: usize,
) -> Vec<Vec<String>> {
    let segments = canonicalize_source_module_segments(path_segments);
    if segments.is_empty() {
        return Vec::new();
    }
    if is_absolute {
        return vec![segments];
    }
    if current_module_path.is_empty() {
        return if parent_levels == 0 { vec![segments] } else { Vec::new() };
    }

    let Some(levels_from_module) = parent_levels.checked_add(1) else {
        return Vec::new();
    };
    let Some(mut relative) = current_module_path
        .len()
        .checked_sub(levels_from_module)
        .map(|keep| current_module_path[..keep].to_vec())
    else {
        return Vec::new();
    };
    relative.extend(segments.iter().cloned());

    if parent_levels == 0 && relative != segments {
        vec![relative, segments]
    } else {
        vec![relative]
    }
}

/// Refuse a module file that an import reached through a file system that ignores case, under a name that differs
/// from the file's own name only in case: `import helper` finding `Helper.incn`. Such an import finds no file on a
/// host whose file names are case-sensitive. The names below `base` that the import spelled are compared with the
/// same number of trailing names of the module's physical path, which spells each name as the file system stores it.
/// Names that differ in more than case are a link to another name and are not compared.
fn named_as_on_disk(base: &Path, module: SourceModuleRef) -> std::io::Result<SourceModuleRef> {
    let Ok(spelled) = module.file_path.strip_prefix(base) else {
        return Ok(module);
    };
    let spelled: Vec<_> = spelled.components().map(|part| part.as_os_str()).collect();
    let stored: Vec<_> = module.physical_path.components().map(|part| part.as_os_str()).collect();
    let Some(stored) = stored.len().checked_sub(spelled.len()).map(|start| &stored[start..]) else {
        return Ok(module);
    };
    let other_case = spelled.iter().zip(stored).find(|(spelled, stored)| {
        **spelled != **stored && spelled.to_string_lossy().to_lowercase() == stored.to_string_lossy().to_lowercase()
    });
    match other_case {
        Some((spelled, stored)) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "the import names `{}` as `{}`, which differs in case: on a host whose file names are case-sensitive \
                 it finds no file; spell the import as the file is named, or rename the file",
                stored.to_string_lossy(),
                spelled.to_string_lossy()
            ),
        )),
        None => Ok(module),
    }
}

/// Derive the logical module path segments for an on-disk source module relative to `base`.
///
/// Examples:
/// - `src/foo.incn` => `["foo"]`
/// - `src/foo/bar.incn` => `["foo", "bar"]`
/// - `src/foo/mod.incn` => `["foo"]`
/// - `src/foo/bar/mod.incn` => `["foo", "bar"]`
/// - `src/foo/prelude.incn` => `["foo"]`
pub fn logical_module_segments_from_file(base: &Path, module_file: &Path) -> Option<Vec<String>> {
    let relative = if let Ok(relative) = module_file.strip_prefix(base) {
        relative.to_path_buf()
    } else {
        let canonical_base = physical(base).ok()?;
        let canonical_file = physical(module_file).ok()?;
        canonical_file.strip_prefix(&canonical_base).ok()?.to_path_buf()
    };
    let mut segments = Vec::new();

    for component in relative.components() {
        let part = component.as_os_str().to_str()?;
        let path = Path::new(part);
        let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or(part);
        segments.push(stem.to_string());
    }

    Some(canonicalize_source_module_segments(&segments))
}

/// Resolves an Incan module file under `base` from import path segments (e.g. `foo.bar` → `foo/bar`).
///
/// Returns the first authored candidate in language search order and records each preceding miss in `probes`.
pub(super) fn resolve_module_path_from_base(
    base: &Path,
    path: &[String],
    probes: &mut Vec<PathBuf>,
) -> Option<PathBuf> {
    let file_path = path
        .iter()
        .fold(base.to_path_buf(), |directory, segment| directory.join(segment));
    for candidate in source_module_candidates(&file_path) {
        if candidate.exists() {
            return Some(candidate);
        }
        probes.push(candidate);
    }
    None
}
