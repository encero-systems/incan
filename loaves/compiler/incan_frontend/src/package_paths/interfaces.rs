//! The Loaf interfaces a stored namespace's package paths were resolved against: each library the paths name, with the
//! digest of the Loaf the index admitted for it. A resolved namespace is reused only while each is still the one the
//! index admits, since an edit that moves a declaration changes the Loaf's digest and nothing else a key reads.

use std::collections::BTreeSet;

use crate::loaf_index::LoafIndex;

/// What the index admitted for one library a namespace's package paths name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageInterface {
    /// One Loaf of that name, with its digest.
    Admitted(String),
    /// No Loaf of that name.
    Absent,
    /// More than one Loaf of that name.
    Ambiguous,
    /// One Loaf of that name whose identity record could not be read; never current.
    Unreadable,
}

/// Each library a namespace's package paths name, in order, with what the index admitted for it.
pub type PackageInterfaces = Vec<(String, PackageInterface)>;

/// The interfaces `libraries` have in `loaves`.
pub fn package_interfaces<'a>(loaves: &LoafIndex, libraries: impl IntoIterator<Item = &'a str>) -> PackageInterfaces {
    libraries
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|library| {
            let interface = match loaves.package_keys(library) {
                [] => PackageInterface::Absent,
                [key] => match loaves.package_identity(key) {
                    Ok(Some(identity)) => PackageInterface::Admitted(identity.digest.clone()),
                    Ok(None) | Err(_) => PackageInterface::Unreadable,
                },
                _ => PackageInterface::Ambiguous,
            };
            (library.to_owned(), interface)
        })
        .collect()
}

/// Whether every interface a namespace was resolved against is still the one `loaves` admits. An unreadable one never
/// is.
pub fn package_interfaces_current(loaves: &LoafIndex, resolved: &PackageInterfaces) -> bool {
    !resolved
        .iter()
        .any(|(_, interface)| *interface == PackageInterface::Unreadable)
        && package_interfaces(loaves, resolved.iter().map(|(library, _)| library.as_str())) == *resolved
}
