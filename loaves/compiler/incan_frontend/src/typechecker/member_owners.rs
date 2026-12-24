//! The types that own the fields and enum variants of the checked symbols, read once instead of for each member.

use std::collections::HashMap;

use incan_semantics_core::CanonicalSymbolId;

use super::TypeChecker;
use crate::nominal_inventory::InventoryRevision;
use crate::symbols::{SymbolId, SymbolKind, SymbolTable, TypeInfo};

/// The first type in definition order that declares each member. Types added since the last read join the directory;
/// a changed module-level symbol starts it again.
#[derive(Default)]
pub(super) struct MemberOwners {
    symbols: InventoryRevision,
    /// How many symbols this directory has read.
    extent: usize,
    owners: HashMap<CanonicalSymbolId, SymbolId>,
    #[cfg(test)]
    symbols_visited: usize,
}

impl MemberOwners {
    /// Read the symbols that this directory hasn't seen.
    fn refresh(&mut self, table: &SymbolTable) {
        let revision = table.nominal_revision();
        let symbols = table.all_symbols();
        if self.symbols != revision || self.extent > symbols.len() {
            self.symbols = revision;
            self.extent = 0;
            self.owners.clear();
        }
        #[cfg(test)]
        {
            self.symbols_visited += symbols.len() - self.extent;
        }
        for (id, symbol) in symbols.iter().enumerate().skip(self.extent) {
            let SymbolKind::Type(info) = &symbol.kind else {
                continue;
            };
            if table.identity_of(id).is_none() {
                continue;
            }
            for member in owned_members(info) {
                if !self.owners.contains_key(member) {
                    self.owners.insert(member.clone(), id);
                }
            }
        }
        self.extent = symbols.len();
    }
}

/// The fields and enum variants that a type declares with an identity of their own.
fn owned_members(info: &TypeInfo) -> Vec<&CanonicalSymbolId> {
    match info {
        TypeInfo::Class(info) => info
            .fields
            .values()
            .filter_map(|field| field.identity.as_ref())
            .collect(),
        TypeInfo::Model(info) => info
            .fields
            .values()
            .filter_map(|field| field.identity.as_ref())
            .collect(),
        TypeInfo::Enum(info) => info.variant_identities.values().collect(),
        TypeInfo::Builtin | TypeInfo::TypeAlias | TypeInfo::Newtype(_) => Vec::new(),
    }
}

impl TypeChecker {
    /// Find the type that declares a field or an enum variant among the symbols of this check.
    pub(crate) fn nominal_member_owner(&self, member: &CanonicalSymbolId) -> Option<&CanonicalSymbolId> {
        let mut directory = self.member_owners.borrow_mut();
        directory.refresh(&self.symbols);
        self.symbols.identity_of(*directory.owners.get(member)?)
    }
}

#[cfg(test)]
mod tests {
    use super::super::TypeChecker;
    use super::{CanonicalSymbolId, SymbolKind, owned_members};
    use crate::ast::Program;

    /// Parse one module of the graph.
    fn program(source: &str) -> Result<Program, String> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
    }

    /// Import this many modules whose types all declare members with the same names. Return the checker, and each
    /// member with the first type that declares it.
    fn modules(count: usize) -> Result<(TypeChecker, Vec<(CanonicalSymbolId, CanonicalSymbolId)>), String> {
        let mut checker = TypeChecker::default();
        for module in 0..count {
            let source = format!(
                "pub model Item{module}:\n    pub value: int\n\npub class Holder{module}:\n    pub value: int\n\npub enum State{module}:\n    Ready\n    Done\n"
            );
            checker.import_module(&program(&source)?, &format!("module{module}"));
        }
        let mut members = Vec::<(CanonicalSymbolId, CanonicalSymbolId)>::new();
        for (id, symbol) in checker.symbols.all_symbols().iter().enumerate() {
            let SymbolKind::Type(info) = &symbol.kind else { continue };
            let Some(owner) = checker.symbols.identity_of(id) else {
                continue;
            };
            for member in owned_members(info) {
                if !members.iter().any(|(known, _)| known == member) {
                    members.push((member.clone(), owner.clone()));
                }
            }
        }
        Ok((checker, members))
    }

    /// Members with one name in several types keep their own owner, and any number of lookups reads each symbol once.
    #[test]
    fn member_owners_read_each_symbol_once() -> Result<(), String> {
        for count in [10, 20] {
            let (checker, members) = modules(count)?;
            assert_eq!(members.len(), count * 4);
            for (member, owner) in &members {
                assert_eq!(checker.nominal_member_owner(member), Some(owner));
            }
            let visited = checker.member_owners.borrow().symbols_visited;
            assert_eq!(visited, checker.symbols.all_symbols().len());
        }
        Ok(())
    }

    /// A module imported after a lookup adds its members without hiding the earlier owners.
    #[test]
    fn member_owners_follow_later_imports() -> Result<(), String> {
        let (mut checker, members) = modules(2)?;
        for (member, owner) in &members {
            assert_eq!(checker.nominal_member_owner(member), Some(owner));
        }
        checker.import_module(&program("pub model Later:\n    pub value: int\n")?, "later");
        let symbols = checker.symbols.all_symbols().iter().enumerate();
        let (field, later) = symbols
            .rev()
            .find_map(|(id, symbol)| match &symbol.kind {
                SymbolKind::Type(info) if symbol.name == "Later" => {
                    Some((*owned_members(info).first()?, checker.symbols.identity_of(id)?))
                }
                _ => None,
            })
            .ok_or("missing Later")?;
        assert_eq!(checker.nominal_member_owner(field), Some(later));
        for (member, owner) in &members {
            assert_eq!(checker.nominal_member_owner(member), Some(owner));
        }
        Ok(())
    }
}
