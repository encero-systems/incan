//! Positioned native input selection, authentication, and release tests.

use super::super::{COMPILATION, Callbacks, compilation_arguments};
use super::super::{active_plan, external_verification};
use super::PlanReader;
use crate::plan::{Callee, CalleeKind, Function, Parameter, Plan, PlanType, TerminatorKind, Unwind};
use incan_driver::invocation_inputs::{InvocationInputs, InvocationScope};
use incan_driver::unit::{UnitDescription, UnitKind};
use incan_mir_plan_native::{
    AdmittedDefinition, Local, LoweringEvent, NATIVE_DEFINITIONS, NativeInterface, PlanFunctionRecord,
    PlanModuleFunction, PlanModuleValue, admitted_definitions_filename, decode_lowering_event,
    decode_plan_function_record, decode_plan_module, decode_product, encode_admitted_definitions,
    encode_lowering_event, encode_native_interface, encode_plan_function_record, encode_plan_module, encode_product,
    encode_record_plan, native_interface_filename, plan_function_digest, source_span,
};
use incan_mir_plan_native::{Constant, Operand, OperandKind, RvalueKind, assign, block, place};
use internal_models_native::scalar_definition_roster::{SCALAR_DEFINITION_ROSTER, encode_scalar_definition_roster};
use rustc_driver::{Callbacks as RustcCallbacks, Compilation};
use rustc_hir::def::DefKind;
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use std::sync::Arc;

/// Drive two real native query demands after the production callbacks finish preflight.
struct OrderedProducts {
    native: Callbacks,
    order: [&'static str; 2],
    bodies: std::collections::BTreeMap<String, std::sync::Weak<incan_mir_plan_native::PositionedFunction>>,
    witnessed: bool,
}

impl OrderedProducts {
    /// Demand the stock constructor and its injected callback while the lifted evaluator is a separate owner.
    fn request_environment(reader: &PlanReader, tcx: TyCtxt<'_>) {
        let constructor = reader
            .item(tcx, "factory")
            .and_then(|item| item.as_local())
            .unwrap_or_else(|| tcx.dcx().fatal("missing the closure constructor"));
        let callback = tcx
            .hir_body_owners()
            .find(|owner| {
                tcx.def_kind(*owner) == DefKind::Closure
                    && tcx.parent(owner.to_def_id()).as_local() == Some(constructor)
            })
            .unwrap_or_else(|| tcx.dcx().fatal("missing the injected closure body"));
        let _ = tcx.mir_built(constructor);
        let _ = tcx.mir_built(callback);
    }
}

impl RustcCallbacks for OrderedProducts {
    /// Install the production query providers and the prepared reader.
    fn config(&mut self, config: &mut interface::Config) {
        self.native.config(config);
    }

    /// Inject the same declarations for both demand orders.
    fn after_crate_root_parsing(
        &mut self,
        compiler: &interface::Compiler,
        krate: &mut rustc_ast::Crate,
    ) -> Compilation {
        self.native.after_crate_root_parsing(compiler, krate)
    }

    /// Observe ownership at each actual MIR allocation boundary, before rustc can ask for the next body.
    fn after_expansion(&mut self, compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        let outcome = self.native.after_expansion(compiler, tcx);
        let reader = active_plan().unwrap_or_else(|error| tcx.dcx().fatal(error.to_string()));
        assert!(
            reader.preflight_products().is_empty(),
            "native preflight still owns the executable frames"
        );
        let observe = |name| -> Result<_, String> {
            let def = reader
                .item(tcx, name)
                .and_then(|def| def.as_local())
                .ok_or_else(|| format!("missing compiler definition {name}"))?;
            let body = self
                .bodies
                .get(name)
                .ok_or_else(|| format!("owner {name} has no pending body"))?;
            if body.upgrade().is_none() {
                return Err(format!("owner {name} released its pending body before MIR"));
            }
            Ok((def, body))
        };
        let (first, first_body) = observe(self.order[0]).unwrap_or_else(|error| tcx.dcx().fatal(error));
        let (second, second_body) = observe(self.order[1]).unwrap_or_else(|error| tcx.dcx().fatal(error));
        if self.order[0] == "answer" {
            Self::request_environment(&reader, tcx);
            assert!(
                first_body.upgrade().is_some(),
                "the native callback took its lifted evaluator"
            );
        }
        let _ = tcx.mir_built(first);
        assert!(
            first_body.upgrade().is_none(),
            "rustc holds MIR but the first product is still live"
        );
        assert!(
            second_body.upgrade().is_some(),
            "the independent product was opened before its request"
        );
        if self.order[1] == "answer" {
            Self::request_environment(&reader, tcx);
            assert!(
                second_body.upgrade().is_some(),
                "the native callback took its lifted evaluator"
            );
        }
        let _ = tcx.mir_built(second);
        assert!(
            second_body.upgrade().is_none(),
            "the second product outlived its MIR allocation"
        );
        self.witnessed = true;
        outcome
    }

    /// Keep production analysis and code generation for the compared library.
    fn after_analysis(&mut self, compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        self.native.after_analysis(compiler, tcx)
    }
}

/// Form two independent scalar owners and a closure constructor whose injected callback calls one of them.
fn lease_test_plan(file: &std::path::Path) -> Plan {
    let span = incan_mir_plan_native::source_span(&file.to_string_lossy(), 1, 1);
    let captured = Parameter {
        name: "captured".into(),
        ty: PlanType::Int,
        span: span.clone(),
    };
    let mut functions: Vec<_> = [("answer", 42), ("independent", 7)]
        .into_iter()
        .map(|(name, value)| {
            let statement = assign(
                place(0, &span),
                RvalueKind::Use(Operand {
                    kind: OperandKind::Literal(Constant::Int(value)),
                    span: span.clone(),
                }),
                &span,
            );
            let mut function = Function::new(
                name.into(),
                Vec::new(),
                PlanType::Int,
                vec![Local {
                    ty: PlanType::Int,
                    span: span.clone(),
                }],
                vec![block(vec![statement], TerminatorKind::Return, &span)],
                span.clone(),
            );
            if name == "answer" {
                function.parameters.push(captured.clone());
                function.locals.push(Local {
                    ty: PlanType::Int,
                    span: span.clone(),
                });
            }
            function
        })
        .collect();
    let callable = PlanType::Closure(vec![PlanType::Int]);
    let constructor = TerminatorKind::Call(
        Callee {
            kind: CalleeKind::ClosureBody("answer".into(), 1),
            span: span.clone(),
        },
        vec![Operand {
            kind: OperandKind::Copy(place(1, &span)),
            span: span.clone(),
        }],
        place(0, &span),
        1,
        Unwind::Continue,
    );
    functions.push(Function::new(
        "factory".into(),
        vec![captured],
        callable.clone(),
        vec![
            Local {
                ty: callable,
                span: span.clone(),
            },
            Local {
                ty: PlanType::Int,
                span: span.clone(),
            },
        ],
        vec![
            block(Vec::new(), constructor, &span),
            block(Vec::new(), TerminatorKind::Return, &span),
        ],
        span.clone(),
    ));
    Plan::new(Vec::new(), Vec::new(), functions, Vec::new(), span)
}

/// Check real MIR allocation retires only the named owner and preserves bytes in either request order.
#[test]
fn native_products_release_at_mir_allocation_in_either_request_order() -> Result<(), Box<dyn std::error::Error>> {
    let _compilation = COMPILATION.lock().map_err(|error| error.to_string())?;
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let directory = tempfile::tempdir()?;
    let native_report = directory.path().join("native.tsv");
    let _settings = InvocationScope::enter(InvocationInputs {
        oven: String::new(),
        temporary: directory.path().to_string_lossy().into_owned(),
        environment: [(
            "INCAN_NATIVE_PLAN_REPORT".into(),
            native_report.to_string_lossy().into_owned(),
        )]
        .into(),
    });
    let source = directory.path().join("source.incn");
    std::fs::write(
        &source,
        "def answer(captured: int) -> int:\n    return 42\n\ndef independent() -> int:\n    return 7\n",
    )?;
    let description = crate::adapter::tests::describe_native_fixture(&source, "release")?;
    let unit = UnitDescription::parse(&description, &source).map_err(|why| why.message)?;
    let dependencies = crate::frontend::dependencies(&unit, &[])?;
    let output = directory.path().join("liblease_orders.rlib");
    let report = directory.path().join("records");
    std::fs::create_dir(&report)?;
    let args = compilation_arguments(
        "lease_orders",
        &output,
        &identity,
        UnitKind::Library,
        false,
        &dependencies.externs,
        "2024",
        super::super::SYNTHETIC_SOURCE_NAME,
    );
    let mut previous = None;
    for order in [["answer", "independent"], ["independent", "answer"]] {
        let plan = lease_test_plan(&source);
        let names: Vec<_> = plan.functions.iter().map(|frame| frame.name.as_str()).collect();
        std::fs::write(report.join(NATIVE_DEFINITIONS), definitions(&names)?)?;
        let bodies = plan
            .functions
            .iter()
            .map(|frame| (frame.name.clone(), Arc::downgrade(&frame.share_body())))
            .collect();
        let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
        super::super::validate_compile_plan(&plan, &indexes, UnitKind::Library, "lease_orders")?;
        let mut requirements = crate::native_requirements::NativeRequirements::from_plan(&plan);
        let mut reader = PlanReader::for_unit(
            plan,
            indexes,
            std::mem::take(&mut requirements.injected_bodies),
            Some(&report),
            Vec::new(),
            false,
        )?;
        assert!(reader.has_record_inputs(), "the request-order test lost tracked inputs");
        reader.issue_query_inputs()?;
        let mut callbacks = OrderedProducts {
            native: Callbacks {
                features: Vec::new(),
                library_facades: Default::default(),
                search: crate::native_search::dependencies(&dependencies.externs, &dependencies.directories),
                shared: Vec::new(),
                development: false,
                loaded: Vec::new(),
                timing: crate::native_timing::Timing::requested(),
                rustc_started: std::time::Instant::now(),
                codegen_started: None,
                completed_objects: None,
                partition: false,
                reader: Some(Arc::new(reader)),
                requirements: Arc::new(requirements),
                plan_report: None,
                external_verification: external_verification::VerifiedExternals::empty(),
                macro_selection: None,
                deferred: None,
                native_trace: None,
            },
            order,
            bodies,
            witnessed: false,
        };
        rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks))
            .map_err(|_| "native body request order test did not compile")?;
        assert!(callbacks.witnessed);
        let produced = std::fs::read(&output)?;
        let reported = std::fs::read(&native_report)?;
        assert!(reported.starts_with(b"incan-native-plan-report\t2\nplan-postcard\t"));
        if let Some((expected_artifact, expected_report)) = &previous {
            assert_eq!(
                &produced, expected_artifact,
                "native artifact changed with body request order"
            );
            assert_eq!(
                &reported, expected_report,
                "native Plan report changed with body request order"
            );
        }
        previous = Some((produced, reported));
    }
    Ok(())
}

thread_local! {
    static ACTIVE_FUNCTION_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count each membership comparison on the native definition admission route.
pub(super) fn record_active_function_probe() {
    ACTIVE_FUNCTION_PROBES.with(|probes| probes.set(probes.get() + 1));
}

/// Create body-free function declarations for the positions named by the fixture.
fn plan(names: &[&str]) -> Plan {
    let span = source_span("reader.incn", 1, 1);
    let functions = names
        .iter()
        .map(|name| {
            Function::new(
                (*name).into(),
                Vec::new(),
                PlanType::Unit,
                Vec::new(),
                Vec::new(),
                span.clone(),
            )
        })
        .collect();
    Plan::new(Vec::new(), Vec::new(), functions, Vec::new(), span)
}

/// Open the fixture with the same declaration lookup as an ordinary compilation.
fn fixture_reader(
    plan: Plan,
    report: &std::path::Path,
    compact: Vec<AdmittedDefinition>,
) -> Result<PlanReader, String> {
    let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
    PlanReader::for_unit(plan, indexes, Default::default(), Some(report), compact, false)
}

/// Encode each named placeholder as an independently admitted definition.
fn definitions(names: &[&str]) -> Result<Vec<u8>, String> {
    let listed: Vec<AdmittedDefinition> = names
        .iter()
        .map(|name| AdmittedDefinition {
            function: (*name).into(),
            identity: (*name).into(),
            key: "content".into(),
            digest: format!("sha256:{name}"),
        })
        .collect();
    encode_admitted_definitions(&listed)
}

/// A unit without a native-interface record still gives every function its record input when the report's native
/// definitions name them all. A partial report stays an ordinary compilation. When an interface is present,
/// the reader requires a nonempty encoded plan before selecting the same definition inputs.
#[test]
fn native_definitions_give_every_function_an_input_without_an_interface() -> Result<(), Box<dyn std::error::Error>> {
    let report = tempfile::tempdir()?;
    std::fs::write(report.path().join("unselected.event"), b"unrelated report data")?;
    let names = ["main", "__incan_closure_main_0"];
    std::fs::write(report.path().join(NATIVE_DEFINITIONS), definitions(&names)?)?;
    ACTIVE_FUNCTION_PROBES.set(0);
    let reader = fixture_reader(plan(&names), report.path(), Vec::new())?;
    assert_eq!(
        ACTIVE_FUNCTION_PROBES.replace(0),
        names.len(),
        "native admission must make one indexed membership probe per definition"
    );
    assert!(reader.has_record_inputs());
    assert!(names.iter().all(|name| reader.function_input(name).is_some()));
    std::fs::write(report.path().join(NATIVE_DEFINITIONS), definitions(&names[..1])?)?;
    let partial = fixture_reader(plan(&names), report.path(), Vec::new())?;
    assert!(!partial.has_record_inputs());

    // Restore complete definition coverage and exercise the separate interface admission.
    std::fs::write(report.path().join(NATIVE_DEFINITIONS), definitions(&names)?)?;
    let interface = report.path().join(native_interface_filename());
    std::fs::write(
        &interface,
        encode_native_interface(&NativeInterface { plan: Vec::new() })?,
    )?;
    let refused = fixture_reader(plan(&names), report.path(), Vec::new());
    assert!(matches!(refused, Err(reason) if reason.contains("native-interface record has no encoded plan")));

    let unit = plan(&names);
    let payload = encode_record_plan(&unit)?;
    std::fs::write(&interface, encode_native_interface(&NativeInterface { plan: payload })?)?;
    let reader = fixture_reader(unit, report.path(), Vec::new())?;
    assert!(names.iter().all(|name| reader.function_input(name).is_some()));
    Ok(())
}

/// Issue a compact member and scalar witness through the same codecs used by the current producer.
fn positioned_probe_page(function: &Function) -> Result<Vec<u8>, String> {
    let binary = encode_product(function, &[], &[], &[])?;
    let inputs = vec!["probe_run".to_owned()];
    let requests = Vec::new();
    let digest = plan_function_digest(&binary, &requests)?;
    let key = incan_semantics_core::semantic_digest::semantic_digest(&inputs)
        .map_err(|error| error.to_string())?
        .trim_start_matches("sha256:")
        .to_owned();
    let symbol = "pub::probe::run";
    let product = encode_plan_function_record(&PlanFunctionRecord {
        inputs,
        function: binary,
        requests,
        digest,
    })?;
    let event = encode_lowering_event(&LoweringEvent {
        identity: symbol.to_owned(),
        key: key.clone(),
        function: function.name.clone(),
        product,
        module: "probe".into(),
        ..LoweringEvent::default()
    })?;
    encode_plan_module(&PlanModuleValue {
        module: "probe".into(),
        functions: vec![PlanModuleFunction {
            identity: "checked::probe::run".into(),
            symbol: symbol.to_owned(),
            function: function.name.clone(),
            key,
            event,
        }],
    })
}

/// Admit selected ordinary and synthetic native functions through one indexed reader with either report form.
#[test]
fn compact_members_and_helpers_cover_the_plan_with_both_report_forms() -> Result<(), Box<dyn std::error::Error>> {
    let mut plan = plan(&["__incan_probe_helper", "probe_run"]);
    for function in &mut plan.functions {
        let function = function.make_mut();
        function.locals.push(Local {
            ty: PlanType::Unit,
            span: function.span.clone(),
        });
        function
            .blocks
            .push(block(Vec::new(), TerminatorKind::Return, &function.span));
    }
    let bytes = positioned_probe_page(&plan.functions[1])?;
    let page = decode_plan_module(&bytes)?;
    let [member] = page.functions.as_slice() else {
        return Err("the selected probe fixture must hold one function".into());
    };
    let event = decode_lowering_event(&member.event)?;
    let product = decode_plan_function_record(&event.product)?;
    assert_eq!(event.identity, member.symbol);
    assert_ne!(member.identity, member.symbol);
    let (function, externals) = decode_product(&product.function, &[])?;
    assert!(externals.is_empty());
    assert_eq!(function.name, plan.functions[1].name);
    let compact = AdmittedDefinition {
        function: member.function.clone(),
        identity: member.symbol.clone(),
        key: event.key.clone(),
        digest: product.digest,
    };
    let fingerprint =
        incan_semantics_core::semantic_digest::semantic_digest(&vec![compact.key.clone(), compact.digest.clone()])?;
    let interface = encode_native_interface(&NativeInterface {
        plan: encode_record_plan(&plan)?,
    })?;
    for with_interface in [false, true] {
        let report = tempfile::tempdir()?;
        std::fs::write(
            report.path().join(NATIVE_DEFINITIONS),
            definitions(&["__incan_probe_helper"])?,
        )?;
        if with_interface {
            std::fs::write(report.path().join(native_interface_filename()), &interface)?;
        }
        ACTIVE_FUNCTION_PROBES.set(0);
        let read = |compact| fixture_reader(plan.clone(), report.path(), compact);
        let reader = read(vec![compact.clone()])?;
        let names = ["__incan_probe_helper", "probe_run"];
        let covered = names
            .iter()
            .filter(|name| reader.function_input(name).is_some())
            .count();
        assert_eq!(
            covered, 2,
            "the native reader covered {covered} definitions, expected 2"
        );
        assert_eq!(ACTIVE_FUNCTION_PROBES.replace(0), 2);
        let input = reader
            .function_input("probe_run")
            .ok_or("the selected function has no input")?;
        assert_eq!(input.identity(), "pub::probe::run");
        assert_eq!(input.fingerprint(), fingerprint.trim_start_matches("sha256:"));
        assert_eq!(
            reader
                .preflight_products()
                .iter()
                .map(|function| function.name.as_str())
                .collect::<Vec<_>>(),
            names
        );

        let mut outside = compact.clone();
        outside.function = "outside_active_plan".into();
        assert!(matches!(read(vec![outside]), Err(reason) if reason.contains("outside the active plan")));
        assert!(matches!(
            read(vec![compact.clone(), compact.clone()]),
            Err(reason) if reason.contains("repeats native function")
        ));
        let scalar_path = report.path().join(admitted_definitions_filename());
        let mut scalar = compact.clone();
        scalar.identity = "legacy::probe::run".into();
        std::fs::write(&scalar_path, encode_admitted_definitions(&[scalar])?)?;
        assert!(matches!(
            read(vec![compact.clone()]),
            Err(reason) if reason.contains("repeats compact function")
        ));
        std::fs::write(report.path().join(format!("{}.event", compact.key)), &member.event)?;
        let roster = report.path().join(SCALAR_DEFINITION_ROSTER);
        std::fs::write(
            &roster,
            encode_scalar_definition_roster([(compact.function.as_str(), compact.key.as_str())])?,
        )?;
        let legacy = read(Vec::new())?;
        let input = legacy
            .function_input("probe_run")
            .ok_or("legacy event input was lost")?;
        assert_eq!(input.identity(), "pub::probe::run");
        assert_eq!(input.fingerprint(), fingerprint.trim_start_matches("sha256:"));
        std::fs::remove_file(&scalar_path)?;
        assert!(
            matches!(read(vec![compact.clone()]), Err(reason) if reason.contains("as a changed event")),
            "a changed event superseded an authenticated compact definition"
        );
        std::fs::write(
            &roster,
            encode_scalar_definition_roster([("incorrect-function", compact.key.as_str())])?,
        )?;
        assert!(matches!(
            read(vec![compact.clone()]),
            Err(reason) if reason.contains("does not match the event")
        ));
    }
    Ok(())
}
