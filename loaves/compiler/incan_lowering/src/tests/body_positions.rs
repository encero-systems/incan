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
    let required = |frame, records| {
        ordinary_product_inputs(
            &module,
            frame,
            text,
            "src/main.incn",
            false,
            Some("products"),
            &admitted,
            true,
            Some("profile"),
            None,
            records,
        )?
        .ok_or_else(|| "body has no keyed Plan input".to_owned())
    };
    let produced = RecordedLayouts::default();
    let direct = required(&body, &produced)?;
    let mut declaration = body.clone();
    Arc::make_mut(&mut declaration.block).stmts.clear();
    let restored = required(&declaration, &recorded)?;
    assert!(matches!(restored.positions, std::borrow::Cow::Borrowed(_)));
    assert_eq!(direct.key, restored.key);
    assert_eq!(direct.span, restored.span);
    assert_eq!(direct.positions, restored.positions);
    assert_eq!(required(&declaration, &recorded)?.key, restored.key);
    Ok(())
}
