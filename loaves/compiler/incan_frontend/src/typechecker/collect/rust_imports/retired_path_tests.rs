//! The Rust path Incan 0.5 documented for `TestEnv` is refused with the path that replaced it, in both import forms
//! and with or without a project's declared crates; other paths under the same crate keep the ordinary refusal.

use std::collections::HashSet;

use crate::diagnostics::CompileError;
use crate::typechecker::TypeChecker;

/// Check `source` as one module; `declared` supplies the project's declared Rust crates when present.
fn checked_errors(source: &str, declared: Option<&[&str]>) -> Result<Vec<CompileError>, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?;
    let mut checker = TypeChecker::new();
    if let Some(names) = declared {
        checker.set_declared_crate_names(names.iter().map(|name| (*name).to_owned()).collect::<HashSet<_>>());
    }
    Ok(checker.check_test_program(&program).err().unwrap_or_default())
}

#[test]
fn the_earlier_testing_path_is_refused_with_the_current_one() -> Result<(), Box<dyn std::error::Error>> {
    let sources = [
        "from rust::incan_stdlib::testing import TestEnv\n",
        "import rust::incan_stdlib::testing::TestEnv\n",
    ];
    for source in sources {
        for declared in [None, Some(&[][..]), Some(&["incan_stdlib"][..])] {
            let errors = checked_errors(source, declared)?;
            assert_eq!(errors.len(), 1, "{source:?} with {declared:?}: {errors:?}");
            let refusal = &errors[0];
            assert_eq!(refusal.stable_code(), Some("INCAN-T0150"), "{refusal:?}");
            assert_eq!(
                refusal.message,
                "`rust::incan_stdlib::testing` has been removed; import from `rust::incan_std_testing` instead"
            );
            assert_eq!(
                refusal.hints(),
                ["Replace `rust::incan_stdlib::testing` with `rust::incan_std_testing` in this import"]
            );
        }
    }
    Ok(())
}

#[test]
fn another_path_of_the_earlier_crate_keeps_the_ordinary_refusal() -> Result<(), Box<dyn std::error::Error>> {
    let errors = checked_errors("from rust::incan_stdlib::other import Value\n", Some(&[]))?;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].message,
        "Rust crate `incan_stdlib` is not declared by this project"
    );
    Ok(())
}

#[test]
fn the_current_testing_path_is_not_refused_as_removed() -> Result<(), Box<dyn std::error::Error>> {
    let errors = checked_errors("from rust::incan_std_testing import TestEnv\n", Some(&[]))?;
    assert!(
        errors.iter().all(|error| error.stable_code() != Some("INCAN-T0150")),
        "{errors:?}"
    );
    Ok(())
}
