//! Checker contracts for the callable type operations in RFC 141.

use super::TypeChecker;
use crate::diagnostics::CompileError;

/// Check the projections against the canonical callable contract.
fn check(source: &str) -> Result<(TypeChecker, Vec<CompileError>), Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let directory = tempfile::tempdir()?;
    let mut checker = TypeChecker::new();
    let callable = incan_lang::lang::callables::MODULE_PATH[1..].join(".");
    let reflection = r#"
pub type ArgumentsOf[F] = F
pub type SignatureOf[F] = F
pub type ReturnOf[F] = F
"#;
    checker.set_loaves(
        crate::typechecker::diagnostic_types_tests::published_prelude::published_prelude_with_modules(
            "pub trait Callable[Signature]:\n    pass\n",
            &callable,
            &[(incan_lang::lang::stdlib::STDLIB_REFLECTION, reflection)],
            directory.path(),
        )?,
    );
    let errors = checker.check_test_program(&program).err().unwrap_or_default();
    Ok((checker, errors))
}

/// An aliased projection retains the signature kind, result, and complete checked call shape.
#[test]
fn projected_signature_alias_keeps_the_call_shape() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
from std.reflection import ArgumentsOf, SignatureOf as Signature, ReturnOf

type Formatter = Callable[(text: str, /, *, width: int = ...) -> str]
type Shape = Signature[Formatter]
type ResultType = ReturnOf[Formatter]
type Fields = ArgumentsOf[Formatter]

def use(formatter: Callable[Shape]) -> ResultType:
    return formatter("hello", width=2)

def wrap[F](handler: F) -> Callable[Signature[F]]:
    def invoke(**args: ArgumentsOf[F]) -> ReturnOf[F]:
        return handler(**args)
    return invoke

def echo(value: int) -> int:
    return value

def use_wrapper() -> int:
    return wrap(echo)(3)
"#;
    let (checker, errors) = check(source)?;
    assert!(errors.is_empty(), "{errors:?}");
    let calls = &checker.type_info().declarations.argument_model_calls;
    let bindings: Vec<_> = calls.values().flatten().collect();
    let [binding] = bindings.as_slice() else {
        return Err(format!("expected one checked wrapper specialization, found {calls:?}").into());
    };
    assert_eq!(binding.binder, "F");
    assert!(
        matches!(&binding.source, super::super::signature_projections::CheckedArgumentModelSource::Closed {
        signature, ..
    } if signature.declaration.is_some())
    );
    assert!(
        checker
            .type_info()
            .declarations
            .callable_result_dependencies
            .values()
            .any(|dependency| { *dependency == incan_semantics_core::body_ir::CallableResultDependency::Retains(0) })
    );

    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let ast = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let module = crate::parsed_module::ParsedModule {
        name: "reflection_example".into(),
        path_segments: vec!["reflection_example".into()],
        file_path: "reflection_example.incn".into(),
        physical_import_path: None,
        source_positions: crate::diagnostics::SourcePositionIndex::new(source),
        source: source.into(),
        ast,
        gated_exports: Vec::new(),
    };
    let document = crate::checked_document::editor_document(&module, &checker);
    for (written, expected) in [
        ("Signature[Formatter]", "(text: str, /, *, width: int = ...) -> str"),
        ("ReturnOf[Formatter]", "Checked result type `str`"),
        ("ArgumentsOf[Formatter]", "text: str\nwidth: Option[int]"),
        ("ArgumentsOf[F]", "Pending a checked callable signature for `F`"),
    ] {
        assert!(
            document.previews.iter().any(|preview| {
                preview.kind == incan_syntax::editor_document::PreviewKind::CallableProjection
                    && source.get(preview.span.start..preview.span.end) == Some(written)
                    && preview.markdown.contains(expected)
            }),
            "missing checked preview for {written}: {:?}",
            document.previews
        );
    }
    Ok(())
}

/// Reject inadmissible inputs and uses at the projection or forwarding boundary.
#[test]
fn incompatible_callable_argument_projections_are_refused() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "trait Unsupported:\n    pass\n\ndef refuse[F where ArgumentsOf[F] with Unsupported](handler: F) -> None:\n    pass",
            "cannot derive the bound 'Unsupported'",
        ),
        (
            "def ambiguous[F with (Callable[(value: int) -> str], Callable[(flag: bool) -> str])](handler: F, args: ArgumentsOf[F]) -> None:\n    pass",
            "one unambiguous checked callable signature",
        ),
        ("type Invalid = ArgumentsOf[Callable[(int) -> str]]", "named parameter"),
        (
            "type Invalid = ArgumentsOf[Callable[(mut value: int) -> str]]",
            "mut parameter 'value'",
        ),
        (
            "def forward(args: ArgumentsOf[Callable[(value: int) -> str]], target: Callable[(text: str) -> str]) -> str:\n    return target(**args)",
            "forward",
        ),
        (
            "def unresolved[F]() -> ArgumentsOf[F]:\n    return ArgumentsOf[F]()",
            "resolved callable",
        ),
    ];
    for (body, expected) in cases {
        let (_, errors) = check(&format!("from std.reflection import ArgumentsOf\n\n{body}\n"))?;
        assert!(
            errors.iter().any(|error| error.message.contains(expected)),
            "missing {expected:?} for {body}: {errors:?}"
        );
    }
    Ok(())
}

/// Name the two source declarations when their argument models have distinct nominal identities.
#[test]
fn argument_model_assignment_names_the_supplier() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
from std.reflection import ArgumentsOf

def first(value: int) -> int:
    return value

def second(value: int) -> int:
    return value

def third(other: int) -> int:
    return other

def arguments[F](handler: F) -> Result[ArgumentsOf[F], str]:
    return Err("unused")

def refuse() -> None:
    mut args = arguments(first)
    args = arguments(second)
    other = arguments(third)
    args = other
"#;
    let (_, errors) = check(source)?;
    let [same_shape, different_shape] = errors.as_slice() else {
        return Err(format!("expected two assignment refusals: {errors:?}").into());
    };
    for (error, supplier, note) in [
        (
            same_shape,
            "second",
            "The parameters (value) match, and each declaration owns a separate argument model",
        ),
        (
            different_shape,
            "third",
            "Parameter 1 differs: expected 'value', found 'other'",
        ),
    ] {
        assert!(error.message.contains("ArgumentsOf[first]"), "{error:?}");
        assert!(error.message.contains(&format!("ArgumentsOf[{supplier}]")), "{error:?}");
        assert!(error.notes().iter().any(|message| message == note), "{error:?}");
        assert!(!format!("{error:?}").contains("__incan_"), "{error:?}");
    }
    Ok(())
}
