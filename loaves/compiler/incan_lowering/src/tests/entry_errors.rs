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
