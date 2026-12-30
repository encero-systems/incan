//! Lowering's entry points fail with a typed kind that carries Lowering's own text unchanged.

use incan_mir_plan_native::{Plan, source_span};

use crate::{LoweringError, PlanAdmissions, SourceInputs};

/// Native entry admission follows each union payload, independently of any standard-library error spelling.
#[test]
fn unit_results_admit_reportable_union_members() {
    use incan_mir_plan_native::{Carrier, EnumDeclaration, EnumVariant, PlanType, carrier_index};
    use incan_semantics_core::body_ir::BodyIrModule;

    let span = source_span("entry.incn", 1, 1);
    let module = BodyIrModule::declarations_only("entry".into());
    let mut union = EnumDeclaration::new(
        "ErrorUnion".into(),
        true,
        vec![
            EnumVariant {
                name: "V0".into(),
                fields: vec![PlanType::Int],
            },
            EnumVariant {
                name: "V1".into(),
                fields: vec![PlanType::String],
            },
        ],
        Vec::new(),
        span.clone(),
    );
    union.member_debug = true;
    let mut result = EnumDeclaration::new(
        "Result".into(),
        true,
        vec![
            EnumVariant {
                name: "Ok".into(),
                fields: vec![PlanType::Unit],
            },
            EnumVariant {
                name: "Err".into(),
                fields: vec![PlanType::Enum(carrier_index(0), "ErrorUnion".into())],
            },
        ],
        Vec::new(),
        span,
    );
    result.carrier = Carrier::Result;
    let mut carriers = vec![union, result];
    let output = PlanType::Enum(carrier_index(1), "Result".into());
    assert!(crate::frame_instances::entry_result(&module, &output, &carriers));
    for error in [
        PlanType::FrozenStr,
        PlanType::FrozenBytes,
        PlanType::TypeToken(vec![PlanType::Int]),
        PlanType::FrozenCollection("FrozenList".into(), vec![PlanType::Int]),
        PlanType::FrozenCollection("FrozenSet".into(), vec![PlanType::Int]),
        PlanType::FrozenCollection("FrozenDict".into(), vec![PlanType::String, PlanType::Int]),
        PlanType::FrozenCollection("FrozenList".into(), vec![PlanType::StaticText]),
        PlanType::FrozenCollection("FrozenList".into(), vec![PlanType::StaticBytes]),
        PlanType::FrozenCollection("FrozenSet".into(), vec![PlanType::StaticText]),
        PlanType::FrozenCollection("FrozenDict".into(), vec![PlanType::StaticText, PlanType::Int]),
    ] {
        carriers[0].variants[1].fields[0] = error;
        assert!(crate::frame_instances::entry_result(&module, &output, &carriers));
    }
    carriers[0].variants[1].fields[0] = PlanType::TypeToken(Vec::new());
    assert!(!crate::frame_instances::entry_result(&module, &output, &carriers));
    carriers[0].variants[1].fields[0] = PlanType::StringRef;
    assert!(!crate::frame_instances::entry_result(&module, &output, &carriers));
    carriers[0].variants[1].fields[0] =
        PlanType::FrozenCollectionRef("FrozenDict".into(), vec![PlanType::StaticText, PlanType::Int]);
    assert!(!crate::frame_instances::entry_result(&module, &output, &carriers));
    carriers[0].variants[1].fields[0] = PlanType::String;
    carriers[1].variants[0].fields[0] = PlanType::Int;
    assert!(crate::frame_instances::entry_result(&module, &output, &carriers));
    for output in [PlanType::Int, output.clone()] {
        let entry = crate::entry_frames::IntegerEntry::new(
            "main".into(),
            "evaluated_main".into(),
            output.clone(),
            source_span("entry.incn", 1, 1),
        );
        assert_eq!(entry.external().path, "incan_native_runtime::finish_integer_entry");
        assert_eq!(entry.external().type_arguments, [output.clone()]);
        assert_eq!(entry.external().parameters, [output.clone()]);
        assert_eq!(entry.external().return_type, PlanType::Unit);
        let lowered = entry.lower();
        assert!(lowered.is_ok_and(|function| function.blocks.len() == 3 && function.return_type == PlanType::Unit));
        let name = String::from("async_evaluator");
        let span = source_span("entry.incn", 1, 1);
        let declared = incan_mir_plan_native::Function::new(name, Vec::new(), output, Vec::new(), Vec::new(), span);
        let async_entry =
            crate::async_::declare_async_entry(crate::async_::AsyncEvaluator::from(&declared), &carriers, "async_main");
        assert!(
            async_entry.is_ok_and(|(entry, _)| entry.external().return_type == PlanType::Unit
                && entry.external().path == "incan_native_runtime::run_integer_future_entry")
        );
    }
    carriers[1].variants[0].fields[0] = PlanType::String;
    assert!(!crate::frame_instances::entry_result(&module, &output, &carriers));

    // An authored call constructs main's future with its ordinary output, without running a process executor.
    let mut asynchronous = super::bodies::empty_body("main");
    asynchronous.is_async = true;
    asynchronous.return_type =
        incan_semantics_core::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int);
    let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
    assert!(
        crate::async_::source_future_storage(&constructors, &module, &asynchronous, &[], &[], false)
            .is_ok_and(|(captures, output)| captures.is_empty() && output == PlanType::Int)
    );
}

/// A unit of an unknown kind is refused, and the refusal renders exactly the text the corpus records for it.
#[test]
fn an_unknown_unit_kind_is_refused_with_its_text() {
    let refused = crate::unit_plan(
        &[],
        &SourceInputs::default(),
        0,
        "binary",
        &mut Vec::new(),
        &mut PlanAdmissions::default(),
    );
    assert!(refused.is_err_and(|error| {
        let text = error.to_string();
        matches!(&error, LoweringError::Refused(reason) if reason == "unsupported unit kind binary")
            && String::from(error) == text
    }));
}

/// A records publication beside a report directory that does not exist is a publication failure that names the
/// directory it could not list.
#[test]
fn a_publication_without_its_report_is_a_publication_failure() {
    let report = std::env::temp_dir()
        .join(format!("incan-lowering-entry-errors-{}", std::process::id()))
        .join("absent");
    let plan = Plan::new(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        source_span("entry.incn", 1, 1),
    );
    let published = crate::publish_plan_records(
        &plan,
        &report.to_string_lossy(),
        &report.to_string_lossy(),
        &PlanAdmissions::default(),
    );
    let listing = format!("cannot list {}: ", report.display());
    assert!(
        published
            .is_err_and(|error| matches!(&error, LoweringError::Publication(reason) if reason.starts_with(&listing)))
    );
}

/// Execute the selected same-module test evaluators in checked roster order, including repeated names and async
/// wrappers.
#[test]
fn selected_test_roster_keeps_checked_order_and_async_wrappers() -> Result<(), String> {
    use incan_mir_plan_native::{Function, PlanType};
    use incan_semantics_core::body_ir::BodyIrModule;
    use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

    use crate::async_::{async_test_name, evaluator_name};
    use crate::body_index::body_index;
    use crate::program_entries::PlanEntries;

    let mut context = BodyIrModule::declarations_only("entry".into());
    for (name, async_) in [
        ("main", false),
        ("test_sync", false),
        ("test_async", true),
        ("test_ignored", false),
    ] {
        let mut body = super::bodies::empty_body(name);
        body.canonical = Some(CanonicalSymbolId::module_declaration(
            vec!["entry".into()],
            name,
            SemanticSourceTargetKind::Function,
            body.span,
        ));
        body.is_async = async_;
        context.bodies.push(body);
    }
    context.program_entrypoints.push(
        context.bodies[0]
            .canonical
            .clone()
            .ok_or("test fixture main has no checked identity")?,
    );
    // Compilation and the refusal census select the same unit kind at their shared layout boundary.
    for kind in ["test", "program", "library"] {
        let constructors = std::sync::Arc::new(crate::native_type_identity::constructor_index(&[]));
        let program = crate::lowering::initial_plan_roots(
            constructors,
            body_index(&context),
            &context,
            "entry.incn",
            &mut Vec::new(),
            &[],
            kind,
            &[],
            true,
            false,
            &mut crate::lowering::Inventories::default(),
            &crate::RecordedLayouts::default(),
            None,
        )?;
        assert_eq!(program.test_unit, kind == "test");
    }
    assert!(crate::program_entries::ordinary_body(
        &context,
        &context.bodies[0],
        &crate::program_entries::no_emitted_frames(),
        "test",
    ));
    let span = source_span("entry.incn", 1, 1);
    let functions = context
        .bodies
        .iter()
        .map(|body| {
            let mut function = Function::new(
                evaluator_name(&context, body),
                Vec::new(),
                PlanType::Unit,
                Vec::new(),
                Vec::new(),
                span.clone(),
            );
            function.is_async = body.is_async;
            function
        })
        .collect();
    let plan = Plan::new(Vec::new(), Vec::new(), functions, Vec::new(), span);
    let tests = ["test_async", "test_sync", "test_async"].map(str::to_owned);
    let plan = PlanEntries::select(&context, &body_index(&context), "entry", "test", &tests)?
        .apply(plan)?
        .ok_or("checked test roster did not produce a plan")?;
    let async_ = async_test_name("test_async");
    assert_eq!(plan.tests, [async_.clone(), "test_sync".into(), async_]);
    Ok(())
}
