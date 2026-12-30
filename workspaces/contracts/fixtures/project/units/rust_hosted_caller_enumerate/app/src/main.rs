use std::collections::{HashMap, HashSet};

use caller_enumerate_policy::caller::incan::{numbered_items, numbered_keys, numbered_members};

fn main() {}

/// A value the host can compare and hash but not clone.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Unclonable(u8);

/// Enumerating a generic list, set or dictionary copies its items or keys and leaves dictionary values in place.
#[test]
fn open_enumeration_copies_items_and_keys() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(numbered_items(vec![String::from("a"), String::from("b")])?, 2);
    assert_eq!(numbered_members(HashSet::from([3_i64, 4, 5]))?, 3);
    assert_eq!(numbered_keys(HashMap::from([(String::from("k"), Unclonable(1))]))?, 1);
    println!("enumerated");
    Ok(())
}
