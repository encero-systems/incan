//! Positioned Plan module admission, replay, and publication.

use std::path::{Path, PathBuf};

use incan_mir_plan_native::{
    ADMITTED_DEFINITIONS, AdmittedFunction, ExternalFunction, Function, INTERFACE_REPORT, Local, NATIVE_DEFINITIONS,
    Plan, PlanType, decode_admitted_definitions, decode_lowering_event, decode_plan_function_record, product_nominals,
    read_module_admission,
};

use crate::file_access;
use crate::plan_modules::{
    AdmittedProduct, PlanAdmissions, PlanModuleSelection, admitted_page, report_admitted, staged_page_reads,
};
use crate::record_plan_outputs::{materialized_settled_events, publication_member_visits, publish_plan_records};
use crate::scalar_store::{report_scalar, retain_scalar};

use super::record_plan_outputs::{
    Request, assert_interface_plan_matches, event, inputs, keyed_span, plan, plan_evidence, retain_product,
    unit_function,
};

/// An incomplete interface can publish native fingerprints from admitted evidence without reopening its plan page.
#[test]
fn admitted_definition_publication_uses_settled_products_without_reading_pages() -> Result<(), String> {
    let mut request = Request::new("retain-admitted-native-definition")?;
    let owner = AdmittedFunction {
        function: "main".into(),
        identity: "stable.main".into(),
        references: Vec::new(),
        placement: None,
    };
    report_admitted(
        &mut request.admissions,
        Some(&request.report),
        "m",
        vec![owner],
        vec![plan_evidence()],
        1,
        true,
        Some(&request.products),
        None,
    )?;
    assert!(
        !Path::new(&request.products)
            .join("admissions/6d.admitted.frames")
            .is_file(),
        "one redundant per-module frame sidecar was written"
    );
    let unit = plan(vec![unit_function("main", 1), unit_function("helper", 2)], &[]);
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    let definitions = decode_admitted_definitions(&file_access::read_file(&request.report(ADMITTED_DEFINITIONS))?)?;
    assert_eq!(definitions.len(), 1);
    assert_eq!(definitions[0].function, "main");
    assert_eq!(definitions[0].identity, "stable.main");
    assert_eq!(definitions[0].key, plan_evidence().key);
    assert_eq!(definitions[0].digest, plan_evidence().digest);
    assert_eq!(request.interface_plan()?, unit);
    assert!(request.entry_event()?.is_none());
    // A fully witnessed interface must still read the actual product bytes and refuse a missing page.
    let complete = plan(vec![unit_function("main", 1)], &[]);
    assert!(publish_plan_records(&complete, &request.products, &request.report, &request.admissions).is_err());
    verify_incomplete_compact_publication()
}

/// Stage the real retained native product and its positioned module with the existing encoders.
fn incomplete_compact_member(
    request: &Request,
    owner: &Function,
    helpers: &[Function],
    layout: &incan_mir_plan_native::EnumDeclaration,
) -> Result<(AdmittedFunction, AdmittedProduct, [u8; 32]), String> {
    use incan_mir_plan_native::{
        POSITIONED_MODULE_PAGE, PlanModuleFunction, PlanModuleValue, encode_lowering_event, encode_plan_module,
    };
    use sha2::{Digest, Sha256};

    let inputs = inputs(owner);
    let references = product_nominals(owner, &[], helpers)?;
    let nominal = crate::nominal_records::carrier_nominal(layout);
    retain_scalar(&request.products, &inputs, owner, &[], &[nominal], &[], helpers, &[])?;
    report_scalar(
        Some(&request.report),
        &event(request, &inputs, &owner.name, false, &references),
    )?;
    let event_path = file_access::read_dir(&request.report)?
        .into_iter()
        .find(|path| path.extension().is_some_and(|suffix| suffix == "event"))
        .ok_or("the retained function has no original event")?;
    let mut event = decode_lowering_event(&file_access::read_file(&event_path)?)?;
    file_access::remove_file(event_path)?;
    event.module = "m".into();
    let record = decode_plan_function_record(&event.product)?;
    let page = encode_plan_module(&PlanModuleValue {
        module: event.module.clone(),
        functions: vec![PlanModuleFunction {
            function: event.function.clone(),
            identity: event.identity.clone(),
            symbol: event.identity.clone(),
            key: event.key.clone(),
            event: encode_lowering_event(&event)?,
        }],
    })?;
    let digest: [u8; 32] = Sha256::digest(&page).into();
    let path = Path::new(&request.products).join(format!("6d{POSITIONED_MODULE_PAGE}"));
    file_access::write_file(&path, page)?;
    file_access::write_file(
        &PathBuf::from(format!("{}.digest", path.display())),
        hex::encode(digest),
    )?;
    Ok((
        AdmittedFunction {
            function: event.function,
            identity: event.identity,
            references: event.references,
            placement: None,
        },
        AdmittedProduct {
            key: event.key,
            digest: record.digest,
            helpers: helpers.iter().map(|function| function.name.clone()).collect(),
        },
        digest,
    ))
}

/// An incomplete interface retains real scalar, compact note and helper bytes while validating borrowed nominal
/// references.
fn verify_incomplete_compact_publication() -> Result<(), String> {
    use incan_mir_plan_native::{
        ADMITTED_MODULE_NOTE, POSITIONED_MODULE_PAGE, carrier_index, compact_admission_pin,
        decode_whole_module_admission, encode_whole_module_admission,
    };
    use sha2::{Digest, Sha256};

    let mut request = Request::new("incomplete-positioned-compact")?;
    let layout = compact_option_layout();
    let mut unchanged = unit_function("unchanged", 1);
    unchanged.locals.push(Local {
        ty: PlanType::Enum(carrier_index(0), layout.name.clone()),
        span: keyed_span(),
    });
    let helpers = [unit_function("helper_z", 3), unit_function("helper_a", 4)];
    let (owner, evidence, digest) = incomplete_compact_member(&request, &unchanged, &helpers, &layout)?;
    let native_local = unchanged
        .locals
        .last_mut()
        .ok_or("the retained carrier local disappeared")?;
    native_local.ty = PlanType::Enum(0, layout.name.clone());
    let changed = unit_function("main", 2);
    let changed_key = retain_product(&request, &changed, false)?;
    let changed_path = request.report(&format!("{changed_key}.event"));
    let changed_bytes = file_access::read_file(&changed_path)?;
    let output = format!(
        "plan-module	incan.stable-declaration/1	probe	m.incn	checked	{}",
        hex::encode(digest)
    );
    let pin = [0x23; 32];
    request.admissions = PlanAdmissions::with_selection(Some(positioned_selection(&hex::encode(digest), &output, pin)));
    let mut unit = plan(vec![unchanged, changed, helpers[0].clone(), helpers[1].clone()], &[]);
    unit.enums.push(layout);
    unit.externals.push(ExternalFunction {
        path: "rustself_native::native_len".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::Int],
        return_type: PlanType::Int,
        span: keyed_span(),
    });
    let publish = |request: &mut Request, owner: AdmittedFunction| {
        publish_incomplete_admission(request, owner, &evidence, digest, &unit)
    };
    let page = Path::new(&request.products).join(format!("6d{POSITIONED_MODULE_PAGE}"));
    let before = staged_page_reads(&page);
    let settled = publish(&mut request, owner.clone())?;
    let counts = (materialized_settled_events(), publication_member_visits());
    assert_eq!(staged_page_reads(&page), before);
    let name = format!("6d{ADMITTED_MODULE_NOTE}");
    let note = file_access::read_file(&Path::new(&request.products).join("admissions").join(&name))?;
    let decoded = decode_whole_module_admission(&note)?;
    assert_eq!(decoded.module, "m");
    assert_eq!(decoded.output, output);
    assert_eq!(decoded.digest, hex::encode(digest));
    assert_eq!(decoded.count, 1);
    assert_eq!(decoded.selection, hex::encode(pin));
    assert_eq!(note, encode_whole_module_admission(&decoded)?);
    assert_eq!(file_access::read_file(&request.report(&name))?, note);
    assert_eq!(
        settled.pin,
        Some(compact_admission_pin([("m", Sha256::digest(&note).into())])?)
    );
    assert_eq!(ordinary_events(&request)?, ["main"]);
    assert_eq!(file_access::read_file(&changed_path)?, changed_bytes);
    assert_eq!(request.interface_plan()?, unit);
    assert!(request.entry_event()?.is_some());
    assert!(!request.report(ADMITTED_DEFINITIONS).is_file());
    require_exact_helper_definitions(&request, &unit, &evidence)?;

    let mut bad = owner;
    bad.references[0].index = carrier_index(4);
    let mut wrong_kind = bad.references[0].clone();
    wrong_kind.kind = "wrong".into();
    bad.references.push(wrong_kind);
    assert_eq!(
        publish(&mut request, bad.clone()).err().as_deref(),
        Some("invalid lowering event nominal kind")
    );
    bad.references.pop();
    assert_eq!(
        publish(&mut request, bad).err().as_deref(),
        Some("plan names no carrier Option_i64 at the place a product reported")
    );
    assert_eq!(
        counts,
        (0, 2),
        "publication materialized settled events or revisited member names"
    );
    Ok(())
}

/// Settle a complete selected module beside the unit's other, scalar members.
fn publish_incomplete_admission(
    request: &mut Request,
    owner: AdmittedFunction,
    evidence: &AdmittedProduct,
    digest: [u8; 32],
    unit: &Plan,
) -> Result<crate::PublishedPlanAdmissions, String> {
    report_admitted(
        &mut request.admissions,
        Some(&request.report),
        "m",
        vec![owner],
        vec![evidence.clone()],
        1,
        false,
        Some(&request.products),
        Some(digest),
    )?;
    publish_plan_records(unit, &request.products, &request.report, &request.admissions)
}

/// A checked `Option[int]` carrier whose pre-fold index crosses the compact admission boundary.
fn compact_option_layout() -> incan_mir_plan_native::EnumDeclaration {
    use incan_mir_plan_native::record_types::{CheckedPrimitiveType, CheckedType};
    use incan_mir_plan_native::{EnumDeclaration, EnumVariant};

    let mut layout = EnumDeclaration::new(
        "Option_i64".into(),
        false,
        vec![
            EnumVariant {
                name: "None".into(),
                fields: Vec::new(),
            },
            EnumVariant {
                name: "Some".into(),
                fields: vec![PlanType::Int],
            },
        ],
        Vec::new(),
        keyed_span(),
    );
    layout.semantic_key = Some(CheckedType::Generic(
        "Option".into(),
        vec![CheckedType::Primitive(CheckedPrimitiveType::Int)],
    ));
    layout
}

/// Decode the actual native inputs and require the helper order, keys and exact ABI-bound payload bytes.
fn require_exact_helper_definitions(request: &Request, unit: &Plan, evidence: &AdmittedProduct) -> Result<(), String> {
    use incan_mir_plan_native::{AdmittedDefinition, encode_admitted_definitions};
    use incan_semantics_core::semantic_digest::semantic_digest;

    let externals = semantic_digest(&format!("{:?}", unit.externals)).map_err(|error| error.to_string())?;
    let definitions = ["helper_z", "helper_a"]
        .into_iter()
        .map(|name| {
            let digest = semantic_digest(&["carried-frame", &evidence.key, &evidence.digest, name, &externals])
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(AdmittedDefinition {
                function: name.into(),
                identity: name.into(),
                key: evidence.key.clone(),
                digest,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let encoded = file_access::read_file(&request.report(NATIVE_DEFINITIONS))?;
    assert!(decode_admitted_definitions(&encoded)? == definitions);
    assert_eq!(encoded, encode_admitted_definitions(&definitions)?);
    assert!(request.refusals()?.is_empty());
    Ok(())
}

/// A complete selected positioned module uses one compact note beside the separate changed scalar event.
#[test]
fn settled_positioned_module_emits_one_compact_note() -> Result<(), String> {
    use incan_mir_plan_native::{
        ADMITTED_MODULE_NOTE, POSITIONED_MODULE_PAGE, PlanModuleFunction, PlanModuleValue, compact_admission_pin,
        decode_whole_module_admission, encode_lowering_event, encode_plan_module,
    };
    use sha2::{Digest, Sha256};

    let mut request = Request::new("settled-positioned-compact")?;
    let unchanged = unit_function("unchanged", 1);
    let keyed = retain_product(&request, &unchanged, false)?;
    let initial = request.report(&format!("{keyed}.event"));
    let mut event = decode_lowering_event(&file_access::read_file(&initial)?)?;
    file_access::remove_file(initial)?;
    event.module = "m".into();
    let product = decode_plan_function_record(&event.product)?;
    let page = encode_plan_module(&PlanModuleValue {
        module: event.module.clone(),
        functions: vec![PlanModuleFunction {
            function: event.function.clone(),
            identity: event.identity.clone(),
            symbol: event.identity.clone(),
            key: keyed.clone(),
            event: encode_lowering_event(&event)?,
        }],
    })?;
    let products = PathBuf::from(&request.products);
    let basename = format!("6d{POSITIONED_MODULE_PAGE}");
    let digest = hex::encode(Sha256::digest(&page));
    file_access::write_file(products.join(&basename), page)?;
    file_access::write_file(products.join(format!("{basename}.digest")), &digest)?;
    let pin = [0x39; 32];
    let output = format!("plan-module\tincan.stable-declaration/1\tprobe\tm.incn\tchecked\t{digest}");
    let selection = positioned_selection(&digest, &output, pin);
    let owner = AdmittedFunction {
        function: event.function,
        identity: event.identity,
        references: event.references,
        placement: None,
    };
    let evidence = AdmittedProduct {
        key: keyed,
        digest: product.digest,
        helpers: Vec::new(),
    };
    let name = format!("6d{ADMITTED_MODULE_NOTE}");
    let note_path = products.join("admissions").join(&name);
    let publish = |request: &mut Request, selection, owner, evidence, unit: &Plan| -> Result<_, String> {
        let empty = !note_path.is_file();
        request.admissions = PlanAdmissions::with_selection(selection);
        let staged = admitted_page(
            Some(request.admissions.staged(Path::new(&request.products))?),
            "m",
            Some("keyed-plan-test"),
        );
        report_admitted(
            &mut request.admissions,
            Some(&request.report),
            "m",
            vec![owner],
            vec![evidence],
            1,
            false,
            Some(&request.products),
            staged.positioned_content(),
        )?;
        if empty && request.admissions.selection().is_some() {
            assert!(
                !note_path.is_file(),
                "a compact candidate wrote a provisional scalar note"
            );
        }
        publish_plan_records(unit, &request.products, &request.report, &request.admissions)
    };
    let changed = unit_function("main", 2);
    let changed_key = retain_product(&request, &changed, false)?;
    let unit = plan(vec![unchanged, changed], &[]);
    let page = products.join(&basename);
    let before = staged_page_reads(&page);
    let settled = publish(&mut request, Some(selection), owner.clone(), evidence.clone(), &unit)?;
    assert_eq!(
        settled.pin.map_or(0, |pin| pin.count),
        1,
        "a settled complete positioned module emitted no compact note"
    );
    assert_eq!(
        staged_page_reads(&page) - before,
        1,
        "the complete interface opens its selected page once"
    );
    let encoded = file_access::read_file(&note_path)?;
    let note_digest = Sha256::digest(&encoded);
    let verified = compact_admission_pin([("m", note_digest.into())])?;
    assert_eq!(settled.pin, Some(verified));
    require_matching_handoff(&request, settled.definitions)?;
    let note = decode_whole_module_admission(&encoded)?;
    assert_eq!(
        (note.module, note.output, note.digest, note.count, note.selection),
        ("m".into(), output, digest, 1, hex::encode(pin))
    );
    assert_eq!(file_access::read_file(&request.report(&name))?, encoded);
    assert!(!products.join("admissions").join(format!("{name}.placement")).exists());
    assert!(!request.report(ADMITTED_DEFINITIONS).is_file());
    let changed_event = decode_lowering_event(&file_access::read_file(
        &request.report(&format!("{changed_key}.event")),
    )?)?;
    assert_eq!(changed_event.function, "main");
    assert_eq!(ordinary_events(&request)?, ["main"]);
    let interface = file_access::read_file(&request.report(INTERFACE_REPORT))?;
    file_access::remove_file(request.entry_event()?.ok_or("missing selected entry event")?)?;
    let scalar_publication = publish(&mut request, None, owner, evidence, &unit)?;
    assert_eq!(scalar_publication.pin, None);
    assert!(scalar_publication.definitions.is_empty());
    let scalar = read_module_admission(&note_path.to_string_lossy())?;
    assert!(scalar.complete && scalar.functions.len() == 1);
    assert_eq!(file_access::read_file(&request.report(INTERFACE_REPORT))?, interface);
    assert_interface_plan_matches(&request, &unit)
}

/// Compare in-process definition fingerprints with what a separate native process authenticates from the selection.
fn require_matching_handoff(
    request: &Request,
    definitions: Vec<incan_mir_plan_native::AdmittedDefinition>,
) -> Result<(), String> {
    let reread =
        crate::plan_modules::read_plan_module_admissions(Path::new(&request.products), request.admissions.selection())?;
    assert!(
        definitions
            .into_iter()
            .eq(reread.into_iter().flat_map(|module| module.definitions)),
        "the in-process fingerprints differ from the independently authenticated handoff"
    );
    Ok(())
}

/// One independently selected exact positioned page.
fn positioned_selection(digest: &str, output: &str, pin: [u8; 32]) -> PlanModuleSelection {
    use incan_mir_plan_native::{PlanModuleSelectionRecord, PlanSelectedModule, PlanSelectionScope};

    PlanModuleSelection::test_selection(
        PlanModuleSelectionRecord {
            scope: PlanSelectionScope {
                store_root: String::new(),
                placement: "memory:1".into(),
                manifest: "ab".repeat(32),
                generation: 4,
                view: "home".into(),
                index: "index".into(),
                origin: "probe".into(),
                profile: "incan.lowering-records/12".into(),
            },
            modules: vec![PlanSelectedModule {
                module: "m".into(),
                output: output.into(),
                digest: digest.into(),
                count: 1,
                positioned: true,
                rank: 1,
                certificate: "probe-order".into(),
            }],
        },
        pin,
    )
}

/// Reopen a whole module carrying an external constant without reading its executable or per-frame declarations.
#[test]
fn positioned_module_reopens_without_consulting_its_frames() -> Result<(), String> {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use incan_mir_plan_native::POSITIONED_MODULE_PAGE;
    use incan_semantics_core::body_ir::{BodyIrModule, Constant, Operand, Statement, StatementKind};
    use incan_semantics_core::{
        CanonicalSymbolId, CompilerNodeId, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };
    use sha2::{Digest, Sha256};

    use crate::plan_product_inputs::namespace_plan_frames;
    use crate::program_context::synthetic_program_context;

    const SOURCE: &str = "from rust::provider import VALUE\ndef unchanged() -> int:\n    return VALUE\n";
    let mut body = super::bodies::empty_body("unchanged");
    body.return_type = IncanType::Primitive(IncanPrimitiveType::Int);
    Arc::make_mut(&mut body.block).stmts.push(Statement {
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
    let page = reopen_probe_page(&fresh)?;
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

/// Repackage the producer's one native event with its complete positioned-reuse evidence.
fn reopen_probe_page(request: &Request) -> Result<Vec<u8>, String> {
    use incan_mir_plan_native::{
        PLAN_MODULE_REUSE_REPORT, PlanModuleFunction, PlanModuleValue, encode_plan_module_with_reuse,
    };

    let events = file_access::read_dir(&request.report)?;
    let path = events
        .iter()
        .find(|path| path.extension().is_some_and(|ext| ext == "event"))
        .ok_or("the ordinary frame did not produce an event")?;
    let encoded = file_access::read_file(path)?;
    let event = decode_lowering_event(&encoded)?;
    let effects = file_access::read_file(&request.report(&format!("6d{PLAN_MODULE_REUSE_REPORT}")))?;
    encode_plan_module_with_reuse(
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
    )
}

#[test]
fn adopted_plan_frames_answer_without_reopening_the_selected_companion() -> Result<(), String> {
    use std::sync::Arc;

    use internal_models_native::namespace_layout_records::PlanFrameWitness;

    let witness = PlanFrameWitness {
        owner: "m::f".into(),
        declaration: "f".into(),
        meaning: "ab".repeat(32),
        line: 3,
        column: 1,
        positions: vec![(0, 4), (1, 8)],
    };
    let mut layouts = crate::RecordedLayouts::default();
    layouts.select_plan_frames("m", Arc::new(SealedRoster("2a".repeat(32))), Arc::default())?;
    assert_eq!(
        layouts.opened_plan_frames().count(),
        0,
        "an unread companion lent a roster"
    );
    assert!(
        layouts
            .adopt_opened_plan_frames("other", vec![witness.clone()])
            .is_err(),
        "a roster was adopted for a module with no selected companion"
    );
    layouts.adopt_opened_plan_frames("m", vec![witness.clone()])?;
    // The sealed companion refuses every read, so this lookup succeeds only from the adopted roster.
    layouts.positioned_plan_frames("m")?;
    let lent: Vec<_> = layouts.opened_plan_frames().collect();
    assert_eq!(lent, vec![("m", std::slice::from_ref(&witness))]);
    assert!(
        layouts.adopt_opened_plan_frames("m", vec![witness]).is_err(),
        "an already read roster was replaced"
    );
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

/// Report actual emitted scalar definitions, omitting the ordinary pseudo-entry binding.
fn ordinary_events(request: &Request) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for path in file_access::read_dir(&request.report)? {
        if path.extension().is_some_and(|suffix| suffix == "event") {
            let event = decode_lowering_event(&file_access::read_file(&path)?)?;
            if event.role != "entry" {
                names.push(event.function);
            }
        }
    }
    names.sort();
    Ok(names)
}
