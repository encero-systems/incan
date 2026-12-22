//! The trait implementations extraction lists for a type: those that can apply to it or a borrow of it.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::rust_abi_cache::{RustAbiCache, encode_native_facts};
use incan_frontend::typechecker::TypeChecker;
use incan_frontend::{lexer, parser};

use incan_lang::interop::{RustImplementedTrait, RustItemKind};
use incan_lang::lang::traits::{self, TraitId};

use super::declaration_tests::{TestResult, compile};
use super::{RustFactsRequest, RustFactsScope, extract};

static QUESTIONS: AtomicUsize = AtomicUsize::new(0);

/// Count actual native applicability questions across the extractor's rustc worker thread.
pub(super) fn note_question(tcx: super::TyCtxt<'_>, implementation: rustc_hir::def_id::DefId) {
    if tcx.crate_name(implementation.krate).as_str() == "linear_native" {
        QUESTIONS.fetch_add(1, Ordering::Relaxed);
    }
}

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
    for (name, self_type) in [
        ("Shape", "provider_native::Key"),
        ("Shape", "&T"),
        (traits::as_str(TraitId::From), "T"),
    ] {
        assert!(
            lists(&key, name, self_type),
            "`{name}` for `{self_type}` was dropped: {key:#?}"
        );
    }
    assert!(
        key.iter().any(|(path, listed)| {
            path.ends_with(traits::as_str(TraitId::IntoIterator)) && listed.contains("provider_native::Key")
        }),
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

/// Construct nested generic reference impls whose output aliases do not declare a nominal owner.
fn type_level_source(count: usize) -> String {
    let mut source = String::from("pub struct Nest<T>(pub T);\n");
    for index in 0..count {
        source.push_str(&format!(
            "pub trait Project{index} {{ type Output; }}\n\
             impl<T> Project{index} for &Nest<Nest<T>> {{ type Output = T; }}\n\
             pub type Out{index}<'a, T> = <&'a Nest<Nest<T>> as Project{index}>::Output;\n"
        ));
    }
    source.push_str(
        "/// A value returned through a type-level output.\n\
         pub struct Token;\n\
         impl Token {\n\
             /// Read the projected value.\n\
             pub fn value(&self) -> i64 { 7 }\n\
         }\n\
         /// Return the selected type-level output.\n\
         pub fn projected() -> Out0<'static, Token> { Token }\n",
    );
    source
}

/// Count this fixture's native applicability questions across the extractor's rustc worker thread.
fn type_level_questions(count: usize) -> TestResult<usize> {
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let provider = compile(&sysroot, root.path(), "linear_native", &type_level_source(count), &[])?;
    QUESTIONS.store(0, Ordering::Relaxed);
    let facts = extract(RustFactsRequest {
        sysroot: &sysroot,
        target: None,
        externs: &[("linear_native".to_owned(), provider)],
        search: &[],
        scope: RustFactsScope::Crates(BTreeSet::from(["linear_native".to_owned()])),
    })?;
    let questions = QUESTIONS.load(Ordering::Relaxed);
    assert_eq!(questions, count, "only the nominal owner asks about each fixture impl");
    for index in 0..count {
        let trait_path = format!("linear_native::Project{index}");
        let item = facts.items.get(&trait_path).ok_or("missing projection trait")?;
        let RustItemKind::Trait(info) = &item.kind else {
            return Err("projection trait has the wrong fact kind".into());
        };
        assert_eq!(info.implementations.len(), 1);
        let path = format!("linear_native::Out{index}");
        let item = facts.items.get(&path).ok_or("missing projection alias")?;
        let RustItemKind::Type(info) = &item.kind else {
            return Err("projection alias has the wrong fact kind".into());
        };
        assert!(
            info.alias_target
                .as_ref()
                .is_some_and(|target| target.contains("Project"))
        );
    }
    check_projected_consumer(facts)?;
    Ok(questions)
}

/// Check a method on a closed associated output using only the facts this extraction retained.
fn check_projected_consumer(facts: super::NativeFacts) -> TestResult {
    let source = "from rust::linear_native import projected\n\ndef main() -> None:\n    value = projected()\n    assert value.value() == 7\n";
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut loaves = LoafIndex::default();
    loaves.add_rust_abi_cache(Arc::new(RustAbiCache::decode_owned(encode_native_facts(&facts)?)?));
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    checker
        .check_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(())
}

/// Open output aliases preserve their defining trait census while native applicability work stays linear.
#[test]
fn type_level_output_aliases_do_not_multiply_applicability_questions() -> TestResult {
    let small = type_level_questions(12)?;
    let large = type_level_questions(36)?;
    eprintln!("type-level applicability questions: 12 impls = {small}, 36 impls = {large}");
    assert!(
        large <= 3 * small,
        "superlinear applicability questions: {small} -> {large}"
    );
    Ok(())
}

/// Twelve wrappers around a leaf: deeper than the bounded applicability probe. `Good` holds of the wrapped `Fine` and
/// fails at the bottom of the wrapped `Bad`, and the blanket `Shown` needs `Good`.
const DEEP_BLANKET_CHAIN: &str = r#"
pub struct W<T>(pub T);
pub struct Fine;
pub struct Bad;
pub trait Good {}
impl Good for Fine {}
impl<T: Good> Good for W<T> {}
pub trait Shown {}
impl<T: Good> Shown for T {}
pub type DeepFine = W<W<W<W<W<W<W<W<W<W<W<W<Fine>>>>>>>>>>>>;
pub type DeepBad = W<W<W<W<W<W<W<W<W<W<W<W<Bad>>>>>>>>>>>>;
"#;

/// A blanket impl whose bound fails only past the bounded probe is not listed; one whose bound holds there still is.
#[test]
fn a_blanket_impl_whose_bound_fails_deep_in_a_chain_is_not_listed() -> TestResult {
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let provider = compile(&sysroot, root.path(), "deep_native", DEEP_BLANKET_CHAIN, &[])?;
    let facts = extract(RustFactsRequest {
        sysroot: &sysroot,
        target: None,
        externs: &[("deep_native".to_owned(), provider)],
        search: &[],
        scope: RustFactsScope::Crates(BTreeSet::from(["deep_native".to_owned()])),
    })?;
    let fine = implementations(&facts, "deep_native::DeepFine")?;
    for name in ["Good", "Shown"] {
        assert!(
            fine.iter().any(|(path, _)| path.ends_with(name)),
            "`{name}` holds for the deep chain over `Fine` but was dropped: {fine:#?}"
        );
    }
    let bad = implementations(&facts, "deep_native::DeepBad")?;
    for name in ["Good", "Shown"] {
        assert!(
            !bad.iter().any(|(path, _)| path.ends_with(name)),
            "`{name}` fails for the deep chain over `Bad` but is listed: {bad:#?}"
        );
    }
    Ok(())
}

/// A closed associated output whose normalized type implements a trait of its own crate.
const CLOSED_PROJECTION: &str = r#"
pub struct Token;
pub trait Speak {
    fn speak(&self) -> i64;
}
impl Speak for Token {
    fn speak(&self) -> i64 {
        8
    }
}
pub struct Seed;
pub trait Pick<'a> {
    type Out;
}
impl<'a> Pick<'a> for Seed {
    type Out = Token;
}
pub type Picked = <Seed as Pick<'static>>::Out;
pub fn picked() -> Picked {
    Token
}
"#;

/// A value whose native type is a closed projection keeps the trait implementations of the type it normalizes to.
#[test]
fn a_closed_projection_keeps_the_trait_implementations_of_its_type() -> TestResult {
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let provider = compile(&sysroot, root.path(), "closed_native", CLOSED_PROJECTION, &[])?;
    let facts = extract(RustFactsRequest {
        sysroot: &sysroot,
        target: None,
        externs: &[("closed_native".to_owned(), provider)],
        search: &[],
        scope: RustFactsScope::Crates(BTreeSet::from(["closed_native".to_owned()])),
    })?;
    let source = "from rust::closed_native import Speak, picked\n\ndef main() -> None:\n    value = picked()\n    assert value.speak() == 8\n";
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut loaves = LoafIndex::default();
    loaves.add_rust_abi_cache(Arc::new(RustAbiCache::decode_owned(encode_native_facts(&facts)?)?));
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    checker
        .check_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(())
}
