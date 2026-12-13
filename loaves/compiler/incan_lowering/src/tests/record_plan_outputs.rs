//! Keyed plan functions are byte-identical to the functions the whole-program plan compiles.

use std::path::{Path, PathBuf};

use incan_mir_plan_native::{
    AdmittedFunction, AdmittedPlacement, EventPosition, ExternalFunction, Function, INTERFACE_REPORT, Local,
    LoweringRefusal, ModelDeclaration, NATIVE_DEFINITIONS, NominalKind, Parameter, Plan, PlanType, ProductNominal,
    SourceSpan, TerminatorKind, block, decode_admitted_definitions, decode_lowering_event, decode_lowering_refusal,
    decode_plan_function_record, encode_lowering_refusal, product_nominals, read_module_admission, source_span,
};

use crate::entry_frames::IntegerEntry;
use crate::file_access;
use crate::native_interface::{publish_whole_plan_record, read_report_plan};
use crate::plan_modules::{AdmittedProduct, PlanAdmissions, report_admitted};
use crate::record_plan_outputs::{publication_member_visits, publish_plan_records};
use crate::scalar_store::{ProductEvent, record_scalar_inputs, report_scalar, retain_scalar};

/// One request's product store and report directory, with its producer generation, under a fresh root.
pub(super) struct Request {
    root: PathBuf,
    pub(super) products: String,
    pub(super) report: String,
    pub(super) admissions: PlanAdmissions,
}

impl Request {
    /// Create an isolated store and report for one test request.
    pub(super) fn new(test: &str) -> Result<Self, String> {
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

    /// Resolve a report artifact without reading it.
    pub(super) fn report(&self, name: &str) -> PathBuf {
        Path::new(&self.report).join(name)
    }

    /// Every refusal the report holds.
    pub(super) fn refusals(&self) -> Result<Vec<LoweringRefusal>, String> {
        let mut refusals = Vec::new();
        for path in file_access::read_dir(&self.report)? {
            if path.to_string_lossy().ends_with(".refusal") {
                refusals.push(decode_lowering_refusal(&file_access::read_file(&path)?)?);
            }
        }
        Ok(refusals)
    }

    /// The encoded plan of the published native-interface record.
    pub(super) fn interface_plan(&self) -> Result<Plan, String> {
        read_report_plan(
            Path::new(&self.report),
            &file_access::read_file(self.report(INTERFACE_REPORT))?,
        )
    }

    /// Locate the explicit entry producer event independently of the unit interface.
    pub(super) fn entry_event(&self) -> Result<Option<PathBuf>, String> {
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

/// The shared source anchor for the fixture functions and their Plan.
pub(super) fn keyed_span() -> SourceSpan {
    source_span("keyed_plan.incn", 4, 1)
}

/// One synchronous unit function whose local count distinguishes two native functions.
pub(super) fn unit_function(name: &str, locals: usize) -> Function {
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

/// Make the stable scalar inputs shared by retention and publication.
pub(super) fn inputs(function: &Function) -> Vec<String> {
    record_scalar_inputs("checked-meaning", &function.name, &function.span, false, "reads", 0)
}

/// Describe the same scalar product to the report writer.
pub(super) fn event<'a>(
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
pub(super) fn retain_product(request: &Request, function: &Function, reused: bool) -> Result<String, String> {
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

/// Assemble the complete Plan the report is expected to reconstruct.
pub(super) fn plan(functions: Vec<Function>, programs: &[&str]) -> Plan {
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

/// An integer-returning main has no synchronous unit entry binding, including when its product carries a generated
/// unit-returning wrapper.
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
    let request = Request::new("returning-main-wrapper")?;
    main.name = "authored_main".into();
    let wrapper = IntegerEntry::new("main".into(), main.name.clone(), main.span.clone()).lower();
    let inputs = inputs(&main);
    let references = product_nominals(&main, &[], std::slice::from_ref(&wrapper))?;
    retain_scalar(
        &request.products,
        &inputs,
        &main,
        &[],
        &[],
        &[],
        std::slice::from_ref(&wrapper),
        &[],
    )?;
    report_scalar(
        Some(&request.report),
        &event(&request, &inputs, &main.name, false, &references),
    )?;
    let unit = plan(vec![main, wrapper], &[]);
    publish_plan_records(&unit, &request.products, &request.report, &request.admissions)?;
    assert_eq!(request.interface_plan()?, unit);
    assert!(request.entry_event()?.is_none());
    assert!(
        request
            .refusals()?
            .iter()
            .any(|refusal| refusal.function == "main" && refusal.refusal.contains("independent main witness"))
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
pub(super) fn plan_evidence() -> AdmittedProduct {
    AdmittedProduct {
        key: "ab".repeat(32),
        digest: format!("sha256:{}", "cd".repeat(32)),
        helpers: Vec::new(),
    }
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
    let interface = file_access::read_file(request.report(INTERFACE_REPORT))?;
    let mut tables = whole.clone();
    tables.functions.clear();
    crate::publish_plan_records_from(
        &tables,
        &whole.functions[..],
        &request.products,
        &request.report,
        &request.admissions,
    )
    .map_err(String::from)?;
    assert_eq!(file_access::read_file(request.report(INTERFACE_REPORT))?, interface);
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

/// Assert that the interface plan a request recorded encodes exactly as the unit plan it was built from.
pub(super) fn assert_interface_plan_matches(request: &Request, unit: &Plan) -> Result<(), String> {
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

#[path = "record_plan_positioned_reopen.rs"]
mod positioned_reopen;
