//! Consumer-code evidence covers every retained implementation and ignores diagnostic coordinates.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{declaration_digest, declaration_facts};
use crate::HirSourceSpan;
use crate::body_ir::{Constant, DecoratedBinding, DecoratedInitialization, Operand, Statement, StatementKind};
use crate::executable_representation::tests::{body, call, identity};
use crate::executable_representation::{AdmittedDeclaration, ExecutableDeclaration};

/// Generic wrappers, their original and initialization all contribute independently, while docstrings and spans do not.
#[test]
fn decorator_frames_and_source_only_edits_have_separate_identities() -> Result<(), Box<dyn std::error::Error>> {
    let mut declaration = ExecutableDeclaration::GenericDecoratedBody {
        body: Box::new(body("wrapper", 1)),
        binding: Box::new(DecoratedBinding {
            original_body: body("original", 2),
            initializer: Some(Box::new(body("initializer", 3))),
            initialization: DecoratedInitialization::PerInstantiation,
        }),
        callables: Vec::new(),
    };
    let before = declaration_digest(&mut declaration)?.ok_or("missing generic digest")?;
    let ExecutableDeclaration::GenericDecoratedBody {
        body: wrapper, binding, ..
    } = &mut declaration
    else {
        return Err("expected generic decorator".into());
    };
    wrapper.span = HirSourceSpan::new(400, 900);
    Arc::make_mut(&mut binding.original_body.block).stmts.push(Statement {
        span: wrapper.span,
        kind: StatementKind::Expr {
            value: Operand::Constant(Constant::Str("Longer documentation".into())),
        },
    });
    assert_eq!(
        before,
        declaration_digest(&mut declaration)?.ok_or("missing moved digest")?
    );
    let ExecutableDeclaration::GenericDecoratedBody { binding, .. } = &mut declaration else {
        return Err("expected generic decorator".into());
    };
    Arc::make_mut(&mut binding.original_body.block)
        .stmts
        .push(call(identity("called", 4)));
    let original_edited = declaration_digest(&mut declaration)?.ok_or("missing original digest")?;
    assert_ne!(before, original_edited);
    let ExecutableDeclaration::GenericDecoratedBody { binding, .. } = &mut declaration else {
        return Err("expected generic decorator".into());
    };
    let initializer = binding.initializer.as_mut().ok_or("missing initializer")?;
    Arc::make_mut(&mut initializer.block)
        .stmts
        .push(call(identity("initialized", 5)));
    assert_ne!(
        original_edited,
        declaration_digest(&mut declaration)?.ok_or("missing initializer digest")?
    );
    let mut target = body("native", 12);
    target.type_parameters.clear();
    let callable =
        crate::body_ir::LoafCallable::from_owned_frame(Box::new(target)).ok_or("missing native callable contract")?;
    let mut native = ExecutableDeclaration::NativeBody {
        body: Box::new(body("wrapper", 1)),
        callables: vec![callable],
    };
    let binding_before = declaration_digest(&mut native)?;
    let ExecutableDeclaration::NativeBody { callables, .. } = &mut native else {
        return Err("expected native binding".into());
    };
    callables[0].item.push_str("_changed");
    assert_ne!(binding_before, declaration_digest(&mut native)?);
    Ok(())
}

/// Receiver facts name each method independently, so changing one doesn't change another method's evidence.
#[test]
fn inherited_implementations_are_in_the_producer_facts() -> Result<(), Box<dyn std::error::Error>> {
    let owner = identity("Owner", 1);
    let read = identity("read", 4);
    let other = identity("other", 5);
    let mut ordinary = BTreeMap::from([(
        read.clone(),
        AdmittedDeclaration {
            declaration: ExecutableDeclaration::CompiledCallableFrame {
                frame: Box::new(body("read", 4)),
                callables: Vec::new(),
                native_symbol: None,
            },
            requirements: BTreeSet::new(),
        },
    )]);
    let fact = |value| crate::executable_representation::ExecutableDeclarationFacts {
        requirements: BTreeSet::new(),
        body_digest: Some([value; 32]),
    };
    let mut receivers = BTreeMap::from([(read.clone(), fact(1)), (other.clone(), fact(2))]);
    let before = declaration_facts(&mut ordinary, &receivers)?;
    assert!(!before.contains_key(&owner));
    receivers.insert(read.clone(), fact(3));
    let after = declaration_facts(&mut ordinary, &receivers)?;
    assert_ne!(before.get(&read), after.get(&read));
    assert_eq!(before.get(&other), after.get(&other));
    Ok(())
}
