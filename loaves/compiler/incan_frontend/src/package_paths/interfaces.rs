//! The Loaf interfaces a stored namespace's package paths were resolved against: each library the paths name, with the
//! digest of the Loaf the index admitted for it. A resolved namespace is reused only while each is still the one the
//! index admits, since an edit that moves a declaration changes the Loaf's digest and nothing else a key reads.

use std::collections::BTreeSet;

use crate::loaf_index::LoafIndex;

/// Each library a namespace's package paths name, in order, with the digest of the Loaf it was resolved against.
pub type PackageInterfaces = Vec<(String, String)>;

/// The interfaces `libraries` have in `loaves`: the admitted Loaf's digest, or nothing when the index has no single
/// Loaf of that name.
pub fn package_interfaces<'a>(loaves: &LoafIndex, libraries: impl IntoIterator<Item = &'a str>) -> PackageInterfaces {
    libraries
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|library| {
            let mut keys = loaves.package_names().filter(|(_, name)| *name == library);
            let digest = match (keys.next(), keys.next()) {
                (Some((key, _)), None) => loaves
                    .package_identity(key)
                    .ok()
                    .flatten()
                    .map(|identity| identity.digest.clone()),
                _ => None,
            };
            (library.to_owned(), digest.unwrap_or_default())
        })
        .collect()
}

/// Whether every interface a namespace was resolved against is still the one `loaves` admits.
pub fn package_interfaces_current(loaves: &LoafIndex, resolved: &PackageInterfaces) -> bool {
    package_interfaces(loaves, resolved.iter().map(|(library, _)| library.as_str())) == *resolved
}
