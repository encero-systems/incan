//! Search and copy counts of the one-search dictionary writes, read from a key type that counts its own hashing and
//! cloning. Each search of a hash map hashes its probe once.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::{add_set, pop_dict, pop_dict_or, setdefault_dict, setdefault_dict_probed};

/// The searches and key copies one test observes.
#[derive(Default)]
struct Counts {
    searches: Cell<usize>,
    copies: Cell<usize>,
}

/// A key that reports each hash and clone to the test's counts.
struct CountedKey {
    name: &'static str,
    counts: Rc<Counts>,
}

impl CountedKey {
    /// A key named `name` that reports its hashes and clones to `counts`.
    fn new(name: &'static str, counts: &Rc<Counts>) -> Self {
        Self {
            name,
            counts: Rc::clone(counts),
        }
    }
}

impl Hash for CountedKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.counts.searches.set(self.counts.searches.get() + 1);
        self.name.hash(state);
    }
}

impl PartialEq for CountedKey {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for CountedKey {}

impl Clone for CountedKey {
    fn clone(&self) -> Self {
        self.counts.copies.set(self.counts.copies.get() + 1);
        Self::new(self.name, &self.counts)
    }
}

/// A map that already holds `present` with the value 1, with the counts reset after it was built.
fn map_holding(present: &'static str, counts: &Rc<Counts>) -> HashMap<CountedKey, i64> {
    let mut map = HashMap::new();
    map.insert(CountedKey::new(present, counts), 1);
    counts.searches.set(0);
    counts.copies.set(0);
    map
}

#[test]
fn set_add_answers_whether_the_value_was_new_in_one_search() {
    let counts = Rc::new(Counts::default());
    let mut set = HashSet::new();
    assert!(add_set(&mut set, CountedKey::new("a", &counts)));
    assert!(!add_set(&mut set, CountedKey::new("a", &counts)));
    assert_eq!((set.len(), counts.searches.get(), counts.copies.get()), (1, 2, 0));
}

#[test]
fn pop_removes_in_one_search_and_moves_the_value_out() {
    let counts = Rc::new(Counts::default());
    let mut map = map_holding("a", &counts);
    assert_eq!(pop_dict(&mut map, &CountedKey::new("a", &counts)), Some(1));
    assert_eq!(pop_dict(&mut map, &CountedKey::new("a", &counts)), None);
    assert_eq!((counts.searches.get(), counts.copies.get()), (2, 0));
}

#[test]
fn pop_with_a_default_removes_in_one_search() {
    let counts = Rc::new(Counts::default());
    let mut map = map_holding("a", &counts);
    assert_eq!(pop_dict_or(&mut map, &CountedKey::new("a", &counts), 7), 1);
    assert_eq!(pop_dict_or(&mut map, &CountedKey::new("a", &counts), 7), 7);
    assert!(map.is_empty());
    assert_eq!((counts.searches.get(), counts.copies.get()), (2, 0));
}

#[test]
fn setdefault_with_a_moved_key_searches_once_and_copies_nothing() {
    let counts = Rc::new(Counts::default());
    let mut map = map_holding("a", &counts);
    *setdefault_dict(&mut map, CountedKey::new("a", &counts), 10) += 1;
    assert_eq!((counts.searches.get(), counts.copies.get()), (1, 0));
    *setdefault_dict(&mut map, CountedKey::new("b", &counts), 10) += 1;
    assert_eq!((counts.searches.get(), counts.copies.get()), (2, 0));
    assert_eq!(map[&CountedKey::new("a", &counts)], 2);
    assert_eq!(map[&CountedKey::new("b", &counts)], 11);
}

/// A lent key searches once on a hit and copies nothing; a miss searches again to insert and copies the key once.
#[test]
fn setdefault_with_a_borrowed_key_copies_it_only_on_a_miss() {
    let counts = Rc::new(Counts::default());
    let mut map = map_holding("a", &counts);
    let hit = CountedKey::new("a", &counts);
    *setdefault_dict_probed(&mut map, &hit, 10) += 1;
    assert_eq!((counts.searches.get(), counts.copies.get()), (1, 0));
    let miss = CountedKey::new("b", &counts);
    *setdefault_dict_probed(&mut map, &miss, 10) += 1;
    assert_eq!((counts.searches.get(), counts.copies.get()), (3, 1));
    assert_eq!(map.len(), 2);
    assert_eq!(map[&miss], 11);
}

#[test]
fn setdefault_with_a_borrowed_text_key_probes_a_string_slice() {
    let mut map: HashMap<String, Vec<i64>> = HashMap::new();
    setdefault_dict_probed(&mut map, "group", Vec::new()).push(1);
    setdefault_dict_probed(&mut map, "group", Vec::new()).push(2);
    assert_eq!(map["group"], vec![1, 2]);
}
