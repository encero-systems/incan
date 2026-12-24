//! Module and import diagnostics.
//!
//! Errors related to the module system: circular imports, missing files, and visibility violations.

use crate::ast::Span;

use crate::diagnostics::CompileError;
use incan_lang::lang::stdlib;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

/// Circular import detected.
pub fn circular_import(path: &std::path::Path, span: Span) -> CompileError {
    CompileError::new(format!("Circular import detected: {}", path.display()), span)
}

/// Cannot read file.
pub fn cannot_read_file(path: &std::path::Path, error: &std::io::Error, span: Span) -> CompileError {
    CompileError::new(format!("Cannot read '{}': {}", path.display(), error), span)
}

/// An import names a source module that no file of the program defines.
///
/// `module` is the path as written. `standard_module` is the standard-library module the same bare path names under
/// `std`, when there is one: the import most likely meant it. Otherwise the hint names `module_files`, the file each
/// directory the import resolves from would hold, as the user should see them (project-relative where possible).
pub fn source_module_not_found(
    module: &str,
    standard_module: Option<&str>,
    module_files: &[String],
    span: Span,
) -> CompileError {
    let error = CompileError::new(format!("Module `{module}` does not exist"), span)
        .with_stable_code("INCAN-I0001")
        .with_primary_label(format!("no source file defines `{module}`"));
    if let Some(standard_module) = standard_module {
        return error.with_hint(format!(
            "To use the standard-library module, import `{standard_module}`"
        ));
    }
    let files = module_files
        .iter()
        .map(|file| format!("`{file}`"))
        .collect::<Vec<_>>()
        .join(" or ");
    error.with_hint(format!("Create {files}, or correct the module path"))
}

/// A parent-relative import climbs above the project's source root, where no module path names a file (#3868).
pub fn source_module_outside_root(module: &str, span: Span) -> CompileError {
    CompileError::new(format!("Module `{module}` is outside the project's source root"), span)
        .with_stable_code("INCAN-I0001")
        .with_primary_label(format!("`{module}` climbs above the source root"))
        .with_note("A module is named by its path under the source root; a file above the root has no module path")
        .with_hint("Move the module under the source root, or import it through a declared Loaf dependency")
}

/// Import path `std.<module>` does not match any known Incan stdlib module.
///
/// Rust standard library paths must use the `rust::` prefix (e.g. `from rust::std::f64::consts import PI`).
pub fn unknown_stdlib_module(module: &str, span: Span) -> CompileError {
    CompileError::new(format!("Unknown stdlib module `{module}`"), span)
        .with_hint(format!(
            "Known stdlib modules: {}",
            stdlib::known_stdlib_modules_for_hint().join(", ")
        ))
        .with_hint("To import from the Rust standard library, use: `from rust::std::... import ...`")
}

/// `import python "package"` names no module the compiler can provide (#1561).
///
/// The grammar reserves the form, but no Python interop exists behind it: the import would bind a name that nothing
/// resolves and the build would fail on it, so the check refuses it.
pub fn python_import_unsupported(package: &str, span: Span) -> CompileError {
    CompileError::new(
        format!("`import python \"{package}\"` is not supported: Incan has no Python interop"),
        span,
    )
    .with_hint("Import an Incan module (`import pkg`, `from pub::pkg import item`) or a Rust crate (`from rust::crate import item`)")
}

/// Import path `std.<module>` is known, but the requested item is not part of that stdlib module's public surface.
pub fn stdlib_import_not_exported(name: &str, module: &str, span: Span) -> CompileError {
    CompileError::new(
        format!("Cannot import `{name}` from stdlib module `{module}`: it is not exported by that module"),
        span,
    )
    .with_hint("Use a supported stdlib import name from this module")
    .with_hint("To import from the Rust standard library, use: `from rust::std::... import ...`")
}

/// An item of `from std import …` names something other than a standard-library submodule.
///
/// The standard-library root binds its submodules (`from std import toml`) and nothing else. The traits the root's own
/// source imports (`Debug`, `Eq`, `Clone`, `From`, `Add`, `Error`, `Index`, `Callable`, …) are not members of the
/// root: each is declared in a `std.*` module, which `declaring_module` names when the compiler knows it. Without one,
/// the hint lists the modules the root does bind.
pub fn std_root_member_not_exported(name: &str, declaring_module: Option<&str>, span: Span) -> CompileError {
    let error = CompileError::new(
        format!("Cannot import `{name}` from `std`: the standard-library root exports only its submodules"),
        span,
    );
    match declaring_module {
        Some(module) => error.with_hint(format!(
            "`{name}` is declared in `{module}`: `from {module} import {name}`"
        )),
        None => error.with_hint(format!(
            "Known stdlib modules: {}",
            stdlib::known_stdlib_modules_for_hint().join(", ")
        )),
    }
}

/// A resolved namespace exposes no visible declaration under the requested member name.
pub fn namespace_member_not_found(namespace: &str, member: &str, span: Span) -> CompileError {
    CompileError::type_error(format!("`{namespace}` has no member `{member}`",), span)
        .with_hint("Check the member spelling and the namespace's public declarations")
}

/// A qualified path continues through a binding that does not expose a namespace.
pub fn qualified_name_head_not_namespace(head: &str, span: Span) -> CompileError {
    CompileError::type_error(format!("`{head}` does not expose a namespace"), span)
        .with_hint("Qualify a module, type, or value whose members are visible here")
}

/// Following imported-name links returned to the first link without reaching a declaration.
pub fn import_link_loop(links: &[(String, SymbolOrigin, Span)], span: Span) -> CompileError {
    let mut names = links
        .iter()
        .map(|(spelling, _, _)| spelling.clone())
        .collect::<Vec<_>>();
    if let Some(first) = names.first().cloned() {
        names.push(first);
    }
    let mut error = CompileError::type_error(
        format!("`{}` is imported in a loop: {}", link_name(links), names.join(" -> ")),
        span,
    )
    .with_stable_code("INCAN-I0104")
    .with_primary_label("used here");
    for (index, (spelling, origin, declaration_span)) in links.iter().enumerate() {
        let target = &links[(index + 1) % links.len()].0;
        let suffix = if index + 1 == links.len() {
            ", which closes the loop"
        } else {
            ""
        };
        let identity = CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: origin.clone(),
            declaration_name: spelling.rsplit('.').next().unwrap_or(spelling).to_string(),
            kind: SemanticSourceTargetKind::Other("import".to_string()),
            scope_discriminant: None,
            declaration_span: *declaration_span,
        };
        error = error.with_related_declaration(identity, format!("`{spelling}` is `{target}`{suffix}"));
    }
    error.with_hint(format!(
        "one of these must declare `{}` instead of re-exporting it",
        link_name(links)
    ))
}

/// Return the repeated local name of a link loop, or a neutral fallback for an internally empty path.
fn link_name(links: &[(String, SymbolOrigin, Span)]) -> &str {
    links
        .first()
        .and_then(|(spelling, _, _)| spelling.rsplit('.').next())
        .unwrap_or("this name")
}

/// A module-qualified type annotation (`mod.Type`) named a member the module does not declare as a type.
///
/// The root resolved to a module binding, so the spelling was a real module walk; it is the tail that fails. Naming
/// the module keeps the message about the declaration the author was after rather than about the syntax. `module`
/// is the import spelling of the module the root is bound to (`beta`, `std.toml`, `pub::widgets.catalog`), not the
/// local alias, so the hint's `from ... import` line is one the author can paste.
pub fn qualified_type_not_declared(spelling: &str, module: &str, member: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!("`{spelling}` is not a type: module `{module}` declares no type or trait named `{member}`"),
        span,
    )
    .with_hint(format!(
        "Check the module's public declarations, or import the type directly with `from {module} import {member}`"
    ))
}

/// A module-qualified type annotation (`web.Html`) named a built-in type its module provides.
///
/// The module does provide the member -- `from std.web import Html` binds it -- but as a compiler-owned type backed by
/// a Rust re-export rather than as a declaration, and a module-qualified annotation resolves only a type or trait the
/// module declares. `module` is the import spelling of the module, so the hint's `from ... import` line is one the
/// author can paste.
pub fn qualified_type_names_surface_type(spelling: &str, module: &str, member: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!(
            "`{spelling}` cannot be written through its module: `{module}` provides `{member}` as a built-in type, \
             which a module-qualified annotation cannot name"
        ),
        span,
    )
    .with_hint(format!("Import the type directly with `from {module} import {member}`"))
    .with_note("A module-qualified annotation resolves only a type or trait the module declares")
}

/// A module-qualified type annotation (`name.Type`) has a root that is bound to something other than a module.
///
/// Only a module binding can qualify a type name. A value, type, or trait in root position is a different construct
/// that type position has no meaning for, so it is refused here instead of reaching a later stage that would have to
/// guess -- the previous behavior was an emitter panic on the dotted spelling (#1437).
pub fn qualified_type_root_not_a_module(spelling: &str, root: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!("`{spelling}` is not a type: `{root}` is not a module binding"),
        span,
    )
    .with_hint("Qualify a type with an imported module (`import pkg.mod` then `mod.Type`), or import the type directly")
}

/// A crate-root `import rust::crate_name` binding was used in type position.
///
/// RFC 041: crate-root imports name the crate as a namespace, not a concrete Rust type. Authors should import a
/// specific item with `from rust::crate_name import TypeName` (or a longer rooted `import rust::...` path).
pub fn rust_crate_root_used_as_type(local_name: &str, crate_path: &str, span: Span) -> CompileError {
    CompileError::new(
        format!("`{local_name}` is a crate-root `rust::` import (`{crate_path}`) and cannot be used as a type"),
        span,
    )
    .with_hint(format!(
        "Import a concrete item, e.g. `from rust::{crate_path} import YourType`"
    ))
    .with_note("Crate-root `import rust::...` binds the crate namespace, not a single Rust type")
}

/// Rust item exists but is not publicly visible from the importing module.
pub fn rust_item_not_public(local_name: &str, canonical_path: &str, span: Span) -> CompileError {
    CompileError::new(
        format!("Rust item `{local_name}` (`{canonical_path}`) is not public"),
        span,
    )
    .with_hint("Import a public item or expose it from the Rust crate with `pub`")
    .with_note("RFC 041 requires visibility-aware Rust metadata for `rust::` imports")
}

/// A `rust::` import names no item of its crate: rustc read the crate version, target and features the project
/// selects, and its public API has nothing at the path. `canonical_path` starts with `crate_name`.
pub fn rust_item_not_in_crate(crate_name: &str, canonical_path: &str, span: Span) -> CompileError {
    let item = canonical_path
        .strip_prefix(crate_name)
        .and_then(|rest| rest.strip_prefix("::"))
        .unwrap_or(canonical_path);
    CompileError::new(format!("Rust crate `{crate_name}` has no public item `{item}`"), span)
        .with_note(format!(
            "`rust::{canonical_path}` names nothing in the public API of the `{crate_name}` version, target and \
             features this project selects"
        ))
        .with_hint("Check the item's spelling, or select a crate version or feature that declares it")
}

/// A `rust::` import of a local crate checked metadata has no admitted facts for. Checked metadata starts no native
/// work, so it reads only the facts a build of the project admitted. `changed` names what no longer matches the
/// crate's build, in words; it is empty when its library was never admitted. `linked` names the route to a
/// dependency that prevented admission, with the causal library last.
pub fn rust_item_without_admitted_facts(
    crate_name: &str,
    canonical_path: &str,
    changed: &str,
    linked: &[String],
    span: Span,
) -> CompileError {
    let item = canonical_path
        .strip_prefix(crate_name)
        .and_then(|rest| rest.strip_prefix("::"))
        .unwrap_or(canonical_path);
    let detail = if let Some((library, route)) = linked.split_last() {
        let through = if route.is_empty() {
            String::new()
        } else {
            format!(" through `{}`", route.join("` → `"))
        };
        let dependency = format!("library `{library}`, which crate `{crate_name}` links{through}");
        if changed.is_empty() {
            format!("no build admitted {dependency}")
        } else {
            format!("{dependency}, has changed since it was built ({changed})")
        }
    } else if changed.is_empty() {
        format!("no build admitted facts for crate `{crate_name}`")
    } else {
        format!("{changed} changed since crate `{crate_name}` was built")
    };
    let message = if canonical_path == crate_name {
        format!("Rust crate `{crate_name}` has no admitted facts")
    } else {
        format!("Rust item `{item}` of crate `{crate_name}` has no admitted facts")
    };
    CompileError::new(message, span)
        .with_stable_code("INCAN-T0138")
        .with_primary_label("this import needs checked Rust facts")
        .with_note(format!(
            "Checked metadata starts no native work: it reads the Rust facts a build of this project admitted, and {detail}"
        ))
        .with_hint("Build the project once, then ask for its metadata again")
}

/// Rust `core`/`alloc` imports are reserved for future no_std/target work.
pub fn unsupported_rust_core_alloc(crate_name: &str, span: Span) -> CompileError {
    CompileError::new(
        format!("`rust::{crate_name}` is not supported yet (reserved for future no_std/target support)"),
        span,
    )
    .with_hint("Use `rust::std::...` for standard-library interop in this release")
    .with_note("Support for `rust::core` / `rust::alloc` will be introduced in a future RFC")
}

/// A `rust::` import names a crate outside the dependency origins admitted by the project.
pub fn rust_crate_not_declared(crate_name: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!("Rust crate `{crate_name}` is not declared by this project"),
        span,
    )
    .with_hint(format!(
        "Declare `{crate_name}` under `[dependencies]` with its `loaf` identity or add the Loaf that supplies its Rust facet"
    ))
    .with_note("Cached Rust metadata does not grant a project dependency authority")
}

/// A `rust::` import spells a Rust path an earlier release documented and this release removed; `current` is the path
/// that replaced it.
pub fn retired_rust_import_path(retired: &str, current: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!("`rust::{retired}` has been removed; import from `rust::{current}` instead"),
        span,
    )
    .with_stable_code("INCAN-T0150")
    .with_primary_label("removed import path")
    .with_hint(format!(
        "Replace `rust::{retired}` with `rust::{current}` in this import"
    ))
}

/// Soft keyword usage requires importing its stdlib namespace.
pub fn soft_keyword_requires_import(keyword: &str, namespace: &str, span: Span) -> CompileError {
    CompileError::new(
        format!("`{keyword}` is only available after importing `std.{namespace}`"),
        span,
    )
    .with_hint(format!(
        "Add `import std.{namespace}` or `from std.{namespace} import ...`"
    ))
}

/// Failed to load marker metadata from the `std.testing` provider.
pub fn invalid_std_testing_marker_metadata(details: &str, span: Span) -> CompileError {
    CompileError::new(
        "Failed to load marker metadata from the std.testing provider".to_string(),
        span,
    )
    .with_hint(format!("Details: {details}"))
    .with_hint("Fix the std.testing marker metadata instead of relying on fallback defaults")
}

/// Importing a private or not exported name from a module.
pub fn import_not_exported(name: &str, module_path: &str, exported_names: &[String], span: Span) -> CompileError {
    let mut names = exported_names.to_vec();
    names.sort();
    let exports = if names.is_empty() {
        "<none>".to_string()
    } else {
        names.join(", ")
    };

    CompileError::new(
        format!(
            "Cannot import `{}` from `{}`: it is private or not exported. Mark it `pub` in that module.",
            name, module_path
        ),
        span,
    )
    .with_hint(format!("Public exports from `{}`: {}", module_path, exports))
}

/// Importing a name from a module that does not export it while other modules of the program do: the module at most
/// imports the name itself, which makes it no export of that module (RFC 176). `exporting_modules` is sorted.
pub fn import_not_exported_by_module(
    name: &str,
    module_path: &str,
    exporting_modules: &[String],
    span: Span,
) -> CompileError {
    let modules = exporting_modules
        .iter()
        .map(|module| format!("`{module}`"))
        .collect::<Vec<_>>()
        .join(" or ");
    let which = if exporting_modules.len() == 1 {
        "which exports it"
    } else {
        "each of which exports it"
    };
    CompileError::new(format!("`{name}` is not exported by `{module_path}`"), span)
        .with_stable_code("INCAN-I0001")
        .with_primary_label(format!("`{module_path}` does not export `{name}`"))
        .with_hint(format!(
            "Import it from {modules}, {which}, or re-export it from `{module_path}` with `pub from`"
        ))
}

/// Importing a name from a namespace whose own module (its prelude) does not re-export it, while a module inside the
/// namespace exports it: the namespace is the documented import path, so the fix is its `pub from` line (RFC 176).
pub fn import_not_reexported_by_namespace(
    name: &str,
    namespace: &str,
    exporting_module: &str,
    span: Span,
) -> CompileError {
    CompileError::new(format!("`{name}` is not exported by `{namespace}`"), span)
        .with_stable_code("INCAN-I0001")
        .with_primary_label(format!("`{namespace}` does not export `{name}`"))
        .with_hint(format!(
            "Re-export it from `{namespace}` with `pub from {exporting_module} import {name}` in that namespace's prelude"
        ))
}

/// Refuse an import of a type whose provider explicitly records its public-to-private migration.
pub fn import_made_private(
    name: &str,
    module_path: &str,
    message: Option<&str>,
    replacement: Option<&str>,
    span: Span,
) -> CompileError {
    let mut error = CompileError::new(
        format!("Cannot import `{name}` from `{module_path}`: the type is private"),
        span,
    )
    .with_stable_code("INCAN-T0133");
    if let Some(message) = message {
        error = error.with_hint(message);
    }
    if let Some(replacement) = replacement {
        error = error.with_hint(format!("Use `{replacement}` instead"));
    }
    error
}

/// `src/lib.incn` public exports must use `pub from ... import ...`.
pub fn library_pub_reexport_requires_from(span: Span) -> CompileError {
    CompileError::new("Library exports must use `pub from ... import ...`".to_string(), span)
        .with_hint("Use `pub from module import Name` in `src/lib.incn`")
}

/// A `pub from ... import ...` statement in `src/lib.incn` references an unknown module.
pub fn library_reexport_unknown_module(module_path: &str, known_modules: &[String], span: Span) -> CompileError {
    let mut modules = known_modules.to_vec();
    modules.sort();
    let known = if modules.is_empty() {
        "<none>".to_string()
    } else {
        modules.join(", ")
    };

    CompileError::new(
        format!("Cannot re-export from `{module_path}`: module not found in this library build"),
        span,
    )
    .with_hint(format!("Known modules: {}", known))
}

/// Duplicate exported name in `src/lib.incn`.
pub fn duplicate_library_export(name: &str, first_span: Span, duplicate_span: Span) -> CompileError {
    CompileError::new(
        format!("Duplicate library export `{name}` in `src/lib.incn`"),
        duplicate_span,
    )
    .with_related_span(first_span, "First export with this public name")
    .with_hint("Rename one of the exports with `as`, or remove the duplicate")
}

/// `from pub::... import ...` references a library not declared in `loaf.toml [dependencies]`.
pub fn unknown_pub_library(library: &str, known_libraries: &[String], span: Span) -> CompileError {
    let mut known = known_libraries.to_vec();
    known.sort();
    let known = if known.is_empty() {
        "<none>".to_string()
    } else {
        known.join(", ")
    };

    CompileError::new(format!("Unknown `pub::` library `{library}`"), span)
        .with_hint("Declare it in `loaf.toml [dependencies]` and build the dependency library first")
        .with_hint(format!("Known libraries: {known}"))
}

/// A program's entry module is held by its project's shared library, but that library was built before it listed the
/// program entries of its modules, so the program cannot bind its entry's `main`.
pub fn project_library_lists_no_program_entries(library: &str, module_path: &[String], span: Span) -> CompileError {
    CompileError::new(
        format!(
            "the project library `{library}` lists no program entries, so the program cannot run `main` of module `{}`",
            module_path.join(".")
        ),
        span,
    )
    .with_hint("Rebuild the project library: it was built before it listed the program entry of each module")
}

/// A symbol was requested from a known `pub::` library but is not part of its manifest exports.
pub fn pub_library_symbol_not_exported(
    symbol: &str,
    library: &str,
    exported_names: &[String],
    span: Span,
) -> CompileError {
    let mut names = exported_names.to_vec();
    names.sort();
    let exports = if names.is_empty() {
        "<none>".to_string()
    } else {
        names.join(", ")
    };

    CompileError::new(format!("`{symbol}` is not exported by `pub::{library}`"), span)
        .with_hint(format!("Available exports from `pub::{library}`: {exports}"))
}

/// A nested public module namespace does not exist in the checked package artifact. The hint lists the public
/// modules the artifact has, or says it has none.
///
/// `admitted_copy` names the Loaf's package when the unit reads it from a copy Oven admitted from a local directory:
/// a module added there after the admission reaches the unit only through `oven update`, so the refusal says so.
pub fn pub_library_module_not_found(
    library: &str,
    module_path: &[String],
    available_modules: &[String],
    admitted_copy: Option<&str>,
    span: Span,
) -> CompileError {
    let requested = module_path.join(".");
    let hint = if available_modules.is_empty() {
        format!("`pub::{library}` exposes no public module; import from `pub::{library}` itself")
    } else {
        format!(
            "Available public modules from `pub::{library}`: {}",
            available_modules.join(", ")
        )
    };
    let error = CompileError::new(
        format!("Public module `pub::{library}.{requested}` does not exist"),
        span,
    )
    .with_hint(hint);
    match admitted_copy {
        Some(name) => error.with_hint(format!(
            "`pub::{library}` is a copy of the local Loaf `{name}`; when the module was added after that copy, \
             run `oven update {name}` to admit it again"
        )),
        None => error,
    }
}

/// More than one source declaration maps to the same derived public-module member.
pub fn pub_library_module_member_ambiguous(
    library: &str,
    module_path: &[String],
    member: &str,
    source_modules: &[String],
    span: Span,
) -> CompileError {
    let namespace = if module_path.is_empty() {
        format!("pub::{library}")
    } else {
        format!("pub::{library}.{}", module_path.join("."))
    };
    let exact_imports = source_modules
        .iter()
        .filter(|source_module| !source_module.contains(' ') && !source_module.contains('`'))
        .map(|source_module| format!("`from pub::{library}.{source_module} import {member}`"))
        .collect::<Vec<_>>();
    let mut error = CompileError::new(format!("`{member}` is ambiguous in public module `{namespace}`"), span)
        .with_hint(format!(
            "Conflicting public declarations come from: {}",
            source_modules.join(", ")
        ));
    if !exact_imports.is_empty() {
        error = error.with_hint(format!("Import the exact child module: {}", exact_imports.join(" or ")));
    }
    error.with_hint("Rename one declaration or add an explicit public facade export")
}

/// A known `pub::` export exists only behind package features that are not active for this dependency projection.
pub fn pub_library_symbol_requires_features(
    symbol: &str,
    library: &str,
    required_feature_sets: &[Vec<String>],
    span: Span,
) -> CompileError {
    let mut alternatives = required_feature_sets.to_vec();
    for features in &mut alternatives {
        features.sort();
        features.dedup();
    }
    alternatives.sort();
    alternatives.dedup();

    let (message, remedy) = if let [features] = alternatives.as_slice() {
        let rendered = features
            .iter()
            .map(|feature| format!("`{feature}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let manifest_features = render_manifest_feature_set(features);
        (
            format!("`{symbol}` from `pub::{library}` requires disabled package feature(s): {rendered}"),
            format!("Add `features = {manifest_features}` to dependency `{library}` in `loaf.toml`"),
        )
    } else {
        let rendered = alternatives
            .iter()
            .map(|features| {
                features
                    .iter()
                    .map(|feature| format!("`{feature}`"))
                    .collect::<Vec<_>>()
                    .join(" + ")
            })
            .collect::<Vec<_>>()
            .join(" or ");
        let manifest_sets = alternatives
            .iter()
            .map(|features| format!("`features = {}`", render_manifest_feature_set(features)))
            .collect::<Vec<_>>()
            .join(" or ");
        (
            format!("`{symbol}` from `pub::{library}` requires one disabled package feature set: {rendered}"),
            format!("Enable one of {manifest_sets} on dependency `{library}` in `loaf.toml`"),
        )
    };

    CompileError::new(message, span)
        .with_stable_code("INCAN-I0103")
        .with_hint(remedy)
        .with_hint("Incan package features are selected in the dependency declaration, not with Cargo feature flags")
}

/// Render one deterministic Incan dependency feature array for a diagnostic remedy.
fn render_manifest_feature_set(features: &[String]) -> String {
    let values = features
        .iter()
        .map(|feature| format!("\"{feature}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{values}]")
}

/// A `pub::` import binding collides with an already-defined local/imported symbol.
pub fn pub_library_import_name_collision(name: &str, existing_kind: &str, span: Span) -> CompileError {
    CompileError::new(
        format!("Cannot import `{name}` from `pub::`: a {existing_kind} named `{name}` is already in scope"),
        span,
    )
    .with_hint(format!(
        "Use an alias to avoid the collision, e.g. `from pub::mylib import {name} as {name}FromLib`"
    ))
}

#[cfg(test)]
mod tests {
    use super::pub_library_module_not_found;
    use crate::ast::Span;

    /// A Loaf without public modules says so instead of listing a placeholder; one with modules lists them.
    #[test]
    fn missing_public_module_hint_names_what_the_loaf_exposes() {
        let none = pub_library_module_not_found("db", &["extra".to_owned()], &[], None, Span::default());
        assert_eq!(none.message, "Public module `pub::db.extra` does not exist");
        assert_eq!(
            none.hints(),
            ["`pub::db` exposes no public module; import from `pub::db` itself"]
        );
        let some = pub_library_module_not_found(
            "db",
            &["extra".to_owned()],
            &["tables".to_owned(), "rows.cells".to_owned()],
            None,
            Span::default(),
        );
        assert_eq!(
            some.hints(),
            ["Available public modules from `pub::db`: tables, rows.cells"]
        );
        let copied = pub_library_module_not_found("db", &["extra".to_owned()], &[], Some("local_db"), Span::default());
        assert_eq!(
            copied.hints()[1],
            "`pub::db` is a copy of the local Loaf `local_db`; when the module was added after that copy, run \
             `oven update local_db` to admit it again"
        );
    }
}
