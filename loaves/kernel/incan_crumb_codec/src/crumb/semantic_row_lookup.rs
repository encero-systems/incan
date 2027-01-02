//! Find the description a stored type names.
//!
//! A dictionary entry keeps its admitted selector as a parsed type. A type equal to it has the same selector key, so a
//! cell finds its description by comparing the two types, without spelling the key again for every cell.

use super::columns::{Budget, Refused};
use super::hash::{self, Node};
use super::rows::Stored;

/// The most entries of one identity that are compared with a type before its key is spelled for an ordered search, so a
/// generic type with many specializations costs no scan of them all.
const COMPARED: usize = 16;

/// The position in `dictionary` of the description that `node` names, or `None` when it has none.
///
/// A budget pays one element, one nesting level and both keys of the comparison. Only a type written differently from
/// its entry, such as a union with its members in another order, or one past the first `COMPARED` specializations of
/// its identity, also pays for spelling its canonical key.
pub(super) fn named_description(
    node: &Node,
    dictionary: &[Stored],
    mut budget: Option<&mut Budget>,
) -> Result<Option<usize>, Refused> {
    let (found, length) = match same_selector(node, dictionary) {
        Some(index) => {
            if let Some(budget) = budget.as_deref_mut() {
                budget.enter()?;
                budget.leave();
            }
            (Some(index), dictionary[index].key.len())
        }
        None => {
            let key = hash::closed_selector_plan(node, budget.as_deref_mut())?;
            let index = dictionary
                .binary_search_by(|entry| key.compare_bytes(&entry.key).reverse())
                .ok();
            (index, key.len())
        }
    };
    if let Some(budget) = budget {
        budget.elements(1)?;
        budget.bytes(length.saturating_mul(2))?;
    }
    Ok(found)
}

/// Find the entry whose admitted selector is this very type, among the first `COMPARED` of its identity. Entries are in
/// key order and a key starts with its identity, so those entries are adjacent.
fn same_selector(node: &Node, dictionary: &[Stored]) -> Option<usize> {
    let Node::Nominal(_, identity, arguments) = node else {
        return None;
    };
    let first = dictionary.partition_point(|entry| entry.key.as_slice() < identity.as_slice());
    let offset = dictionary[first..]
        .iter()
        .take(COMPARED)
        .take_while(|entry| entry.key.starts_with(identity))
        .position(|entry| match &entry.selector {
            Node::Nominal(_, admitted, written) => admitted == identity && same_types(arguments, written),
            _ => false,
        })?;
    Some(first + offset)
}

/// Whether two argument lists are the same types in the same order.
fn same_types(left: &[Node], right: &[Node]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(left, right)| same_type(left, right))
}

/// Whether two stored types are written the same. The admitted side bounds the walk.
fn same_type(left: &Node, right: &Node) -> bool {
    match (left, right) {
        (Node::Scalar(left), Node::Scalar(right)) => left == right,
        (Node::Decimal(precision, scale), Node::Decimal(other_precision, other_scale)) => {
            precision == other_precision && scale == other_scale
        }
        (Node::Container(kind, arguments), Node::Container(other, written)) => {
            kind == other && same_types(arguments, written)
        }
        (Node::Nominal(kind, identity, arguments), Node::Nominal(other, admitted, written)) => {
            kind == other && identity == admitted && same_types(arguments, written)
        }
        (Node::Reference(left), Node::Reference(right)) => same_type(left, right),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, Node, Stored, hash, named_description};
    use crate::crumb::rows::{Meta, admit_written};

    /// The type `record@<identity><arguments>`.
    fn named(identity: &[u8], arguments: Vec<Node>) -> Node {
        Node::Nominal("record".into(), identity.to_vec(), arguments)
    }

    /// A union of `members` in the order written.
    fn union(members: [&str; 2]) -> Node {
        Node::Container("union".into(), members.map(|name| Node::Scalar(name.into())).to_vec())
    }

    /// Admit one empty record description for each type.
    fn dictionary(nodes: &[Node]) -> Result<Vec<Stored>, &'static str> {
        let described = nodes
            .iter()
            .map(|node| {
                let key = hash::closed_selector(node).ok_or("invalid test type")?;
                let description = Meta::Map(vec![
                    ("kind".into(), Meta::Text("Record".into())),
                    ("nominal".into(), Meta::Binary(key)),
                    ("path".into(), Meta::Text("example.Empty".into())),
                    ("properties".into(), Meta::Map(Vec::new())),
                    ("fields".into(), Meta::List(Vec::new())),
                ]);
                Ok((description, false))
            })
            .collect::<Result<_, &'static str>>()?;
        admit_written(described, &[], &mut Budget::new(1 << 20, 1 << 20, 64))
    }

    /// Every spelling of a described type finds its entry. Only one the dictionary does not hold as written pays for
    /// spelling its key, and a nesting level is needed either way.
    #[test]
    fn a_type_finds_its_description_without_spelling_its_key_again() -> Result<(), &'static str> {
        let text = || vec![Node::Scalar("string".into())];
        let canonical = named(b"record", vec![union(["string", "i8"])]);
        let nodes = [
            named(b"aaaaaa", vec![]),
            named(b"record", vec![]),
            named(b"record", text()),
            canonical,
        ];
        let entries = dictionary(&nodes)?;
        let look = |node: &Node| -> Result<(Option<usize>, u64, u64), &'static str> {
            let mut budget = Budget::new(4096, 64, 8);
            let found = named_description(node, &entries, Some(&mut budget))?;
            let (bytes, elements) = budget.left();
            assert_eq!(named_description(node, &entries, None)?, found);
            Ok((found, 4096 - bytes, 64 - elements))
        };
        for node in &nodes {
            let (found, bytes, elements) = look(node)?;
            let entry = &entries[found.ok_or("a described type was not found")?];
            assert_eq!(Some(&entry.key), hash::closed_selector(node).as_ref());
            assert_eq!((bytes, elements), (2 * entry.key.len() as u64, 1));
        }
        let reordered = look(&named(b"record", vec![union(["i8", "string"])]))?;
        assert_eq!(reordered.0, look(&nodes[3])?.0);
        assert!(reordered.1 > look(&nodes[3])?.1);
        for absent in [named(b"zzzzzz", vec![]), named(b"aaaaaa", text())] {
            assert_eq!(look(&absent)?.0, None);
        }
        assert_eq!(
            named_description(&union(["string", "i8"]), &entries, None),
            Err("invalid_cell")
        );
        // Many specializations of one identity are all found, the later ones through their keys.
        let decimals: Vec<_> = (1..=38)
            .map(|precision| named(b"record", vec![Node::Decimal(precision, 0)]))
            .collect();
        let many = dictionary(&decimals)?;
        for node in &decimals {
            let index = named_description(node, &many, Some(&mut Budget::new(4096, 64, 8)))?.ok_or("not found")?;
            assert_eq!(Some(&many[index].key), hash::closed_selector(node).as_ref());
        }
        let mut flat = Budget::new(4096, 64, 0);
        assert_eq!(
            named_description(&nodes[0], &entries, Some(&mut flat)),
            Err("limit_exceeded")
        );
        assert_eq!(flat.cause(), Some("depth"));
        Ok(())
    }
}
