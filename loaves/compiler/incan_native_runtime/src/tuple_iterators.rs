//! Zip list snapshots and enumerate checked collection views without an intermediate snapshot.
//!
//! Native cursor/callback adapters remain removable compiler bridge debt under the #2501 primitives migration;
//! retire these ABI delegates when associated native iterator calls can be authored through Incan interop.

use incan_std_primitives::frozen::{FrozenBytes, FrozenDict, FrozenList, FrozenSet, FrozenStr};
use incan_std_primitives::iter::{Generator, nonnegative_count};
use std::collections::{HashMap, HashSet};

use crate::integer_helpers::int_length;

/// Independently clonable zip cursors with the legacy polling order: left before right.
#[derive(Clone, Debug)]
pub struct ZipLists<T, U> {
    pub left: Vec<T>,
    pub right: Vec<U>,
    pub left_index: i64,
    pub right_index: i64,
}

/// Retain both source snapshots with their cursors at the beginning, polling neither.
pub fn zip_lists<T: Clone, U: Clone>(left: Vec<T>, right: Vec<U>) -> ZipLists<T, U> {
    ZipLists {
        left,
        right,
        left_index: 0,
        right_index: 0,
    }
}

/// Clone both snapshots and cursors without polling either source.
pub fn clone_zip<T: Clone, U: Clone>(values: &ZipLists<T, U>) -> ZipLists<T, U> {
    values.clone()
}

/// Poll one pair: advance the left cursor, then the right one, and append both owned items only when both exist.
pub fn poll_zip<T: Clone, U: Clone>(values: &mut ZipLists<T, U>, output: &mut Vec<(T, U)>) -> bool {
    let Some(first) = values.left.get(nonnegative_count(values.left_index)).cloned() else {
        return false;
    };
    values.left_index += 1;
    let Some(second) = values.right.get(nonnegative_count(values.right_index)).cloned() else {
        return false;
    };
    values.right_index += 1;
    output.push((first, second));
    true
}

/// Defer the remaining pairs, moving the snapshots out at their cursors without drawing an item now.
pub fn zip_lists_generator<T: Clone + 'static, U: Clone + 'static>(values: ZipLists<T, U>) -> Generator<(T, U)> {
    let left = values.left.into_iter().skip(nonnegative_count(values.left_index));
    let right = values.right.into_iter().skip(nonnegative_count(values.right_index));
    Generator::new(left.zip(right))
}

/// Assign source integer positions while collecting each owned item directly into its one result pair.
fn numbered<T>(values: impl Iterator<Item = T>) -> Vec<(i64, T)> {
    values
        .enumerate()
        .map(|(index, item)| (int_length(index), item))
        .collect()
}

/// Read a borrowed list or slice directly, without copying an intermediate collection.
pub fn enumerate_slice<T: Clone>(values: &[T]) -> Vec<(i64, T)> {
    numbered(values.iter().cloned())
}

/// Read each set element once in its existing iteration order; the source remains borrowed.
pub fn enumerate_set<T: Clone>(values: &HashSet<T>) -> Vec<(i64, T)> {
    numbered(values.iter().cloned())
}

/// Copy only dictionary keys into the indexed result; values remain in their borrowed source.
pub fn enumerate_dict<K: Clone, V>(values: &HashMap<K, V>) -> Vec<(i64, K)> {
    numbered(values.keys().cloned())
}

/// Drain the remaining cursor in place, transferring each owned item without a clone or an intermediate buffer.
pub fn enumerate_generator_values<T>(values: &mut Generator<T>) -> Vec<(i64, T)> {
    numbered(values)
}

/// Convert one baked list element per pair, sharing its backing and allocating only each returned item's payload.
pub fn enumerate_frozen_list<Stored: Clone + 'static, T, Read: Fn(Stored) -> T>(
    values: FrozenList<Stored>,
    read: Read,
) -> Vec<(i64, T)> {
    numbered(values.iter().cloned().map(read))
}

/// Read a baked set in stored order, with no full-payload snapshot.
pub fn enumerate_frozen_set<Stored: Clone + 'static, T, Read: Fn(Stored) -> T>(
    values: FrozenSet<Stored>,
    read: Read,
) -> Vec<(i64, T)> {
    numbered(values.iter().cloned().map(read))
}

/// Preserve baked dictionary key order, without reading or copying any value payload.
pub fn enumerate_frozen_dict<K: Clone + 'static, V: 'static, T, Read: Fn(K) -> T>(
    values: FrozenDict<K, V>,
    read: Read,
) -> Vec<(i64, T)> {
    numbered(values.as_slice().iter().map(|(key, _)| read(key.clone())))
}

/// Byte enumeration items use the source integer carrier.
pub fn enumerate_bytes(values: &Vec<u8>) -> Vec<(i64, i64)> {
    numbered(values.iter().map(|byte| i64::from(*byte)))
}

/// Read immutable bytes directly from their static backing instead of materializing a vector first.
pub fn enumerate_frozen_bytes(values: FrozenBytes) -> Vec<(i64, i64)> {
    numbered(values.as_slice().iter().map(|byte| i64::from(*byte)))
}

/// Unicode scalar strings with their zero-based positions, built in one pass over borrowed text.
pub fn enumerate_text(values: &String) -> Vec<(i64, String)> {
    numbered(values.chars().map(String::from))
}

/// Enumerate frozen text without first copying its complete UTF-8 payload.
pub fn enumerate_frozen_text(values: FrozenStr) -> Vec<(i64, String)> {
    numbered(values.as_str().chars().map(String::from))
}

/// The Unicode scalar that starts at a text cursor's byte offset, if one does.
fn scalar_at(values: &str, offset: i64) -> Option<char> {
    values.get(nonnegative_count(offset)..)?.chars().next()
}

/// The byte width of the Unicode scalar at a text cursor's offset, or 0 once the cursor has passed the last one.
pub fn text_scalar_width(values: &String, offset: i64) -> i64 {
    scalar_at(values, offset).map_or(0, |item| int_length(item.len_utf8()))
}

/// The Unicode scalar at a text cursor's offset as its own string, drawn when the loop reaches it.
pub fn text_scalar_at(values: &String, offset: i64) -> String {
    scalar_at(values, offset).map(String::from).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{enumerate_text, text_scalar_at, text_scalar_width};

    /// Each Unicode scalar is its own item: a combining mark stays separate and a supplementary-plane scalar whole.
    #[test]
    fn text_scalars_are_drawn_one_at_a_time() {
        super::enumeration_checks::verify();
        let text = String::from("e\u{301}😀a");
        let (mut offset, mut items) = (0, Vec::new());
        loop {
            let width = text_scalar_width(&text, offset);
            if width == 0 {
                break;
            }
            items.push(text_scalar_at(&text, offset));
            offset += width;
        }
        assert_eq!(items, ["e", "\u{301}", "😀", "a"]);
        assert_eq!(text_scalar_width(&String::new(), 0), 0);
        assert_eq!(
            enumerate_text(&text),
            [(0, "e"), (1, "\u{301}"), (2, "😀"), (3, "a")].map(|(index, item)| (index, String::from(item)))
        );
        assert!(enumerate_text(&String::new()).is_empty());
    }
}

#[cfg(test)]
mod enumeration_checks {
    use super::{
        enumerate_dict, enumerate_frozen_bytes, enumerate_frozen_dict, enumerate_frozen_list, enumerate_frozen_set,
        enumerate_frozen_text, enumerate_generator_values, enumerate_set, enumerate_slice,
    };
    use incan_std_primitives::{
        frozen::{FrozenBytes, FrozenDict, FrozenList, FrozenSet, FrozenStr},
        iter::Generator,
    };
    use std::{
        cell::Cell,
        collections::{HashMap, HashSet},
        hash::{Hash, Hasher},
        rc::Rc,
    };

    /// Count item snapshots without imposing Clone on any dictionary value or generator item.
    #[derive(Debug)]
    struct Key(i64, Rc<Cell<usize>>);

    impl Clone for Key {
        /// Share the counter and account for exactly this selected item's snapshot.
        fn clone(&self) -> Self {
            self.1.set(self.1.get() + 1);
            Self(self.0, Rc::clone(&self.1))
        }
    }
    impl PartialEq for Key {
        /// Only the key payload participates in membership.
        fn eq(&self, other: &Self) -> bool {
            self.0 == other.0
        }
    }
    impl Eq for Key {}
    impl Hash for Key {
        /// Match equality without hashing the snapshot counter.
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.0.hash(state);
        }
    }

    /// This payload deliberately implements neither Clone nor Copy.
    #[derive(Debug, PartialEq)]
    struct Value(i64);

    /// Every read copies only its yielded item into one pair; frozen reads run once and cursors lend their remainder.
    pub(super) fn verify() {
        let copies = Rc::new(Cell::new(0));
        let key = |value| Key(value, Rc::clone(&copies));
        let list = vec![key(1), key(2)];
        assert_eq!(enumerate_slice(&list).len(), 2);
        assert_eq!(copies.get(), 2);
        let set = HashSet::from([key(1), key(2)]);
        copies.set(0);
        let pairs = enumerate_set(&set);
        assert_eq!(
            pairs.iter().map(|(_, item)| item.0).collect::<HashSet<_>>(),
            HashSet::from([1, 2])
        );
        assert_eq!(pairs.iter().map(|(index, _)| *index).collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!(copies.get(), 2);
        let map = HashMap::from([(key(1), Value(10)), (key(2), Value(20))]);
        copies.set(0);
        assert_eq!(enumerate_dict(&map).len(), 2);
        assert_eq!(copies.get(), 2);
        assert_eq!(map.get(&key(1)), Some(&Value(10)));
        let mut cursor = Generator::new(vec![Value(3), Value(4)].into_iter());
        assert_eq!(
            enumerate_generator_values(&mut cursor),
            vec![(0, Value(3)), (1, Value(4))]
        );
        assert_eq!(cursor.next(), None);

        let reads = Cell::new(0);
        let read = |value: &str| {
            reads.set(reads.get() + 1);
            value.to_owned()
        };
        let list = FrozenList::new(&["a", "b"]);
        let set = FrozenSet::new(&["b", "a"]);
        static PAIRS: [(&str, Value); 2] = [("a", Value(10)), ("b", Value(20))];
        let map = FrozenDict::new(&PAIRS);
        assert_eq!(
            enumerate_frozen_list(list, read),
            vec![(0, "a".to_owned()), (1, "b".to_owned())]
        );
        assert_eq!(
            enumerate_frozen_set(set, read),
            vec![(0, "b".to_owned()), (1, "a".to_owned())]
        );
        assert_eq!(
            enumerate_frozen_dict(map, read),
            vec![(0, "a".to_owned()), (1, "b".to_owned())]
        );
        assert_eq!(reads.get(), 6);
        assert_eq!(
            enumerate_frozen_text(FrozenStr::new("hé")),
            vec![(0, "h".to_owned()), (1, "é".to_owned())]
        );
        assert_eq!(
            enumerate_frozen_bytes(FrozenBytes::new(b"\x00\xff")),
            vec![(0, 0), (1, 255)]
        );
    }
}
