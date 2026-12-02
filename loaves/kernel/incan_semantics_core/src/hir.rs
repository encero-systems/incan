//! Incan HIR v0 data model.
//!
//! HIR v0 is a typed, source-mapped middle-end handoff keyed by stable compiler IDs. It is deliberately
//! declaration-level; executable bodies, with their statements, expressions and ownership facts, are Body IR's.

use std::fmt::Write;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{CanonicalSymbolId, CompilerNodeId, SemanticFactStore};

/// A source range and its compiler-owned expansion context. Diagnostics use only the range; checked facts use both.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct HirSourceSpan {
    /// Inclusive original-source byte offset.
    pub start: usize,
    /// Exclusive original-source byte offset.
    pub end: usize,
    /// Deterministic vocabulary request and output-node identity; absent for authored syntax.
    pub expansion: Option<[u8; 32]>,
}

impl HirSourceSpan {
    /// Build a source span from inclusive-exclusive byte offsets.
    pub const fn new(start: usize, end: usize) -> Self {
        Self {
            start,
            end,
            expansion: None,
        }
    }

    /// Retain source coordinates while selecting a generated node's expansion context.
    pub const fn with_expansion(mut self, expansion: Option<[u8; 32]>) -> Self {
        self.expansion = expansion;
        self
    }

    /// Whether this node came from compiler-generated syntax rather than authored source.
    pub const fn is_generated(self) -> bool {
        self.expansion.is_some()
    }

    /// Derive a distinct compiler-created child without changing its original-source range.
    pub fn expansion_child(self, role: &str) -> Self {
        let Some(parent) = self.expansion else {
            return self;
        };
        let mut digest = Sha256::new();
        digest.update(parent);
        digest.update(role.as_bytes());
        self.with_expansion(Some(digest.finalize().into()))
    }

    /// Enclose two source ranges, preserving the first node's expansion context through syntax rewrites.
    pub fn merge(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
            ..self
        }
    }
}

/// Declaration-level HIR module snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirModule {
    pub id: CompilerNodeId,
    pub path: String,
    pub declarations: Vec<HirDeclaration>,
}

impl HirModule {
    /// Render a deterministic maintainer-facing snapshot.
    pub fn render_snapshot(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(&mut out, "module {} {}", self.path, self.id);
        for decl in &self.declarations {
            let name = decl.name.as_deref().unwrap_or("<anonymous>");
            let _ = write!(
                &mut out,
                "decl {} {} {} span={}..{}",
                decl.kind.as_str(),
                name,
                decl.id,
                decl.span.start,
                decl.span.end
            );
            if let Some(type_fact_subject) = &decl.type_fact_subject {
                let _ = write!(&mut out, " type_fact={type_fact_subject}");
            }
            if let Some(canonical) = &decl.canonical {
                let _ = write!(&mut out, " identity={}", canonical.render_compact());
            }
            out.push('\n');
        }
        out
    }
}

/// Combined v0 semantic module handoff containing HIR plus semantic facts.
#[derive(Debug, Clone)]
pub struct SemanticModuleSnapshot {
    pub hir: HirModule,
    pub facts: SemanticFactStore,
}

impl SemanticModuleSnapshot {
    /// Render a deterministic maintainer-facing module snapshot.
    pub fn render_snapshot(&self) -> String {
        let mut out = self.hir.render_snapshot();
        out.push_str("facts\n");
        out.push_str(&self.facts.render_snapshot());
        out
    }
}

/// Whether a declaration is part of its module's public surface.
///
/// This mirrors the syntax-level visibility without depending on the syntax crate: `incan_semantics_core` sits below
/// `incan_syntax`, and the frontend bridge translates. Visibility is a *semantic* fact here — it decides which
/// declarations are roots of the external closure under RFC 106, and therefore whether a change to a declaration
/// can be observed by a consumer at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub enum DeclarationVisibility {
    /// Not part of the module's public surface. Reachable from a public declaration only through its body.
    #[default]
    Private,
    /// Exported from its module.
    Public,
}

impl DeclarationVisibility {
    /// Return the compact snapshot spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }
}

/// One top-level declaration in HIR v0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirDeclaration {
    pub id: CompilerNodeId,
    pub kind: HirDeclarationKind,
    pub name: Option<String>,
    pub span: HirSourceSpan,
    /// Subject ID to query for a [`crate::SemanticFactKind::Type`] fact, when this declaration has one.
    pub type_fact_subject: Option<CompilerNodeId>,
    /// Whether this declaration is part of its module's public surface.
    ///
    /// Present so a consumer can compute RFC 106's external closure without re-deriving visibility from syntax.
    /// A binding that names another declaration — an import, alias, or re-export — records the visibility of the
    /// *binding*, since that is what decides whether this module re-exports it.
    pub visibility: DeclarationVisibility,
    /// RFC 120 canonical identity of this declaration, when the frontend proved one.
    ///
    /// For a local declaration this is the identity minted at its definition; for an import binding it is the
    /// *declaring* module's identity, so every alias or re-export and its target declaration visibly share one
    /// identity in the HIR handoff. `None` means unproven (module bindings, docstrings, or declarations whose
    /// identity the frontend could not prove) — a consumer must not reconstruct one from [`Self::id`] or
    /// [`Self::name`].
    pub canonical: Option<CanonicalSymbolId>,
}

/// Top-level declaration categories represented by HIR v0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HirDeclarationKind {
    Import,
    Const,
    Static,
    Model,
    /// An RFC 104 runtime authority declaration.
    Capability,
    Class,
    Trait,
    Alias,
    Partial,
    TypeAlias,
    Newtype,
    Rusttype,
    Enum,
    Function,
    TestModule,
    Docstring,
}

impl HirDeclarationKind {
    /// Return the compact snapshot spelling for this declaration kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Const => "const",
            Self::Static => "static",
            Self::Model => "model",
            Self::Capability => "capability",
            Self::Class => "class",
            Self::Trait => "trait",
            Self::Alias => "alias",
            Self::Partial => "partial",
            Self::TypeAlias => "type_alias",
            Self::Newtype => "newtype",
            Self::Rusttype => "rusttype",
            Self::Enum => "enum",
            Self::Function => "function",
            Self::TestModule => "test_module",
            Self::Docstring => "docstring",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DeclarationVisibility, HirDeclaration, HirDeclarationKind, HirModule, HirSourceSpan, SemanticFactStore,
        SemanticModuleSnapshot,
    };
    use crate::{CompilerNodeId, CompilerNodeKind};

    #[test]
    fn hir_module_snapshot_is_deterministic() {
        let decl_id = CompilerNodeId::declaration_span("facts::hir", 1, 24);
        let type_fact_subject = CompilerNodeId::declaration("facts::hir", "run");
        let module = HirModule {
            id: CompilerNodeId::new(CompilerNodeKind::Module, "facts::hir"),
            path: "facts::hir".to_string(),
            declarations: vec![HirDeclaration {
                id: decl_id.clone(),
                kind: HirDeclarationKind::Function,
                name: Some("run".to_string()),
                span: HirSourceSpan::new(1, 24),
                type_fact_subject: Some(type_fact_subject),
                visibility: DeclarationVisibility::Public,
                canonical: None,
            }],
        };

        assert_eq!(
            module.render_snapshot(),
            "module facts::hir module:facts::hir\n\
             decl function run decl:facts::hir#decl.1..24 span=1..24 type_fact=decl:facts::hir::run\n"
        );
    }

    #[test]
    fn semantic_module_snapshot_renders_hir_and_facts() {
        let decl_id = CompilerNodeId::declaration_span("facts::hir", 1, 24);
        let type_fact_subject = CompilerNodeId::declaration("facts::hir", "run");
        let mut facts = SemanticFactStore::new();
        facts.insert(crate::SemanticFact::new(
            type_fact_subject.clone(),
            crate::SemanticFactKind::Type,
            crate::SemanticFactValue::semantic_type(crate::IncanType::Primitive(crate::IncanPrimitiveType::Int)),
        ));
        let snapshot = SemanticModuleSnapshot {
            hir: HirModule {
                id: CompilerNodeId::new(CompilerNodeKind::Module, "facts::hir"),
                path: "facts::hir".to_string(),
                declarations: vec![HirDeclaration {
                    id: decl_id.clone(),
                    kind: HirDeclarationKind::Function,
                    name: Some("run".to_string()),
                    span: HirSourceSpan::new(1, 24),
                    type_fact_subject: Some(type_fact_subject),
                    visibility: DeclarationVisibility::Public,
                    canonical: None,
                }],
            },
            facts,
        };

        assert_eq!(
            snapshot.render_snapshot(),
            "module facts::hir module:facts::hir\n\
             decl function run decl:facts::hir#decl.1..24 span=1..24 type_fact=decl:facts::hir::run\n\
             facts\n\
             decl:facts::hir::run type=int\n"
        );
    }
}
