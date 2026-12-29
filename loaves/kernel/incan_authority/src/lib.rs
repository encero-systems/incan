//! Canonical symbol identities and runtime authority facts shared by the compiler and executor.
//!
//! The executor needs the same checked identifiers and decisions as the compiler, without linking the compiler's
//! record codecs. The compiler core re-exports these types so there is one wire shape and one matching rule.

#![deny(clippy::unwrap_used, clippy::expect_used)]

use std::fmt;

use serde::{Deserialize, Serialize};

pub mod authority;
mod authority_decisions;
mod canonical_symbols;
pub mod environment_names;
pub mod receipt_records;
pub mod receipts;
pub mod run_evidence;
pub mod run_report;
mod source_span;
mod source_targets;

pub use authority_decisions::{
    AuthorityDecision, AuthorityDenialReason, AuthorityGrantContext, AuthorityMode, AuthorityOutcome,
    AuthorityProvenance,
};
pub use canonical_symbols::{
    CanonicalStableDeclarationContext, CanonicalSymbolId, ScopeDiscriminant, SymbolNamespace, SymbolOrigin,
    canonical_module_identity, module_identity_for_path, package_module_identity,
};
pub use source_span::{HirSourceSpan, PACKAGE_PATH_ROW};
pub use source_targets::{SemanticSourceTarget, SemanticSourceTargetKind};
