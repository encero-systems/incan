//! Preparation and execution use the same checked owner, with one active executable lease.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use incan_semantics_core::body_ir::{
    Block, Body, BodyIrModule, CallableParam, CallableParamDefault, Constant, DefaultComputation, LocalId, Operand,
    OwnershipFact, Place, Rvalue, Statement, StatementKind,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType,
    IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use super::bodies::empty_body;
use crate::body_index::body_index;
use crate::decorator_caches::DecoratorFrame;
use crate::function_frames::FrameSelection;
use crate::program_context::synthetic_program_context;
use crate::{
    AuthoredModule, BodyCustody, BodyReaders, NamespaceBodyDemand, NamespaceExecutableSource, RecordedLayouts,
    ResidentExecutables, namespace_nominal_frames,
};

/// Observe the opened body's statements without retaining them.
type BlockWitness = Weak<Block>;

/// Record each demand and observe its restored storage without keeping the body alive.
#[derive(Debug)]
struct CheckedReader {
    checked: Arc<ResidentExecutables>,
    observed: Mutex<BTreeMap<CompilerNodeId, BlockWitness>>,
}

impl NamespaceExecutableSource for CheckedReader {
    /// Route through the source that supplies the test's checked reader.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        self.checked.includes(frame, role)
    }

    /// Count the readers where the unit does.
    fn count_readers(&self, frame: &Body, role: CheckedBodyRole, readers: BodyReaders) -> Result<(), String> {
        self.checked.count_readers(frame, role, readers)
    }

    /// Open the requested declaration's body and reject a second demand for it.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let executable = self.checked.demand(frame, demand)?;
        let mut reads = self.observed.lock().map_err(|error| error.to_string())?;
        if reads
            .insert(frame.direct_call_id.clone(), Arc::downgrade(&executable.block))
            .is_some()
        {
            return Err("the checked test frame was opened twice".into());
        }
        Ok(executable)
    }

    /// Neither checked frame needs an omitted parameter computation.
    fn source_default<'a>(&'a self, _frame: &'a Body, _slot: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        Err("the checked test frame has no source default".into())
    }
}

/// A default that returns the local its one statement fills, as `= []` and `= build()` do.
fn computed_default() -> CallableParam {
    let result = LocalId(1);
    CallableParam {
        local: LocalId(0),
        name: "extra".into(),
        ty: IncanType::Primitive(IncanPrimitiveType::Int),
        kind: IncanCallableParamKind::Normal,
        span: HirSourceSpan::new(1, 2),
        default: CallableParamDefault::Source(Box::new(DefaultComputation {
            span: HirSourceSpan::new(1, 2),
            stmts: vec![Statement {
                kind: StatementKind::Assign {
                    place: Place::from_local(result),
                    rvalue: Rvalue::Use(Operand::Constant(Constant::Int(3))),
                },
                span: HirSourceSpan::new(1, 2),
            }],
            result: Operand::place(Place::from_local(result), OwnershipFact::Copy, true),
        })),
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    }
}

/// Set distinct direct-call and canonical addresses for a declaration of the same selected module.
fn declaration(name: &str, start: usize, result: i64) -> Body {
    let mut body = empty_body(name);
    let end = start + 10;
    body.direct_call_id = CompilerNodeId::declaration_span("app", start, end);
    body.span = HirSourceSpan::new(start, end);
    body.canonical = Some(CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Module(vec!["app".into()]),
        declaration_name: name.into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: body.span.clone(),
    });
    body.return_type = IncanType::Primitive(IncanPrimitiveType::Int);
    std::sync::Arc::make_mut(&mut body.block).stmts.push(Statement {
        kind: StatementKind::Return {
            value: Some(Operand::Constant(Constant::Int(result))),
        },
        span: body.span,
    });
    body
}

/// Admit one module's bodies as a unit does.
fn admit(
    recorded: &mut RecordedLayouts,
    module: &mut BodyIrModule,
    custody: BodyCustody,
) -> Result<Option<Arc<ResidentExecutables>>, String> {
    let authored = AuthoredModule {
        module,
        source: "",
        keep_resident: false,
        retained_meanings: None,
    };
    recorded.admit_authored_modules([authored], custody)
}

/// Count one reader for each body, as a unit without inheritance or instances does.
fn count_frames(recorded: &RecordedLayouts, module: &BodyIrModule) -> Result<(), String> {
    recorded.count_readers(module, &body_index(module), module.executable_roles())
}

/// Close prepared frames in reverse order and observe each executable only during its own lowering.
#[test]
fn prepared_frames_open_and_release_only_the_demanded_body() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies = vec![declaration("first", 0, 7), declaration("second", 11, 12)];
    let mut recorded = RecordedLayouts::default();
    recorded.record_plan_frames("app", Vec::new(), namespace_nominal_frames(&module), "test".into())?;
    let mut settled = recorded.clone();
    let source = admit(&mut settled, &mut module, BodyCustody::Lowering)?.ok_or("the unit had no bodies to admit")?;
    assert!(module.bodies.iter().all(|body| body.block.stmts.is_empty()));
    assert!(admit(&mut settled, &mut module, BodyCustody::Lowering)?.is_none());
    let reader = Arc::new(CheckedReader {
        checked: source,
        observed: Mutex::default(),
    });
    recorded.select_executable("app".into(), reader.clone())?;
    count_frames(&recorded, &module)?;
    let mut program = synthetic_program_context(&module, Arc::default());
    program.recorded = Arc::new(recorded);
    let select = |body| FrameSelection {
        module: &module,
        program: &program,
        body,
        unions: &[],
        file: "app.incn",
        type_arguments: &[],
        role: DecoratorFrame::Normal,
    };
    let source = "def first(): pass\ndef second(): pass\n";
    let first = select(&module.bodies[0]).prepare(source, &[]);
    let second = select(&module.bodies[1]).prepare(source, &[]);
    assert!(reader.observed.lock().map_err(|error| error.to_string())?.is_empty());

    for (prepared, expected, length, result) in [(second, &module.bodies[1], 1, 12), (first, &module.bodies[0], 2, 7)] {
        let opened = prepared.open(NamespaceBodyDemand::OrdinaryFrame { page_miss: "test" })?;
        let witness = {
            let reads = reader.observed.lock().map_err(|error| error.to_string())?;
            assert_eq!(reads.len(), length);
            reads
                .get(&expected.direct_call_id)
                .ok_or("the selected owner did not open its body")?
                .clone()
        };
        assert!(witness.upgrade().is_some(), "open frame lost its checked storage");
        let (function, ..) = opened.lower(&mut Vec::new()).map_err(String::from)?;
        assert_eq!(function.name, expected.name);
        assert!(
            function
                .blocks
                .iter()
                .flat_map(|block| &block.statements)
                .any(|statement| matches!(
                    &statement.kind,
                    incan_mir_plan_native::StatementKind::Assign(_, value) if matches!(
                        &value.kind,
                        incan_mir_plan_native::RvalueKind::Use(operand) if matches!(
                            operand.kind,
                            incan_mir_plan_native::OperandKind::Literal(incan_mir_plan_native::Constant::Int(observed))
                                if observed == result
                        )
                    )
                ))
        );
        assert!(witness.upgrade().is_none(), "lowering retained its checked input");
    }
    Ok(())
}

/// One namespace retains its published address and issues only the missing authored executable.
#[test]
fn selected_body_roles_share_a_roster_without_sharing_authority() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies = vec![declaration("first", 0, 7), declaration("second", 11, 12)];
    let checked = module.clone();
    let [first, second] = checked.bodies.as_slice() else {
        return Err("test requires two checked frames".into());
    };
    let mut recorded = RecordedLayouts::default();
    recorded.admit_authored_frames(&module);
    recorded.record_plan_frames("app", Vec::new(), namespace_nominal_frames(&module), "test".into())?;
    let duplicate = recorded.record_plan_frames("app", Vec::new(), Vec::new(), "other".into());
    assert!(matches!(duplicate, Err(reason) if reason.contains("multiple namespace Plan witness rosters")));
    assert_eq!(
        recorded.positioned_revision("app").map(|(revision, _)| revision),
        Some("test")
    );

    let implementation = &mut [first.clone()];
    let published = Arc::new(ResidentExecutables::detach(
        implementation
            .iter_mut()
            .map(|frame| (frame, CheckedBodyRole::Callable)),
        BodyCustody::Lowering,
    )?);
    let mut conflicting = recorded.clone();
    admit(&mut conflicting, &mut module.clone(), BodyCustody::Lowering)?.ok_or("both frames need a body")?;
    conflicting.select_executable("app".into(), published.clone())?;
    recorded.select_executable("app".into(), published.clone())?;
    assert!(recorded.is_deferred(first)?);
    assert!(!recorded.is_deferred(second)?);

    let demand = NamespaceBodyDemand::OrdinaryFrame { page_miss: "test" };
    assert!(
        conflicting
            .executable(first, demand)
            .is_err_and(|error| error.contains("multiple checked executable authorities"))
    );

    let authored =
        admit(&mut recorded, &mut module, BodyCustody::Lowering)?.ok_or("the unpublished frame has a body")?;
    assert!(!authored.includes(first, CheckedBodyRole::Callable)?);
    assert!(!published.includes(second, CheckedBodyRole::Callable)?);
    for selected in [second, first] {
        let frame = selected.declaration_view();
        let body = recorded.executable(&frame, demand)?;
        assert!(matches!(body, Cow::Owned(_)));
        assert_eq!(body.direct_call_id, selected.direct_call_id);
        assert_eq!(body.block.stmts.len(), selected.block.stmts.len());
    }
    assert!(admit(&mut recorded, &mut module, BodyCustody::Lowering)?.is_none());
    Ok(())
}

/// A visible callable, its original and its initializers have independent bodies under one owner, and only that owner
/// may read them.
#[test]
fn resident_bodies_separate_the_roles_of_one_owner() -> Result<(), String> {
    let mut checked = [7, 8, 9].map(|result| declaration("wrapped", 0, result));
    let expected = checked.clone();
    let roles = [
        CheckedBodyRole::Callable,
        CheckedBodyRole::OriginalCallable,
        CheckedBodyRole::StaticInitializer,
    ];
    let resident = ResidentExecutables::detach(checked.iter_mut().zip(roles), BodyCustody::Lowering)?;
    let demands = [
        NamespaceBodyDemand::OrdinaryFrame { page_miss: "test" },
        NamespaceBodyDemand::DecoratorOriginal,
        NamespaceBodyDemand::StaticInitializer,
    ];
    let declared = &checked[0];
    assert!(!resident.includes(declared, CheckedBodyRole::DecoratorInitializer)?);
    assert!(
        resident
            .demand(declared, NamespaceBodyDemand::DecoratorInitializer)
            .is_err()
    );
    for role in roles {
        let readers = BodyReaders {
            frames: 1,
            instances: false,
        };
        resident.count_readers(declared, role, readers)?;
    }
    for (body, demand) in expected.iter().zip(demands).rev() {
        assert_eq!(&resident.demand(declared, demand)?, body);
        let again = resident.demand(declared, demand);
        assert!(again.is_err_and(|error| error.contains("was already taken")));
    }
    let mut stranger = declared.clone();
    stranger.direct_call_id = declaration("other", 11, 0).direct_call_id;
    assert!(resident.includes(&stranger, CheckedBodyRole::Callable).is_err());

    let mut twice = [declaration("wrapped", 0, 7), declaration("wrapped", 0, 8)];
    let claims = twice.iter_mut().map(|body| (body, CheckedBodyRole::Callable));
    let refused = ResidentExecutables::detach(claims, BodyCustody::Lowering);
    assert!(refused.is_err_and(|error| error.contains("two checked bodies claim")));
    Ok(())
}

/// A library with a generic template and an ordinary callee that reads the library's static storage.
fn publication_fixture() -> BodyIrModule {
    use incan_semantics_core::body_ir::{GlobalPlace, GlobalWritePolicy, StaticDeclaration, StaticInitializer};
    let mut template = declaration("template", 0, 7);
    template.type_parameters = vec!["T".into()];
    let mut callee = declaration("ordinary", 11, 12);
    let identity = CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Module(vec!["app".into()]),
        declaration_name: "VALUE".into(),
        kind: SemanticSourceTargetKind::Static,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(40, 50),
    };
    let storage = StaticDeclaration {
        canonical: identity.clone(),
        ty: callee.return_type.clone(),
        initial: StaticInitializer::Literal(Constant::Int(12)),
    };
    Arc::make_mut(&mut callee.block).stmts[0].kind = StatementKind::Return {
        value: Some(Operand::place(
            Place::from_global(GlobalPlace {
                identity,
                ty: storage.ty.clone(),
                write_policy: GlobalWritePolicy::ProjectionOnly,
            }),
            OwnershipFact::Copy,
            false,
        )),
    };
    let mut checked = BodyIrModule::declarations_only("app".into());
    checked.bodies = vec![template, callee];
    checked.static_declarations.push(storage);
    checked
}

/// A library publishes a default with the statements that compute it, or not at all: a caller that omits the argument
/// would read a value nothing computed.
#[test]
fn a_library_refuses_a_default_without_its_statements() -> Result<(), String> {
    let mut module = publication_fixture();
    module.bodies[1].params.push(computed_default());
    let publish =
        |module: &mut BodyIrModule| RecordedLayouts::default().prepare_publication_bodies(std::slice::from_mut(module));
    publish(&mut module)?;

    let CallableParamDefault::Source(computation) = &mut module.bodies[1].params[0].default else {
        return Err("the fixture's default is not a computation".into());
    };
    computation.stmts.clear();
    let refusal = publish(&mut module)
        .err()
        .ok_or("an incomplete default was published")?;
    assert!(
        refusal.contains("INCAN-I0105") && refusal.contains("default of `extra` in `ordinary`"),
        "{refusal}"
    );

    // A literal default has no statements to lose.
    module.bodies[1].params[0].default = CallableParamDefault::Source(Box::new(DefaultComputation {
        span: HirSourceSpan::new(1, 2),
        stmts: Vec::new(),
        result: Operand::Constant(Constant::Int(3)),
    }));
    publish(&mut module)
}

/// A body goes to the frame that lowers it, and a library gets every body back for its archive.
#[test]
fn a_library_keeps_the_bodies_that_a_program_gives_away() -> Result<(), String> {
    let checked = publication_fixture();
    let readers = [
        NamespaceBodyDemand::GenericInstance,
        NamespaceBodyDemand::OrdinaryFrame { page_miss: "test" },
    ];

    for custody in [BodyCustody::Lowering, BodyCustody::Publication] {
        let mut module = checked.clone();
        let mut recorded = RecordedLayouts::default();
        let resident = admit(&mut recorded, &mut module, custody)?.ok_or("the unit had no bodies to admit")?;
        for ((declared, body), demand) in module.bodies.iter().zip(&checked.bodies).zip(readers) {
            assert_eq!(&*recorded.executable(declared, demand)?, body);
        }
        let shared = [0, 1].map(|_| recorded.executable(&module.bodies[0], NamespaceBodyDemand::GenericInstance));
        let [first, second] = shared;
        assert!(
            Arc::ptr_eq(&first?.block, &second?.block),
            "instances share the template's statements"
        );
        recorded.release_templates()?;

        let restored = resident.restore(module.executable_roles_mut());
        match custody {
            BodyCustody::Lowering => {
                assert!(restored.is_err_and(|error| error.contains("was already taken")));
                assert!(
                    recorded
                        .executable(&module.bodies[0], NamespaceBodyDemand::GenericInstance)
                        .is_err()
                );
            }
            BodyCustody::Publication => {
                restored?;
                assert_eq!(module.bodies, checked.bodies);
            }
        }
    }

    // An edited library receives declarations whose executable roles belong to the selected namespace source.
    let mut stored = checked.clone();
    stored.bodies.push(declaration("unselected", 22, 19));
    let reader = Arc::new(CheckedReader {
        checked: Arc::new(ResidentExecutables::detach(
            stored.executable_roles_mut(),
            BodyCustody::Publication,
        )?),
        observed: Mutex::default(),
    });
    let mut restored = stored;
    restored.bodies.pop();
    let mut recorded = RecordedLayouts::default();
    recorded.admit_authored_frames(&checked);
    recorded.record_plan_frames("app", Vec::new(), namespace_nominal_frames(&checked), "test".into())?;
    recorded.select_executable("app".into(), reader.clone())?;
    assert!(restored.bodies.iter().all(|body| body.block.stmts.is_empty()));
    recorded.prepare_publication_bodies(std::slice::from_mut(&mut restored))?;
    assert_eq!(
        restored.bodies, checked.bodies,
        "publication projects complete generic bodies"
    );
    assert_eq!(reader.observed.lock().map_err(|why| why.to_string())?.len(), 2);
    let publication = recorded.detach_publication_bodies(std::slice::from_mut(&mut restored))?;
    assert!(admit(&mut recorded, &mut restored, BodyCustody::Publication)?.is_none());
    let mut cold = checked.clone();
    admit(&mut RecordedLayouts::default(), &mut cold, BodyCustody::Publication)?;
    assert_eq!(
        restored.bodies, cold.bodies,
        "cold and edited lowering see identical declarations"
    );
    let (cold_context, _) = crate::project::project_context(&[cold], 0)?;
    let (edited_context, _) = crate::project::project_context(std::slice::from_ref(&restored), 0)?;
    assert_eq!(
        cold_context.bodies, edited_context.bodies,
        "joined lowering input agrees across cold and edited libraries"
    );
    assert!(
        edited_context
            .bodies
            .iter()
            .all(|body| crate::namespace_executable::held_statements(body).is_none())
    );
    publication.restore(restored.executable_roles_mut())?;
    assert_eq!(
        restored.bodies, checked.bodies,
        "the private publication holder restores complete bodies"
    );

    let mut incomplete = checked.clone();
    let _ = incomplete.bodies[0].take_statement_block();
    let refusal = RecordedLayouts::default().prepare_publication_bodies(std::slice::from_mut(&mut incomplete));
    assert!(refusal.is_err_and(|why| why.contains("INCAN-I0105") && why.contains("template")));
    incomplete.bodies[0].return_type = IncanType::Primitive(IncanPrimitiveType::Unit);
    RecordedLayouts::default().prepare_publication_bodies(std::slice::from_mut(&mut incomplete))?;

    let mut readers = BodyReaders {
        frames: 1,
        instances: false,
    };
    assert!(readers.read(NamespaceBodyDemand::Publication(CheckedBodyRole::Callable)));
    assert_eq!(readers.frames, 1, "publication cannot consume a native frame's read");
    Ok(())
}

/// The unit counts who reads a body before the first frame does. Every reader gets the body, whatever kind of frame
/// asks first, and only the last one takes it.
#[test]
fn every_counted_reader_gets_the_body() -> Result<(), String> {
    let ordinary = NamespaceBodyDemand::OrdinaryFrame { page_miss: "test" };
    let instance = NamespaceBodyDemand::GenericInstance;
    let mut checked = BodyIrModule::declarations_only("app".into());
    checked.bodies = vec![declaration("feed", 0, 7)];
    let admitted = |frames: usize, roster: &BodyIrModule| -> Result<_, String> {
        let (mut module, mut recorded) = (checked.clone(), RecordedLayouts::default());
        admit(&mut recorded, &mut module, BodyCustody::Lowering)?.ok_or("the unit had no body to admit")?;
        let planned = roster.executable_roles().take(frames);
        recorded.count_readers(roster, &body_index(roster), planned)?;
        Ok((module, recorded))
    };
    let taken = |refused: Result<_, String>| refused.is_err_and(|why: String| why.contains("was already taken"));

    // A base class's own frame, and the frames of two classes that inherit its method.
    let mut inherited = checked.clone();
    inherited.bodies = vec![checked.bodies[0].clone(); 3];
    let (module, recorded) = admitted(3, &inherited)?;
    for _ in 0..3 {
        let body = recorded.executable(&module.bodies[0], ordinary)?;
        assert_eq!(*body, checked.bodies[0]);
    }
    assert!(taken(recorded.executable(&module.bodies[0], ordinary).map(drop)));

    // Another declaration of the body is no frame of the unit, so an instance can ask for it after every frame did.
    let (module, recorded) = admitted(1, &inherited)?;
    for demand in [ordinary, instance, instance] {
        assert_eq!(*recorded.executable(&module.bodies[0], demand)?, checked.bodies[0]);
    }
    recorded.release_templates()?;
    assert!(taken(recorded.executable(&module.bodies[0], instance).map(drop)));

    // A frame that was declared from its stored header reads its body after the unit declared every instance.
    let (module, recorded) = admitted(1, &inherited)?;
    recorded.executable(&module.bodies[0], instance)?;
    recorded.release_templates()?;
    assert_eq!(*recorded.executable(&module.bodies[0], ordinary)?, checked.bodies[0]);
    assert!(taken(recorded.executable(&module.bodies[0], ordinary).map(drop)));
    Ok(())
}
