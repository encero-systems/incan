//! Checked inheritance edges and their canonical layout in the native executable seed.

use super::checked_seed;
use incan_semantics_core::SemanticSourceTargetKind;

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

/// The forward parent's field retains its original identity and its getter occupies a dispatch slot.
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
    Ok(())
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
