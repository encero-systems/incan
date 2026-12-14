//! Bind a checked worker reference through the exact dependency that provided the expansion.

use incan_lang::lang::conventions::RESERVED_COMPILER_NAME_PREFIX;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ast;
use crate::loaf_index::LoafIndex;

/// One emitted canonical declaration and its compiler-reserved binding in the ordinary syntax tree.
#[derive(Debug, Clone)]
pub(super) struct HelperBinding {
    identity: CanonicalSymbolId,
    local: String,
}

impl HelperBinding {
    /// Decode the compiler-issued token before dropping the worker's public syntax representation.
    pub(super) fn decode(token: &Value, occurrence: &str) -> Result<Self, String> {
        let bytes: Vec<u8> = serde_json::from_value(token.clone())
            .map_err(|error| format!("malformed vocabulary helper token: {error}"))?;
        let identity =
            serde_json::from_slice(&bytes).map_err(|error| format!("malformed vocabulary helper identity: {error}"))?;
        let digest = hex::encode(Sha256::digest(occurrence.as_bytes()));
        Ok(Self {
            identity,
            local: format!("{RESERVED_COMPILER_NAME_PREFIX}vocab_helper_{digest}"),
        })
    }

    /// The synthetic local name that the generated expression reads.
    pub(super) fn local(&self) -> &str {
        &self.local
    }

    /// Find a public import route for this exact canonical declaration of the selected provider.
    /// A route is only a way to import the declaration proved by the provider's immutable identity graph.
    pub(super) fn import(self, loaves: &LoafIndex, dependency: &str) -> Result<ast::Spanned<ast::Declaration>, String> {
        let manifest = loaves
            .manifest(dependency)
            .ok_or("vocabulary helper provider is not admitted")?;
        if !matches!(&self.identity.origin, SymbolOrigin::Package { library, .. } if library == &manifest.name)
            || !matches!(
                self.identity.kind,
                SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Partial
            )
        {
            return Err("vocabulary worker returned a helper outside its checked public package".into());
        }
        let graph = &manifest.contract_metadata.identity_graph;
        let selected = graph
            .exports
            .iter()
            .filter(|export| {
                export
                    .canonical
                    .as_ref()
                    .is_some_and(|identity| identity.represents(&self.identity))
                    && graph.canonical_for_public_path(&export.public_path).as_ref() == Some(&self.identity)
            })
            .min_by_key(|export| (export.public_path.len(), &export.public_path));
        let Some((name, path)) = selected
            .and_then(|export| export.public_path.get(1..))
            .and_then(|path| path.split_last())
        else {
            return Err("vocabulary worker returned a helper that its checked public package does not publish".into());
        };
        Ok(ast::Spanned::new(
            ast::Declaration::Import(ast::ImportDecl {
                kind: ast::ImportKind::PubFrom {
                    library: dependency.into(),
                    path: path.to_vec(),
                    items: vec![ast::ImportItem {
                        name: name.clone(),
                        alias: Some(self.local),
                    }],
                },
                visibility: ast::Visibility::Private,
                alias: None,
            }),
            ast::Span::default(),
        ))
    }
}
