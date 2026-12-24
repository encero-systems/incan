//! Facts of checked bodies that later stages read one body at a time.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Deref;

use incan_semantics_core::CanonicalSymbolId;

use crate::ast::Span;
use crate::typechecker::ownership_contracts::InputCall;

/// A checked fact that belongs to one body.
pub(in crate::typechecker) trait OwnedFact {
    /// The body that the fact belongs to, when it has one.
    fn owner(&self) -> Option<&CanonicalSymbolId>;
}

/// Facts by their own key, and the keys of each body. A module's table holds the facts of all its bodies, so a reader
/// of one body selects them by owner instead of visiting every other body's facts.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct OwnedFacts<K, V> {
    facts: BTreeMap<K, V>,
    by_owner: HashMap<CanonicalSymbolId, BTreeSet<K>>,
}

impl<K, V> Default for OwnedFacts<K, V> {
    /// A table without facts.
    fn default() -> Self {
        Self {
            facts: BTreeMap::new(),
            by_owner: HashMap::new(),
        }
    }
}

impl<K, V> Deref for OwnedFacts<K, V> {
    type Target = BTreeMap<K, V>;

    /// Read the facts by their own key.
    fn deref(&self) -> &Self::Target {
        &self.facts
    }
}

impl<'a, K, V> IntoIterator for &'a OwnedFacts<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = std::collections::btree_map::Iter<'a, K, V>;

    /// Visit all facts in the order of their own key.
    fn into_iter(self) -> Self::IntoIter {
        self.facts.iter()
    }
}

impl<K: Ord + Clone, V: OwnedFact> OwnedFacts<K, V> {
    /// Record a fact and return the one it replaces.
    pub(in crate::typechecker) fn insert(&mut self, key: K, fact: V) -> Option<V> {
        let replaced = self.remove(&key);
        if let Some(owner) = fact.owner() {
            match self.by_owner.get_mut(owner) {
                Some(keys) => {
                    keys.insert(key.clone());
                }
                None => {
                    self.by_owner.insert(owner.clone(), BTreeSet::from([key.clone()]));
                }
            }
        }
        self.facts.insert(key, fact);
        replaced
    }

    /// Take one fact out.
    pub(in crate::typechecker) fn remove(&mut self, key: &K) -> Option<V> {
        let fact = self.facts.remove(key)?;
        if let Some(owner) = fact.owner()
            && let Some(keys) = self.by_owner.get_mut(owner)
        {
            keys.remove(key);
            if keys.is_empty() {
                self.by_owner.remove(owner);
            }
        }
        Some(fact)
    }

    /// Change one fact in place. Its owner stays the same.
    pub(in crate::typechecker) fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.facts.get_mut(key)
    }

    /// Add the facts of another table.
    pub(in crate::typechecker) fn extend(&mut self, other: Self) {
        if self.facts.is_empty() {
            *self = other;
            return;
        }
        for (key, fact) in other.facts {
            self.insert(key, fact);
        }
    }

    /// Whether a body has any fact here.
    pub(in crate::typechecker) fn has_owner(&self, owner: &CanonicalSymbolId) -> bool {
        self.by_owner.contains_key(owner)
    }

    /// The facts of one body, in the order of their own key.
    pub(in crate::typechecker) fn of<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
    ) -> impl Iterator<Item = (&'a K, &'a V)> + use<'a, K, V> {
        let keys = self.by_owner.get(owner).into_iter().flatten();
        keys.filter_map(|key| self.facts.get_key_value(key))
    }

    /// Take the facts of one body that `selected` accepts out.
    pub(in crate::typechecker) fn remove_of(
        &mut self,
        owner: &CanonicalSymbolId,
        selected: impl Fn(&V) -> bool,
    ) -> Vec<V> {
        let keys = self
            .of(owner)
            .filter(|(_, fact)| selected(fact))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        keys.iter().filter_map(|key| self.remove(key)).collect()
    }
}

impl OwnedFacts<Span, InputCall> {
    /// Give all calls of one body to another body, or to none.
    pub(in crate::typechecker) fn reassign(&mut self, owner: &CanonicalSymbolId, to: Option<&CanonicalSymbolId>) {
        let calls = self.of(owner).map(|(span, _)| *span).collect::<Vec<_>>();
        for span in calls {
            if let Some(mut call) = self.remove(&span) {
                call.owner = to.cloned();
                self.insert(span, call);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BTreeSet, CanonicalSymbolId, OwnedFact, OwnedFacts};
    use incan_semantics_core::{HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

    #[derive(Debug, Clone, PartialEq)]
    struct Fact(Option<CanonicalSymbolId>, u8);

    impl OwnedFact for Fact {
        /// The body that a test gave the fact.
        fn owner(&self) -> Option<&CanonicalSymbolId> {
            self.0.as_ref()
        }
    }

    /// A body of one module, told apart by its position.
    fn body(start: usize) -> CanonicalSymbolId {
        CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Module(vec!["app".into()]),
            declaration_name: "body".into(),
            kind: SemanticSourceTargetKind::Function,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(start, start + 1),
        }
    }

    /// The facts of a body are those written for it, also after a fact is replaced, taken out or merged.
    #[test]
    fn a_body_selects_its_own_facts() {
        let (first, second) = (body(0), body(10));
        let mut facts = OwnedFacts::default();
        facts.insert(1, Fact(Some(first.clone()), 1));
        facts.insert(2, Fact(Some(second.clone()), 2));
        facts.insert(3, Fact(None, 3));
        let of = |facts: &OwnedFacts<u8, Fact>, owner: &CanonicalSymbolId| {
            facts.of(owner).map(|(key, _)| *key).collect::<BTreeSet<_>>()
        };
        assert_eq!(of(&facts, &first), BTreeSet::from([1]));

        // A replaced fact leaves the body it belonged to.
        assert_eq!(
            facts.insert(1, Fact(Some(second.clone()), 4)),
            Some(Fact(Some(first.clone()), 1))
        );
        assert!(!facts.has_owner(&first));
        assert_eq!(of(&facts, &second), BTreeSet::from([1, 2]));

        assert_eq!(facts.remove_of(&second, |fact| fact.1 == 2).len(), 1);
        assert_eq!(of(&facts, &second), BTreeSet::from([1]));

        let mut other = OwnedFacts::default();
        other.insert(5, Fact(Some(first.clone()), 5));
        facts.extend(other);
        assert_eq!(of(&facts, &first), BTreeSet::from([5]));
        assert_eq!(facts.len(), 3);
    }
}
