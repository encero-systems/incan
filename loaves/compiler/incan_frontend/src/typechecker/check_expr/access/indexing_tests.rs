//! Indexing or slicing a value that cannot be indexed or sliced is refused by the checker at the expression, so a
//! check that passes has given every index and slice a type (#3885).

use crate::diagnostics::CompileError;
use crate::typechecker::TypeChecker;

/// Check `source` and return its one error, which must be at the expression `at`.
fn refusal_at(source: &str, at: &str) -> Result<CompileError, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    let errors = checker
        .check_test_program(&program)
        .err()
        .ok_or_else(|| format!("the check accepts `{at}`"))?;
    assert_eq!(errors.len(), 1, "one refusal, at `{at}`: {errors:?}");
    let error = errors.into_iter().next().ok_or("missing refusal")?;
    let start = source.rfind(at).ok_or("the source has no such expression")?;
    assert_eq!(
        (error.span.start, error.span.end),
        (start, start + at.len()),
        "the refusal is at `{at}`"
    );
    Ok(error)
}

/// A function whose body binds `x` to `value` and then reads `expression`.
fn reading(value: &str, expression: &str) -> String {
    format!("def make() -> int:\n    return 1\n\n\ndef main() -> None:\n    x = {value}\n    y = {expression}\n")
}

#[test]
fn indexing_a_value_without_elements_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("len([1])", "int"),
        ("1.5", "float"),
        ("True", "bool"),
        ("make", "() -> int"),
    ];
    for (value, type_name) in cases {
        for index in ["x[0]", "x[\"a\"]"] {
            let error = refusal_at(&reading(value, index), index)?;
            assert_eq!(error.message, format!("Type '{type_name}' is not indexable"));
        }
    }
    Ok(())
}

#[test]
fn slicing_a_value_without_slicing_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("len([1])", "int"),
        ("1.5", "float"),
        ("True", "bool"),
        ("make", "() -> int"),
        ("{\"a\": 1}", "dict[str, int]"),
        ("{1, 2}", "set[int]"),
        ("(1, \"a\")", "(int, str)"),
        ("Some(1)", "Option[int]"),
    ];
    for (value, type_name) in cases {
        for slice in ["x[0:1]", "x[0:2:1]"] {
            let error = refusal_at(&reading(value, slice), slice)?;
            assert_eq!(
                error.message,
                format!("Type '{type_name}' has no method '__getslice__(...)'")
            );
        }
    }
    Ok(())
}

#[test]
fn an_untyped_indexed_value_is_refused_once() -> Result<(), Box<dyn std::error::Error>> {
    for expression in ["missing[0]", "missing[0:1]"] {
        let source = format!("def main() -> None:\n    y = {expression}\n");
        let error = refusal_at(&source, "missing")?;
        assert!(
            error.message.contains("missing"),
            "the refusal names the unknown value: {}",
            error.message
        );
    }
    Ok(())
}

/// Rust facts for three native types and the functions that return them: `Table` declares `Index<usize>` with an `i64`
/// `Output`, `Cell` declares no `Index` implementation and dereferences to nothing (its facts list a `Table` one, as
/// the facts of a type list every implementation whose Self template may cover it), and `Rows[T]` declares an `Index`
/// generic over its index, as `Vec[T]` does, whose `Output` is that of the index's own `Pick<[T]>` implementation,
/// which only `usize` declares.
fn native_facts() -> crate::loaf_index::LoafIndex {
    use incan_lang::interop::{
        RustAssociatedTypeBinding, RustFunctionSig, RustImplTemplate, RustItemKind, RustItemMetadata, RustTypeInfo,
        RustVisibility,
    };
    let item = |path: &str, kind: RustItemKind| {
        (
            path.to_owned(),
            RustItemMetadata {
                canonical_path: path.into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind,
            },
        )
    };
    let returning = |path: &str| {
        RustItemKind::Function(RustFunctionSig {
            receiver_contract: None,
            type_params: Vec::new(),
            bounds: Vec::new(),
            params: Vec::new(),
            return_type: path.into(),
            is_async: false,
            is_unsafe: false,
        })
    };
    let index = |self_type: &str, type_params: &[&str], argument: &str, output: &str| {
        RustImplTemplate {
            definition: None,
            predicate_evidence: None,
            path: "std::ops::Index".into(),
            mutable_reference: false,
            self_type: self_type.into(),
            type_params: type_params.iter().map(|name| (*name).to_owned()).collect(),
            const_params: Vec::new(),
            type_arguments: vec![argument.into()],
            bounds: Vec::new(),
            associated_type_bindings: vec![RustAssociatedTypeBinding {
                name: "Output".into(),
                value_path: output.into(),
            }],
        }
        .into()
    };
    let table = RustTypeInfo {
        implemented_traits: vec![index("demo::Table", &[], "usize", "i64")],
        ..Default::default()
    };
    let cell = RustTypeInfo {
        implemented_traits: vec![index("demo::Table", &[], "usize", "i64")],
        ..Default::default()
    };
    let rows = RustTypeInfo {
        type_params: vec!["T".into()],
        implemented_traits: vec![index(
            "demo::Rows<T>",
            &["T", "I"],
            "I",
            "<I as demo::Pick<[T]>>::Output",
        )],
        ..Default::default()
    };
    let position = RustTypeInfo {
        implemented_traits: vec![
            RustImplTemplate {
                definition: None,
                predicate_evidence: None,
                path: "demo::Pick".into(),
                mutable_reference: false,
                self_type: "usize".into(),
                type_params: vec!["T".into()],
                const_params: Vec::new(),
                type_arguments: vec!["[T]".into()],
                bounds: Vec::new(),
                associated_type_bindings: vec![RustAssociatedTypeBinding {
                    name: "Output".into(),
                    value_path: "T".into(),
                }],
            }
            .into(),
        ],
        ..Default::default()
    };
    let mut loaves = crate::loaf_index::LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        std::collections::BTreeMap::from([
            item("demo::Table", RustItemKind::Type(table)),
            item("demo::Cell", RustItemKind::Type(cell)),
            item("demo::Rows", RustItemKind::Type(rows)),
            item("usize", RustItemKind::Type(position)),
            item("demo::table", returning("demo::Table")),
            item("demo::cell", returning("demo::Cell")),
            item("demo::rows", returning("demo::Rows<i64>")),
        ]),
    );
    loaves
}

/// A function `main` that imports the three native functions and runs `line`.
fn native_program(line: &str) -> String {
    format!("from rust::demo import cell, rows, table\n\n\ndef main() -> None:\n    y = {line}\n    println(y)\n")
}

/// Check `source` against the native facts and return its errors.
fn native_check(source: &str) -> Result<Vec<CompileError>, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(std::sync::Arc::new(native_facts()));
    Ok(checker.check_test_program(&program).err().unwrap_or_default())
}

/// Reject an index when Rust metadata belongs to a different owner or its index parameter cannot accept the operand.
#[test]
fn a_rust_value_is_refused_an_index_rust_declares_no_implementation_for() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("cell()[0]", "Cell", "int"),
        ("cell()[\"a\"]", "Cell", "str"),
        ("table()[\"a\"]", "Table", "str"),
    ];
    for (expression, type_name, index) in cases {
        let source = native_program(expression);
        let errors = native_check(&source)?;
        assert_eq!(errors.len(), 1, "one refusal of `{expression}`: {errors:?}");
        let error = &errors[0];
        let start = source.find(expression).ok_or("the source has no such expression")?;
        assert_eq!((error.span.start, error.span.end), (start, start + expression.len()));
        assert!(
            error.message.starts_with("Type '")
                && error.message.contains(type_name)
                && error.message.ends_with(&format!("' is not indexable by '{index}'")),
            "`{expression}`: {}",
            error.message
        );
    }
    let source = native_program("cell()[0:1]");
    let errors = native_check(&source)?;
    assert_eq!(errors.len(), 1, "one refusal of the slice: {errors:?}");
    assert!(
        errors[0].message.ends_with("has no method '__getslice__(...)'"),
        "{}",
        errors[0].message
    );
    Ok(())
}

/// The generic `Index` result comes from the associated output of the admitted index type's own trait implementation.
#[test]
fn a_generic_index_is_typed_through_the_index_s_own_implementation() -> Result<(), Box<dyn std::error::Error>> {
    let errors = native_check(&native_program("rows()[0]"))?;
    assert!(
        errors.is_empty(),
        "`rows()[0]` is typed through `usize`'s `Pick<[T]>`: {errors:?}"
    );
    Ok(())
}

/// The diagnostic is attached to the full indexing or slicing expression when metadata cannot supply an output.
#[test]
fn a_rust_index_or_slice_the_facts_give_no_output_for_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("rows()[\"a\"]", "give no element type for an index of type 'str'"),
        ("rows()[0:1]", "cannot be sliced"),
    ];
    for (expression, message) in cases {
        let source = native_program(expression);
        let errors = native_check(&source)?;
        assert_eq!(errors.len(), 1, "one refusal of `{expression}`: {errors:?}");
        let start = source.find(expression).ok_or("the source has no such expression")?;
        assert_eq!(
            (errors[0].span.start, errors[0].span.end),
            (start, start + expression.len())
        );
        assert!(
            errors[0].message.contains(message),
            "`{expression}`: {}",
            errors[0].message
        );
    }
    Ok(())
}

/// Both a default integer literal and an explicit `usize` select the existing native index implementation.
#[test]
fn an_int_index_meets_a_declared_integer_index_as_a_rust_method_argument_does() -> Result<(), Box<dyn std::error::Error>>
{
    for expression in ["table()[0]", "table()[0usize]"] {
        let errors = native_check(&native_program(expression))?;
        assert!(
            errors.is_empty(),
            "`{expression}` is typed by the declared `Output`: {errors:?}"
        );
    }
    Ok(())
}
