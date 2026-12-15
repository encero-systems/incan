//! Keyed plan functions are byte-identical to the functions the whole-program plan compiles.

use std::path::{Path, PathBuf};

use incan_mir_plan_native::{
    ADMITTED_DEFINITIONS, AdmittedFunction, AdmittedPlacement, EventPosition, ExternalFunction, Function,
    INTERFACE_REPORT, Local, LoweringRefusal, ModelDeclaration, NATIVE_DEFINITIONS, NominalKind, Parameter, Plan,
    PlanType, ProductNominal, SourceSpan, TerminatorKind, block, decode_admitted_definitions, decode_lowering_event,
    decode_lowering_refusal, decode_plan_function_record, encode_lowering_refusal, product_nominals,
    read_module_admission, source_span,
};

use crate::file_access;
use crate::native_interface::{publish_whole_plan_record, read_report_plan};
use crate::plan_modules::{
    AdmittedProduct, PlanAdmissions, PlanModuleSelection, admitted_page, report_admitted, staged_page_reads,
};
use crate::record_plan_outputs::{materialized_settled_events, publication_member_visits, publish_plan_records};
use crate::scalar_store::{ProductEvent, record_scalar_inputs, report_scalar, retain_scalar};

/// One request's product store and report directory, with its producer generation, under a fresh root.
struct Request {
    root: PathBuf,
    products: String,
    report: String,
    admissions: PlanAdmissions,
}

impl Request {
    fn new(test: &str) -> Result<Self, String> {
        let root = std::env::temp_dir().join(format!("incan-record-outputs-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (products, report) = (root.join("products"), root.join("report"));
        file_access::create_dir(&products)?;
        file_access::create_dir(&report)?;
        file_access::write_file(products.join("producer-profile"), "keyed-plan-test")?;
        Ok(Request {
            products: products.to_string_lossy().into_owned(),
            report: report.to_string_lossy().into_owned(),
            admissions: PlanAdmissions::default(),
            root,
        })
    }

    fn report(&self, name: &str) -> PathBuf {
        Path::new(&self.report).join(name)
    }

    /// Every refusal the report holds.
    fn refusals(&self) -> Result<Vec<LoweringRefusal>, String> {
        let mut refusals = Vec::new();
        for path in file_access::read_dir(&self.report)? {
            if path.to_string_lossy().ends_with(".refusal") {
                refusals.push(decode_lowering_refusal(&file_access::read_file(&path)?)?);
            }
        }
        Ok(refusals)
    }

    /// The encoded plan of the published native-interface record.
    fn interface_plan(&self) -> Result<Plan, String> {
        read_report_plan(
            Path::new(&self.report),
            &file_access::read_file(self.report(INTERFACE_REPORT))?,
        )
    }

    /// Locate the explicit entry producer event independently of the unit interface.
    fn entry_event(&self) -> Result<Option<PathBuf>, String> {
        for path in file_access::read_dir(&self.report)? {
            if path.extension().is_some_and(|ext| ext == "event")
                && decode_lowering_event(&file_access::read_file(&path)?)?.role == "entry"
            {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn keyed_span() -> SourceSpan {
    source_span("keyed_plan.incn", 4, 1)
}

/// One synchronous unit function whose local count distinguishes two native functions.
fn unit_function(name: &str, locals: usize) -> Function {
    let span = keyed_span();
    let locals = (0..locals)
        .map(|_| Local {
            ty: PlanType::Unit,
            span: span.clone(),
        })
        .collect();
    let blocks = vec![block(Vec::new(), TerminatorKind::Return, &span)];
    Function::new(name.into(), Vec::new(), PlanType::Unit, locals, blocks, span)
}

fn inputs(function: &Function) -> Vec<String> {
    record_scalar_inputs("checked-meaning", &function.name, &function.span, false, "reads", 0)
}

fn event<'a>(
    request: &'a Request,
    inputs: &'a [String],
    function: &'a str,
    reused: bool,
    references: &'a [incan_mir_plan_native::NominalReference],
) -> ProductEvent<'a> {
    ProductEvent {
        products: &request.products,
        inputs,
        identity: function,
        function,
        reused,
        runtime: 0,
        references,
        positions: &[],
        module: "",
    }
}

/// Retain and report one product exactly as ordinary-frame lowering does, returning its key.
fn retain_product(request: &Request, function: &Function, reused: bool) -> Result<String, String> {
    let inputs = inputs(function);
    retain_scalar(&request.products, &inputs, function, &[], &[], &[], &[], &[])?;
    report_scalar(
        Some(&request.report),
        &event(request, &inputs, &function.name, reused, &[]),
    )?;
    for path in file_access::read_dir(&request.report)? {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if name.ends_with(".event") {
            let event = decode_lowering_event(&file_access::read_file(&path)?)?;
            if event.function == function.name {
                return Ok(event.key);
            }
        }
    }
    Err("lowering reported no plan-function event".into())
}

fn plan(functions: Vec<Function>, programs: &[&str]) -> Plan {
    let mut plan = Plan::new(Vec::new(), Vec::new(), functions, Vec::new(), keyed_span());
    plan.programs = programs.iter().map(|program| (*program).to_owned()).collect();
    plan
}

/// Finalization replaces the provisional product and assembles the interface in plan order regardless of file order.
#[test]
fn fresh_keyed_plan_retains_the_whole_program_function() -> Result<(), String> {
    let request = Request::new("fresh")?;
    let whole_report = Request::new("whole")?;
    let whole = unit_function("main", 1);
    let other = unit_function("other", 3);
    let key = retain_product(&request, &unit_function("main", 2), false)?;
    let other_key = retain_product(&request, &other, false)?;
    let mut functions = vec![whole.clone(), other];
    if key < other_key {
        functions.swap(0, 1);
    }
    let unit = plan(functions, &[]);
    publish_whole_plan_record(&unit, Path::new(&whole_report.report))?;
    assert_eq!(whole_report.interface_plan()?, unit);
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    assert_eq!(request.interface_plan()?, unit);
    assert_eq!(
        file_access::read_file(&request.report(INTERFACE_REPORT))?,
        file_access::read_file(&whole_report.report(INTERFACE_REPORT))?,
    );
    assert!(request.entry_event()?.is_some());
    let reported = decode_lowering_event(&file_access::read_file(&request.report(&format!("{key}.event")))?)?;
    let retained = file_access::read_file(&Path::new(&request.products).join(format!("{key}.incnfunction")))?;
    assert_eq!(reported.product, retained);
    assert_eq!(decode_plan_function_record(&reported.product)?.inputs, inputs(&whole));
    Ok(())
}

/// A warm publication replaces the prior model schema and writes only the edited module and table beside it.
#[test]
fn interface_writes_only_changed_parts() -> Result<(), String> {
    use incan_mir_plan_native::{INTERFACE_PART_SUFFIX, INTERFACE_PARTS, UnitTable, interface_module_id};

    let original = Request::new("interface-original")?;
    let edit = Request::new("interface-edit")?;
    let fresh = Request::new("interface-fresh")?;
    let main = unit_function("main", 1);
    let mut helper = unit_function("helper", 2);
    helper.span = source_span("helper.incn", 1, 1);
    let plan = plan(vec![main, helper], &[]);
    publish_whole_plan_record(&plan, Path::new(&original.report))?;
    let models = UnitTable::Models.name();
    let models_part = format!("{models}{INTERFACE_PART_SUFFIX}");
    for part in file_access::read_dir(Path::new(&original.report))? {
        let name = part
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid part name")?;
        if name == INTERFACE_PARTS {
            let current = file_access::read_text(&part)?;
            let previous = current.replace(&format!("{models}\t"), "unit-models\t");
            assert_ne!(previous, current);
            file_access::write_file(Path::new(&edit.products).join(name), previous.as_bytes())?;
        } else if name.ends_with(INTERFACE_PART_SUFFIX) && name != models_part {
            file_access::copy_file(&part, Path::new(&edit.products).join(name))?;
        }
    }

    let mut changed = plan;
    let main = unit_function("main", 3);
    let changed_part = format!(
        "{}{INTERFACE_PART_SUFFIX}",
        interface_module_id(main.span.file.as_str())?
    );
    changed.functions[0] = main.into();
    changed.tests.push("helper".into());
    let edit_report = Path::new(&edit.report);
    assert!(crate::native_interface::publish_interface_record(
        &changed,
        edit_report,
        Some(Path::new(&edit.products)),
    )?);
    publish_whole_plan_record(&changed, Path::new(&fresh.report))?;

    let mut written = Vec::new();
    for path in file_access::read_dir(edit_report)? {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid part name")?;
        if name.ends_with(INTERFACE_PART_SUFFIX) {
            assert_eq!(
                file_access::read_file(&path)?,
                file_access::read_file(fresh.report(name))?
            );
            written.push(name.to_owned());
        }
    }
    written.sort();
    assert_eq!(
        written,
        [changed_part, models_part, format!("unit-tests{INTERFACE_PART_SUFFIX}")]
    );
    assert_eq!(
        file_access::read_file(edit.report(INTERFACE_REPORT))?,
        file_access::read_file(fresh.report(INTERFACE_REPORT))?,
    );
    assert_eq!(fresh.interface_plan()?, changed);
    Ok(())
}

/// The first ordinary pass can capture a provisional native function before runtime selection closes.
#[test]
fn runtime_retry_keeps_current_requests_product_fresh() -> Result<(), String> {
    let request = Request::new("retry")?;
    let captured = unit_function("main", 2);
    let key = retain_product(&request, &captured, false)?;
    let path = request.report(&format!("{key}.event"));
    let record = decode_plan_function_record(&decode_lowering_event(&file_access::read_file(&path)?)?.product)?;
    report_scalar(
        Some(&request.report),
        &event(&request, &record.inputs, &captured.name, true, &[]),
    )?;
    assert!(!decode_lowering_event(&file_access::read_file(&path)?)?.reused);
    let unit = plan(vec![unit_function("main", 1)], &["main"]);
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    assert_eq!(request.interface_plan()?, unit);
    Ok(())
}

/// A reused product that differs from its whole-plan function refuses, even when the unit publishes no interface.
#[test]
fn reused_keyed_plan_must_equal_whole_program_plan() -> Result<(), String> {
    let request = Request::new("reused")?;
    let unit = plan(vec![unit_function("main", 1), unit_function("helper", 1)], &[]);
    let refusal = LoweringRefusal {
        identity: "helper".into(),
        function: "helper".into(),
        refusal: "checker supplied no complete scalar body witness".into(),
    };
    file_access::write_file(&request.report("helper.refusal"), encode_lowering_refusal(&refusal)?)?;
    retain_product(&request, &unit_function("main", 2), true)?;
    match publish_plan_records(&unit, &request.products, &request.report, &request.admissions) {
        Ok(_) => return Err("a reused keyed plan that differs from the whole-program plan was accepted".to_string()),
        Err(message) => assert!(
            message.contains("plan-function main differs from the whole-program plan"),
            "{message}"
        ),
    }
    Ok(())
}

/// A fresh product that names a model by declaration identity finalizes against the whole-program plan.
#[test]
fn keyed_plan_naming_a_model_publishes_its_interface() -> Result<(), String> {
    let request = Request::new("model")?;
    let span = keyed_span();
    let field = Parameter {
        name: "x".into(),
        ty: PlanType::Int,
        span: span.clone(),
    };
    let point = ModelDeclaration::new(
        "Point_0_37".into(),
        true,
        vec![field],
        vec![true],
        Vec::new(),
        span.clone(),
    );
    let mut function = unit_function("main", 1);
    function.locals.push(Local {
        ty: PlanType::Model(0, "Point_0_37".into()),
        span,
    });
    let mut unit = plan(vec![function.clone()], &[]);
    unit.models = vec![point];
    let inputs = inputs(&function);
    let references = product_nominals(&function, &[], &[])?;
    let identity = ProductNominal {
        kind: NominalKind::Model,
        identity: "model:keyed_plan::Point".into(),
        digest: "point-v1".into(),
    };
    retain_scalar(&request.products, &inputs, &function, &[], &[identity], &[], &[], &[])?;
    report_scalar(
        Some(&request.report),
        &event(&request, &inputs, &function.name, false, &references),
    )?;
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    assert_eq!(request.interface_plan()?, unit);
    Ok(())
}

/// A helper frame is witnessed by the caller's product and contributes to the complete interface.
#[test]
fn keyed_plan_carrying_a_frame_publishes_the_interface_and_entry() -> Result<(), String> {
    let request = Request::new("frame")?;
    let caller = unit_function("main", 1);
    let frame = unit_function("__incan_closure_main_0", 2);
    let unit = plan(vec![caller.clone(), frame.clone()], &[]);
    let inputs = inputs(&caller);
    retain_scalar(&request.products, &inputs, &caller, &[], &[], &[], &[frame], &[])?;
    report_scalar(
        Some(&request.report),
        &event(&request, &inputs, &caller.name, false, &[]),
    )?;
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    assert_eq!(request.interface_plan()?, unit);
    assert!(request.entry_event()?.is_some());
    assert!(request.refusals()?.is_empty());
    Ok(())
}

/// A runtime frame belongs in the interface even when no product supplies a graph witness for it.
#[test]
fn keyed_plan_with_a_generated_runtime_frame_reports_the_plan_without_an_entry_event() -> Result<(), String> {
    let request = Request::new("runtime-frame")?;
    let caller = unit_function("main", 1);
    let adapter = unit_function("__incan_module_runtime_assert__runtime_frame", 2);
    let unit = plan(vec![caller.clone(), adapter.clone()], &[]);
    retain_product(&request, &caller, false)?;
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    assert_eq!(request.interface_plan()?, unit);
    assert!(request.entry_event()?.is_none());
    assert!(
        request
            .refusals()?
            .iter()
            .any(|refusal| refusal.function == adapter.name && refusal.refusal.contains("generated function")),
        "the graph refusal did not name its unwitnessed generated function"
    );
    assert_eq!(publication_member_visits(), 1, "publication revisited its member names");
    Ok(())
}

/// A returning main is part of the interface but cannot use the synchronous unit entry record.
#[test]
fn keyed_plan_with_a_returning_main_refuses_the_entry_event() -> Result<(), String> {
    let request = Request::new("returning-main")?;
    let mut main = unit_function("main", 1);
    main.return_type = PlanType::Int;
    let unit = plan(vec![main.clone()], &[]);
    retain_product(&request, &main, false)?;
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    assert_eq!(request.interface_plan()?, unit);
    assert!(request.entry_event()?.is_none());
    assert!(
        request
            .refusals()?
            .iter()
            .any(|refusal| refusal.function == "main" && refusal.refusal.contains("synchronous unit main")),
        "the report did not explain the missing entry event"
    );
    Ok(())
}

/// A unit that calls a function of a crate it links, as a Loaf's own Rust facet, publishes its interface: the
/// interface keeps the linked-crate external, and only a unit that links the crate restores it.
#[test]
fn keyed_plan_calling_a_linked_crate_publishes_the_interface() -> Result<(), String> {
    let request = Request::new("linked-crate")?;
    let main = unit_function("main", 1);
    let mut unit = plan(vec![main.clone()], &[]);
    unit.externals = vec![ExternalFunction {
        path: "rustself_native::native_len".into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::Int],
        return_type: PlanType::Int,
        span: keyed_span(),
    }];
    retain_product(&request, &main, false)?;
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    assert!(
        request.report(INTERFACE_REPORT).is_file(),
        "a unit inventory naming a linked crate published no interface"
    );
    assert!(
        !request
            .refusals()?
            .iter()
            .any(|refusal| refusal.refusal.contains("Incan binding identity")),
        "a linked-crate external was refused instead of kept"
    );
    Ok(())
}

/// Supply the exact key and digest fields written after a selected plan product has been admitted.
fn plan_evidence() -> AdmittedProduct {
    AdmittedProduct {
        key: "ab".repeat(32),
        digest: format!("sha256:{}", "cd".repeat(32)),
        helpers: Vec::new(),
    }
}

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

/// Two overlapping requests have the same visible description, scalar, symbol and number of nodes.
#[test]
fn admitted_positions_are_private_to_the_compiler_request() -> Result<(), String> {
    let request = Request::new("admitted")?;
    let root = request.root.clone();
    let attempts = [root.join("plan-admission-a"), root.join("plan-admission-b")];
    let root_text = root.to_string_lossy().into_owned();
    for (line, attempt) in (8..).zip(&attempts) {
        let owner = AdmittedFunction {
            function: "f".into(),
            identity: "stable.symbol".into(),
            references: Vec::new(),
            placement: Some(AdmittedPlacement {
                key: "ab".repeat(32),
                positions: vec![EventPosition { line, column: 3 }],
            }),
        };
        let products = attempt.join("products").to_string_lossy().into_owned();
        report_admitted(
            &mut PlanAdmissions::default(),
            Some(&root_text),
            "m",
            vec![owner],
            vec![plan_evidence()],
            1,
            true,
            Some(&products),
            None,
        )?;
    }
    for (line, attempt) in (8..).zip(&attempts) {
        let note = read_module_admission(
            &attempt
                .join("products")
                .join("admissions")
                .join("6d.admitted")
                .to_string_lossy(),
        )?;
        assert!(note.inspected && note.functions.len() == 1);
        let Some(placed) = &note.functions[0].placement else {
            return Err("a later request replaced the earlier admission".into());
        };
        assert_eq!(placed.positions, [EventPosition { line, column: 3 }]);
    }
    // An old reader sees the usual note. Its shared path carries no authoritative placement.
    assert!(!root.join("6d.admitted.placement").is_file());
    Ok(())
}

/// The native inputs a plan report names, by function.
fn native_inputs(request: &Request) -> Result<std::collections::BTreeMap<String, (String, String)>, String> {
    let definitions = decode_admitted_definitions(&file_access::read_file(&request.report(NATIVE_DEFINITIONS))?)?;
    Ok(definitions
        .into_iter()
        .map(|definition| (definition.function, (definition.key, definition.digest)))
        .collect())
}

/// The report names a native input for every function no event names: a helper frame by the product that carries it,
/// an unwitnessed generated function by its own content. Each input changes exactly when what it names changes.
#[test]
fn every_function_without_an_event_has_a_native_input() -> Result<(), String> {
    let caller = unit_function("main", 1);
    let frame = unit_function("__incan_closure_main_0", 2);
    let runtime = "__incan_module_runtime_assert__runtime_frame";
    let publish = |test: &str, caller: &Function, adapter: &Function| -> Result<_, String> {
        let request = Request::new(test)?;
        let inputs = inputs(caller);
        retain_scalar(
            &request.products,
            &inputs,
            caller,
            &[],
            &[],
            &[],
            std::slice::from_ref(&frame),
            &[],
        )?;
        report_scalar(
            Some(&request.report),
            &event(&request, &inputs, &caller.name, false, &[]),
        )?;
        let unit = plan(vec![caller.clone(), frame.clone(), adapter.clone()], &[]);
        publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
        assert!(request.entry_event()?.is_none());
        let named = native_inputs(&request)?;
        let key = file_access::read_dir(&request.report)?
            .into_iter()
            .find_map(|path| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .strip_suffix(".event")
                    .map(str::to_owned)
            })
            .ok_or("no event")?;
        Ok((named, key))
    };
    let (first, key) = publish("inputs", &caller, &unit_function(runtime, 2))?;
    assert_eq!(
        first.keys().cloned().collect::<Vec<_>>(),
        vec![frame.name.clone(), runtime.to_owned()]
    );
    assert_eq!(
        first[&frame.name].0, key,
        "a helper frame's input names the product that carries it"
    );
    // The same content names the same inputs; a changed generated function changes only its own.
    let (again, _) = publish("inputs-again", &caller, &unit_function(runtime, 2))?;
    assert_eq!(again, first);
    let (changed, _) = publish("inputs-changed", &caller, &unit_function(runtime, 3))?;
    assert_eq!(changed[&frame.name], first[&frame.name]);
    assert_ne!(changed[runtime], first[runtime]);
    // A changed carrier changes its frame's input.
    let (carried, _) = publish("inputs-carrier", &unit_function("main", 3), &unit_function(runtime, 2))?;
    assert_ne!(carried[&frame.name], first[&frame.name]);
    Ok(())
}

/// An admitted plan with complete coverage reconstructs the whole interface through the original product bytes.
#[test]
fn complete_admitted_interface_matches_the_whole_plan_bytes() -> Result<(), String> {
    use incan_mir_plan_native::{
        POSITIONED_MODULE_PAGE, PlanModuleFunction, PlanModuleValue, encode_lowering_event, encode_plan_module,
    };

    let mut request = Request::new("complete-admitted-interface")?;
    let function = unit_function("main", 1);
    let key = retain_product(&request, &function, false)?;
    let event_path = request.report(&format!("{key}.event"));
    let mut event = decode_lowering_event(&file_access::read_file(&event_path)?)?;
    event.module = "m".into();
    let record = decode_plan_function_record(&event.product)?;
    let page = PlanModuleValue {
        module: "m".into(),
        functions: vec![PlanModuleFunction {
            identity: event.identity.clone(),
            symbol: event.identity.clone(),
            function: event.function.clone(),
            key: key.clone(),
            event: encode_lowering_event(&event)?,
        }],
    };
    let path = Path::new(&request.products).join(format!("6d{POSITIONED_MODULE_PAGE}"));
    file_access::write_file(path, encode_plan_module(&page)?)?;
    file_access::remove_file(event_path)?;
    let owner = AdmittedFunction {
        function: event.function,
        identity: event.identity,
        references: Vec::new(),
        placement: None,
    };
    let mut evidence = AdmittedProduct {
        key,
        digest: record.digest,
        helpers: Vec::new(),
    };
    report_admitted(
        &mut request.admissions,
        Some(&request.report),
        "m",
        vec![owner.clone()],
        vec![evidence.clone()],
        1,
        false,
        Some(&request.products),
        None,
    )?;
    let whole = plan(vec![function], &[]);
    publish_plan_records(&whole, &request.products, &request.report, &request.admissions)?;
    assert_interface_plan_matches(&request, &whole)?;
    file_access::remove_file(request.entry_event()?.ok_or("missing selected entry event")?)?;

    evidence.digest = format!("sha256:{}", "ef".repeat(32));
    report_admitted(
        &mut request.admissions,
        Some(&request.report),
        "m",
        vec![owner],
        vec![evidence],
        1,
        false,
        Some(&request.products),
        None,
    )?;
    match publish_plan_records(&whole, &request.products, &request.report, &request.admissions) {
        Err(error) if error.contains("digest differs from its settled product") => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err("a changed admission digest was accepted".into()),
    }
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
        let staged = admitted_page(Some(&request.products), "m", Some("keyed-plan-test"));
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

/// Assert that the interface plan a request recorded encodes exactly as the unit plan it was built from.
fn assert_interface_plan_matches(request: &Request, unit: &Plan) -> Result<(), String> {
    let native = postcard::to_allocvec(&request.interface_plan()?)
        .map_err(|error| format!("cannot encode the interface plan: {error}"))?;
    let expected = postcard::to_allocvec(unit).map_err(|error| format!("cannot encode the unit plan: {error}"))?;
    assert_eq!(native, expected);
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
    let mut body = super::bodies::empty_body("unchanged");
    body.return_type = IncanType::Primitive(IncanPrimitiveType::Int);
    body.block.stmts.push(Statement {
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
