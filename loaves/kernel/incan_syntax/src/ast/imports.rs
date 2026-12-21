//! Import-related AST types: import declarations, paths, and items.

use std::fmt;

use incan_lang::lang::keywords::LOAF_IMPORT_ROOT;

use super::{Ident, Spanned, Type, Visibility};

// ============================================================================
// Const bindings (module-level)
// ============================================================================

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ConstDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub ty: Option<Spanned<Type>>,
    pub value: Spanned<super::Expr>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct StaticDecl {
    pub visibility: Visibility,
    pub name: Ident,
    pub ty: Spanned<Type>,
    pub value: Spanned<super::Expr>,
}

// ============================================================================
// Imports
// ============================================================================

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ImportDecl {
    pub visibility: Visibility,
    pub kind: ImportKind,
    pub alias: Option<Ident>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum ImportKind {
    /// An Incan module or declaration import, such as `import foo.bar` or `import loaf.config`.
    Module(ImportPath),
    /// `from module import item1, item2` or `from ..utils import x` - Python-style multi-import
    From { module: ImportPath, items: Vec<ImportItem> },
    /// `import pub::mylib` or `import pub::mylib.widgets` - Incan library namespace import
    PubLibrary {
        /// Library dependency key from `loaf.toml [dependencies]`
        library: Ident,
        /// Public module namespace below the dependency root.
        path: Vec<Ident>,
    },
    /// `from pub::mylib import Widget` or `from pub::mylib.widgets import Widget`
    PubFrom {
        /// Library dependency key from `loaf.toml [dependencies]`
        library: Ident,
        /// Public module namespace below the dependency root.
        path: Vec<Ident>,
        items: Vec<ImportItem>,
    },
    /// `import python "module"` - Python interop  FIXME: this doesn't actually work yet
    Python(String),
    /// `import rust::serde_json` - Rust crate import (direct crate usage)
    RustCrate {
        crate_name: String,
        /// Optional path within crate: `import rust::serde_json::Value`
        path: Vec<Ident>,
        /// Optional version requirement string (Cargo semver syntax).
        version: Option<String>,
        /// Optional feature list.
        features: Vec<String>,
    },
    /// `from rust::time import Instant, Duration` - Rust crate with specific items
    RustFrom {
        crate_name: String,
        /// Optional path within crate before items: `from rust::std::collections import HashMap`
        path: Vec<Ident>,
        /// Optional version requirement string (Cargo semver syntax).
        version: Option<String>,
        /// Optional feature list.
        features: Vec<String>,
        items: Vec<ImportItem>,
    },
}

/// A path in an import statement, supporting:
/// - Simple paths: `models`, `utils::helpers`
/// - Relative paths: `..common`, `super::utils`
/// - Absolute paths: `loaf.config`
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ImportPath {
    /// How many parent levels to go up (0 = current/absolute, 1 = parent, 2 = grandparent, etc.)
    pub parent_levels: usize,
    /// Whether this path starts at the Loaf's source root.
    pub is_absolute: bool,
    /// The path segments (module names)
    pub segments: Vec<Ident>,
}

impl ImportPath {
    pub fn simple(segments: Vec<Ident>) -> Self {
        Self {
            parent_levels: 0,
            is_absolute: false,
            segments,
        }
    }

    pub fn relative(parent_levels: usize, segments: Vec<Ident>) -> Self {
        Self {
            parent_levels,
            is_absolute: false,
            segments,
        }
    }

    pub fn absolute(segments: Vec<Ident>) -> Self {
        Self {
            parent_levels: 0,
            is_absolute: true,
            segments,
        }
    }

    /// Render the canonical Incan spelling of a source import.
    pub fn to_incan_path(&self) -> String {
        let mut parts = Vec::new();

        if self.is_absolute {
            parts.push(LOAF_IMPORT_ROOT);
        } else {
            for _ in 0..self.parent_levels {
                parts.push("super");
            }
        }

        parts.extend(self.segments.iter().map(String::as_str));
        parts.join(".")
    }
}

impl fmt::Display for ImportPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_incan_path())
    }
}

/// An item in a `from ... import` statement
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ImportItem {
    pub name: Ident,
    pub alias: Option<Ident>,
}
