//! The layout of a package declaration that owns members, read as an install reads it, for resolving a member's stored
//! path without installing the Loaf.

use super::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolKind, SymbolOrigin, TypeChecker};
use crate::library_manifest::compiler_records::RecordFamily;
use crate::library_manifest::declaration_records::qualified_name;
use crate::typechecker::transitive_layouts::{LayoutDeclaration, LayoutRecipe};

impl TypeChecker {
    /// The layout `owner` has in the Loaf indexed as `library`: its authored declaration row, otherwise its root
    /// projection or, for a Loaf published without records, its manifest export or checked API declaration, exactly as
    /// a lookup builds it.
    pub(crate) fn package_owner_layout(&self, library: &str, owner: &CanonicalSymbolId) -> Option<SymbolKind> {
        let SymbolOrigin::Package { module_path, .. } = &owner.origin else {
            return None;
        };
        let recipe = |declaration| LayoutRecipe {
            library: library.to_owned(),
            declaration,
            remappings: Vec::new(),
            field_provider: None,
        };
        let authored = LayoutDeclaration::Api(qualified_name(module_path, &owner.declaration_name));
        if let Some(layout) = self.build_deferred_layout(&recipe(authored)) {
            return Some(layout);
        }
        let family = match owner.kind {
            SemanticSourceTargetKind::Model => RecordFamily::Model,
            SemanticSourceTargetKind::Class => RecordFamily::Class,
            SemanticSourceTargetKind::Enum => RecordFamily::Enum,
            SemanticSourceTargetKind::Newtype => RecordFamily::Newtype,
            SemanticSourceTargetKind::Trait => RecordFamily::Trait,
            _ => return None,
        };
        let root = LayoutDeclaration::Root {
            family,
            name: owner.declaration_name.clone(),
        };
        if let Some(layout) = self.build_deferred_layout(&recipe(root)) {
            return Some(layout);
        }
        let mut target = module_path.clone();
        target.push(owner.declaration_name.clone());
        self.symbol_kind_from_api_target_path(self.loaves.manifest(library)?, &target)
    }
}
