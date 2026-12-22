//! Body positions visit child statement spans before their owners and place each by UTF-8 line and column.

use incan_mir_plan_native::source_span;
use incan_semantics_core::body_ir::{Block, ScopeId, Statement, StatementKind};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};
use internal_models_native::namespace_layout_records::PlanFrameWitness;
use internal_models_native::namespace_nominal_records::NominalFrameFacts;
use std::sync::{Arc, Mutex};

use super::bodies::empty_body;
use crate::body_positions::body_position_map;
use crate::plan_product_inputs::{namespace_plan_frames, ordinary_product_inputs};
use crate::{PlanFrameSource, RecordedLayouts};

/// One selected namespace companion that can be read only once.
#[derive(Debug)]
struct SingleRead(Mutex<Option<Vec<PlanFrameWitness>>>);

impl PlanFrameSource for SingleRead {
    /// Move the fixture's rows into the request, refusing a second attempted read.
    fn read_plan_frames(&self) -> Result<Arc<[PlanFrameWitness]>, String> {
        self.0
            .lock()
            .map_err(|_| "test reader lock poisoned")?
            .take()
            .map(Arc::from)
            .ok_or_else(|| "namespace companion was read twice".to_owned())
    }

    /// This fixture exercises frame keys without any separately admitted layout facts.
    fn read_nominal_frames(&self) -> Result<Arc<[NominalFrameFacts]>, String> {
        Ok(Arc::default())
    }
}

/// Child statement spans precede their owners; identity metadata contributes no positional nodes.
#[test]
fn native_body_positions_keep_nested_order_and_utf8_offsets() -> Result<(), String> {
    let mut body = empty_body("walk");
    let child = Statement {
        kind: StatementKind::Continue,
        span: HirSourceSpan::new(7, 8),
    };
    let block = Block {
        scope: ScopeId(0),
        stmts: vec![child],
    };
    Arc::make_mut(&mut body.block).stmts = vec![Statement {
        kind: StatementKind::Loop { body: block },
        span: HirSourceSpan::new(3, 9),
    }];
    let owner = source_span("src/main.incn", 1, 1);
    let text = "é\nabcdx\n";
    let positions = body_position_map(&body, text, "src/main.incn", &owner);
    assert_eq!(positions, vec![(1, 5), (1, 1), (0, 1)]);
    body.canonical = Some(CanonicalSymbolId::module_declaration(
        vec!["main".into()],
        "walk",
        SemanticSourceTargetKind::Function,
        body.span,
    ));
    let module = incan_semantics_core::body_ir::BodyIrModule::declarations_only("main".into());
    let admitted = [(body.direct_call_id.clone(), "checked-witness".to_owned())].into();
    let mut recorded = RecordedLayouts::default();
    let mut producer = module.clone();
    producer.bodies.push(body.clone());
    recorded.select_plan_frames(
        &crate::classes::body_module_identity(&body)?,
        Arc::new(SingleRead(Mutex::new(Some(namespace_plan_frames(
            &producer,
            text,
            &[&body.direct_call_id].into(),
        ))))),
        Default::default(),
    )?;
    let required = |frame, records, positioned| {
        ordinary_product_inputs(
            &module,
            frame,
            text,
            "src/main.incn",
            false,
            Some("products"),
            &admitted,
            positioned,
            Some("profile"),
            None,
            records,
        )?
        .ok_or_else(|| "body has no keyed Plan input".to_owned())
    };
    let produced = RecordedLayouts::default();
    let direct = required(&body, &produced, true)?;
    let mut declaration = body.clone();
    Arc::make_mut(&mut declaration.block).stmts.clear();
    let restored = required(&declaration, &recorded, true)?;
    assert!(matches!(restored.positions, std::borrow::Cow::Borrowed(_)));
    assert_eq!(direct.key, restored.key);
    assert_eq!(direct.span, restored.span);
    assert_eq!(direct.positions, restored.positions);
    assert_eq!(required(&declaration, &recorded, true)?.key, restored.key);

    // A body that left its declaration keeps the key it had there.
    let direct = required(&body, &produced, true)?;
    let mut admitted = RecordedLayouts::default();
    let authored = crate::AuthoredModule {
        module: &mut producer,
        source: text,
        keep_resident: false,
        retained_meanings: None,
        native_meanings: None,
    };
    admitted
        .admit_authored_modules([authored], crate::BodyCustody::Lowering)?
        .ok_or("the authored frame has no resident body")?;
    let read = required(&producer.bodies[0], &admitted, true)?;
    assert_eq!(read.key, direct.key);
    assert_eq!(read.span, direct.span);
    assert_eq!(read.positions, direct.positions);
    let owner = crate::classes::body_module_identity(&declaration)?;
    assert!(admitted.plan_frame(&owner, &declaration.direct_call_id)?.is_none());
    let frames = admitted.positioned_plan_frames(&owner)?;
    let frame = frames
        .get(&declaration.direct_call_id)
        .ok_or("the unit forgot its own frame")?;
    assert_eq!(frame.positions, direct.positions.as_ref());
    assert_eq!((frame.line, frame.column), (direct.span.line, direct.span.column));
    Ok(())
}

/// An unchanged resident source owns its prepared meanings; a different native scope needs new meanings.
#[test]
fn resident_source_retains_exact_prepared_frame_meanings() -> Result<(), String> {
    use crate::plan_product_inputs::computed_frame_digests;
    use crate::{AuthoredModule, BodyCustody};
    use incan_semantics_core::body_ir::{BodyIrModule, IdentityScope};
    use incan_semantics_core::semantic_digest::semantic_digest;
    use incan_semantics_core::{CompilerNodeId, SymbolNamespace};

    let mut module = BodyIrModule::declarations_only("app".into());
    for (name, namespace) in [
        ("free", SymbolNamespace::OrdinaryLexical),
        ("method", SymbolNamespace::Member),
    ] {
        let mut body = empty_body(name);
        body.direct_call_id = CompilerNodeId::declaration("app", name);
        let mut canonical = CanonicalSymbolId::module_declaration(
            vec!["app".into()],
            name,
            SemanticSourceTargetKind::Function,
            body.span,
        );
        canonical.namespace = namespace;
        body.canonical = Some(canonical);
        module.bodies.push(body);
    }
    let before = computed_frame_digests();
    let mut first = RecordedLayouts::default();
    first.admit_authored_modules(
        [AuthoredModule {
            module: &mut module,
            source: "abcdefghij",
            keep_resident: true,
            retained_meanings: None,
            native_meanings: None,
        }],
        BodyCustody::Lowering,
    )?;
    let meanings = first
        .authored_frame_meanings("app")
        .ok_or("missing prepared meanings")?;
    assert_eq!(computed_frame_digests() - before, 2);
    let mut warm = RecordedLayouts::default();
    warm.admit_authored_modules(
        [AuthoredModule {
            module: &mut module,
            source: "abcdefghij",
            keep_resident: true,
            retained_meanings: Some(Arc::clone(&meanings)),
            native_meanings: None,
        }],
        BodyCustody::Lowering,
    )?;
    assert_eq!(
        computed_frame_digests() - before,
        2,
        "warm admission must hash neither unchanged frame"
    );
    assert!(Arc::ptr_eq(
        &meanings,
        &warm.authored_frame_meanings("app").ok_or("missing shared meanings")?
    ));
    for body in &module.bodies {
        let frames = warm.positioned_plan_frames("app")?;
        let frame = frames.get(&body.direct_call_id).ok_or("missing retained frame")?;
        assert_eq!(frame.meaning, semantic_digest(body).map_err(|error| error.to_string())?);
    }
    let mut bindings = module.bodies[0].named_type_identities.to_owned_bindings();
    bindings.insert(
        "Native".into(),
        module.bodies[0].canonical.clone().ok_or("missing canonical owner")?,
    );
    module.bodies[0].named_type_identities = IdentityScope::share(bindings);
    let mut changed = RecordedLayouts::default();
    changed.admit_authored_modules(
        [AuthoredModule {
            module: &mut module,
            source: "abcdefghij",
            keep_resident: true,
            retained_meanings: Some(meanings),
            native_meanings: None,
        }],
        BodyCustody::Lowering,
    )?;
    assert_eq!(
        computed_frame_digests() - before,
        4,
        "different native inputs use the ordinary producer"
    );
    for body in &module.bodies {
        let frames = changed.positioned_plan_frames("app")?;
        let frame = frames.get(&body.direct_call_id).ok_or("missing recomputed frame")?;
        assert_eq!(frame.meaning, semantic_digest(body).map_err(|error| error.to_string())?);
    }
    library_owner_frame_meanings(&module)?;
    Ok(())
}

/// Individual physical library owners reuse prepared meanings without a resident namespace.
fn library_owner_frame_meanings(module: &incan_semantics_core::body_ir::BodyIrModule) -> Result<(), String> {
    use crate::plan_product_inputs::computed_frame_digests;
    use crate::{AuthoredModule, BodyCustody};
    use incan_semantics_core::CompilerNodeId;
    use incan_semantics_core::body_ir::{BodyIrModule, IdentityScope};
    use incan_semantics_core::semantic_digest::semantic_digest;

    let mut library = module.clone();
    let shared = Arc::clone(&library.bodies[0].named_type_identities);
    for body in &mut library.bodies {
        body.named_type_identities = Arc::clone(&shared);
    }
    let owners = library
        .bodies
        .iter()
        .map(|body| body.direct_call_id.path().to_owned())
        .collect::<Vec<_>>();
    let owners = owners.iter().map(String::as_str).collect();
    let admit_native = |module: &mut BodyIrModule, native| -> Result<RecordedLayouts, String> {
        let mut recorded = RecordedLayouts::default();
        recorded.admit_authored_modules(
            [AuthoredModule {
                module,
                source: "abcdefghij",
                keep_resident: true,
                retained_meanings: None,
                native_meanings: native,
            }],
            BodyCustody::Publication,
        )?;
        Ok(recorded)
    };
    let frame_start = computed_frame_digests();
    let scope_start = crate::resident_executables::computed_scope_digests();
    let cold = admit_native(&mut library, None)?;
    let native = cold.prepared_native_meanings(&owners)?;
    assert_eq!(
        computed_frame_digests() - frame_start,
        2,
        "cold hashes each full frame once"
    );
    assert_eq!(crate::resident_executables::computed_scope_digests() - scope_start, 1);
    assert_eq!(
        native,
        cold.prepared_native_meanings(&owners)?,
        "publication shares its scope proof"
    );
    assert_eq!(crate::resident_executables::computed_scope_digests() - scope_start, 1);
    for body in &library.bodies {
        let proof = native.get(body.direct_call_id.path()).ok_or("missing native proof")?;
        assert_eq!(proof.body, semantic_digest(body).map_err(|why| why.to_string())?);
        assert_eq!(
            proof.scope,
            semantic_digest(body.named_type_identities.as_ref()).map_err(|why| why.to_string())?
        );
    }
    // Only callable source owners are physically admitted; members keep their ordinary path.
    library.bodies.truncate(1);
    let admitted = library
        .bodies
        .iter()
        .map(|body| {
            Ok((
                body.direct_call_id.clone(),
                Arc::new(native.get(body.direct_call_id.path()).ok_or("missing owner")?.clone()),
            ))
        })
        .collect::<Result<crate::AdmittedNativeMeanings, String>>()?;
    let start = computed_frame_digests();
    let warm = admit_native(&mut library, Some(&admitted))?;
    assert_eq!(
        computed_frame_digests() - start,
        0,
        "unchanged owner reuses its full-frame digest"
    );
    let expected = cold.positioned_plan_frames("app")?;
    let actual = warm.positioned_plan_frames("app")?;
    for body in &library.bodies {
        assert_eq!(actual.get(&body.direct_call_id), expected.get(&body.direct_call_id));
    }
    let mut edited = library.bodies[0].clone();
    edited.name = "edited".into();
    edited.direct_call_id = CompilerNodeId::declaration("app", "edited");
    edited
        .canonical
        .as_mut()
        .ok_or("missing edited identity")?
        .declaration_name = "edited".into();
    library.bodies.push(edited);
    let start = computed_frame_digests();
    let edited = admit_native(&mut library, Some(&admitted))?;
    assert_eq!(
        computed_frame_digests() - start,
        1,
        "only the edited owner hashes its frame"
    );
    for body in &library.bodies {
        assert_eq!(
            edited
                .positioned_plan_frames("app")?
                .get(&body.direct_call_id)
                .ok_or("missing edited frame")?
                .meaning,
            semantic_digest(body).map_err(|why| why.to_string())?
        );
    }
    library.bodies.truncate(1);
    let documentation_span = library.bodies[0].span;
    Arc::make_mut(&mut library.bodies[0].block).stmts.insert(
        0,
        incan_semantics_core::body_ir::Statement {
            kind: incan_semantics_core::body_ir::StatementKind::Expr {
                value: incan_semantics_core::body_ir::Operand::Constant(incan_semantics_core::body_ir::Constant::Str(
                    "new docs".into(),
                )),
            },
            span: documentation_span,
        },
    );
    let start = computed_frame_digests();
    let documented = admit_native(&mut library, Some(&admitted))?;
    assert_eq!(
        computed_frame_digests() - start,
        1,
        "documentation changes the full native frame"
    );
    assert_eq!(
        documented
            .positioned_plan_frames("app")?
            .get(&library.bodies[0].direct_call_id)
            .ok_or("missing documented frame")?
            .meaning,
        semantic_digest(&library.bodies[0]).map_err(|why| why.to_string())?
    );
    Arc::make_mut(&mut library.bodies[0].block).stmts.remove(0);
    let mut bindings = library.bodies[0].named_type_identities.to_owned_bindings();
    bindings.insert(
        "DifferentNative".into(),
        library.bodies[0].canonical.clone().ok_or("missing owner")?,
    );
    library.bodies[0].named_type_identities = IdentityScope::share(bindings);
    library.bodies.truncate(1);
    let start = computed_frame_digests();
    let changed = admit_native(&mut library, Some(&admitted))?;
    assert_eq!(
        computed_frame_digests() - start,
        1,
        "scope mismatch recomputes the selected owner"
    );
    assert_eq!(
        changed
            .positioned_plan_frames("app")?
            .get(&library.bodies[0].direct_call_id)
            .ok_or("missing changed scope")?
            .meaning,
        semantic_digest(&library.bodies[0]).map_err(|why| why.to_string())?
    );
    Ok(())
}
