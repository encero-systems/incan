//! The arena's Rust items by their path, so that a lookup by path doesn't read every symbol.

use std::collections::HashMap;
use std::sync::Arc;

use incan_lang::interop::RustItemMetadata;

use super::{Symbol, SymbolId, SymbolKind, SymbolTable};
use crate::typechecker::TypeChecker;

/// The symbols that carry checked Rust metadata, by normalized path and in definition order.
#[derive(Debug, Default)]
pub(super) struct RustItems(HashMap<String, Vec<SymbolId>>);

/// The metadata that a symbol of the Rust item at `path` was defined with.
fn metadata_at<'a>(symbol: &'a Symbol, path: &str) -> Option<&'a Arc<RustItemMetadata>> {
    match &symbol.kind {
        SymbolKind::RustItem(info) if TypeChecker::normalize_rust_namespace_path(&info.path) == path => {
            info.metadata.as_ref()
        }
        _ => None,
    }
}

impl SymbolTable {
    /// Append one symbol to the arena.
    pub(super) fn push_symbol(&mut self, symbol: Symbol) {
        if let SymbolKind::RustItem(info) = &symbol.kind
            && info.metadata.is_some()
        {
            let path = TypeChecker::normalize_rust_namespace_path(&info.path);
            let ids = self.rust_items.0.entry(path.to_owned()).or_default();
            ids.push(self.symbols.len());
        }
        self.symbols.push(symbol);
    }

    /// Take the symbols from `start` on out of the arena.
    pub(super) fn take_symbols_from(&mut self, start: SymbolId) -> Vec<Symbol> {
        let symbols = self.symbols.split_off(start);
        for symbol in &symbols {
            if let SymbolKind::RustItem(info) = &symbol.kind
                && let Some(ids) = self
                    .rust_items
                    .0
                    .get_mut(TypeChecker::normalize_rust_namespace_path(&info.path))
            {
                ids.retain(|id| *id < start);
            }
        }
        symbols
    }

    /// Borrow a visible source binding for one native path from its existing item index. Shadowed imports and bindings
    /// whose scope has ended cannot name the type in a diagnostic.
    pub(crate) fn visible_rust_item_name(&self, path: &str) -> Option<&str> {
        let ids = self
            .rust_items
            .0
            .get(TypeChecker::normalize_rust_namespace_path(path))?;
        ids.iter().find_map(|id| {
            let symbol = self.symbols.get(*id)?;
            (self.lookup(&symbol.name) == Some(*id)).then_some(symbol.name.as_str())
        })
    }

    /// The metadata of the first symbol defined for the Rust item at the normalized `path`.
    pub(crate) fn attached_rust_metadata(&self, path: &str) -> Option<&Arc<RustItemMetadata>> {
        let ids = self.rust_items.0.get(path)?;
        ids.iter()
            .find_map(|id| self.symbols.get(*id).and_then(|symbol| metadata_at(symbol, path)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, RustItemMetadata, Symbol, SymbolKind, SymbolTable};
    use crate::ast::Span;
    use crate::symbols::{RustImportBindingKind, RustItemInfo};
    use incan_lang::interop::{RustItemKind, RustTypeInfo, RustVisibility};

    /// An import of `path`, with metadata that names `definition` or without metadata.
    fn import(path: &str, definition: Option<&str>) -> Symbol {
        let metadata = definition.map(|definition| {
            Arc::new(RustItemMetadata {
                canonical_path: path.into(),
                definition_path: Some(definition.into()),
                visibility: RustVisibility::Public,
                kind: RustItemKind::Type(RustTypeInfo::default()),
            })
        });
        Symbol {
            name: "Item".into(),
            kind: SymbolKind::RustItem(RustItemInfo {
                crate_name: "demo".into(),
                path: path.into(),
                binding: RustImportBindingKind::FromImport,
                metadata,
            }),
            span: Span::default(),
            scope: 0,
        }
    }

    /// The first definition with metadata answers, also for the `rust::` spelling. A discarded trial leaves no
    /// answer behind, and a published one is found.
    #[test]
    fn a_rust_item_is_found_by_its_path() {
        let mut table = SymbolTable::new();
        let definition = |table: &SymbolTable, path: &str| {
            table
                .attached_rust_metadata(path)
                .and_then(|metadata| metadata.definition_path.clone())
        };
        table.define(import("demo::Item", None));
        assert_eq!(definition(&table, "demo::Item"), None);
        assert_eq!(table.visible_rust_item_name("demo::Item"), None);
        table.define_explicit_shadow(import("rust::demo::Item", Some("first")));
        table.define_explicit_shadow(import("demo::Item", Some("second")));
        assert_eq!(definition(&table, "demo::Item").as_deref(), Some("first"));
        assert_eq!(table.visible_rust_item_name("demo::Item"), Some("Item"));

        let mark = table.mark_candidate_allocations();
        table.enter_scope(crate::symbols::ScopeKind::Block);
        table.define(import("demo::Trial", Some("trial")));
        assert_eq!(table.visible_rust_item_name("demo::Item"), None);
        table.exit_scope();
        assert_eq!(table.visible_rust_item_name("demo::Item"), Some("Item"));
        let trial = table.detach_candidate_allocations(mark);
        assert_eq!(definition(&table, "demo::Trial"), None);
        table.publish_candidate_allocations(trial);
        assert_eq!(definition(&table, "demo::Trial").as_deref(), Some("trial"));
    }
}
