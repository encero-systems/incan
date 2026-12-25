//! A trait method is found on a type that adopts the trait in the module being checked, wherever that module is
//! placed: a module with no path, a module path, a module of a package, a nested module of a package, a workspace
//! member's module, and a trait imported under an alias from another module of the same package.
//!
//! An adoption records the adopted trait's module as the checked identity of the trait names it; the name read in
//! the adopting module must give the same module, or the adopted trait reads as another declaration of that name.

use crate::ast::Program;
use crate::typechecker::TypeChecker;

/// The trait shapes a same-module adoption reaches a default method through: directly, through a generic trait,
/// through a supertrait, and through a trait that has a derived trait as its supertrait.
const SHAPES: [(&str, &str); 4] = [
    (
        "plain",
        "pub trait Copying:\n    def copied(self) -> Self:\n        return self\n\n\
         pub model Relayed with Copying:\n    pub age: int\n\n\
         pub def relay(value: Relayed) -> Relayed:\n    return value.copied()\n",
    ),
    (
        "generic",
        "pub trait Holding[T]:\n    def held(self, value: T) -> T:\n        return value\n\n\
         pub model Relayed with Holding[int]:\n    pub age: int\n\n\
         pub def relay(value: Relayed) -> int:\n    return value.held(3)\n",
    ),
    (
        "supertrait",
        "pub trait Copying:\n    def copied(self) -> Self:\n        return self\n\n\
         pub trait Relaying with Copying:\n    def relayed(self) -> int:\n        return 1\n\n\
         pub model Relayed with Relaying:\n    pub age: int\n\n\
         pub def relay(value: Relayed) -> Relayed:\n    return value.copied()\n",
    ),
    (
        "derived",
        "pub trait Copying with Clone:\n    def copied(self) -> Self:\n        return self\n\n\
         @derive(Clone)\npub model Relayed with Copying:\n    pub age: int\n\n\
         pub def relay(value: Relayed) -> Relayed:\n    return value.copied()\n",
    ),
];

/// A trait of the sibling module `shapes`, and a module that adopts it under an alias and calls its default method.
const ALIASED: (&str, &str) = (
    "pub trait Copying:\n    def copied(self) -> Self:\n        return self\n",
    "from shapes import Copying as Copy\n\n\
     pub model Relayed with Copy:\n    pub age: int\n\n\
     pub def relay(value: Relayed) -> Relayed:\n    return value.copied()\n",
);

/// Where a module is checked: its module path, its package, and the project library it is a unit of.
struct Placement {
    name: &'static str,
    module: Option<&'static [&'static str]>,
    package: Option<&'static str>,
    project_library: Option<&'static str>,
}

const PLACEMENTS: [Placement; 5] = [
    Placement {
        name: "no module",
        module: None,
        package: None,
        project_library: None,
    },
    Placement {
        name: "module",
        module: Some(&["lease"]),
        package: None,
        project_library: None,
    },
    Placement {
        name: "package module",
        module: Some(&["lease"]),
        package: Some("proof"),
        project_library: None,
    },
    Placement {
        name: "nested package module",
        module: Some(&["relays", "lease"]),
        package: Some("proof"),
        project_library: None,
    },
    Placement {
        name: "workspace member",
        module: Some(&["lease"]),
        package: Some("member"),
        project_library: Some("member"),
    },
];

/// Parse one source module.
fn program(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?)
}

/// Check `source` at `placement` against the sibling modules `dependencies`; the refusal messages, if any.
fn refusals(placement: &Placement, source: &Program, dependencies: &[(&str, &Program)]) -> Option<Vec<String>> {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(
        placement
            .module
            .map(|path| path.iter().map(|&part| part.to_owned()).collect()),
    );
    checker.set_current_package_identity(placement.package.map(str::to_owned));
    checker.set_project_library(placement.project_library.map(str::to_owned));
    let checked = if dependencies.is_empty() {
        checker.check_test_program(source)
    } else {
        checker.check_test_program_with_imports(source, dependencies)
    };
    checked
        .err()
        .map(|errors| errors.into_iter().map(|error| error.message).collect())
}

/// Each shape is accepted at each placement.
#[test]
fn a_same_module_trait_default_is_found_on_its_adopter() -> Result<(), Box<dyn std::error::Error>> {
    let mut refused = Vec::new();
    for (shape, source) in SHAPES {
        let source = program(source)?;
        for placement in &PLACEMENTS {
            if let Some(messages) = refusals(placement, &source, &[]) {
                refused.push(format!("{shape} ({}): {messages:?}", placement.name));
            }
        }
    }
    assert!(refused.is_empty(), "refused:\n{}", refused.join("\n"));
    Ok(())
}

/// A trait imported under an alias from a sibling module is found on a type that adopts it by the alias.
#[test]
fn an_aliased_sibling_trait_default_is_found_on_its_adopter() -> Result<(), Box<dyn std::error::Error>> {
    let (shapes, source) = ALIASED;
    let shapes = program(shapes)?;
    let source = program(source)?;
    let mut refused = Vec::new();
    for placement in &PLACEMENTS {
        if let Some(messages) = refusals(placement, &source, &[("shapes", &shapes)]) {
            refused.push(format!("{}: {messages:?}", placement.name));
        }
    }
    assert!(refused.is_empty(), "refused:\n{}", refused.join("\n"));
    Ok(())
}
