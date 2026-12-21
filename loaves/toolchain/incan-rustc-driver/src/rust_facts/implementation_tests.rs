//! The trait implementations extraction lists for a type: those that can apply to it or a borrow of it.

use std::collections::BTreeSet;

use incan_lang::interop::{RustImplementedTrait, RustItemKind};

use super::declaration_tests::{TestResult, compile};
use super::{RustFactsRequest, RustFactsScope, extract};

/// A type with an impl of its own and one for a borrow of it, a generic type with an impl for one instantiation, and
/// traits implemented for other references and for every borrow whose referent implements them.
const PROVIDER: &str = r#"
pub struct Key;
pub struct Holder<T>(pub T);
pub trait Shape {}
impl Shape for Key {}
impl<T: Shape + ?Sized> Shape for &T {}
pub trait Mark {}
impl Mark for &usize {}
impl Mark for Holder<u8> {}
pub trait Never {}
impl<T: Never + ?Sized> Never for &T {}
impl<'a> IntoIterator for &'a Key {
    type Item = u8;
    type IntoIter = std::option::IntoIter<u8>;
    fn into_iter(self) -> Self::IntoIter {
        None.into_iter()
    }
}
"#;

/// The trait and self type of each implementation extraction lists for `path`.
fn implementations(items: &super::NativeFacts, path: &str) -> TestResult<BTreeSet<(String, String)>> {
    let item = items.items.get(path).ok_or_else(|| format!("no facts for {path}"))?;
    let RustItemKind::Type(info) = &item.kind else {
        return Err(format!("{path} is not a type").into());
    };
    Ok(info
        .implemented_traits
        .iter()
        .map(|implementation: &RustImplementedTrait| (implementation.path.clone(), implementation.self_type.clone()))
        .collect())
}

/// Whether `listed` holds an implementation of the trait ending in `name` for exactly `self_type`.
fn lists(listed: &BTreeSet<(String, String)>, name: &str, self_type: &str) -> bool {
    listed
        .iter()
        .any(|(path, listed_type)| path.rsplit("::").next() == Some(name) && listed_type == self_type)
}

/// A type keeps its own impls, those for a borrow of it, and the blanket ones whose conditions it may meet. An impl for
/// another reference, such as `Shl` for `&usize`, and a blanket one whose condition it can't meet, are not listed. A
/// generic type keeps an impl for one of its instantiations.
#[test]
fn a_type_lists_only_the_implementations_that_can_apply_to_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let provider = compile(&sysroot, root.path(), "provider_native", PROVIDER, &[])?;
    let facts = extract(RustFactsRequest {
        sysroot: &sysroot,
        target: None,
        externs: &[("provider_native".to_owned(), provider)],
        search: &[],
        scope: RustFactsScope::Crates(BTreeSet::from(["provider_native".to_owned()])),
    })?;

    let key = implementations(&facts, "provider_native::Key")?;
    for (name, self_type) in [("Shape", "provider_native::Key"), ("Shape", "&T"), ("From", "T")] {
        assert!(
            lists(&key, name, self_type),
            "`{name}` for `{self_type}` was dropped: {key:#?}"
        );
    }
    assert!(
        key.iter()
            .any(|(path, listed)| path.ends_with("IntoIterator") && listed.contains("provider_native::Key")),
        "the impl for a borrow of the type was dropped: {key:#?}"
    );
    for (name, self_type) in [("Mark", "&usize"), ("Never", "&T"), ("Shl", "&usize")] {
        assert!(
            !lists(&key, name, self_type),
            "`{name}` for `{self_type}` is listed: {key:#?}"
        );
    }
    assert!(
        key.iter().all(|(_, listed)| !listed.contains("usize")),
        "an impl for a reference to another type is listed: {key:#?}"
    );

    let holder = implementations(&facts, "provider_native::Holder")?;
    assert!(
        lists(&holder, "Mark", "provider_native::Holder<u8>"),
        "the impl for one instantiation was dropped: {holder:#?}"
    );
    assert!(!lists(&holder, "Mark", "&usize"), "{holder:#?}");
    Ok(())
}
