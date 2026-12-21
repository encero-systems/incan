//! Lowering's entry points fail with a typed kind that carries Lowering's own text unchanged.

use incan_mir_plan_native::{Plan, source_span};

use crate::{LoweringError, PlanAdmissions, SourceInputs};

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
    for (name, async_) in [("test_sync", false), ("test_async", true), ("test_ignored", false)] {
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
