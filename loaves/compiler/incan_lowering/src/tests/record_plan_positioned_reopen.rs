//! Positioned module reuse preserves its authenticated member selection across the native handoff.

use std::path::Path;

use incan_mir_plan_native::decode_lowering_event;

use super::{PlanAdmissions, Request, ordinary_events, positioned_selection};
use crate::file_access;

#[test]
fn positioned_module_reopens_without_consulting_its_frames() -> Result<(), String> {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use incan_mir_plan_native::{
        PLAN_MODULE_REUSE_REPORT, POSITIONED_MODULE_PAGE, PlanModuleFunction, PlanModuleValue,
        encode_plan_module_with_reuse,
    };
    use incan_semantics_core::body_ir::{BodyIrModule, Constant, Operand, Statement, StatementKind};
    use incan_semantics_core::{
        CanonicalSymbolId, CompilerNodeId, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };
    use sha2::{Digest, Sha256};

    use crate::plan_product_inputs::namespace_plan_frames;
    use crate::program_context::synthetic_program_context;

    const SOURCE: &str = "from rust::provider import VALUE\ndef unchanged() -> int:\n    return VALUE\n";
    let mut body = super::super::bodies::empty_body("unchanged");
    body.return_type = IncanType::Primitive(IncanPrimitiveType::Int);
    std::sync::Arc::make_mut(&mut body.block).stmts.push(Statement {
        kind: StatementKind::Return {
            value: Some(Operand::Constant(Constant::RustItem(
                "provider::VALUE".into(),
                body.return_type.clone(),
            ))),
        },
        span: body.span,
    });
    body.canonical = Some(CanonicalSymbolId::module_declaration(
        vec!["m".into()],
        "unchanged",
        SemanticSourceTargetKind::Function,
        body.span,
    ));
    body.direct_call_id = CompilerNodeId::declaration_span("m", 0, 10);
    let witnesses = BTreeMap::from([(body.direct_call_id.clone(), "checked reads".to_owned())]);
    let mut module = BodyIrModule::declarations_only("m".into());
    module.bodies.push(body);
    let revision = "f1".repeat(32);
    let admitted: BTreeSet<_> = witnesses.keys().collect();
    let roster = namespace_plan_frames(&module, SOURCE, &admitted);
    let mut recorded = crate::RecordedLayouts::default();
    recorded.record_plan_frames("m", roster, Vec::new(), revision.clone())?;
    let mut program = synthetic_program_context(&module, Arc::default());
    program.body_indices = crate::body_index::body_index(&module);
    program.recorded = Arc::new(recorded);

    let mut fresh = Request::new("durable-module-producer")?;
    let initial = lower_test_module(&mut fresh, &module, &mut program, SOURCE, &witnesses, Some("provider"))?;
    let events = file_access::read_dir(&fresh.report)?;
    let path = events
        .iter()
        .find(|path| path.extension().is_some_and(|ext| ext == "event"))
        .ok_or("the ordinary frame did not produce an event")?;
    let encoded = file_access::read_file(path)?;
    let event = decode_lowering_event(&encoded)?;
    let effects = file_access::read_file(&fresh.report(&format!("6d{PLAN_MODULE_REUSE_REPORT}")))?;
    let page = encode_plan_module_with_reuse(
        &PlanModuleValue {
            module: "m".into(),
            functions: vec![PlanModuleFunction {
                identity: event.identity.clone(),
                symbol: event.identity,
                function: event.function,
                key: event.key,
                event: encoded,
            }],
        },
        &effects,
    )?;
    let digest = hex::encode(Sha256::digest(&page));
    let output = format!("plan-module\tincan.stable-declaration/1\tprobe\tm.incn\tchecked\t{digest}");
    let mut reopened = Request::new("durable-module-consumer")?;
    let products = Path::new(&reopened.products);
    let basename = format!("6d{POSITIONED_MODULE_PAGE}");
    file_access::write_file(products.join(&basename), page)?;
    file_access::write_file(products.join(format!("{basename}.digest")), &digest)?;
    reopened.admissions = PlanAdmissions::with_selection(Some(positioned_selection(&digest, &output, [0x67; 32])));
    let mut selected = crate::RecordedLayouts::default();
    selected.select_plan_frames("m", Arc::new(SealedRoster(revision)), Arc::default())?;
    program.recorded = Arc::new(selected);

    let restored = lower_test_module(
        &mut reopened,
        &module,
        &mut program,
        SOURCE,
        &witnesses,
        Some("provider"),
    )?;
    let again = lower_test_module(
        &mut reopened,
        &module,
        &mut program,
        SOURCE,
        &witnesses,
        Some("provider"),
    )?;
    assert_eq!(initial.len(), 1);
    assert_eq!(initial, restored);
    assert!(
        std::ptr::eq(&*restored[0], &*again[0]),
        "a settled slot was decoded again"
    );
    assert!(ordinary_events(&reopened)?.is_empty());
    match lower_test_module(&mut reopened, &module, &mut program, SOURCE, &witnesses, None) {
        Err(crate::LoweringError::Admission(reason)) => assert!(
            reason.contains("crate provider, which this unit does not link"),
            "{reason}"
        ),
        Err(error) => return Err(format!("unlinked crate produced a non-admission error: {error}")),
        Ok(_) => return Err("a positioned module restored a value from an unlinked crate".into()),
    }

    let mut changed = crate::RecordedLayouts::default();
    changed.select_plan_frames("m", Arc::new(SealedRoster("2b".repeat(32))), Arc::default())?;
    program.recorded = Arc::new(changed);
    match lower_test_module(
        &mut reopened,
        &module,
        &mut program,
        SOURCE,
        &witnesses,
        Some("provider"),
    ) {
        Err(reason) => assert!(
            reason
                .to_string()
                .contains("whole module tried to read scalar position witnesses"),
            "{reason}"
        ),
        Ok(_) => return Err("a different positioned companion reused the whole module".into()),
    }
    Ok(())
}

/// A selected namespace whose exact companion is enough to authorize whole-module replay.
#[derive(Debug)]
struct SealedRoster(String);

impl crate::nominal_records::PlanFrameSource for SealedRoster {
    /// Name the exact companion originally used to lower the module.
    fn positioned_revision(&self) -> Option<&str> {
        Some(&self.0)
    }

    /// Refuse a scalar position read because no changed frame was requested.
    fn read_plan_frames(
        &self,
    ) -> Result<std::sync::Arc<[internal_models_native::namespace_layout_records::PlanFrameWitness]>, String> {
        Err("whole module tried to read scalar position witnesses".into())
    }

    /// Refuse executable facts because no changed frame was requested.
    fn read_nominal_frames(
        &self,
    ) -> Result<std::sync::Arc<[internal_models_native::namespace_nominal_records::NominalFrameFacts]>, String> {
        Err("whole module tried to read nominal body witnesses".into())
    }
}

/// Use the ordinary lowering entry point so the fixture exercises production and replay under the same module key.
fn lower_test_module(
    request: &mut Request,
    module: &incan_semantics_core::body_ir::BodyIrModule,
    program: &mut crate::program_context::ProgramContext,
    source: &str,
    witnesses: &std::collections::BTreeMap<incan_semantics_core::CompilerNodeId, String>,
    extern_name: Option<&str>,
) -> Result<Vec<incan_mir_plan_native::FunctionSlot>, crate::LoweringError> {
    let mut inventories = crate::lowering::Inventories::default();
    crate::program_entries::lower_ordinary_bodies(
        module,
        program,
        &["m".into()],
        &[source.to_owned()],
        &["m.incn".into()],
        0,
        "program",
        &[],
        &mut Vec::new(),
        &mut inventories,
        &mut crate::program_entries::no_emitted_frames(),
        &[],
        false,
        Some(request.products.clone()),
        witnesses,
        Some(&request.report),
        &mut request.admissions,
        &crate::plan_product_inputs::linked_crates(module),
        std::sync::Arc::new(extern_name.into_iter().map(str::to_owned).collect()),
    )?;
    Ok(inventories.functions)
}
