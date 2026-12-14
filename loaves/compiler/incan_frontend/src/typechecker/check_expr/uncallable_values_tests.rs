//! A call of a value that cannot be called is refused by the checker at the call, for every kind of value (#3847).

use crate::ast::Program;
use crate::diagnostics::CompileError;
use crate::typechecker::TypeChecker;

/// Parse a fixture without losing lexer or parser errors.
fn parse(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// Check `source` with its source dependencies and return its one error, which must be at the call `call`.
fn refusal_at(
    source: &str,
    dependencies: &[(&str, &str)],
    call: &str,
) -> Result<CompileError, Box<dyn std::error::Error>> {
    let program = parse(source)?;
    let mut parsed = Vec::new();
    for (name, dependency) in dependencies {
        parsed.push((*name, parse(dependency)?));
    }
    let imports: Vec<(&str, &Program)> = parsed.iter().map(|(name, program)| (*name, program)).collect();
    let mut checker = TypeChecker::new();
    let errors = checker
        .check_test_program_with_imports(&program, &imports)
        .err()
        .ok_or_else(|| format!("the check accepts `{call}`"))?;
    assert_eq!(errors.len(), 1, "one refusal, at the call: {errors:?}");
    let error = errors.into_iter().next().ok_or("missing refusal")?;
    let start = source.rfind(call).ok_or("the source has no such call")?;
    assert_eq!(
        (error.span.start, error.span.end),
        (start, start + call.len()),
        "the refusal is at the call"
    );
    Ok(error)
}

/// The refusal of a call of a value of type `type_name` spelled `value`.
fn not_callable(value: &str, type_name: &str) -> String {
    format!("'{value}' has type '{type_name}', which cannot be called")
}

#[test]
fn a_const_called_in_a_function_body_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let source = "const LIMIT: int = 3\n\ndef main() -> None:\n    println(LIMIT())\n";
    let error = refusal_at(source, &[], "LIMIT()")?;
    assert_eq!(error.message, not_callable("LIMIT", "int"));
    assert!(!error.hints().is_empty(), "the refusal names a fix");
    Ok(())
}

#[test]
fn a_const_called_in_a_field_default_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let source = "const LIMIT: int = 3\n\nmodel Settings:\n    limit: int = LIMIT()\n\ndef main() -> None:\n    \
                  println(Settings().limit)\n";
    let error = refusal_at(source, &[], "LIMIT()")?;
    assert_eq!(error.message, not_callable("LIMIT", "int"));
    Ok(())
}

#[test]
fn a_local_called_is_refused_with_its_type() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("count = 3", "count()", "count", "int"),
        ("name = \"incan\"", "name()", "name", "str"),
        ("items = [1, 2]", "items()", "items", "list[int]"),
    ];
    for (binding, call, value, type_name) in cases {
        let source = format!("def main() -> None:\n    {binding}\n    println({call})\n");
        let error = refusal_at(&source, &[], call)?;
        assert_eq!(error.message, not_callable(value, type_name));
    }
    Ok(())
}

#[test]
fn a_parameter_called_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def twice(count: int) -> int:\n    return count()\n\ndef main() -> None:\n    println(twice(3))\n";
    let error = refusal_at(source, &[], "count()")?;
    assert_eq!(error.message, not_callable("count", "int"));
    Ok(())
}

#[test]
fn a_field_called_through_self_or_a_value_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let declaration = "model Settings:\n    limit: int\n\n    def read(self) -> int:\n        return ";
    for (call, value) in [("self.limit()", "self.limit"), ("(self.limit)()", "self.limit")] {
        let source = format!("{declaration}{call}\n\ndef main() -> None:\n    println(Settings(limit=3).read())\n");
        let error = refusal_at(&source, &[], call)?;
        assert_eq!(error.message, not_callable(value, "int"));
    }
    let source = "model Settings:\n    limit: int\n\ndef main() -> None:\n    settings = Settings(limit=3)\n    \
                  println(settings.limit())\n";
    let error = refusal_at(source, &[], "settings.limit()")?;
    assert_eq!(error.message, not_callable("settings.limit", "int"));
    Ok(())
}

/// A source module with a const and a function, imported as `helpers`.
const HELPERS: &str = "pub const LIMIT: int = 3\n\npub def ping() -> int:\n    return 3\n";

#[test]
fn a_module_called_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let source = "import helpers\n\ndef main() -> None:\n    println(helpers())\n";
    let error = refusal_at(source, &[("helpers", HELPERS)], "helpers()")?;
    assert_eq!(error.message, "'helpers' is a module, which cannot be called");
    Ok(())
}

#[test]
fn a_module_const_called_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let source = "import helpers\n\ndef main() -> None:\n    println(helpers.LIMIT())\n";
    let error = refusal_at(source, &[("helpers", HELPERS)], "helpers.LIMIT()")?;
    assert_eq!(error.message, not_callable("helpers.LIMIT", "int"));
    Ok(())
}

#[test]
fn the_result_of_a_call_called_is_refused_by_its_type() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def three() -> int:\n    return 3\n\ndef main() -> None:\n    println(three()())\n";
    let error = refusal_at(source, &[], "three()()")?;
    assert_eq!(error.message, "A value of type 'int' cannot be called");
    Ok(())
}

#[test]
fn a_value_of_a_type_parameter_called_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def call_it[T](value: T) -> None:\n    value()\n\ndef main() -> None:\n    call_it(3)\n";
    let error = refusal_at(source, &[], "value()")?;
    assert_eq!(error.message, "Type 'T' has no method '__call__(...)'");
    Ok(())
}

/// A callable static takes and returns the same types through an import, a module name, and a module alias.
#[test]
fn callable_module_members_keep_their_checked_signature() -> Result<(), Box<dyn std::error::Error>> {
    use crate::typechecker::published_prelude;
    use incan_lang::lang::callables;

    let directory = tempfile::tempdir()?;
    let protocol = format!("pub trait {}[Signature]:\n    pass\n", callables::NAME);
    let module = callables::MODULE_PATH[1..].join(".");
    let loaves = published_prelude(&protocol, &module, directory.path())?;
    let prelude_checker = || {
        let mut checker = TypeChecker::new();
        checker.set_loaves(std::sync::Arc::clone(&loaves));
        checker
    };

    let provider =
        "pub def echo(value: int) -> int:\n    return value\n\npub static APPLY: Callable[(int) -> int] = echo\n";
    let provider_program = parse(provider)?;
    let imports = [("helpers", &provider_program)];
    for (import, callee) in [
        ("from helpers import APPLY", "APPLY"),
        ("import helpers", "helpers.APPLY"),
        ("import helpers as helper", "helper.APPLY"),
    ] {
        let source = format!("{import}\n\ndef invoke() -> int:\n    return {callee}(3)\n");
        prelude_checker()
            .check_test_program_with_imports(&parse(&source)?, &imports)
            .map_err(|errors| format!("{errors:?}"))?;
        let source = format!("{import}\n\ndef invoke() -> str:\n    return {callee}(3)\n");
        let diagnostics = prelude_checker()
            .check_test_program_with_imports(&parse(&source)?, &imports)
            .err()
            .ok_or("contradictory return annotation was accepted")?;
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(
            diagnostics[0].message.contains("expected 'Str', found 'Int'"),
            "{diagnostics:?}"
        );
        let source = format!("{import}\n\ndef invoke() -> int:\n    return {callee}(\"wrong\")\n");
        let diagnostics = prelude_checker()
            .check_test_program_with_imports(&parse(&source)?, &imports)
            .err()
            .ok_or("wrong argument type was accepted")?;
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(
            diagnostics[0].message.contains("expected 'Int', found 'Str'"),
            "{diagnostics:?}"
        );
    }
    Ok(())
}
