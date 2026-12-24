//! The Rust fact sets one unit admitted, by the library each holds. A set's pointer to another library is read in
//! the set the unit admitted for that library, never in a set found beside it on disk.

use std::sync::Arc;

use super::RustAbiCache;

/// Where a unit's admitted sets are found by library name.
pub trait RustFactSets {
    /// The admitted set that holds `library`'s definitions, when the unit admitted one.
    fn set_of(&self, library: &str) -> Option<&RustAbiCache>;
}

/// A reader with no admitted set beside the one it reads: a pointer to another library is not followed.
pub struct NoAdmittedSets;

impl RustFactSets for NoAdmittedSets {
    fn set_of(&self, _library: &str) -> Option<&RustAbiCache> {
        None
    }
}

/// A plain list of admitted sets, in lookup order.
impl RustFactSets for [Arc<RustAbiCache>] {
    fn set_of(&self, library: &str) -> Option<&RustAbiCache> {
        select_set(self.iter().map(|set| (None, set)), library).map(Arc::as_ref)
    }
}

impl RustFactSets for Vec<Arc<RustAbiCache>> {
    fn set_of(&self, library: &str) -> Option<&RustAbiCache> {
        self.as_slice().set_of(library)
    }
}

/// Select `library`'s set from sets in lookup order, each with the library its file is named for, if any: a set
/// named for the library or describing it as its own crate first, then one whose publication carries the library's
/// rows as its own (the toolchain's `std` carries the crates it embeds).
pub(crate) fn select_set<'a>(
    sets: impl Iterator<Item = (Option<&'a str>, &'a Arc<RustAbiCache>)> + Clone,
    library: &str,
) -> Option<&'a Arc<RustAbiCache>> {
    sets.clone()
        .find(|(named, set)| *named == Some(library) || set.publication_name() == library)
        .or_else(|| sets.into_iter().find(|(_, set)| set.publishes_library(library)))
        .map(|(_, set)| set)
}
