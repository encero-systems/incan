//! Declarations a body reaches through a module's name, as in `shapes.size(text)`. No import binds such a declaration,
//! so the checker keeps each one it selects for the records of the module's bodies.

use super::{CanonicalSymbolId, Rows, StableDeclarationId, TypeChecker};
use crate::symbols::SymbolKind;
use crate::typechecker::namespace_resolution::{ResolvedNamespaceMember, ResolvedNamespaceMemberKind};
use crate::typechecker::ownership_contracts::mutation::{MarkedParameters, marked_parameters};

/// One declaration selected through a module's name.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct ModuleMember {
    pub(super) identity: CanonicalSymbolId,
    /// The parameters a selected function marks `mut`.
    pub(super) marked: MarkedParameters,
}

impl TypeChecker {
    /// Keep the declaration a module's name selected. A type's member belongs to its type instead, and a set of
    /// overloads has no identity of its own.
    pub(in crate::typechecker) fn index_module_member(&mut self, resolved: &ResolvedNamespaceMember) {
        let ResolvedNamespaceMemberKind::Symbol(kind) = &resolved.kind else {
            return;
        };
        let Some(identity) = &resolved.canonical else { return };
        let Some(stable) = StableDeclarationId::from_canonical(identity, None, None) else {
            return;
        };
        let marked = match kind {
            SymbolKind::Function(info) => marked_parameters(&info.params),
            _ => MarkedParameters::new(),
        };
        let member = ModuleMember {
            identity: identity.clone(),
            marked,
        };
        self.record_positions
            .module_members
            .insert(stable.render_compact(), member);
    }

    /// The function `callee` as a module's name selected it.
    pub(super) fn module_member(&self, callee: &CanonicalSymbolId) -> Option<&ModuleMember> {
        let stable = StableDeclarationId::from_canonical(callee, None, None)?;
        let member = self.record_positions.module_members.get(&stable.render_compact())?;
        (&member.identity == callee).then_some(member)
    }

    /// Select again every declaration that a record reads and nothing in this module binds yet, through the modules
    /// this one imports.
    pub(super) fn select_recorded_module_members(&mut self, fields: &Rows) {
        let mut modules = None;
        for row in fields {
            let [family, _, selector, key] = row.as_slice() else {
                continue;
            };
            if family != "reference" || selector != "read" || !names_module_declaration(key) || self.binds(key) {
                continue;
            }
            let Some((_, name)) = key.rsplit_once("::") else {
                continue;
            };
            for path in modules.get_or_insert_with(|| self.imported_module_paths()).iter() {
                if self.binds(key) {
                    break;
                }
                if let Ok(resolved) = self.resolve_module_namespace_member(path, name) {
                    self.index_module_member(&resolved);
                }
            }
        }
    }

    /// Whether this module already binds the declaration `key` names.
    fn binds(&self, key: &str) -> bool {
        self.symbols.record_declaration(key).is_some()
            || self.record_positions.source.contains_key(key)
            || self.record_positions.module_members.contains_key(key)
    }

    /// The path of every module this one binds a name to.
    fn imported_module_paths(&self) -> Vec<Vec<String>> {
        let symbols = self.symbols.active_module_symbols();
        symbols
            .filter_map(|(_, symbol)| match &symbol.kind {
                SymbolKind::Module(info) => Some(info.path.clone()),
                _ => None,
            })
            .collect()
    }
}

/// Whether a key names a declaration of a source module or package: no member, no local, and nothing Rust or built in.
/// A member's kind names its namespace, as in `member/field`; a package's name can hold a slash as well.
fn names_module_declaration(key: &str) -> bool {
    let member = key.split_once(':').is_none_or(|(kind, _)| kind.contains('/'));
    !member && !key.contains("#in(") && !key.contains(":rust::") && !key.contains(":builtin::")
}
