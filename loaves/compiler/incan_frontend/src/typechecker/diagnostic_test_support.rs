//! Shared diagnostic assertions for frontend checker fixtures.

use incan_semantics_core::body_ir::NOMINAL_CARRIER_KEY_PREFIX;

use crate::ast::Program;
use crate::diagnostics::CompileError;

use super::TypeChecker;

/// Give a standalone fixture the standard declaration that the installed prelude uses for callable values.
pub(crate) fn callable_prelude(
    directory: &std::path::Path,
) -> Result<std::sync::Arc<crate::loaf_index::LoafIndex>, Box<dyn std::error::Error>> {
    super::diagnostic_types_tests::published_prelude::published_prelude(
        "pub trait Callable[Signature]:\n    pass\n",
        &incan_lang::lang::callables::MODULE_PATH[1..].join("."),
        directory,
    )
}

/// Lex, parse and check one standalone module in a test and return the checker with its errors; an accepted module
/// has none. With `callables`, the standard `Callable` declaration is published as the installed prelude publishes it.
pub(crate) fn checked_source(
    source: &str,
    callables: bool,
) -> Result<(TypeChecker, Vec<CompileError>), Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?;
    let mut checker = TypeChecker::new();
    let directory = tempfile::tempdir()?;
    if callables {
        checker.set_loaves(callable_prelude(directory.path())?);
    }
    let errors = checker.check_test_program(&program).err().unwrap_or_default();
    Ok((checker, errors))
}

/// The errors of [`checked_source`].
pub(crate) fn source_errors(source: &str, callables: bool) -> Result<Vec<CompileError>, Box<dyn std::error::Error>> {
    Ok(checked_source(source, callables)?.1)
}

/// Check every compiler-owned text field, including structured values used by tooling and secondary labels.
#[track_caller]
fn assert_diagnostic_text_is_source_spelled(diagnostic: &CompileError) {
    let text = std::iter::once(diagnostic.message.as_str())
        .chain(diagnostic.primary_label())
        .chain(diagnostic.expected())
        .chain(diagnostic.actual())
        .chain(diagnostic.notes().iter().map(String::as_str))
        .chain(diagnostic.hints().iter().map(String::as_str))
        .chain(diagnostic.related_spans().iter().map(|related| related.label.as_str()))
        .chain(
            diagnostic
                .related_declarations()
                .iter()
                .map(|related| related.label.as_str()),
        );
    for field in text {
        assert!(
            !field.contains(NOMINAL_CARRIER_KEY_PREFIX),
            "internal nominal carrier in diagnostic text: {field}"
        );
    }
}

impl TypeChecker {
    /// Check a standalone program in a test and verify the spelling of all reported diagnostics.
    #[track_caller]
    pub(crate) fn check_test_program(&mut self, program: &Program) -> Result<(), Vec<CompileError>> {
        let result = self.check_program(program);
        self.assert_test_diagnostics(&result);
        result
    }

    /// Check a program with source dependencies in a test and verify all reported diagnostic text.
    #[track_caller]
    pub(crate) fn check_test_program_with_imports(
        &mut self,
        program: &Program,
        dependencies: &[(&str, &Program)],
    ) -> Result<(), Vec<CompileError>> {
        let result = self.check_with_imports(program, dependencies);
        self.assert_test_diagnostics(&result);
        result
    }

    /// Check a program against prepared exports while applying the same diagnostic assertions.
    #[track_caller]
    pub(crate) fn check_test_program_with_exports(
        &mut self,
        program: &Program,
        dependencies: &[(&str, &Program)],
        exports: super::DependencyExportInterfaces,
    ) -> Result<(), Vec<CompileError>> {
        let result = self.check_with_imports_and_exports(program, dependencies, exports);
        self.assert_test_diagnostics(&result);
        result
    }

    /// Verify the diagnostics retained by a test that calls an expression or declaration checker directly.
    #[track_caller]
    pub(crate) fn assert_retained_test_diagnostics(&self) {
        for diagnostic in self.errors.iter().chain(self.warnings()) {
            assert_diagnostic_text_is_source_spelled(diagnostic);
        }
    }

    /// Verify the errors and warnings from a test that uses a specialized checker entry point.
    #[track_caller]
    pub(crate) fn assert_test_diagnostics(&self, result: &Result<(), Vec<CompileError>>) {
        let errors = result.as_ref().err().into_iter().flatten();
        for diagnostic in errors.chain(self.warnings()) {
            assert_diagnostic_text_is_source_spelled(diagnostic);
        }
    }
}
