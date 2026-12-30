//! Canonical module resolution for multi-file Incan projects.
//!
//! This module owns source-module import classification, on-disk path resolution, and logical module identity
//! derivation. CLI, LSP, and test-runner orchestration may parse sources differently, but they should all ask this
//! module which imports point at local source modules and what logical module name those files carry.

use std::path::{Path, PathBuf};

use super::ast::{Declaration, ImportDecl, ImportKind, ImportPath, Program, Span, Visibility};
use incan_lang::lang::stdlib;

mod exports;
mod source_imports;
mod source_requirements;

pub use exports::{exported_symbols, exported_type_like_docs};
pub use source_imports::{
    StdlibNamespaceItems, canonicalize_source_module_segments, logical_module_segments_from_file,
    logical_source_import_candidates, logical_source_path_candidates, resolve_import_path,
    resolve_program_source_imports, resolve_source_module_import, resolve_source_module_import_from_source_file,
    resolve_source_module_import_probing, resolve_standard_source_module, self_import_diagnostic_message,
    stdlib_namespace_items,
};
pub use source_requirements::capability_requirement_modules;

/// A resolved local source module import.
///
/// `file_path` retains the spelling selected by the import, including source symlinks. Derive `path_segments` from
/// that spelling relative to the source root or the directory that resolved the import. Directory entrypoints use
/// their directory's name. `module_name` is the underscore-joined form of those segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceModuleRef {
    pub file_path: PathBuf,
    /// The physical file used for traversal deduplication and self-import detection.
    pub physical_path: PathBuf,
    pub module_name: String,
    pub path_segments: Vec<String>,
    /// Whether `path_segments` was derived from the supplied source root.
    pub in_source_root: bool,
}

impl SourceModuleRef {
    /// Retain the selected spelling and its physical file together for later graph consumers. A file Windows cannot
    /// address without the verbatim prefix is refused.
    fn new(file_path: PathBuf, path_segments: Vec<String>, in_source_root: bool) -> std::io::Result<Self> {
        let physical_path = incan_loaf_names::physical_or_unresolved(&file_path)?;
        let module_name = path_segments.join("_");
        Ok(Self {
            file_path,
            physical_path,
            module_name,
            path_segments,
            in_source_root,
        })
    }
}

/// Classification for an import that may affect source-module graph traversal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceModuleImportResolution {
    /// Import resolved to a local Incan source file.
    Local(SourceModuleRef),
    /// Import resolved to the importing source file itself.
    ///
    /// Source-graph consumers must reject this before typechecking or lowering. A bare import is
    /// same-directory-relative, so a nested collision that intends the project root must spell `crate::...`.
    SelfImport {
        module_ref: SourceModuleRef,
        import_path: Vec<String>,
        can_use_root_import: bool,
    },
    /// Import points at an Incan stdlib source module. Callers that materialize stdlib source decide how to load it.
    ///
    /// `module_path` is the module the import names, a namespace's `prelude` path resolved to the namespace.
    Stdlib { module_path: Vec<String> },
    /// Import names a source module, but no file the path can name exists in any directory it resolves from.
    ///
    /// Source-graph consumers must refuse this before typechecking: no other provider serves a source module path,
    /// so the import would bind a name nothing declares and fail only later in compilation.
    Missing(MissingSourceModule),
    /// A parent-relative import climbs above the project's source root (#3868).
    ///
    /// A source module is named by its path under the source root, so a file above it has no module path the program
    /// could name. `spelling` is the module path as written (`..leaf`). Source-graph consumers refuse this at the
    /// import.
    OutsideSourceRoot { spelling: String },
    /// The import names a source file whose path Windows cannot address without the verbatim prefix (a component
    /// ends in a dot or a space, or is a reserved device name), or names a file by a name that differs from the
    /// file's own only in case. `message` names the component and why. Source-graph consumers refuse this at the
    /// import.
    Unaddressable { message: String },
    /// No source module is selected: a `rust::`, `pub::` or `python` import, `import this`, or a requirement namespace
    /// candidate that names no source file. A missing requirement retains its probes and is diagnosed by the checker.
    External,
}

/// A source module import whose path names no file, with what a refusal needs to name the fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingSourceModule {
    /// The module path as written, in dotted form: `helpers`, `db.models`, `..common`, `crate.config`.
    pub spelling: String,
    /// The standard-library module a bare path names under the `std` root, when there is one: `from json import ...`
    /// most likely means `std.json`.
    pub standard_module: Option<String>,
    /// The file each directory the import resolves from would hold for the module, in resolution order:
    /// `<path>.incn`, or `<path>/mod.incn` when `<path>` is already a directory.
    pub module_files: Vec<PathBuf>,
}

/// One resolved source-module request inside a parsed program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProgramSourceImport {
    /// The import declaration's or capability requirement's span.
    pub span: Span,
    /// What the import names.
    pub resolution: SourceModuleImportResolution,
    /// Every path the resolution looked for and found absent, in lookup order.
    pub probed: Vec<PathBuf>,
}

/// Kind of declaration surfaced by [`exported_type_like_docs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportedTypeLikeKind {
    Model,
    Class,
    Enum,
    Trait,
    Newtype,
}

/// Body docstring attached to a **public** type-like declaration, for documentation tooling and IDE features.
///
/// This reads the AST fields populated by the parser (`ModelDecl::docstring`, `ClassDecl::docstring`, etc.). It does
/// **not** include freestanding [`Declaration::Docstring`] items (module-level narrative) or `const` / `static` docs,
/// which use the preceding docstring declaration pattern instead.
///
/// Visibility matches [`exported_symbols`]: only `pub` declarations are listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedTypeLikeDoc {
    pub name: String,
    pub kind: ExportedTypeLikeKind,
    /// Raw docstring payload from the lexer/parser (same string the formatter round-trips).
    pub docstring: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub enum ExportedSymbol {
    Type(String),
    Trait(String),
    /// A `pub capability` declaration (RFC 104).
    ///
    /// A capability is exported like any other public declaration because the stdlib is only the *first* capability
    /// publisher: a library author declares domain capabilities in their own module and consumers reference them by
    /// import. Withholding them from the export set would make `pub` meaningless on the one declaration form whose
    /// entire purpose is to be referenced from elsewhere.
    Capability(String),
    Function(String),
    Const(String),
    Static(String),
    Reexported(String),
    Variant {
        enum_name: String,
        variant_name: String,
    },
}

#[cfg(test)]
mod tests;
