//! The Incan compiler frontend: the checked program and the provider facts it is checked against.
//!
//! The kernel supplies the syntax; this crate owns everything from the parsed module to the typed program:
//! - `lexer`: tokenization of source code
//! - `parser`: parsing tokens into AST
//! - `ast`: abstract syntax tree definitions
//! - `symbols`: symbol table and scope management
//! - `typechecker`: type checking and validation
//! - `diagnostics`: error reporting and lints
//! - `module`: canonical source-module resolution for multi-file projects
//! - `loaf_index`: the compiled Loaves (dependencies and standard packages) the typechecker resolves imports against
//! - `semantics_registry`: the surface-semantics packs both the frontend and the backend consult

// Syntax components are provided by the shared incan_syntax crate.
pub use incan_syntax::{
    ast, ast_walk, compiler_stack, diagnostics, editor_document, editor_loaves, lexer, parser, source_security,
};
pub use parsed_module::ParsedModule;

// Compiler-specific pieces remain local.
pub mod api_metadata;
pub mod body_ir;
mod body_ir_parameter_names;
pub mod checked_document;
pub mod checker_records;
mod closure_body;
pub mod contract_metadata;
pub mod declaration_interface;
pub mod decorator_resolution;
mod documentation;
pub mod executable_resolution;
pub mod hir;
pub mod library_exports;
pub mod library_manifest;
pub mod library_publication;
pub mod loaf_index;
pub mod module;
mod nominal_inventory;
pub mod numeric_adapters;
mod numeric_conversions;
pub mod ownership_metadata;
pub mod package_paths;
pub mod parsed_module;
pub mod partial_projection;
pub mod registry_metadata;
pub mod resolved_type_subst;
pub mod rust_abi_cache;
pub mod rust_type_display;
pub mod semantics_registry;
pub mod serde_usage;
pub mod surface_semantics;
pub mod symbols;
#[cfg(test)]
mod test_rows;
pub mod testing_markers;
pub mod trace_flags;
pub mod typechecker;
pub mod unadmitted_rust;
pub mod vocab_ast_bridge;
pub mod vocab_desugar_pass;

/// Read a canonical repository fixture when the frontend harness runs from its Loaf root.
#[cfg(test)]
fn read_workspace_fixture(path: &str) -> std::io::Result<String> {
    std::fs::read_to_string(std::path::Path::new("../../..").join(path))
}
