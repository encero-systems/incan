//! Checked inheritance edges and their canonical layout in the native executable seed.

use std::collections::BTreeMap;

use super::checked_seed;
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, canonical_module_identity};

/// A checked trait re-adoption uses the inherited class body selected by the receiver edge.
#[test]
fn class_trait_readoption_retains_the_inherited_implementation() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
trait Score:
    def score(self) -> int

class Parent with Score:
    pub value: int

    def score(self) -> int:
        return self.value

class Child extends Parent with Score:
    pub tag: int
"#;
    let (_, _, module) = checked_seed(source)?;
    let child = module
        .nominal_declarations
        .iter()
        .find(|declaration| declaration.name == "Child")
        .ok_or("missing child")?;
    let edge = child
        .class_inheritance
        .as_ref()
        .ok_or("missing checked receiver edge")?;
    let inherited = edge.methods.first().ok_or("missing inherited member")?;
    let implementation = module
        .trait_implementations
        .iter()
        .find(|implementation| implementation.owner == child.canonical)
        .ok_or("missing checked child implementation")?;
    assert_eq!(implementation.implementation, inherited.implementation);
    assert_ne!(implementation.method, inherited.method);
    Ok(())
}

/// The forward parent's field retains its identity and getter slot; a borrowed getter and its caller retain admitted
/// profiles.
#[test]
fn forward_class_keeps_the_parent_field_and_getter() -> Result<(), Box<dyn std::error::Error>> {
    let source = crate::read_workspace_fixture(
        "workspaces/contracts/fixtures/behavior/regressions/class_inheritance_members.incn",
    )?;
    let (_, facts, module) = checked_seed(&source)?;
    let declaration = |name| {
        module
            .nominal_declarations
            .iter()
            .find(|declaration| declaration.name == name)
    };
    let child = declaration("Forward").ok_or("missing child")?;
    let parent = declaration("Later").ok_or("missing parent")?;
    let forward = facts
        .declarations
        .body_ir_class_inheritance
        .get("Forward")
        .ok_or("missing checked forward edge")?;
    assert_eq!(forward.inheritance.parent, parent.canonical);
    assert_eq!(child.fields, ["value", "tag"]);
    assert_eq!(child.field_identities.first(), parent.field_identities.first());

    let grandchild = declaration("Grandchild").ok_or("missing grandchild")?;
    let inheritance = grandchild.class_inheritance.as_ref().ok_or("missing grandchild edge")?;
    assert!(inheritance.methods.iter().any(|entry| {
        entry.method.kind == SemanticSourceTargetKind::Property && entry.method != entry.implementation
    }));
    assert!(
        inheritance
            .methods
            .iter()
            .all(|entry| entry.method.declaration_name != "increment")
    );
    assert!(facts.references.resolved_identities.iter().any(|(span, member)| {
        member.declaration_name == "readings"
            && facts
                .references
                .stable_declaration_contexts
                .get(span)
                .is_some_and(|context| context.owner.declaration_name == "Parent")
    }));

    let source = crate::read_workspace_fixture(
        "workspaces/contracts/fixtures/behavior/ownership_values_and_fields/property_result_borrows_its_field.incn",
    )?;
    let (_, _, module) = super::seed::checked_callable_seed(&source)?;
    let getter = module
        .bodies
        .iter()
        .find(|body| body.name == "nominals_view")
        .ok_or("missing borrowed getter")?;
    let caller = module
        .bodies
        .iter()
        .find(|body| body.name == "main")
        .ok_or("missing getter caller")?;
    assert!(getter.returned_view.is_some());
    assert_eq!(getter.first_representation_gap(), None);
    assert_eq!(caller.first_representation_gap(), None);
    assert_eq!(caller.input_call_profile_gap(getter), None);
    Ok(())
}

/// A class that extends an imported class answers for the ancestor which it cannot name: with its own override, with
/// the imported class's override, or with the ancestor's own member.
#[test]
fn a_class_answers_for_the_parent_of_its_imported_parent() -> Result<(), Box<dyn std::error::Error>> {
    let sources = [
        (
            "animals",
            r#"
pub class Animal:
    pub id: int

    pub def sound(self) -> int:
        return 1

    pub def feed(self) -> int:
        return 2

    pub def wash(self) -> int:
        return 3
"#,
        ),
        (
            "dogs",
            r#"
from animals import Animal

pub class Dog extends Animal:
    pub def sound(self) -> int:
        return 4

    pub def feed(self) -> int:
        return 5
"#,
        ),
        (
            "main",
            r#"
from dogs import Dog

class Puppy extends Dog:
    pub def sound(self) -> int:
        return 6
"#,
        ),
    ];
    let modules = checked_modules(&sources)?;
    let implementations = |class: &str| -> Result<BTreeMap<_, _>, String> {
        let edge = modules
            .iter()
            .flat_map(|module| &module.nominal_declarations)
            .find(|declaration| declaration.name == class)
            .and_then(|declaration| declaration.class_inheritance.as_ref())
            .ok_or_else(|| format!("missing receiver edge of {class}"))?;
        let named = |member: &CanonicalSymbolId| {
            let owner = canonical_module_identity(member).unwrap_or_default();
            format!("{owner}.{}", member.declaration_name)
        };
        Ok(edge
            .methods
            .iter()
            .map(|member| (named(&member.method), named(&member.implementation)))
            .collect())
    };
    let expected = |members: &[(&str, &str)]| -> BTreeMap<_, _> {
        members
            .iter()
            .map(|(method, implementation)| (method.to_string(), implementation.to_string()))
            .collect()
    };
    assert_eq!(
        implementations("Dog")?,
        expected(&[
            ("animals.feed", "dogs.feed"),
            ("animals.sound", "dogs.sound"),
            ("animals.wash", "animals.wash"),
        ])
    );
    assert_eq!(
        implementations("Puppy")?,
        expected(&[
            ("animals.feed", "dogs.feed"),
            ("animals.sound", "main.sound"),
            ("animals.wash", "animals.wash"),
            ("dogs.feed", "dogs.feed"),
            ("dogs.sound", "main.sound"),
        ])
    );
    Ok(())
}

/// Check each named module against the modules before it, and build its Body IR with theirs as its context.
fn checked_modules(sources: &[(&str, &str)]) -> Result<Vec<BodyIrModule>, Box<dyn std::error::Error>> {
    let mut programs = Vec::new();
    for (name, source) in sources {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        programs.push((*name, program));
    }
    let mut modules = Vec::new();
    for (index, (name, program)) in programs.iter().enumerate() {
        let dependencies: Vec<_> = programs[..index]
            .iter()
            .map(|(name, program)| (*name, program))
            .collect();
        let mut checker = crate::typechecker::TypeChecker::new();
        checker.set_current_module_path(Some(vec![name.to_string()]));
        checker
            .check_test_program_with_imports(program, &dependencies)
            .map_err(|errors| format!("{name}: {errors:?}"))?;
        let facts = checker.into_type_info();
        let providers = super::ProviderOperationCatalog::new();
        let context = super::BodyIrContext {
            modules: crate::body_ir::ContextModules::new(&modules, &[]),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
            stored_callable_contracts: None,
        };
        let module = super::build_body_ir_module(program, &[], &facts, &context);
        modules.push(module);
    }
    Ok(modules)
}

/// Editing a member changes its receiver section while its ordinary compiled declaration frame stays equal.
#[test]
fn class_receiver_publication_preserves_the_compiled_declaration() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::executable_representation::{ExecutableDeclaration, SurfaceReader, prepare_surface};
    use std::collections::BTreeSet;

    let source = crate::read_workspace_fixture(
        "workspaces/contracts/fixtures/library/cli_dependencies/inherited_class_receiver/deps/parents/src/lib.incn",
    )?
    .replace("add_offset(self.hook())", "add_offset(self.hook() + 0)");
    let publish = |source| -> Result<_, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|error| format!("{error:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|error| format!("{error:?}"))?;
        let mut checker = crate::typechecker::TypeChecker::new();
        checker.set_current_package_identity(Some("parents".into()));
        checker
            .check_test_program(&program)
            .map_err(|error| format!("{error:?}"))?;
        let facts = checker.into_type_info();
        let providers = super::ProviderOperationCatalog::new();
        let context = super::BodyIrContext {
            modules: crate::body_ir::ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: Some("parents"),
            include_inline_tests: false,
            stored_callable_contracts: None,
        };
        let module = super::build_body_ir_module(&program, &[], &facts, &context);
        let owner = module
            .nominal_declarations
            .first()
            .ok_or("missing class")?
            .canonical
            .clone();
        let read = module
            .bodies
            .iter()
            .find(|body| body.name == "read")
            .and_then(|body| body.canonical.clone())
            .ok_or("missing public read method")?;
        let public = BTreeSet::from([owner.clone(), read.clone()]);
        let prepared = prepare_surface(&[module], "parents", "0.1.0", &public, &BTreeSet::new(), true, None)?;
        Ok((owner, read, prepared))
    };
    let changed = source.replace("self.hook() + 0", "self.hook() + 1");
    let (parent, read, initial) = publish(&source)?;
    let (_, _, edited) = publish(&changed)?;
    let visible = SurfaceReader::open(&initial.bytes)?;
    assert!(matches!(
        visible.fragment(&read)?,
        ExecutableDeclaration::CompiledCallableFrame { .. }
    ));
    assert_eq!(initial.bytes, edited.bytes);
    assert_ne!(initial.checked_bodies, edited.checked_bodies);
    let receivers = SurfaceReader::open(&initial.receiver_bytes)?;
    let ExecutableDeclaration::ClassReceiverMembers(bundle) = receivers.fragment(&parent)? else {
        return Err("missing governed receiver section".into());
    };
    let (member, range) = bundle
        .members
        .iter()
        .find(|(member, _)| member.declaration_name == "adjusted")
        .ok_or("missing private receiver body")?;
    let start = usize::try_from(range.offset)?;
    let end = start + usize::try_from(range.length)?;
    let bytes = initial
        .checked_bodies
        .get(start..end)
        .ok_or("receiver range outside the artifact")?;
    let ExecutableDeclaration::Body(body) = range.decode(member, bytes)?.declaration else {
        return Err("wrong receiver body kind".into());
    };
    assert!(bundle.admits(&body));
    assert!(
        receivers
            .index()
            .implementation
            .keys()
            .any(|identity| identity.declaration_name == "add_offset")
    );
    assert!(
        visible
            .index()
            .implementation
            .keys()
            .all(|identity| identity.declaration_name != "add_offset")
    );
    Ok(())
}

/// A package publishes the receiver members of its own classes. Those of a parent that another package declares are in
/// that package's section, and a second copy here would name a declaration that this package does not own.
#[test]
fn a_parent_of_another_package_keeps_its_own_receiver_section() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::SymbolOrigin;
    use incan_semantics_core::executable_representation::{SurfaceReader, prepare_surface};
    use std::collections::BTreeSet;

    let source = r#"
class Animal:
    pub id: int

    pub def sound(self) -> int:
        return self.id

class Dog extends Animal:
    pub age: int

    def bark(self) -> int:
        return self.age + self.sound()
"#;
    let (_, _, mut dogs) = checked_seed(source)?;
    let moved = |identity: &CanonicalSymbolId, library: &str| CanonicalSymbolId {
        origin: SymbolOrigin::Package {
            library: library.into(),
            module_path: vec!["kinds".into()],
        },
        ..identity.clone()
    };
    let mut animals = BodyIrModule::declarations_only("kinds".into());
    let mut classes = std::mem::take(&mut dogs.nominal_declarations);
    for class in &mut classes {
        let library = if class.name == "Animal" { "animals" } else { "dogs" };
        class.canonical = moved(&class.canonical, library);
        if let Some(edge) = &mut class.class_inheritance {
            edge.parent = moved(&edge.parent, "animals");
        }
    }
    for body in &mut dogs.bodies {
        let library = if body.name == "sound" { "animals" } else { "dogs" };
        body.canonical = body.canonical.as_ref().map(|identity| moved(identity, library));
    }
    (animals.nominal_declarations, dogs.nominal_declarations) =
        classes.into_iter().partition(|class| class.name == "Animal");
    let dog = dogs
        .nominal_declarations
        .first()
        .ok_or("missing class")?
        .canonical
        .clone();
    let public = BTreeSet::from([dog.clone()]);
    let prepared = prepare_surface(&[animals, dogs], "dogs", "0.1.0", &public, &BTreeSet::new(), true, None)?;
    let receivers = SurfaceReader::open(&prepared.receiver_bytes)?;
    assert!(receivers.index().declarations.contains_key(&dog));
    Ok(())
}
