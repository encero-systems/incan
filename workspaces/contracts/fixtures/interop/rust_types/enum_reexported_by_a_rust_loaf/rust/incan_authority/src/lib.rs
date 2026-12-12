//! Defines the Rust enum re-exported by the facade Loaf.

/// A symbol's declaration kind.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SymbolNamespace {
    /// A declaration inside an owner.
    Member,
    /// A declaration at module scope.
    Module,
}
