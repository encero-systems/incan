//! A declaration's derives answer alike in its own module and in every module that imports it.

use std::sync::Arc;

use incan_lang::lang::derives::DeriveId;
use incan_lang::lang::types::collections::{self, CollectionTypeId};

use super::DeriveSupport;
use super::derive_support::tests::clone_facts;
use crate::diagnostics::CompileError;
use crate::loaf_index::LoafIndex;
use crate::symbols::ResolvedType;
use crate::typechecker::TypeChecker;
use crate::typechecker::ownership_contracts::tests::one_type::{consumer_checkers, consumer_checkers_with_facts};

/// Types that provide equality by each authored route, and types that lack it by each kind of declaration.
pub(in crate::typechecker) const PROVIDER: &str = r#"pub model Bare:
    pub x: int

pub class Box:
    pub x: int

pub type Wrap = newtype Bare

pub enum Shape:
    One(Bare)
    Two

pub model Gen[T]:
    pub value: T

@derive(Eq)
pub model Derived:
    pub x: int

@derive(Ord)
pub class Ordered:
    pub x: int

@rust.derive(Eq)
pub model Native:
    pub x: int

pub model Authored:
    pub x: int

    def __eq__(self, other: Self) -> bool:
        return self.x == other.x

pub enum Plain:
    One(int)
    Two

pub model Holder:
    pub bare: Bare
    pub authored: Authored

pub def bare() -> Bare:
    return Bare(x=1)

pub def box() -> Box:
    return Box(x=1)

pub def wrap() -> Wrap:
    return Wrap(Bare(x=1))

pub def shape() -> Shape:
    return Shape.Two

pub def gen() -> Gen[int]:
    return Gen(value=1)

pub def bares() -> list[Bare]:
    return [Bare(x=1)]

pub def maybe() -> Option[Bare]:
    return Some(Bare(x=1))

pub def table() -> dict[str, Bare]:
    return {"a": Bare(x=1)}

pub def both() -> tuple[Bare, int]:
    return (Bare(x=1), 1)

pub def derived() -> Derived:
    return Derived(x=1)

pub def ordered() -> Ordered:
    return Ordered(x=1)

pub def native() -> Native:
    return Native(x=1)

pub def authored() -> Authored:
    return Authored(x=1)

pub def plain() -> Plain:
    return Plain.Two

pub def many() -> list[Derived]:
    return [Derived(x=1)]

pub def holder() -> Holder:
    return Holder(bare=Bare(x=1), authored=Authored(x=1))

pub def authoreds() -> list[Authored]:
    return [Authored(x=1)]

pub def maybe_authored() -> Option[Authored]:
    return Some(Authored(x=1))

pub def authored_table() -> dict[str, Authored]:
    return {"a": Authored(x=1)}

pub def both_authored() -> tuple[Authored, int]:
    return (Authored(x=1), 1)
"#;

/// The functions of `PROVIDER` that the comparisons call, and the types that a consumer can name beside them.
const CALLS: &str = "authored, authored_table, authoreds, bare, bares, both, both_authored, box, derived, gen, holder, many, maybe, maybe_authored, native, ordered, plain, shape, table, wrap";
const TYPES: &str = "Authored, Bare, Box, Derived, Gen, Holder, Native, Ordered, Plain, Shape, Wrap";

/// The first line of each error.
fn messages(checker: &TypeChecker) -> Vec<&str> {
    checker.errors.iter().map(|error| error.message.as_str()).collect()
}

/// Check one module that holds both sources.
fn checked(source: &str) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    checked_with_facts(source, LoafIndex::default().into())
}

/// Check one module with the given Rust facts.
fn checked_with_facts(source: &str, facts: Arc<LoafIndex>) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::default();
    checker.set_loaves(facts);
    if let Err(errors) = checker.check_test_program(&program) {
        checker.errors = errors;
    }
    Ok(checker)
}

/// The message that refuses a comparison, and its hint.
pub(in crate::typechecker) type Refusal = (String, String);

/// Each comparison of values from `PROVIDER`, with its refusal if it has one.
pub(in crate::typechecker) fn comparisons() -> Vec<(&'static str, Option<Refusal>)> {
    let refusal = |message: String, derive: &str, holder: &str| {
        let hint = format!(
            "Add @derive({derive}) to the declaration of '{holder}', or define __eq__(self, other: Self) -> bool"
        );
        Some((message, hint))
    };
    let missing = |ty: &str| {
        let message = format!("'{ty}' does not support '==': it neither derives Eq nor defines __eq__");
        refusal(message, "Eq", ty)
    };
    let inside = |ty: &str| {
        let message = format!("'{ty}' does not support '==': its 'Bare' neither derives Eq nor defines __eq__");
        refusal(message, "Eq", "Bare")
    };
    let requires = |operation: &str, derive: &str| {
        let message = format!("'Bare' does not support '{operation}': it neither derives {derive} nor defines __eq__");
        refusal(message, derive, "Bare")
    };
    vec![
        ("bare() == bare()", missing("Bare")),
        ("box() == box()", missing("Box")),
        ("wrap() == wrap()", missing("Wrap")),
        ("shape() == shape()", missing("Shape")),
        ("gen() == gen()", missing("Gen[Int]")),
        ("bares()[0] == bare()", missing("Bare")),
        ("holder().bare == bare()", missing("Bare")),
        ("bares() == bares()", inside("List[Bare]")),
        ("maybe() == maybe()", inside("Option[Bare]")),
        ("table() == table()", inside("Dict[Str, Bare]")),
        ("both() == both()", inside("Tuple[Bare, Int]")),
        ("bare() in bares()", requires("in", "PartialEq")),
        ("bares().contains(bare())", requires("contains", "Eq")),
        ("bares().count(bare()) == 1", requires("List.count", "Eq")),
        ("bares().index(bare()) == 0", requires("List.index", "Eq")),
        ("derived() == derived()", None),
        ("ordered() == ordered()", None),
        ("native() == native()", None),
        ("plain() == plain()", None),
        ("many() == many()", None),
        ("many().count(derived()) == 1", None),
        ("gen().value == 1", None),
        ("authored() == authored()", None),
        ("holder().authored == authored()", None),
        ("authoreds() == authoreds()", None),
        ("maybe_authored() == maybe_authored()", None),
        ("authored_table() == authored_table()", None),
        ("both_authored() == both_authored()", None),
    ]
}

/// The imports of a consumer of `PROVIDER`: what it calls, without and with the names of the types.
pub(in crate::typechecker) fn imported_names() -> [String; 2] {
    [CALLS.to_string(), format!("{TYPES}, {CALLS}")]
}

/// Require the refusal of a comparison, or no error for an accepted one.
pub(in crate::typechecker) fn assert_comparison(errors: &[CompileError], expected: Option<&Refusal>, context: &str) {
    let reported = errors
        .iter()
        .map(|error| (error.message.clone(), error.hints().join("\n")))
        .collect::<Vec<_>>();
    assert_eq!(reported, expected.cloned().into_iter().collect::<Vec<_>>(), "{context}");
}

/// A value without equality is refused and one with it is accepted, whichever module the comparison is in and
/// whether that module names the type or only calls a function that returns it.
#[test]
fn imported_types_keep_the_derives_of_their_declaration() -> Result<(), Box<dyn std::error::Error>> {
    for (bound, accepted) in [("", false), (" with Eq", true), (" with PartialEq", true)] {
        let source = format!(
            "model Owner[T{bound}]:\n    value: T\n\n    def same(self, other: T) -> bool:\n        return self.value == other\n"
        );
        let checker = checked(&source)?;
        assert_eq!(checker.errors.is_empty(), accepted, "{source}: {:?}", checker.errors);
        if !accepted {
            assert!(
                checker
                    .errors
                    .iter()
                    .any(|error| error.message.contains("does not support '=='"))
            );
        }
    }
    for (comparison, expected) in comparisons() {
        let caller = format!("def main() -> bool:\n    return {comparison}\n");
        let declaring = checked(&format!("{PROVIDER}\n{caller}"))?;
        let context = format!("{comparison}: in the declaring module");
        assert_comparison(&declaring.errors, expected.as_ref(), &context);
        for names in imported_names() {
            let consumer = format!("from views import {names}\n\n{caller}");
            for (route, checker) in consumer_checkers(PROVIDER, &consumer)? {
                let context = format!("{comparison}: {route}, importing {names}");
                assert_comparison(&checker.errors, expected.as_ref(), &context);
            }
        }
    }
    Ok(())
}

/// A native derive that the compiler can't classify may provide equality, so its type isn't refused.
#[test]
fn an_unclassified_native_derive_leaves_an_absent_derive_undecided() -> Result<(), Box<dyn std::error::Error>> {
    let provider = "import rust::helpers::Equal\n\n@rust.derive(Equal)\npub model Opaque:\n    pub x: int\n\npub def opaque() -> Opaque:\n    return Opaque(x=1)\n";
    let consumer = "from views import opaque\n\ndef main() -> bool:\n    return opaque() == opaque()\n";
    for (route, checker) in consumer_checkers(provider, consumer)? {
        assert_eq!(messages(&checker), Vec::<&str>::new(), "{route}");
    }
    for source in [
        "def item() -> int:\n    return 1\ndef main() -> None:\n    values = {item}\n",
        "def item() -> int:\n    return 1\ndef main() -> None:\n    values = {item: 1}\n",
    ] {
        let checker = checked(source)?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.message.contains("does not implement Hash")),
            "{source}: {:?}",
            messages(&checker)
        );
    }
    // The bare test checker has no standard manifests. Exercise its retained storage relation directly.
    let signature = crate::symbols::ResolvedType::Function(Vec::new(), Box::new(crate::symbols::ResolvedType::Int));
    for storage in [
        incan_semantics_core::OWNED_CALLABLE_STORAGE,
        incan_semantics_core::MUTABLE_CALLABLE_STORAGE,
    ] {
        let ty = crate::symbols::ResolvedType::Generic(storage.into(), vec![signature.clone()]);
        assert_eq!(
            TypeChecker::new().derive_support(&ty, incan_lang::lang::derives::DeriveId::Hash),
            super::DeriveSupport::Missing(ty)
        );
    }
    Ok(())
}

/// Both values of a union can hold a member without equality.
#[test]
fn a_union_takes_equality_from_all_its_members() -> Result<(), Box<dyn std::error::Error>> {
    for ty in [
        "decimal[5, 2] | decimal[8, 3]",
        "list[decimal[5, 2]] | list[decimal[8, 3]]",
        "tuple[decimal[5, 2], int] | tuple[decimal[8, 3], int]",
    ] {
        let ambiguous = checked(&format!("def keep(value: {ty}) -> None:\n    pass\n"))?;
        assert!(
            ambiguous
                .errors
                .iter()
                .any(|error| error.message.contains("multiple decimal") && !error.hints().is_empty()),
            "{ty}: {:?}",
            ambiguous.errors
        );
    }
    assert!(
        checked("def keep(value: tuple[decimal[5, 2], int] | tuple[decimal[8, 3], str]) -> None:\n    pass\n")?
            .errors
            .is_empty()
    );
    for ty in [
        "numeric[5, 2] | decimal128[5, 2]",
        "list[numeric[5, 2]] | list[decimal[5, 2]]",
    ] {
        let checker = checked(&format!("def keep(value: {ty}) -> None:\n    pass\n"))?;
        assert!(checker.errors.is_empty(), "{ty}: {:?}", checker.errors);
    }
    let checker = checked(
        "model Bare:\n    x: int\n\ndef same(left: Bare | int, right: Bare | int) -> bool:\n    return left == right\n",
    )?;
    let [message] = messages(&checker)[..] else {
        return Err(format!("{:?}", checker.errors).into());
    };
    assert!(
        message.contains("its 'Bare' neither derives Eq nor defines __eq__"),
        "{message}"
    );
    let hints = checker.errors[0].hints();
    assert!(
        hints
            .iter()
            .any(|hint| hint.contains("Add @derive(Eq) to the declaration of 'Bare'")),
        "{hints:?}"
    );
    Ok(())
}

/// The types that wrap a Rust type with a Clone implementation and one without, each also behind a second newtype.
const WRAPPERS: &str = r#"from rust::demo import Handle, Open

pub type Token = newtype Handle
pub type Nested = newtype Token
pub type Slot = newtype Open
pub type Outer = newtype Slot
"#;

/// A model that holds an imported newtype takes the declaring module's answer about its Debug and Clone. A module that
/// reads a sealed interface has no facts about the Rust type and asks for none, and it reports the same refusal.
#[test]
fn a_model_takes_the_derives_of_an_imported_newtype() -> Result<(), Box<dyn std::error::Error>> {
    let facts = clone_facts(3)?;
    let model =
        |held: &str| format!("@derive(Clone, Debug)\nmodel Holder:\n    held: {held}\n    many: list[{held}]\n");
    for (held, refused) in [("Token", false), ("Nested", false), ("Slot", true), ("Outer", true)] {
        let declaring = checked_with_facts(&format!("{WRAPPERS}\n{}", model(held)), Arc::clone(&facts))?;
        let expected = messages(&declaring);
        assert_eq!(expected.len(), if refused { 2 } else { 0 }, "{held}: {expected:?}");
        assert!(expected.iter().all(|message| message.contains("Clone")), "{expected:?}");
        let consumer = format!("from views import {held}\n\n{}", model(held));
        for (route, checker) in consumer_checkers_with_facts(WRAPPERS, &consumer, [facts.clone(), facts.clone()])? {
            assert_eq!(messages(&checker), expected, "{held}: {route}");
            let mut reads = Vec::new();
            checker.native_queries.rust_record_reads.borrow().project(&mut reads);
            let proves = reads.iter().flatten().any(|part| part.contains("Clone"));
            assert!(route == "collected" || !proves, "{held}: {reads:?}");
        }
    }
    Ok(())
}

/// Every module that constructs a newtype records its construction, and only the declaring module its derives.
#[test]
fn only_the_declaring_module_records_the_derives_of_a_newtype() -> Result<(), Box<dyn std::error::Error>> {
    let facts = clone_facts(3)?;
    let declaring = checked_with_facts(WRAPPERS, Arc::clone(&facts))?;
    let recorded = |checker: &TypeChecker| {
        let derives = checker.type_info.declarations.newtype_automatic_derives.iter();
        derives
            .map(|(identity, derives)| (identity.declaration_name.clone(), derives.join(", ")))
            .collect::<Vec<_>>()
    };
    let expected = [
        ("Token", "Debug, Clone"),
        ("Nested", "Debug, Clone"),
        ("Slot", "Debug"),
        ("Outer", "Debug"),
    ];
    let mut found = recorded(&declaring);
    found.sort_by_key(|(name, _)| expected.iter().position(|(expected, _)| expected == name));
    assert_eq!(
        found,
        expected.map(|(name, derives)| (name.to_owned(), derives.to_owned()))
    );
    let consumer = "from views import Token\n\ndef keep(token: Token) -> Token:\n    return token\n";
    for (route, checker) in consumer_checkers_with_facts(WRAPPERS, consumer, [facts.clone(), facts])? {
        assert_eq!(messages(&checker), Vec::<&str>::new(), "{route}");
        let construction = &checker.type_info.declarations.newtype_construction;
        assert!(
            construction.keys().any(|identity| identity.declaration_name == "Token"),
            "{route}"
        );
        assert_eq!(recorded(&checker), Vec::new(), "{route}");
    }
    Ok(())
}

/// Frozen storage has no implicit Default; a declared field default remains a valid construction contract.
#[test]
fn frozen_fields_require_declared_defaults() -> Result<(), Box<dyn std::error::Error>> {
    let checker = TypeChecker::new();
    for ty in [
        ResolvedType::FrozenList(Box::new(ResolvedType::Str)),
        ResolvedType::FrozenSet(Box::new(ResolvedType::Str)),
        ResolvedType::FrozenDict(Box::new(ResolvedType::Str), Box::new(ResolvedType::Str)),
        ResolvedType::Generic(
            collections::as_str(CollectionTypeId::FrozenList).into(),
            vec![ResolvedType::Str],
        ),
        ResolvedType::Generic(
            collections::as_str(CollectionTypeId::FrozenSet).into(),
            vec![ResolvedType::Str],
        ),
        ResolvedType::Generic(
            collections::as_str(CollectionTypeId::FrozenDict).into(),
            vec![ResolvedType::Str, ResolvedType::Str],
        ),
    ] {
        for derive in [DeriveId::Copy, DeriveId::Clone] {
            assert_eq!(
                checker.derive_support(&ty, derive),
                DeriveSupport::Supported,
                "{ty:?}: {derive:?}"
            );
        }
    }
    for (ty, value) in [
        ("FrozenStr", "\"\""),
        ("FrozenBytes", "b\"\""),
        ("FrozenList[int]", "[]"),
        ("FrozenSet[int]", "{1}"),
        ("FrozenDict[str, int]", "{}"),
    ] {
        let source = format!("@derive(Default)\nmodel Missing:\n    value: {ty}\n");
        let checker = checked(&source)?;
        assert!(
            checker.errors.iter().any(|error| error.message.contains("Default")),
            "{ty} was accepted"
        );
        let source =
            format!("const SEED: {ty} = {value}\n\n@derive(Default)\nmodel Explicit:\n    value: {ty} = SEED\n");
        let checker = checked(&source)?;
        assert!(
            checker.errors.is_empty(),
            "explicit {ty} default was refused: {:?}",
            checker.errors
        );
    }
    for (ty, value, prefix) in [
        ("decimal[10, 2]", "0.00d", ""),
        ("Callable[() -> int]", "seed", "def seed() -> int:\n    return 7\n\n"),
    ] {
        let directory = tempfile::tempdir()?;
        let prelude = crate::typechecker::diagnostic_test_support::callable_prelude(directory.path())?;
        let source = format!("@derive(Default)\nmodel Missing:\n    value: {ty}\n");
        let checker = checked_with_facts(&source, Arc::clone(&prelude))?;
        assert!(
            checker.errors.iter().any(|error| error.message.contains("Default")),
            "{ty} was accepted"
        );
        let source = format!("{prefix}@derive(Default)\nmodel Explicit:\n    value: {ty} = {value}\n");
        let checker = checked_with_facts(&source, prelude)?;
        assert!(checker.errors.is_empty(), "{ty}: {:?}", checker.errors);
    }
    for ty in ["int | str", "Borrowed[int]", "BorrowedMut[int]", "Reference[int]"] {
        let source = format!("@derive(Default)\nmodel Missing:\n    value: {ty}\n");
        let checker = checked(&source)?;
        assert!(
            checker.errors.iter().any(|error| error.message.contains("Default")),
            "{ty} was accepted"
        );
    }
    Ok(())
}
