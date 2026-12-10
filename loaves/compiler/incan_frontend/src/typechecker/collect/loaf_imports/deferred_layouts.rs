//! Deferred layouts of a compiled Loaf's declarations: what an install records instead of building each layout, and
//! the build a lookup runs the first time it reads one.

use super::{Arc, CanonicalSymbolId, HashMap, SymbolKind, TypeChecker, TypeInfo};
use crate::library_manifest::compiler_records::RecordFamily;
use crate::library_manifest::declaration_records::{DeclarationSource, qualified_name};
use crate::library_manifest::install_record::LoafInstallRecord;
use crate::typechecker::TransitiveLayout;
use crate::typechecker::transitive_layouts::{LayoutDeclaration, LayoutRecipe, LayoutValue};
use serde::Deserialize;
use serde_json::Value;

/// The declaring-module scopes one install has read, by declaring module, so each is read once per install.
pub(in crate::typechecker::collect) type DeclaringScopes = HashMap<Vec<String>, Arc<HashMap<String, String>>>;

impl TypeChecker {
    /// The layout `recipe` builds, deferred until a lookup reads it.
    pub(in crate::typechecker::collect) fn deferred_layout<T: LayoutValue>(
        &self,
        recipe: LayoutRecipe,
    ) -> TransitiveLayout<T> {
        let layout = TransitiveLayout::deferred(recipe);
        #[cfg(test)]
        if self.dependency_interface_preparation_cache.eager_layouts {
            layout.get(self);
        }
        layout
    }

    /// Build one deferred layout's symbol kind exactly as its install would have: the declaration, each remapping in
    /// order, then the compiled class field provider. Authored spellings select the same declaration rows as direct
    /// readers.
    pub(in crate::typechecker) fn build_deferred_layout(&self, recipe: &LayoutRecipe) -> Option<SymbolKind> {
        let mut kind = match &recipe.declaration {
            LayoutDeclaration::Root { family, name } => self.build_root_layout(&recipe.library, *family, name)?,
            LayoutDeclaration::Api(qualified) => self.build_authored_layout(&recipe.library, qualified)?,
            LayoutDeclaration::ApiPath(path) => {
                let (module, name) = Self::normalized_api_declaration_target(path)?;
                self.build_authored_layout(&recipe.library, &qualified_name(&module, &name))?
            }
        };
        for remapping in &recipe.remappings {
            self.remap_symbol_kind_with_import_aliases(&mut kind, remapping.as_ref());
        }
        if let Some(library) = &recipe.field_provider {
            Self::mark_compiled_class_field_provider(&mut kind, library);
        }
        Some(kind)
    }

    /// Read one root projection by the name it is admitted under. Its member identities are carried by the
    /// projection, independently of that public spelling. Legacy Loaves use the same projection in their manifest.
    fn build_root_layout(&self, library: &str, family: RecordFamily, name: &str) -> Option<SymbolKind> {
        if let Some(values) = self.loaves.root_declaration_records(library, family, name).ok()? {
            let [value] = values.as_slice() else {
                return None;
            };
            if value.get("name").and_then(Value::as_str) != Some(name) {
                return None;
            }
            return self.layout_from_root_record(family, value);
        }
        let exports = &self.loaves.manifest(library)?.exports;
        match family {
            RecordFamily::Model => {
                let export = exports.models.iter().find(|export| export.name == name)?;
                Some(SymbolKind::Type(TypeInfo::Model(self.model_info_from_manifest(export))))
            }
            RecordFamily::Class => {
                let export = exports.classes.iter().find(|export| export.name == name)?;
                Some(SymbolKind::Type(TypeInfo::Class(self.class_info_from_manifest(export))))
            }
            RecordFamily::Enum => {
                let export = exports.enums.iter().find(|export| export.name == name)?;
                Some(SymbolKind::Type(TypeInfo::Enum(self.enum_info_from_manifest(export))))
            }
            RecordFamily::Newtype => {
                let export = exports.newtypes.iter().find(|export| export.name == name)?;
                Some(SymbolKind::Type(TypeInfo::Newtype(
                    self.newtype_info_from_manifest(export),
                )))
            }
            RecordFamily::Trait => {
                let export = exports.traits.iter().find(|export| export.name == name)?;
                Some(SymbolKind::Trait(self.trait_info_from_manifest(export)))
            }
            _ => None,
        }
    }

    /// Decode the published root projection into the same checker layout as a manifest export, preserving its
    /// visibility and materializable defaults. Same-package member partials and executable defaults enter elsewhere.
    pub(super) fn layout_from_root_record(&self, family: RecordFamily, value: &Value) -> Option<SymbolKind> {
        match family {
            RecordFamily::Model => Some(SymbolKind::Type(TypeInfo::Model(
                self.model_info_from_manifest(&Deserialize::deserialize(value).ok()?),
            ))),
            RecordFamily::Class => Some(SymbolKind::Type(TypeInfo::Class(
                self.class_info_from_manifest(&Deserialize::deserialize(value).ok()?),
            ))),
            RecordFamily::Enum => Some(SymbolKind::Type(TypeInfo::Enum(
                self.enum_info_from_manifest(&Deserialize::deserialize(value).ok()?),
            ))),
            RecordFamily::Newtype => Some(SymbolKind::Type(TypeInfo::Newtype(
                self.newtype_info_from_manifest(&Deserialize::deserialize(value).ok()?),
            ))),
            RecordFamily::Trait => Some(SymbolKind::Trait(
                self.trait_info_from_manifest(&Deserialize::deserialize(value).ok()?),
            )),
            _ => None,
        }
    }

    /// Build a nominal layout from the complete checked declaration selected by its authored spelling.
    pub(in crate::typechecker) fn build_authored_layout(&self, library: &str, qualified: &str) -> Option<SymbolKind> {
        let sources = self.loaves.declaration_sources(library, qualified).ok()??;
        let [source] = sources.as_slice() else { return None };
        match source {
            DeclarationSource::Root { kind, name } => {
                let family = RecordFamily::ALL
                    .into_iter()
                    .find(|family| family.as_str() == kind.name())?;
                self.build_root_layout(library, family, name)
            }
            DeclarationSource::Scoped(key) => {
                let declaration = self.loaves.scoped_declaration(library, key).ok()??;
                self.symbol_kind_from_api_declaration(None, &declaration)
            }
        }
    }

    /// The scope of the module that declares `canonical` in the identity graph `graph` of `library`, as
    /// [`Self::remap_symbol_kind_through_declaring_module`] reads it, read once per declaring module into `scopes`.
    /// `None` when the identity graph names no declaring module, where that remap changes nothing.
    pub(in crate::typechecker::collect) fn declaring_module_scope(
        &self,
        library: &str,
        record: &LoafInstallRecord,
        canonical: Option<&CanonicalSymbolId>,
        scopes: &mut DeclaringScopes,
    ) -> Option<Arc<HashMap<String, String>>> {
        let source_path = record.identity_graph.declaration_source_path(canonical?)?;
        let (_, module_path) = source_path.split_last()?;
        if let Some(scope) = scopes.get(module_path) {
            return Some(Arc::clone(scope));
        }
        let scope = Arc::new(self.recorded_declaration_scope(library, record, module_path));
        scopes.insert(module_path.to_vec(), Arc::clone(&scope));
        Some(scope)
    }
}
