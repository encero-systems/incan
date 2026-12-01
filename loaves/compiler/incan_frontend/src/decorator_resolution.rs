//! Decorator path resolution through the typechecker's symbol table.
//!
//! The rules and the alias collection read the syntax tree alone and live in [`incan_syntax::decorator_paths`], which
//! the editor and other syntax-only tools use directly; the typechecker resolves a decorator's leading segment through
//! its own import bindings.

use crate::symbols::SymbolTable;
pub use incan_syntax::decorator_paths::{
    DecoratorPrefixLookup, collect_declaration_import_aliases, collect_import_aliases, collect_rust_import_aliases,
    derive_argument_name, path_segments_with_prefix, resolve_decorator_path,
};

impl DecoratorPrefixLookup for SymbolTable {
    /// The module path the symbol table's import binding for this leading segment names.
    fn prefix_segments(&self, leading_segment: &str) -> Option<&[String]> {
        self.import_binding_path(leading_segment)
    }
}
