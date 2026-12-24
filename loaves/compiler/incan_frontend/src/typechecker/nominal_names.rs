//! The nominal scopes that declarations keep. The scopes of modules imported after one another share the entries that
//! those modules have in common, and the modules of one unit share each name that they bind to the same declaration.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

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

impl Node {
    /// Whether this node binds only `name`.
    fn binds_only(&self, name: &str) -> bool {
        matches!(self, Self::Names(_, names) if names.len() == 1 && names[0].0 == name)
    }
}

/// The nodes that bind one name each, kept once for every scope that the checkers of one unit build. The modules of a
/// unit bind mostly the same names to the same declarations, so their scopes point to the same nodes instead of each
/// holding its own copy of every name and declaration.
#[derive(Clone, Debug, Default)]
pub struct NominalNamePool(
    Arc<Mutex<HashMap<String, Vec<Arc<Node>>>>>,
    incan_semantics_core::body_ir::NominalBindingPool,
);

impl NominalNamePool {
    /// Share checked binding payloads across every module and dependency-set directory of this unit.
    pub(super) fn checked_identities(&self) -> &incan_semantics_core::body_ir::NominalBindingPool {
        &self.1
    }

    /// The node that binds `name` to `identity`, made the first time a scope of this unit binds it.
    fn node(&self, hash: u64, name: &str, identity: &CanonicalSymbolId) -> Arc<Node> {
        let mut nodes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let held = nodes.get(name).into_iter().flatten().find(|node| match node.as_ref() {
            Node::Names(_, names) => names[0].1 == *identity,
            Node::Branch(_) => false,
        });
        if let Some(node) = held {
            return Arc::clone(node);
        }
        let node = Arc::new(Node::Names(hash, vec![(name.to_owned(), identity.clone())]));
        nodes.entry(name.to_owned()).or_default().push(Arc::clone(&node));
        node
    }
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

    /// Bind one name in this copy, replacing the declaration it selected. The binding is the pool's node for it.
    pub(super) fn insert(&mut self, pool: &NominalNamePool, name: &str, identity: &CanonicalSymbolId) {
        insert(&mut self.0, pool, name_hash(name), 0, name, identity);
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
/// before their digits run out. A name that is alone in its node takes the pool's node, and only names whose hashes
/// are equal share a node of this tree's own.
fn insert(
    slot: &mut Option<Arc<Node>>,
    pool: &NominalNamePool,
    hash: u64,
    depth: u32,
    name: &str,
    identity: &CanonicalSymbolId,
) {
    let Some(node) = slot else {
        *slot = Some(pool.node(hash, name, identity));
        return;
    };
    if let Node::Names(held, _) = node.as_ref()
        && *held != hash
    {
        let mut children = Children::default();
        children[digit(*held, depth)] = Some(Arc::clone(node));
        *node = Arc::new(Node::Branch(children));
    }
    if node.binds_only(name) {
        *node = pool.node(hash, name, identity);
        return;
    }
    match Arc::make_mut(node) {
        Node::Branch(children) => insert(&mut children[digit(hash, depth)], pool, hash, depth + 1, name, identity),
        Node::Names(_, names) => match names.iter_mut().find(|(held, _)| held == name) {
            Some((_, bound)) => *bound = identity.clone(),
            None => names.push((name.to_owned(), identity.clone())),
        },
    }
}

/// Remove a name below this slot, together with the nodes it leaves empty. A node that holds only that name is
/// dropped without being copied.
fn remove(slot: &mut Option<Arc<Node>>, hash: u64, depth: u32, name: &str) {
    let Some(node) = slot else { return };
    if node.binds_only(name) {
        *slot = None;
        return;
    }
    if let Node::Names(_, names) = node.as_ref()
        && names.iter().all(|(held, _)| held != name)
    {
        return;
    }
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
    Published(incan_semantics_core::body_ir::SharedIdentities),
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

    /// Materialize a complete map only for the independent test oracle; production readers borrow entries directly.
    #[cfg(test)]
    pub(super) fn table(&self) -> Table {
        self.entries()
            .map(|(name, identity)| (name.clone(), identity.clone()))
            .collect()
    }

    /// Visit every declaration in the order of the names that select them.
    #[cfg(test)]
    pub(super) fn values(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.entries().map(|(_, identity)| identity)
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
        match self {
            Self::Published(scope) => scope.serialize(serializer),
            Self::Imported { names, table } => table.get_or_init(|| names.table()).serialize(serializer),
        }
    }
}

impl NominalLookup for DeclarationScope {
    /// Borrow the declaration that this name selected for the declaring module.
    fn binding(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.get(name)
    }

    /// Borrow every name in order.
    fn entries(&self) -> IdentityBindings<'_> {
        match self {
            Self::Published(scope) => scope.entries(),
            Self::Imported { names, table } => table.get_or_init(|| names.table()).entries(),
        }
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
    use super::{CanonicalSymbolId, NominalNamePool, SharedNames, Table};
    use incan_semantics_core::{HirSourceSpan, SemanticSourceTargetKind};

    /// A declaration that differs from the others by its name.
    fn declaration(name: &str) -> CanonicalSymbolId {
        let span = HirSourceSpan::new(0, 4);
        CanonicalSymbolId::module_declaration(vec!["shapes".into()], name, SemanticSourceTargetKind::Model, span)
    }

    /// Every copy keeps the names it had when it was made, through replaced, removed and restored names.
    #[test]
    fn a_copy_keeps_its_names_when_the_original_changes() {
        let pool = NominalNamePool::default();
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
                names.insert(&pool, &name, &identity);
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

    /// Two modules that bind a name to the same declaration hold one node for it; a name that one of them binds to
    /// another declaration has its own node, and neither module sees the other's binding.
    #[test]
    fn scopes_of_one_unit_share_each_equal_binding() {
        let pool = NominalNamePool::default();
        let all = (0..300).map(|step| format!("Name{step}")).collect::<Vec<_>>();
        let mut first = SharedNames::default();
        let mut second = SharedNames::default();
        for name in &all {
            first.insert(&pool, name, &declaration(name));
        }
        for name in all.iter().rev() {
            second.insert(&pool, name, &declaration(name));
        }
        second.insert(&pool, "Name7", &declaration("Other"));
        second.remove("Name8");
        for name in &all {
            let (held, other) = (first.get(name), second.get(name));
            assert_eq!(held, Some(&declaration(name)));
            match name.as_str() {
                "Name7" => assert_eq!(other, Some(&declaration("Other"))),
                "Name8" => assert_eq!(other, None),
                _ => assert!(held.zip(other).is_some_and(|(held, other)| std::ptr::eq(held, other))),
            }
        }
    }

    /// Removing the last name leaves an empty map, whatever the order.
    #[test]
    fn a_map_without_names_holds_no_nodes() {
        let pool = NominalNamePool::default();
        let mut names = SharedNames::default();
        let all = (0..100).map(|step| format!("Name{step}")).collect::<Vec<_>>();
        for name in &all {
            names.insert(&pool, name, &declaration(name));
        }
        for name in all.iter().rev() {
            names.remove(name);
        }
        assert!(names.0.is_none());
    }
}
