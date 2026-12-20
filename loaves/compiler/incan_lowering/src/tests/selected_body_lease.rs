//! Preparation and execution use the same checked owner, with one active executable lease.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex, Weak};

use incan_semantics_core::body_ir::{
    Body, BodyIrModule, Constant, DefaultComputation, IdentityScope, Operand, Statement, StatementKind,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    SymbolNamespace, SymbolOrigin,
};

use super::bodies::empty_body;
use crate::decorator_caches::DecoratorFrame;
use crate::function_frames::FrameSelection;
use crate::program_context::synthetic_program_context;
use crate::{
    NamespaceBodyDemand, NamespaceExecutableSource, RecordedLayouts, SpooledExecutables, namespace_nominal_frames,
};

/// Observe the allocation shared with the opened body without retaining it.
type ScopeWitness = Weak<IdentityScope>;

/// Record each demand and observe its restored storage without keeping the body alive.
#[derive(Debug)]
struct CheckedReader {
    checked: Arc<SpooledExecutables<Cursor<Vec<u8>>>>,
    observed: Mutex<BTreeMap<CompilerNodeId, ScopeWitness>>,
}

impl NamespaceExecutableSource for CheckedReader {
    /// Route through the authenticated archive that supplies the test's checked reader.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        self.checked.includes(frame, role)
    }

    /// Create a freshly restored allocation for the requested declaration and reject a second demand for it.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let executable = self.checked.demand(frame, demand)?;
        let mut reads = self.observed.lock().map_err(|error| error.to_string())?;
        if reads
            .insert(
                frame.direct_call_id.clone(),
                Arc::downgrade(&executable.named_type_identities),
            )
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

/// Close prepared frames in reverse order and observe each executable only during its own lowering.
#[test]
fn prepared_frames_open_and_release_only_the_demanded_body() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies = vec![declaration("first", 0, 7), declaration("second", 11, 12)];
    let mut recorded = RecordedLayouts::default();
    recorded.record_plan_frames(
        "app",
        Vec::new(),
        namespace_nominal_frames(&module, &module.loaf_callables),
        "test".into(),
    )?;
    let mut bytes = Vec::new();
    let lease = recorded
        .spool_selected_authored(&mut bytes, &module.bodies)?
        .ok_or("checked fixture had no frames to spool")?;
    let encoded = postcard::to_allocvec(&lease).map_err(|why| why.to_string())?;
    let reopened: crate::UnitBodySpool = postcard::from_bytes(&encoded).map_err(|why| why.to_string())?;
    let mut settled = recorded.clone();
    let source = reopened.install(&mut settled, Cursor::new(bytes))?;
    let mut duplicate = Vec::new();
    assert!(
        settled
            .spool_selected_authored(&mut duplicate, &module.bodies)?
            .is_none()
    );
    assert!(duplicate.is_empty());
    let reader = Arc::new(CheckedReader {
        checked: source,
        observed: Mutex::default(),
    });
    for body in &mut module.bodies {
        std::sync::Arc::make_mut(&mut body.block).stmts.clear();
    }
    recorded.select_executable("app".into(), reader.clone())?;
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
    let raw = select(&module.bodies[0]);
    let declaration = raw.declare(Arc::from([0]), &[])?;
    let unopened = raw
        .with_declaration(&[], Ok(declaration))
        .open(NamespaceBodyDemand::OrdinaryFrame { page_miss: "test" });
    assert!(matches!(unopened, Err(reason) if reason == "checked frame first has no native operation table"));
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
        let (function, ..) = opened.lower().map_err(String::from)?;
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
    let [first, second] = module.bodies.as_slice() else {
        return Err("test requires two checked frames".into());
    };
    let mut recorded = RecordedLayouts::default();
    recorded.record_plan_frames(
        "app",
        Vec::new(),
        namespace_nominal_frames(&module, &module.loaf_callables),
        "test".into(),
    )?;
    let duplicate = recorded.record_plan_frames("app", Vec::new(), Vec::new(), "other".into());
    assert!(matches!(duplicate, Err(reason) if reason.contains("multiple namespace Plan witness rosters")));
    assert_eq!(
        recorded.positioned_revision("app").map(|(revision, _)| revision),
        Some("test")
    );

    let mut published_bytes = Vec::new();
    let published_lease = recorded
        .spool_selected_authored(&mut published_bytes, [first])?
        .ok_or("test requires a prior published checked frame")?;
    let published = published_lease.install(&mut recorded.clone(), Cursor::new(published_bytes))?;
    let mut conflicting_bytes = Vec::new();
    let conflicting_lease = recorded
        .spool_selected_authored(&mut conflicting_bytes, [first, second])?
        .ok_or("test requires an overlapping checked lease")?;
    recorded.select_executable("app".into(), published.clone())?;
    assert!(recorded.is_deferred(first)?);
    assert!(!recorded.is_deferred(second)?);

    let mut authored_bytes = Vec::new();
    let authored_lease = recorded
        .spool_selected_authored(&mut authored_bytes, [first, second])?
        .ok_or("the unpublished frame requires a spool")?;
    let mut conflicting = recorded.clone();
    conflicting_lease.install(&mut conflicting, Cursor::new(conflicting_bytes))?;
    let demand = NamespaceBodyDemand::OrdinaryFrame { page_miss: "test" };
    assert!(
        conflicting
            .executable(first, demand)
            .is_err_and(|error| error.contains("multiple checked executable authorities"))
    );

    let authored = authored_lease.install(&mut recorded, Cursor::new(authored_bytes))?;
    assert!(!authored.includes(first, CheckedBodyRole::Callable)?);
    assert!(!published.includes(second, CheckedBodyRole::Callable)?);
    for selected in [second, first] {
        let frame = selected.declaration_view();
        let body = recorded.executable(&frame, demand)?;
        assert!(matches!(body, Cow::Owned(_)));
        assert_eq!(body.direct_call_id, selected.direct_call_id);
        assert_eq!(body.block.stmts.len(), selected.block.stmts.len());
    }

    let mut redundant = Vec::new();
    assert!(
        recorded
            .spool_selected_authored(&mut redundant, [first, second])?
            .is_none()
    );
    assert!(redundant.is_empty());
    Ok(())
}
