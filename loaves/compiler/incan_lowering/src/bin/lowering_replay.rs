//! Replay the golden lowering corpus through this lowering and report byte identity with the reference.
//!
//! Usage: `lowering-replay CORPUS [--case PREFIX] [--show N] [--describe] [--dump DIRECTORY] [--reuse]
//! [--base PREFIX]`. Every case's layout request and lowering calls run in order; each answer is compared with the
//! captured one: refusal text, runtime requests, census lines, published unions and the whole plan's bytes. Where both
//! sides have a plan, every function is compared by name as well. The exit status is 0 only when every compared answer
//! is identical, and a records case's final plan, published as the driver publishes it, leaves the captured publication
//! in its report, file for file. With `INCAN_ENGINE_TRACE` naming a directory, `--reuse` prints the keyed frames each
//! call restored, lowered and kept, or lowered without a product, and `--base` names the case whose bodies an edit is
//! compared with. `--record OUT` writes a copy of the corpus to OUT whose expected product files, report files and
//! publications are this replay's own, each call of a case reading the products its previous call wrote where the
//! reference did; it records nothing, and exits 1, when any call's answer differs from the reference.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use incan_lowering::corpus::{
    Case, Corpus, Outcome, Requirement, Step, initializer_names, produced_initializers,
    product_differs_only_by_initializers, renamed_initializers, report_differs_only_by_initializers,
};
use incan_lowering::corpus_recording::{Recording, recordable};
use incan_lowering::file_access;
use incan_lowering::reuse_proof::{FrameOutcomes, FrameTrace, changed_bodies, check_records_keys};
use incan_lowering::{
    LoweringError, Plan, PlanAdmissions, RefusalPlanning, RuntimeRequirement, SourceInputs, UnitContinuation,
    UnitPlanning, layout_runtime_requirements, program_refusals, publish_plan_records, resume_unit_plan, unit_plan,
};
use sha2::{Digest, Sha256};

/// What a replay prints beyond identity: the keyed frames each call reused or lowered, and a base capture to compare
/// the edited bodies with.
struct Evidence {
    report: bool,
    base: Option<Case>,
    /// A recording in progress: each case's copy and every call answer that differed from its reference.
    recording: Option<Recording>,
}

#[derive(Default)]
struct Tally {
    cases: usize,
    case_faults: usize,
    layouts: usize,
    layouts_identical: usize,
    steps: usize,
    steps_identical: usize,
    plans: usize,
    plans_identical: usize,
    functions: usize,
    functions_identical: usize,
    /// Per-declaration product files the reference wrote, and how many this lowering wrote identically.
    products: usize,
    products_identical: usize,
    reports: usize,
    reports_identical: usize,
    renamed_plans: usize,
    products_renamed: usize,
    reports_renamed: usize,
    publications_renamed: usize,
    renamed_names: usize,
    publications: usize,
    publications_identical: usize,
    publication_files: usize,
    publication_files_identical: usize,
    by_call: BTreeMap<String, (usize, usize)>,
    mismatches: Vec<String>,
}

/// Convert a runtime requirement to its corpus form, the span as postcard bytes (empty when it does not encode).
fn requirement(value: &RuntimeRequirement) -> Requirement {
    Requirement {
        canonical: value.canonical.clone(),
        path: value.path.clone(),
        span: postcard::to_allocvec(&value.span).unwrap_or_default(),
    }
}

/// Convert a planning answer to its comparable corpus outcome, keeping a refusal as the text Lowering refused with and
/// a complete plan as postcard bytes, and storing the retained continuation in `continuation` when the unit asks for
/// runtime declarations.
fn outcome(result: Result<UnitPlanning, LoweringError>, continuation: &mut Option<UnitContinuation>) -> Outcome {
    match result {
        Err(refusal) => Outcome::Refused(refusal.to_string()),
        Ok(UnitPlanning::NeedsRuntime(retained, requirements)) => {
            *continuation = Some(retained);
            Outcome::NeedsRuntime(requirements.iter().map(requirement).collect())
        }
        Ok(UnitPlanning::Complete(plan)) => Outcome::Complete(
            plan.as_ref()
                .map(|plan| postcard::to_allocvec(plan).unwrap_or_default()),
        ),
    }
}

/// Summarize an outcome for mismatch and describe lines: the refusal text, or the size of the request, plan or census.
fn short(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Refused(message) => format!("refused: {message}"),
        Outcome::NeedsRuntime(requirements) => format!("needs {} runtime declarations", requirements.len()),
        Outcome::Complete(Some(plan)) => format!("plan of {} bytes", plan.len()),
        Outcome::Complete(None) => "no entry".to_owned(),
        Outcome::Census(lines) => format!("census of {} lines", lines.len()),
    }
}

/// Compare two plans function by function, by name and first occurrence.
fn compare_functions(expected: &[u8], actual: &[u8], tally: &mut Tally) {
    let Ok(expected) = postcard::from_bytes::<Plan>(expected) else {
        tally.mismatches.push("reference plan does not decode".into());
        return;
    };
    let actual: Option<Plan> = postcard::from_bytes(actual).ok();
    let mut produced: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    if let Some(actual) = &actual {
        for function in &actual.functions {
            produced
                .entry(function.name.clone())
                .or_insert_with(|| postcard::to_allocvec(function).unwrap_or_default());
        }
    }
    for function in &expected.functions {
        tally.functions += 1;
        let bytes = postcard::to_allocvec(function).unwrap_or_default();
        if produced.get(&function.name) == Some(&bytes) {
            tally.functions_identical += 1;
        }
    }
}

/// Count the captured files of a directory and how many exist here with identical bytes.
fn compare_directory(corpus: &Corpus, expected: &[(String, String)], directory: &Path) -> (usize, usize) {
    let (count, same, _) = differing_files(corpus, expected, directory);
    (count, same)
}

/// Count the captured files of a directory and how many exist here with identical bytes, keeping each pair that
/// exists on both sides but differs.
fn differing_files(
    corpus: &Corpus,
    expected: &[(String, String)],
    directory: &Path,
) -> (usize, usize, Vec<(String, Vec<u8>, Vec<u8>)>) {
    let mut same = 0;
    let mut differing = Vec::new();
    for (name, digest) in expected {
        if let (Ok(want), Ok(have)) = (corpus.blob(digest), std::fs::read(directory.join(name))) {
            if want == have {
                same += 1;
            } else {
                differing.push((name.clone(), want, have));
            }
        }
    }
    (expected.len(), same, differing)
}

/// A case's private product and report directories. As in the driver's request, every call of a case shares them: a
/// call's products are restored over the directory as it read them, and the report is emptied once, for the case.
struct StepDirectories {
    products: PathBuf,
    report: PathBuf,
    admissions: PlanAdmissions,
    /// The produced module initializer names the reference products a case restores are renamed to.
    names: BTreeMap<i64, String>,
    /// A recording call reads the products its previous call wrote, as the reference's did, instead of restoring them.
    chained: bool,
}

/// Prepare the product and report directories and their admission state for one replay case.
fn case_directories(scratch: &Path) -> Result<StepDirectories, String> {
    let root = scratch.join("case");
    if root.exists() {
        file_access::remove_dir(&root)?;
    }
    let directories = StepDirectories {
        products: root.join("products"),
        report: root.join("report"),
        admissions: PlanAdmissions::default(),
        names: BTreeMap::new(),
        chained: false,
    };
    file_access::create_dir(&directories.products)?;
    file_access::create_dir(&directories.report)?;
    Ok(directories)
}

/// The produced module initializer names of a case's final plan, from one replay of its steps.
fn prepass_names(corpus: &Corpus, case: &Case, scratch: &Path) -> Result<BTreeMap<i64, String>, String> {
    let mut directories = case_directories(scratch)?;
    let mut continuation = None;
    let mut names = BTreeMap::new();
    for step in &case.steps {
        let (actual, _) = replay_step(corpus, step, &mut directories, &mut continuation)?;
        if let Outcome::Complete(Some(plan)) = &actual {
            names = produced_initializers(plan)?;
        }
    }
    Ok(names)
}

/// Recreate a captured invocation with the replay's own output paths and no linked storage exports.
fn inputs(corpus: &Corpus, step: &Step, directories: &StepDirectories) -> Result<SourceInputs, String> {
    let scalar_products = match &step.scalar_products {
        Some(_) => {
            if !directories.chained {
                corpus.reset_renamed(&step.products_before, &directories.products, &directories.names)?;
            }
            Some(directories.products.to_string_lossy().into_owned())
        }
        None => None,
    };
    Ok(SourceInputs {
        sources: corpus.texts(&step.sources)?,
        files: step.files.clone(),
        tests: step.tests.clone(),
        package_versions: step.package_versions.clone(),
        overflow_checks: step.overflow_checks,
        scalar_products,
        scalar_bodies: step.scalar_bodies.clone(),
        linked_native_crates: Default::default(),
        open_native_layouts: false,
        member_owners: Default::default(),
        linked_static_exports: Default::default(),
        record_report: step
            .record_report
            .as_ref()
            .map(|_| directories.report.to_string_lossy().into_owned()),
        recorded_layouts: Default::default(),
        dependency_diagnostics: Default::default(),
    })
}

/// Run one captured call with the case's retained continuation and settled admissions.
fn replay_step(
    corpus: &Corpus,
    step: &Step,
    directories: &mut StepDirectories,
    continuation: &mut Option<UnitContinuation>,
) -> Result<(Outcome, Vec<incan_semantics_core::body_ir::NativeUnionDeclaration>), String> {
    let modules = corpus.modules(&step.modules)?;
    let inputs = inputs(corpus, step, directories)?;
    let mut unions = Vec::new();
    let answer = match step.call.as_str() {
        "unit" => outcome(
            unit_plan(
                &modules,
                &inputs,
                step.entry,
                &step.kind,
                &mut unions,
                &mut directories.admissions,
            ),
            continuation,
        ),
        "resume" => match continuation.take() {
            Some(retained) => outcome(
                resume_unit_plan(retained, &modules, &inputs, step.entry, &step.kind, &mut unions),
                continuation,
            ),
            None => Outcome::Refused("replay: no retained continuation to resume".into()),
        },
        "census" => match program_refusals(
            &modules,
            &inputs,
            step.entry,
            step.progress,
            &step.selection,
            &step.kind,
        ) {
            RefusalPlanning::Complete(lines) => Outcome::Census(lines),
            RefusalPlanning::NeedsRuntime(requirements) => {
                Outcome::NeedsRuntime(requirements.iter().map(requirement).collect())
            }
        },
        other => return Err(format!("unknown call {other}")),
    };
    Ok((answer, unions))
}

#[allow(clippy::too_many_arguments)]
/// Compare one captured case's plans, record files, and final publication against the corpus.
fn replay_case(
    corpus: &Corpus,
    name: &str,
    case: &Case,
    scratch: &Path,
    tally: &mut Tally,
    evidence: &Evidence,
    recorded: &mut Vec<RecordedStep>,
    differences: &mut Vec<String>,
) -> Result<(), String> {
    tally.cases += 1;
    let mut trace = if evidence.report { FrameTrace::open() } else { None };
    if evidence.report && trace.is_none() {
        return Err("--reuse needs INCAN_ENGINE_TRACE naming a directory".into());
    }
    if !case.faults.is_empty() {
        tally.case_faults += 1;
        tally
            .mismatches
            .push(format!("{name}: capture faults {:?}", case.faults));
    }
    replay_layouts(corpus, name, case, tally)?;
    let mut continuation = None;
    let mut directories = case_directories(scratch)?;
    // A case restoring reference products written with slot-named module initializers is lowered once first, to learn
    // the produced names those products are renamed to before the case is replayed from empty directories.
    if !evidence.report && corpus.restores_slot_names(case) {
        let names = prepass_names(corpus, case, scratch)?;
        directories = case_directories(scratch)?;
        directories.names = names;
    }
    let mut published: Option<(Vec<u8>, Vec<u8>)> = None;
    let mut renamed_products: Vec<(String, Vec<u8>, Vec<u8>)> = Vec::new();
    let mut renamed_reports: Vec<(String, Vec<u8>, Vec<u8>)> = Vec::new();
    let mut last_plan: Option<Vec<u8>> = None;
    for (index, step) in case.steps.iter().enumerate() {
        tally.steps += 1;
        directories.chained =
            evidence.recording.is_some() && index > 0 && step.products_before == case.steps[index - 1].products_after;
        let (actual, unions) = replay_step(corpus, step, &mut directories, &mut continuation)?;
        if let Some(cursor) = trace.as_mut() {
            report_reuse(corpus, name, index, step, &cursor.take(), evidence.base.as_ref())?;
        }
        // The reference named module static initializers by slot; this lowering names them by module identity.
        let expected_outcome = renamed_outcome(step, &actual, tally);
        let identical = actual == expected_outcome && unions == step.unions;
        if let Some(recording) = &evidence.recording {
            recorded.push(RecordedStep::read(recording, step, &directories)?);
            if !identical {
                differences.push(format!("{name} step {index} ({})", step.call));
            }
        }
        if step.scalar_products.is_some() {
            let (expected, same, differing) = differing_files(corpus, &step.products_after, &directories.products);
            renamed_products.extend(differing);
            tally.products += expected;
            tally.products_identical += same;
        }
        if step.record_report.is_some() {
            let (expected, same, differing) = differing_files(corpus, &step.report_after, &directories.report);
            renamed_reports.extend(differing);
            tally.reports += expected;
            tally.reports_identical += same;
        }
        let entry = tally.by_call.entry(step.call.clone()).or_default();
        entry.0 += 1;
        if identical {
            entry.1 += 1;
            tally.steps_identical += 1;
        } else {
            let union_note = union_difference(&step.unions, &unions);
            tally.mismatches.push(format!(
                "{name} step {index} ({}): expected {}; got {}{union_note}",
                step.call,
                short(&step.outcome),
                short(&actual)
            ));
        }
        if let (Outcome::Complete(Some(expected)), Outcome::Complete(Some(reference))) =
            (&expected_outcome, &step.outcome)
        {
            tally.plans += 1;
            match &actual {
                Outcome::Complete(Some(produced)) => {
                    last_plan = Some(produced.clone());
                    if step.record_report.is_some() {
                        published = Some((reference.clone(), produced.clone()));
                    }
                    if produced == expected {
                        tally.plans_identical += 1;
                    } else {
                        write_difference(name, index, expected, produced);
                    }
                    compare_functions(expected, produced, tally);
                }
                _ => compare_functions(expected, &[], tally),
            }
        }
    }
    if let Some((expected, produced)) = published {
        compare_publication(
            corpus,
            name,
            &expected,
            &produced,
            &directories,
            tally,
            evidence.recording.as_ref(),
        )?;
    }
    compare_renamed(name, last_plan.as_deref(), renamed_products, renamed_reports, tally)
}

/// Compare a case's recorded layout runtime requests with those its modules produce now.
fn replay_layouts(corpus: &Corpus, name: &str, case: &Case, tally: &mut Tally) -> Result<(), String> {
    if case.layout_modules.is_empty() {
        return Ok(());
    }
    tally.layouts += 1;
    let modules = corpus.modules(&case.layout_modules)?;
    let actual: Vec<Requirement> = layout_runtime_requirements(&modules, case.layout_file.clone())
        .iter()
        .map(requirement)
        .collect();
    if actual == case.layout {
        tally.layouts_identical += 1;
    } else {
        tally.mismatches.push(format!("{name}: layout requests differ"));
    }
    Ok(())
}

/// The reference outcome with its slot-named module initializers renamed to the produced module identities.
fn renamed_outcome(step: &Step, actual: &Outcome, tally: &mut Tally) -> Outcome {
    match (&step.outcome, actual) {
        (Outcome::Complete(Some(expected)), Outcome::Complete(Some(produced))) => {
            match renamed_initializers(expected, produced) {
                Some((renamed, count)) => {
                    tally.renamed_plans += 1;
                    tally.renamed_names += count;
                    Outcome::Complete(Some(renamed))
                }
                None => step.outcome.clone(),
            }
        }
        _ => step.outcome.clone(),
    }
}

/// How a step's produced native unions differ from the expected ones, for its mismatch line; empty when they agree.
fn union_difference(
    expected: &[incan_semantics_core::body_ir::NativeUnionDeclaration],
    unions: &[incan_semantics_core::body_ir::NativeUnionDeclaration],
) -> String {
    if unions == expected {
        String::new()
    } else {
        let first = unions.iter().zip(expected).position(|(left, right)| left != right);
        format!(
            "; unions expected {} ({} distinct) got {}, first difference at {first:?}: expected {:?} got {:?}",
            expected.len(),
            expected
                .iter()
                .map(|union| format!("{:?}", union.ty))
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            unions.len(),
            expected
                .iter()
                .take(4)
                .map(|union| format!("{:?}/{}", union.ty, union.rust_item))
                .collect::<Vec<_>>(),
            unions
                .iter()
                .take(4)
                .map(|union| format!("{:?}/{}", union.ty, union.rust_item))
                .collect::<Vec<_>>()
        )
    }
}

/// Require each product and report file that differs from the reference to differ only in the renamed initializers.
/// A final plan that does not decode fails the case, since its initializer names cannot be read.
fn compare_renamed(
    name: &str,
    last_plan: Option<&[u8]>,
    renamed_products: Vec<(String, Vec<u8>, Vec<u8>)>,
    renamed_reports: Vec<(String, Vec<u8>, Vec<u8>)>,
    tally: &mut Tally,
) -> Result<(), String> {
    // A product the reference wrote with slot-named module initializers must differ in those names alone.
    let names = last_plan.map(produced_initializers).transpose()?.unwrap_or_default();
    for (file, expected, produced) in renamed_products {
        if !names.is_empty() && product_differs_only_by_initializers(&expected, &produced, &names) {
            tally.products_renamed += 1;
        } else {
            tally
                .mismatches
                .push(format!("{name}: product {file} differs beyond the initializer rename"));
        }
    }
    for (file, expected, produced) in renamed_reports {
        if !names.is_empty() && report_differs_only_by_initializers(&file, &expected, &produced, &names) {
            tally.reports_renamed += 1;
        } else {
            tally.mismatches.push(format!(
                "{name}: report file {file} differs beyond the initializer rename"
            ));
        }
    }
    Ok(())
}

/// Publish a records case's final plan as the driver does and compare the report with the captured publication, file
/// by file: the same names and the same bytes, and nothing else.
fn compare_publication(
    corpus: &Corpus,
    name: &str,
    expected: &[u8],
    produced: &[u8],
    directories: &StepDirectories,
    tally: &mut Tally,
    recording: Option<&Recording>,
) -> Result<(), String> {
    let digest = hex::encode(Sha256::digest(expected));
    let Some(mut captured) = corpus.publication(&digest)? else {
        return Ok(());
    };
    tally.publications += 1;
    let plan: Plan = postcard::from_bytes(produced)
        .map_err(|error| format!("cannot decode the produced plan of {name}: {error}"))?;
    if let Err(refusal) = publish_plan_records(
        &plan,
        &directories.products.to_string_lossy(),
        &directories.report.to_string_lossy(),
        &directories.admissions,
    ) {
        tally.mismatches.push(format!("{name}: publication refused: {refusal}"));
        return Ok(());
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for path in file_access::read_dir(&directories.report)? {
        if path.is_file()
            && path
                .file_name()
                .is_none_or(|name| name != incan_lowering::INTERFACE_COST)
        {
            let bytes = file_access::read_file(&path)?;
            files.push((
                path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                bytes,
            ));
        }
    }
    files.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    captured.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    if let Some(recording) = recording {
        recording.write_publication(&digest, &files)?;
    }
    let names = OnceCell::new();
    let comparison = compare_publication_files(&captured, &files, |name, want, have| {
        let names = names.get_or_init(|| initializer_names(&plan));
        !names.is_empty() && report_differs_only_by_initializers(name, want, have, names)
    });
    tally.publication_files += captured.len();
    tally.publication_files_identical += comparison.identical;
    if comparison.identical == captured.len() && files.len() == captured.len() {
        tally.publications_identical += 1;
    } else if comparison.renamed_only {
        tally.publications_renamed += 1;
    } else {
        let captured: Vec<_> = captured.iter().map(|(name, _)| name.as_str()).collect();
        let published: Vec<_> = files.iter().map(|(name, _)| name.as_str()).collect();
        let differing = comparison.differing;
        tally.mismatches.push(format!(
            "{name}: publication differs: captured {captured:?}, published {published:?}, differing {differing:?}"
        ));
    }
    Ok(())
}

/// The result of comparing each captured file with its produced counterpart by name.
struct PublicationComparison<'a> {
    identical: usize,
    renamed_only: bool,
    differing: Vec<&'a str>,
}

/// Walk both name-ordered inventories once. The rename comparison is needed only for a paired change that can
/// still leave the complete publication equivalent.
fn compare_publication_files<'a>(
    captured: &'a [(String, Vec<u8>)],
    produced: &[(String, Vec<u8>)],
    renamed: impl Fn(&str, &[u8], &[u8]) -> bool,
) -> PublicationComparison<'a> {
    let mut comparison = PublicationComparison {
        identical: 0,
        renamed_only: captured.len() == produced.len(),
        differing: Vec::new(),
    };
    let mut produced = produced.iter().peekable();
    for (name, want) in captured {
        while produced.next_if(|(current, _)| current < name).is_some() {
            comparison.renamed_only = false;
        }
        let Some((_, have)) = produced.next_if(|(current, _)| current == name) else {
            comparison.renamed_only = false;
            comparison.differing.push(name);
            continue;
        };
        if want == have {
            comparison.identical += 1;
        } else {
            comparison.differing.push(name);
            comparison.renamed_only = comparison.renamed_only && renamed(name, want, have);
        }
    }
    comparison
}

/// Output inventory changes observed while replaying a step against its original capture.
struct RecordedStep {
    chained: bool,
    products: Option<Vec<(String, String)>>,
    report: Option<Vec<(String, String)>>,
}

impl RecordedStep {
    /// Record the files the replay actually left for the directories selected by this step.
    fn read(recording: &Recording, step: &Step, directories: &StepDirectories) -> Result<Self, String> {
        Ok(Self {
            chained: directories.chained,
            products: step
                .scalar_products
                .as_ref()
                .map(|_| recording.files(&directories.products))
                .transpose()?,
            report: step
                .record_report
                .as_ref()
                .map(|_| recording.files(&directories.report))
                .transpose()?,
        })
    }

    /// Apply captured differences in order so chained steps name the preceding recorded products.
    fn apply(self, case: &mut Case, index: usize) {
        if self.chained {
            case.steps[index].products_before = case.steps[index - 1].products_after.clone();
        }
        if let Some(products) = self.products {
            case.steps[index].products_after = products;
        }
        if let Some(report) = self.report {
            case.steps[index].report_after = report;
        }
    }
}

/// Key every ordinary body of each records call as the lowering keys it and check the products the reference left.
fn check_case_records_keys(corpus: &Corpus, name: &str, case: &Case, scratch: &Path) -> Result<(), String> {
    for (index, step) in case.steps.iter().enumerate() {
        if step.record_report.is_none() || step.call != "unit" {
            continue;
        }
        let directory = scratch.join(format!("records-keys-{index}"));
        if directory.exists() {
            file_access::remove_dir(&directory)?;
        }
        corpus.restore(&step.products_after, &directory)?;
        let modules = corpus.modules(&step.modules)?;
        let directories = StepDirectories {
            products: directory.clone(),
            report: directory.join("report"),
            admissions: PlanAdmissions::default(),
            names: BTreeMap::new(),
            chained: false,
        };
        let inputs = inputs(corpus, step, &directories)?;
        corpus.restore(&step.products_after, &directory)?;
        let products = directory.to_string_lossy().into_owned();
        let report = check_records_keys(&modules, &inputs, step.entry, &step.kind, &products)?;
        println!(
            "RECORDS-KEYS {name} step {index}: keyed {}, stored {}, round trips {}, failures {}",
            report.keyed,
            report.stored,
            report.round_trips,
            report.failures.len()
        );
        for (label, file) in &report.stored_products {
            println!("  stored {label} {file}");
        }
        for failure in &report.failures {
            println!("  {failure}");
        }
    }
    Ok(())
}

/// Print which keyed frames one step restored or lowered and, against a base capture of the same unit, which bodies
/// changed: the evidence that an edit lowers only the functions whose Body IR changed.
fn report_reuse(
    corpus: &Corpus,
    name: &str,
    index: usize,
    step: &Step,
    outcomes: &FrameOutcomes,
    base: Option<&Case>,
) -> Result<(), String> {
    println!(
        "REUSE {name} step {index} ({}): {} keyed frames reused, {} lowered and kept, {} lowered without a product, {} restored from module pages",
        step.call,
        outcomes.reused.len(),
        outcomes.lowered.len(),
        outcomes.unkept.len(),
        outcomes.admitted.len()
    );
    for lowered in &outcomes.lowered {
        println!("  lowered {lowered}");
    }
    let Some(before) = base
        .and_then(|case| case.steps.get(index))
        .filter(|before| before.call == step.call)
    else {
        return Ok(());
    };
    let changes = changed_bodies(
        &corpus.modules(&before.modules)?,
        &before.scalar_bodies,
        &corpus.modules(&step.modules)?,
        &step.scalar_bodies,
    );
    let shifted = changes
        .iter()
        .filter(|change| change.base_start.is_some_and(|start| start != change.edited_start))
        .count();
    let witness_only = changes.iter().filter(|change| !change.body_differs).count();
    let meaning = changes.iter().filter(|change| change.meaning_differs).count();
    println!(
        "CHANGED {name} step {index}: {} bodies differ from the base ({meaning} in meaning, {shifted} moved, {witness_only} witness only)",
        changes.len()
    );
    for change in &changes {
        println!(
            "  changed {} in {} at {:?} -> {}{}",
            change.function,
            change.module,
            change.base_start,
            change.edited_start,
            if !change.body_differs {
                " (witness only)"
            } else if change.meaning_differs {
                " (meaning)"
            } else {
                " (positions only)"
            }
        );
    }
    let changed: BTreeSet<&str> = changes.iter().map(|change| change.function.as_str()).collect();
    let ordinary = |entry: &&String| entry.strip_prefix("ordinary ").map(str::to_owned);
    let kept: BTreeSet<String> = outcomes.lowered.iter().filter_map(|entry| ordinary(&entry)).collect();
    let reused: BTreeSet<String> = outcomes
        .reused
        .iter()
        .chain(&outcomes.admitted)
        .filter_map(|entry| ordinary(&entry))
        .collect();
    let kept_unchanged: Vec<&String> = kept.iter().filter(|label| !changed.contains(label.as_str())).collect();
    let changed_reused: Vec<&&str> = changed.iter().filter(|label| reused.contains(**label)).collect();
    println!(
        "KEPT-UNCHANGED {name} step {index}: {} ordinary frames lowered into a new product whose body did not change",
        kept_unchanged.len()
    );
    for label in kept_unchanged {
        println!("  {label}");
    }
    println!(
        "CHANGED-REUSED {name} step {index}: {} changed bodies restored from an earlier product",
        changed_reused.len()
    );
    for label in changed_reused {
        println!("  {label}");
    }
    Ok(())
}

/// With `LOWERING_REPLAY_DIFF` naming a directory, write a differing plan pair there as JSON for reading by hand.
fn write_difference(name: &str, index: usize, expected: &[u8], produced: &[u8]) {
    let Some(directory) = std::env::var_os("LOWERING_REPLAY_DIFF") else {
        return;
    };
    let directory = Path::new(&directory);
    for (label, bytes) in [("expected", expected), ("produced", produced)] {
        let text = postcard::from_bytes::<Plan>(bytes)
            .map_err(|error| format!("cannot decode the {label} plan: {error}"))
            .and_then(|plan| {
                serde_json::to_string_pretty(&plan).map_err(|error| format!("cannot render the {label} plan: {error}"))
            })
            .unwrap_or_else(|error| error);
        let file = directory.join(format!("{}-step-{index}-{label}.json", &name[..12.min(name.len())]));
        if let Err(error) = std::fs::write(&file, text) {
            eprintln!("{}: {error}", file.display());
        }
    }
}

/// Print one case's calls and the shape of each answer without lowering anything.
fn describe_case(corpus: &Corpus, name: &str, case: &Case) {
    println!(
        "case {name}: layout file {}; {} layout requests; {} calls",
        case.layout_file,
        case.layout.len(),
        case.steps.len()
    );
    for (index, step) in case.steps.iter().enumerate() {
        let functions = match &step.outcome {
            Outcome::Complete(Some(bytes)) => postcard::from_bytes::<Plan>(bytes)
                .map(|plan| {
                    format!(
                        "{} functions, {} models, {} enums, {} externals",
                        plan.functions.len(),
                        plan.models.len(),
                        plan.enums.len(),
                        plan.externals.len()
                    )
                })
                .unwrap_or_else(|error| format!("undecodable plan: {error}")),
            _ => String::new(),
        };
        let bodies: usize = corpus
            .modules(&step.modules)
            .map(|modules| modules.iter().map(|module| module.bodies.len()).sum())
            .unwrap_or(0);
        println!(
            "  {index} {} kind {} entry {} modules {} bodies {} products {} before {} after; report {} files; scalar bodies {}: {} {}",
            step.call,
            step.kind,
            step.entry,
            step.modules.len(),
            bodies,
            step.products_before.len(),
            step.products_after.len(),
            step.report_after.len(),
            step.scalar_bodies.len(),
            short(&step.outcome),
            functions
        );
    }
}

/// Write one case's reference plans and input modules as JSON files into `directory`, for reading by hand.
fn dump_case(corpus: &Corpus, case: &Case, directory: &Path) -> Result<(), String> {
    file_access::create_dir(directory)?;
    for (index, step) in case.steps.iter().enumerate() {
        if let Outcome::Complete(Some(bytes)) = &step.outcome {
            let plan: Plan = postcard::from_bytes(bytes)
                .map_err(|error| format!("cannot decode the reference plan of step {index}: {error}"))?;
            let text = serde_json::to_string_pretty(&plan)
                .map_err(|error| format!("cannot render the reference plan of step {index}: {error}"))?;
            file_access::write_file(directory.join(format!("step-{index}-plan.json")), text)?;
        }
        for (position, module) in corpus.modules(&step.modules)?.iter().enumerate() {
            let text = serde_json::to_string_pretty(module)
                .map_err(|error| format!("cannot render module {position} of step {index}: {error}"))?;
            file_access::write_file(directory.join(format!("step-{index}-module-{position}.json")), text)?;
        }
    }
    Ok(())
}

/// The replay's command-line options after the corpus root.
struct Options {
    prefix: String,
    show: usize,
    describe: bool,
    dump: Option<PathBuf>,
    report: bool,
    records_keys: bool,
    base_prefix: Option<String>,
    record: Option<PathBuf>,
}

/// Read the options; an unknown option ends the process with status 2.
fn parse_options(arguments: &[String]) -> Options {
    let mut prefix = String::new();
    let mut show = 20usize;
    let mut describe = false;
    let mut dump: Option<PathBuf> = None;
    let mut report = false;
    let mut records_keys = false;
    let mut base_prefix: Option<String> = None;
    let mut record: Option<PathBuf> = None;
    let mut options = arguments.iter();
    while let Some(option) = options.next() {
        if option == "--describe" {
            describe = true;
            continue;
        }
        if option == "--reuse" {
            report = true;
            continue;
        }
        if option == "--records-keys" {
            records_keys = true;
            continue;
        }
        match (option.as_str(), options.next()) {
            ("--case", Some(value)) => prefix = value.clone(),
            ("--show", Some(value)) => show = value.parse().unwrap_or(20),
            ("--dump", Some(value)) => dump = Some(PathBuf::from(value)),
            ("--base", Some(value)) => base_prefix = Some(value.clone()),
            ("--record", Some(value)) => record = Some(PathBuf::from(value)),
            _ => {
                eprintln!("unknown option {option}");
                std::process::exit(2);
            }
        }
    }
    Options {
        prefix,
        show,
        describe,
        dump,
        report,
        records_keys,
        base_prefix,
        record,
    }
}

/// Print the mismatches, the per-call counts and the totals.
fn print_tally(tally: &Tally, show: usize) {
    for mismatch in tally.mismatches.iter().take(show) {
        println!("MISMATCH {mismatch}");
    }
    for (call, (count, identical)) in &tally.by_call {
        println!("call {call}: {identical} of {count} identical");
    }
    println!(
        "cases {} (capture faults {}); layouts {}/{}; steps {}/{}; plans {}/{}; functions {}/{}; products {}/{}; report files {}/{}; publications {}/{}, files {}/{}",
        tally.cases,
        tally.case_faults,
        tally.layouts_identical,
        tally.layouts,
        tally.steps_identical,
        tally.steps,
        tally.plans_identical,
        tally.plans,
        tally.functions_identical,
        tally.functions,
        tally.products_identical,
        tally.products,
        tally.reports_identical,
        tally.reports,
        tally.publications_identical,
        tally.publications,
        tally.publication_files_identical,
        tally.publication_files
    );
    if tally.renamed_plans > 0 || tally.products_renamed > 0 || tally.reports_renamed > 0 {
        println!(
            "reference module initializers renamed by module identity: {} names in {} plans; differing only by those names: {} products, {} report files, {} publications",
            tally.renamed_names,
            tally.renamed_plans,
            tally.products_renamed,
            tally.reports_renamed,
            tally.publications_renamed
        );
    }
}

/// Run one of the inspection modes on a case instead of replaying it; returns whether a mode was selected.
fn inspected(
    corpus: &Corpus,
    path: &Path,
    name: &str,
    dump: Option<&Path>,
    records_keys: bool,
    describe: bool,
    scratch: &Path,
) -> bool {
    if let Some(directory) = dump {
        if let Err(error) = corpus
            .case(path)
            .map_err(String::from)
            .and_then(|case| dump_case(corpus, &case, &directory.join(name)))
        {
            eprintln!("{name}: {error}");
        }
        return true;
    }
    if records_keys {
        if let Err(error) = corpus
            .case(path)
            .map_err(String::from)
            .and_then(|case| check_case_records_keys(corpus, name, &case, scratch))
        {
            eprintln!("{name}: {error}");
        }
        return true;
    }
    if describe {
        if let Ok(case) = corpus.case(path) {
            describe_case(corpus, name, &case);
        }
        return true;
    }
    false
}

/// Write the recorded cases when every replay agreed; returns the process status.
fn write_recording(recording: &Recording, differences: &[String], recorded: &[(String, Case)]) -> i32 {
    if let Err(refusal) = recordable(differences) {
        eprintln!("{refusal}");
        return 1;
    }
    for (file, case) in recorded {
        if let Err(error) = recording.write_case(file, case) {
            eprintln!("{file}: {error}");
            return 1;
        }
    }
    println!("recorded {} cases", recorded.len());
    0
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let Some(root) = arguments.get(1) else {
        eprintln!(
            "usage: lowering-replay CORPUS [--case PREFIX] [--show N] [--describe] [--dump DIRECTORY] [--reuse [--base PREFIX]]"
        );
        std::process::exit(2);
    };
    let Options {
        prefix,
        show,
        describe,
        dump,
        report,
        records_keys,
        base_prefix,
        record,
    } = parse_options(&arguments[2..]);
    let corpus = Corpus::open(Path::new(root));
    let scratch = std::env::temp_dir().join(format!("lowering-replay-{}", std::process::id()));
    let mut tally = Tally::default();
    let cases = match corpus.cases() {
        Ok(cases) => cases,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let base = base_prefix.and_then(|wanted| {
        cases
            .iter()
            .find(|path| {
                path.file_stem()
                    .is_some_and(|stem| stem.to_string_lossy().starts_with(&wanted))
            })
            .and_then(|path| corpus.case(path).ok())
    });
    let recording = match &record {
        Some(out) => match Recording::create(Path::new(root), out) {
            Ok(recording) => Some(recording),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(2);
            }
        },
        None => None,
    };
    let evidence = Evidence {
        report,
        base,
        recording,
    };
    let mut recorded: Vec<(String, Case)> = Vec::new();
    let mut differences: Vec<String> = Vec::new();
    for path in cases {
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !name.starts_with(&prefix) {
            continue;
        }
        if inspected(&corpus, &path, &name, dump.as_deref(), records_keys, describe, &scratch) {
            continue;
        }
        let result = corpus.case(&path).map_err(String::from).and_then(|mut case| {
            let mut observed = Vec::new();
            replay_case(
                &corpus,
                &name,
                &case,
                &scratch,
                &mut tally,
                &evidence,
                &mut observed,
                &mut differences,
            )?;
            if evidence.recording.is_some() {
                for (index, step) in observed.into_iter().enumerate() {
                    step.apply(&mut case, index);
                }
                let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                recorded.push((file, case));
            }
            Ok(())
        });
        if let Err(error) = result {
            tally.mismatches.push(format!("{name}: replay failed: {error}"));
            differences.push(format!("{name}: replay failed"));
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    print_tally(&tally, show);
    if let Some(recording) = evidence.recording.as_ref() {
        std::process::exit(write_recording(recording, &differences, &recorded));
    }
    let complete = tally.mismatches.is_empty()
        && tally.products_identical + tally.products_renamed == tally.products
        && tally.reports_identical + tally.reports_renamed == tally.reports
        && tally.publications_identical + tally.publications_renamed == tally.publications;
    std::process::exit(if complete { 0 } else { 1 });
}
