//! The native crate of each package one unit links, as each producer recorded it.
//!
//! An Incan library's crate is a fact its producer writes once (the unit description, the library record, each
//! consumer's Loaf record). The compiler enters one map per unit from its description and every site that names a
//! library's native item reads it here instead of deriving a crate from the package identity.

use std::collections::BTreeMap;
use std::sync::{PoisonError, RwLock};

use crate::native_crate_name;

static LINKED: RwLock<Option<BTreeMap<String, String>>> = RwLock::new(None);

/// One unit's packages and the crates their producers compiled, held until the unit's compile ends. Entering a unit
/// while another is held keeps the outer map and restores it when the inner one ends.
pub struct LinkedCrates {
    outer: Option<BTreeMap<String, String>>,
}

impl LinkedCrates {
    /// Hold `crates` (package identity to native crate) for the threads of the current unit's compile.
    pub fn enter(crates: BTreeMap<String, String>) -> Self {
        let mut linked = LINKED.write().unwrap_or_else(PoisonError::into_inner);
        Self {
            outer: linked.replace(crates),
        }
    }
}

impl Drop for LinkedCrates {
    /// Release the unit's map, including on an unwinding failure.
    fn drop(&mut self) {
        *LINKED.write().unwrap_or_else(PoisonError::into_inner) = self.outer.take();
    }
}

/// The crate the entered unit's description records for `package`, when the unit links it.
pub fn recorded_crate(package: &str) -> Option<String> {
    let linked = LINKED.read().unwrap_or_else(PoisonError::into_inner);
    linked.as_ref().and_then(|crates| crates.get(package).cloned())
}

/// The native crate the producer of `package` recorded for the unit being compiled. A package outside the unit's map
/// (no unit entered, or one the unit does not link) has the default crate, which no extern of the unit binds.
pub fn linked_crate_name(package: &str) -> String {
    recorded_crate(package).unwrap_or_else(|| native_crate_name(package))
}

#[cfg(test)]
mod tests {
    use super::{LinkedCrates, linked_crate_name};
    use std::collections::BTreeMap;

    /// A recorded crate wins over the package's default for the unit's life, and the default returns after it.
    #[test]
    fn a_unit_reads_the_crate_its_producer_recorded() {
        assert_eq!(linked_crate_name("duo"), "duo");
        {
            let _unit = LinkedCrates::enter(BTreeMap::from([("duo".to_owned(), "__incan_lib_duo".to_owned())]));
            assert_eq!(linked_crate_name("duo"), "__incan_lib_duo");
            {
                let _inner = LinkedCrates::enter(BTreeMap::new());
                assert_eq!(linked_crate_name("duo"), "duo");
            }
            assert_eq!(linked_crate_name("duo"), "__incan_lib_duo");
        }
        assert_eq!(linked_crate_name("duo"), "duo");
    }
}
