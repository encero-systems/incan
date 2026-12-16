//! RFC 107 type tokens and type-directed returns keep one meaning through import renames, module and Loaf boundaries,
//! and refuse the operations a token does not have.

use std::sync::Arc;

use super::canonical_remapping_tests::{body_ir, parse};
use super::rust_reexport_chain_tests::{TestResult, installed, published_root};
use crate::diagnostics::CompileError;
use crate::loaf_index::LoafIndex;
use crate::typechecker::TypeChecker;

/// A provider whose concrete-bound overloads map a model and a newtype type argument to their own results.
const TYPED: &str = r#"
pub model Schema:
    pub name: str

pub type UserId = newtype int

pub def make[T with Schema]() -> Schema:
    return Schema(name="made")

pub def make[T with UserId]() -> str:
    return "user id"

pub safe_make = alias make
"#;

/// Check `consumer` against the `typed` Loaf published from [`TYPED`].
fn consumer_diagnostics(consumer: &str) -> TestResult<Vec<CompileError>> {
    let directory = tempfile::tempdir()?;
    let typed = installed(directory.path(), &published_root("typed", TYPED, LoafIndex::default())?)?;
    let program = parse(consumer)?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(LoafIndex::new([typed])?));
    Ok(checker.check_test_program(&program).err().unwrap_or_default())
}

/// The messages of a standalone program's diagnostics.
fn program_messages(source: &str) -> TestResult<Vec<String>> {
    let program = parse(source)?;
    let mut checker = TypeChecker::new();
    let errors = checker.check_test_program(&program).err().unwrap_or_default();
    Ok(errors.into_iter().map(|error| error.message).collect())
}

/// A model and a newtype bound select their overloads from another Loaf, through the published name, an import
/// rename and a callable alias, as they do in the declaring module.
#[test]
fn concrete_type_bounds_select_across_a_loaf() -> TestResult {
    let diagnostics = consumer_diagnostics(
        "from pub::typed import make, safe_make, Schema, UserId\nfrom pub::typed import Schema as Shape\n\ndef read() -> str:\n    first: Schema = make[Schema]()\n    second: Schema = safe_make[Shape]()\n    third: str = make[UserId]()\n    return first.name + second.name + third\n",
    )?;
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let diagnostics = consumer_diagnostics("from pub::typed import make\n\ndef read() -> None:\n    make[int]()\n")?;
    assert!(
        !diagnostics.is_empty(),
        "an int argument satisfies neither concrete bound"
    );
    Ok(())
}

/// An import rename of a model selects the overload its declaration keys, across a module boundary.
#[test]
fn concrete_type_bounds_follow_an_import_rename() -> TestResult {
    let kinds = parse(
        "pub model Schema:\n    pub name: str\n\npub def make[T with Schema]() -> Schema:\n    return Schema(name=\"made\")\n\npub def make[T with int]() -> int:\n    return 1\n\npub def plain_make() -> Schema:\n    return Schema(name=\"plain\")\n",
    )?;
    let main = parse(
        "from kinds import make, plain_make\nfrom kinds import Schema as Shape\n\ndef read() -> str:\n    plain: Shape = plain_make()\n    made: Shape = make[Shape]()\n    return made.name + plain.name\n",
    )?;
    let mut checker = TypeChecker::new();
    let result = checker.check_test_program_with_imports(&main, &[("kinds", &kinds)]);
    assert!(result.is_ok(), "{result:?}");
    Ok(())
}

/// Annotation and return mismatches print a transparent alias as the program spells it.
#[test]
fn token_mismatches_keep_the_alias_spelling() -> TestResult {
    let messages = program_messages(
        "type Count = int\n\ndef give() -> Type[Count]:\n    return str\n\ndef main() -> None:\n    token: Type[Count] = str\n",
    )?;
    for expected in [
        "Return type mismatch: expected 'Type[Count]', found 'Type[Str]'",
        "Assignment to 'token' has type mismatch: expected 'Type[Count]', found 'Type[Str]'",
    ] {
        assert!(
            messages.iter().any(|message| message == expected),
            "{expected}: {messages:?}"
        );
    }
    Ok(())
}

/// Calling, printing and converting a token are refused as token operations; a trait is not a type argument.
#[test]
fn token_operations_and_trait_arguments_are_refused() -> TestResult {
    let messages = program_messages(
        "model Schema:\n    name: str\n\ntrait Renderable:\n    def render(self) -> str: ...\n\ndef plain[T]() -> str:\n    return \"plain\"\n\ndef main() -> None:\n    token: Type[Schema] = Schema\n    made = token(name=\"x\")\n    println(token)\n    text = str(token)\n    println(plain[Renderable]())\n",
    )?;
    for expected in [
        "Type tokens do not support calls",
        "'println' cannot print the type token 'token'",
        "'str' cannot convert the type token 'token' to text",
        "Cannot use trait 'Renderable' as a type argument",
    ] {
        assert!(
            messages.iter().any(|message| message == expected),
            "{expected}: {messages:?}"
        );
    }
    Ok(())
}

/// A held token and a `Type[T]` parameter are checked without diagnostics; a token is a copied value.
#[test]
fn held_tokens_and_generic_token_parameters_check() -> TestResult {
    let messages = program_messages(
        "model Schema:\n    name: str\n\ndef describe[T](token: Type[T]) -> str:\n    return T.__class_name__()\n\ndef flag(token: Type[bool]) -> str:\n    return \"bool\"\n\ndef main() -> None:\n    held: Type[bool] = bool\n    println(flag(held))\n    println(flag(held))\n    tokens: list[Type[bool]] = [held, held]\n    println(describe(int))\n    println(describe(Schema))\n    println(describe(held))\n",
    )?;
    assert!(messages.is_empty(), "{messages:?}");
    Ok(())
}

/// A decorated generic function read by name reports its declaration name as a constant, and an alias read as a value
/// forwards to its declaration rather than to its own spelling.
#[test]
fn callable_names_reach_their_declarations() -> TestResult {
    let program = parse(
        "def keep[F](func: F) -> F:\n    return func\n\n@keep\ndef identity[T](value: T) -> T:\n    return value\n\ndef plain(value: int) -> int:\n    return value\n\nplain_alias = alias plain\n\ndef name_of[F](func: F) -> str:\n    return func.__name__\n\ndef main() -> None:\n    println(identity.__name__)\n    println(name_of(plain_alias))\n",
    )?;
    let mut checker = TypeChecker::new();
    let result = checker.check_test_program(&program);
    assert!(result.is_ok(), "{result:?}");
    let rendered = body_ir(&program, checker);
    eprintln!("CALLABLE NAMES BODY IR:\n{rendered}");
    assert!(rendered.contains("\"identity\""), "{rendered}");
    Ok(())
}

/// A callable alias read only for its name folds to its declaration's name: no function item names the alias.
#[test]
fn an_alias_read_for_its_name_reports_the_declaration() -> TestResult {
    let program = parse(
        "def plain(value: int) -> int:\n    return value\n\nplain_alias = alias plain\n\ndef main() -> None:\n    println(plain_alias.__name__)\n    println(name_of(plain_alias))\n\ndef name_of[F](func: F) -> str:\n    return func.__name__\n",
    )?;
    let mut checker = TypeChecker::new();
    let result = checker.check_test_program(&program);
    assert!(result.is_ok(), "{result:?}");
    let rendered = body_ir(&program, checker);
    assert!(rendered.contains("\"plain\""), "{rendered}");
    assert!(!rendered.contains("unsupported"), "{rendered}");
    Ok(())
}

/// An overload set imported from a sibling module names its model the way the importer does, so a value token of an
/// import rename selects its overload and the result assigns to the renamed annotation.
#[test]
fn sibling_module_overloads_follow_an_import_rename() -> TestResult {
    let kinds = parse(
        "pub model Schema:\n    pub name: str\n\npub def pick(target: Type[Schema]) -> Schema:\n    return Schema(name=\"picked\")\n\npub def pick(target: Type[int]) -> int:\n    return 1\n",
    )?;
    let main = parse(
        "from kinds import pick\nfrom kinds import Schema as Shape\n\ndef read() -> str:\n    picked: Shape = pick(Shape)\n    counted: int = pick(int)\n    return picked.name\n",
    )?;
    let mut checker = TypeChecker::new();
    let result = checker.check_test_program_with_imports(&main, &[("kinds", &kinds)]);
    assert!(result.is_ok(), "{result:?}");
    Ok(())
}

/// The same overload body and return type are selected by each route to the authoring module.
#[test]
fn type_directed_overload_same_across_routes() -> TestResult {
    use crate::ast::{Declaration, Expr, Statement};
    use crate::symbols::ResolvedType;

    let producer = r#"pub type Positive = newtype int

pub def cast(target: Type[int]) -> str:
    return "integer"

pub def cast(target: Type[Positive]) -> Positive:
    return Positive(1)

pub safe_cast = alias cast
"#;
    let original = parse(producer)?;
    let facade = parse("pub from kinds import cast, safe_cast, Positive\n")?;
    let directory = tempfile::tempdir()?;
    let installed = installed(
        directory.path(),
        &published_root("typed", producer, LoafIndex::default())?,
    )?;
    let index = Arc::new(LoafIndex::new([installed])?);
    let mut expected = None;
    for (imports, name) in [
        ("", "cast"),
        ("from kinds import cast, Positive\n", "cast"),
        ("from facade import cast, Positive\n", "cast"),
        ("from pub::typed import cast, Positive\n", "cast"),
        ("from pub::typed import safe_cast, Positive\n", "safe_cast"),
    ] {
        let local = if imports.is_empty() { producer } else { imports };
        let program = parse(&format!(
            "{local}\ndef consume() -> None:\n    {name}(int)\n    {name}(Positive)\n"
        ))?;
        let mut checker = TypeChecker::new();
        checker.set_loaves(index.clone());
        checker
            .check_test_program_with_imports(&program, &[("kinds", &original), ("facade", &facade)])
            .map_err(|errors| format!("{imports}: {errors:?}"))?;
        let Some(Declaration::Function(consume)) = program.declarations.last().map(|declaration| &declaration.node)
        else {
            return Err("missing consumer function".into());
        };
        let mut selected = Vec::new();
        for statement in &consume.body {
            let Statement::Expr(call) = &statement.node else {
                return Err("expected consumer call".into());
            };
            let Expr::Call(callee, _, _) = &call.node else {
                return Err("expected overload call".into());
            };
            let identity = checker
                .type_info()
                .resolved_identity(callee.span)
                .ok_or("missing selected overload")?;
            let result = checker
                .type_info()
                .expr_type(call.span)
                .ok_or("missing selected result")?;
            assert_eq!(identity.declaration_name, "cast", "{imports}");
            selected.push((identity.declaration_span, matches!(result, ResolvedType::Str)));
        }
        assert_eq!(selected.len(), 2, "{imports}");
        assert!(selected[0].1, "{imports}");
        assert!(!selected[1].1, "{imports}");
        assert_ne!(selected[0].0, selected[1].0, "{imports}");
        if let Some(expected) = &expected {
            assert_eq!(&selected, expected, "{imports}");
        } else {
            expected = Some(selected);
        }
    }
    Ok(())
}
