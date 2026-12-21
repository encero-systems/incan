//! The nominal scopes that declarations keep. The scopes of modules imported after one another share the entries that
//! those modules have in common.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{IdentityBindings, NominalLookup, nominal_carrier_key};
use serde::{Serialize, Serializer};

use super::collect::loaf_imports::import_aliases::ImportAliases;

/// Names in name order with the declaration that each one selects.
type Table = BTreeMap<String, CanonicalSymbolId>;

/// How many hash bits select a child at each level of the tree.
const DIGIT_BITS: u32 = 4;

/// Children of a branch, one for each value of the hash digit at its depth.
type Children = [Option<Arc<Node>>; 1 << DIGIT_BITS];

/// One part of the tree, shared by every copy that hasn't changed it.
#[derive(Clone, Debug)]
enum Node {
    Branch(Children),
    /// Every name with this hash.
    Names(u64, Vec<(String, CanonicalSymbolId)>),
}

/// A map from names to declarations that copies in constant time. A changed copy shares every entry with the original
/// except those on the path to the changed name.
#[derive(Clone, Debug, Default)]
pub(super) struct SharedNames(Option<Arc<Node>>);

impl SharedNames {
    /// Borrow the declaration that this exact name selects.
    pub(super) fn get(&self, name: &str) -> Option<&CanonicalSymbolId> {
        let hash = name_hash(name);
        let mut node = self.0.as_deref()?;
        let mut depth = 0;
        loop {
            match node {
                Node::Branch(children) => node = children[digit(hash, depth)].as_deref()?,
                Node::Names(_, names) => {
                    return names
                        .iter()
                        .find_map(|(held, identity)| (held == name).then_some(identity));
                }
            }
            depth += 1;
        }
    }

    /// Bind one name in this copy, replacing the declaration it selected.
    pub(super) fn insert(&mut self, name: &str, identity: &CanonicalSymbolId) {
        insert(&mut self.0, name_hash(name), 0, name, identity);
    }

    /// Remove one name from this copy.
    pub(super) fn remove(&mut self, name: &str) {
        remove(&mut self.0, name_hash(name), 0, name);
    }

    /// Copy every entry into a table in name order.
    fn table(&self) -> Table {
        let mut table = Table::new();
        let mut open = self.0.as_deref().into_iter().collect::<Vec<_>>();
        while let Some(node) = open.pop() {
            match node {
                Node::Branch(children) => open.extend(children.iter().filter_map(Option::as_deref)),
                Node::Names(_, names) => table.extend(names.iter().cloned()),
            }
        }
        table
    }
}

/// Spread names evenly over the tree. Equal names have the same hash in every process.
fn name_hash(name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}

/// Read the part of a hash that selects a child at this depth.
fn digit(hash: u64, depth: u32) -> usize {
    (hash >> (DIGIT_BITS * depth)) as usize % (1 << DIGIT_BITS)
}

/// Bind a name below this slot, copying only the nodes that another tree still shares. Two different hashes part
/// before their digits run out.
fn insert(slot: &mut Option<Arc<Node>>, hash: u64, depth: u32, name: &str, identity: &CanonicalSymbolId) {
    let Some(node) = slot else {
        *slot = Some(Arc::new(Node::Names(hash, vec![(name.to_owned(), identity.clone())])));
        return;
    };
    if let Node::Names(held, _) = node.as_ref()
        && *held != hash
    {
        let mut children = Children::default();
        children[digit(*held, depth)] = Some(Arc::clone(node));
        *node = Arc::new(Node::Branch(children));
    }
    match Arc::make_mut(node) {
        Node::Branch(children) => insert(&mut children[digit(hash, depth)], hash, depth + 1, name, identity),
        Node::Names(_, names) => match names.iter_mut().find(|(held, _)| held == name) {
            Some((_, bound)) => *bound = identity.clone(),
            None => names.push((name.to_owned(), identity.clone())),
        },
    }
}

/// Remove a name below this slot, together with the nodes it leaves empty.
fn remove(slot: &mut Option<Arc<Node>>, hash: u64, depth: u32, name: &str) {
    let Some(node) = slot else { return };
    let empty = match Arc::make_mut(node) {
        Node::Branch(children) => {
            remove(&mut children[digit(hash, depth)], hash, depth + 1, name);
            children.iter().all(Option::is_none)
        }
        Node::Names(_, names) => {
            names.retain(|(held, _)| held != name);
            names.is_empty()
        }
    };
    if empty {
        *slot = None;
    }
}

/// The nominal scope in which a module wrote a declaration, kept with it for every consumer.
#[derive(Clone, Debug)]
pub(super) enum DeclarationScope {
    /// The table that the provider published.
    Published(Arc<Table>),
    /// The scope of a module that this checker imported from source.
    Imported {
        names: SharedNames,
        /// The same names in order, built for the first reader that needs all of them.
        table: OnceLock<Table>,
    },
}

impl DeclarationScope {
    /// Borrow the declaration that this name selected for the declaring module.
    pub(super) fn get(&self, name: &str) -> Option<&CanonicalSymbolId> {
        match self {
            Self::Published(table) => table.get(name),
            Self::Imported { names, .. } => names.get(name),
        }
    }

    /// Borrow every name in order.
    pub(super) fn table(&self) -> &Table {
        match self {
            Self::Published(table) => table,
            Self::Imported { names, table } => table.get_or_init(|| names.table()),
        }
    }

    /// Visit every declaration in the order of the names that select them.
    #[cfg(test)]
    pub(super) fn values(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.table().values()
    }
}

impl From<SharedNames> for DeclarationScope {
    /// Keep the shared names without copying their entries.
    fn from(names: SharedNames) -> Self {
        Self::Imported {
            names,
            table: OnceLock::new(),
        }
    }
}

impl Serialize for DeclarationScope {
    /// Write the names in order, whichever form holds them.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.table().serialize(serializer)
    }
}

impl NominalLookup for DeclarationScope {
    /// Borrow the declaration that this name selected for the declaring module.
    fn binding(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.get(name)
    }

    /// Borrow every name in order.
    fn entries(&self) -> IdentityBindings<'_> {
        self.table().entries()
    }
}

impl ImportAliases for DeclarationScope {
    /// Name the declaration behind a spelling of the declaring module, for a reader in another module.
    fn replacement(&self, name: &str) -> Option<String> {
        self.get(name).and_then(nominal_carrier_key)
    }

    /// A scope without names leaves every type unchanged.
    fn is_empty(&self) -> bool {
        match self {
            Self::Published(table) => table.is_empty(),
            Self::Imported { names, .. } => names.0.is_none(),
        }
    }
}

/// A declaration's scope as seen by a generic declaration, whose own type parameters hide the names they repeat.
pub(super) struct OutsideTypeParams<'a> {
    pub(super) scope: &'a DeclarationScope,
    pub(super) type_params: &'a [String],
}

impl ImportAliases for OutsideTypeParams<'_> {
    /// A type parameter keeps its own name.
    fn replacement(&self, name: &str) -> Option<String> {
        if self.type_params.iter().any(|parameter| parameter == name) {
            return None;
        }
        self.scope.replacement(name)
    }

    /// Without names, the scope leaves every type unchanged.
    fn is_empty(&self) -> bool {
        self.scope.is_empty()
    }
}

impl Default for DeclarationScope {
    /// The scope of a declaration whose module bound no names.
    fn default() -> Self {
        Self::from(SharedNames::default())
    }
}

#[cfg(test)]
mod tests {
    use super::{CanonicalSymbolId, SharedNames, Table};
    use incan_semantics_core::{HirSourceSpan, SemanticSourceTargetKind};

    /// A declaration that differs from the others by its name.
    fn declaration(name: &str) -> CanonicalSymbolId {
        let span = HirSourceSpan::new(0, 4);
        CanonicalSymbolId::module_declaration(vec!["shapes".into()], name, SemanticSourceTargetKind::Model, span)
    }

    /// Every copy keeps the names it had when it was made, through replaced, removed and restored names.
    #[test]
    fn a_copy_keeps_its_names_when_the_original_changes() {
        let mut names = SharedNames::default();
        let mut expected = Table::new();
        let mut copies = Vec::new();
        for step in 0..600 {
            let name = format!("Name{}", step * 7 % 200);
            if step % 3 == 2 {
                names.remove(&name);
                expected.remove(&name);
            } else {
                let identity = declaration(&format!("Declared{step}"));
                names.insert(&name, &identity);
                expected.insert(name, identity);
            }
            if step % 50 == 0 {
                copies.push((names.clone(), expected.clone()));
            }
        }
        copies.push((names, expected));
        for (names, expected) in &copies {
            assert_eq!(&names.table(), expected);
            for step in 0..200 {
                let name = format!("Name{step}");
                assert_eq!(names.get(&name), expected.get(&name));
            }
        }
    }

    /// Removing the last name leaves an empty map, whatever the order.
    #[test]
    fn a_map_without_names_holds_no_nodes() {
        let mut names = SharedNames::default();
        let all = (0..100).map(|step| format!("Name{step}")).collect::<Vec<_>>();
        for name in &all {
            names.insert(name, &declaration(name));
        }
        for name in all.iter().rev() {
            names.remove(name);
        }
        assert!(names.0.is_none());
    }
}
