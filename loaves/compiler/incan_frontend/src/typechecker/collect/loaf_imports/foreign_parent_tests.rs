//! A class whose parent, or whose parent's parent, comes from another package keeps the members it inherits.

use std::path::Path;
use std::sync::Arc;

use super::canonical_remapping_tests::parse;
use super::rust_reexport_chain_tests::{TestResult, installed, published_root};
use crate::loaf_index::LoafIndex;
use crate::typechecker::TypeChecker;

/// A class that adopts a trait.
const ANIMALS: &str = r#"
pub trait Loud:
    def volume(self) -> int


pub class Animal with Loud:
    pub id: int

    def volume(self) -> int:
        return self.id + 10

    pub def speak(self) -> str:
        return f"{self.id} speaks"
"#;

const DOGS: &str = r#"
from pub::animals import Animal


pub class Dog extends Animal:
    pub name: str
"#;

const PUPS: &str = r#"
from pub::dogs import Dog


pub class Puppy extends Dog:
    pub age: int
"#;

/// Bind the three packages, the first of them under `key`.
fn packages(root: &Path, key: &str) -> TestResult<LoafIndex> {
    let bound = |name: &str| LoafIndex::dependency(name, name, &root.join(name));
    Ok(LoafIndex::new([
        LoafIndex::dependency(key, "animals", &root.join("animals"))?,
        bound("dogs")?,
        bound("pups")?,
    ])?)
}

/// A published class names the package that declares its parent, so a consumer that binds this package under its own
/// key reaches the ancestor's methods, each with the class that declares it.
#[test]
fn a_parent_of_another_package_keeps_its_members() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let animals = installed(root, &published_root("animals", ANIMALS, LoafIndex::default())?)?;
    let dogs = published_root("dogs", DOGS, LoafIndex::new([animals])?)?;
    let parents = |manifest: &crate::library_manifest::LibraryManifest| {
        let classes = manifest.exports.classes.iter();
        classes.map(|class| class.extends.clone()).collect::<Vec<_>>()
    };
    assert_eq!(parents(&dogs), [Some("pub::animals::Animal".to_owned())]);
    let dogs = installed(root, &dogs)?;
    let animals = LoafIndex::dependency("animals", "animals", &root.join("animals"))?;
    installed(root, &published_root("pups", PUPS, LoafIndex::new([animals, dogs])?)?)?;

    for key in ["animals", "zoo"] {
        let program = parse(
            "from pub::dogs import Dog\nfrom pub::pups import Puppy\n\n\
             def heard(dog: Dog, puppy: Puppy) -> int:\n    \
             return dog.volume() + len(dog.speak()) + len(puppy.speak())\n",
        )?;
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(packages(root, key)?));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{key}: {errors:?}"))?;
        let owners = checker
            .type_info
            .references
            .stable_declaration_contexts
            .values()
            .map(|context| context.owner.declaration_name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(owners, ["Animal"; 3], "{key}");
    }
    Ok(())
}
