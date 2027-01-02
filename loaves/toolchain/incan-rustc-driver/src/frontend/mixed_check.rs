//! Check a unit whose Incan sources and own Rust crate form one native crate, in the rustc session its build uses.

use super::{CheckFailure, CheckObservation, Dependencies, Path, RefusalReceipt, UnitDescription, UnitIntake};
use incan_driver::check::{CheckOutput, CheckedBodies};
use incan_frontend::library_manifest::package_internal::MissingProgramEntry;

/// Check the Incan bodies once with the signatures rustc resolved for the unit's own crate, then let rustc analyze
/// the crate with those bodies lowered. No executable or native archive is generated.
///
/// 1. Collect the Incan sources and open the shared session; its private outputs lie beside the dependency evidence the
///    caller asked for. A source-module check collects what that module reaches, under the module's own name, and only
///    its session has the library kind: collected as a library root, the module would claim the name of `lib.incn`.
/// 2. Check the Incan bodies when the crate's headers are resolved, and lower them only if checking passed. A check
///    publishes nothing, so a library's bodies are lowered without the manifest its build would publish.
/// 3. Report a refusal of the Incan check as every check reports it. A refusal of the Rust crate, which rustc has
///    already printed, joins the same report through its request-local collection and is never replayed.
pub(in crate::frontend) fn check_mixed(
    unit: UnitDescription,
    mut dependencies: Dependencies,
    sysroot: &Path,
    resident: bool,
    mut source: crate::adapter::MixedRustSource,
    mut observation: CheckObservation,
) -> Result<(CheckOutput, CheckedBodies), Box<dyn std::error::Error>> {
    // ---- 1. The shared session ----
    let output = source
        .dependencies
        .as_deref()
        .map(Path::new)
        .and_then(Path::parent)
        .ok_or("a check of a unit with its own Rust crate names where its dependency evidence goes")?
        .join("checked");
    let diagnostics = crate::adapter::CollectedDiagnostics::new(source.source.clone());
    let native_name = source.name.clone();
    source.analysis_only = true;
    observation.analyzes_rust = true;
    dependencies.collect_codegraph = false;
    let document = observation.document_module(&unit.source);
    let arguments = [String::new(), native_name.clone()];
    let mut intake = UnitIntake {
        unit,
        output: &output,
        timing: crate::native_timing::Timing::requested(),
        identity: crate::identity::verify(sysroot)?,
        receipt: RefusalReceipt(None),
        dependencies,
        selection: None,
    };
    let sources = match intake.collect_mixed(&native_name, resident, None, document) {
        Ok(sources) => sources,
        Err(failure) => return super::super::checked_report(Err(failure), observation),
    };
    intake.unit.kind = observation.native_analysis_kind(intake.unit.kind);
    let (declarations, mut compiler) = intake.open_mixed(source, &sources)?;
    compiler.collect_diagnostics(diagnostics.clone());
    // ---- 2. The Incan bodies ----
    let mut checked = None;
    // A selected program still needs its authored main. Source-module checks use a library session above, so a
    // missing process entry cannot prevent their Rust bodies from being analyzed.
    let without_main = MissingProgramEntry.to_string();
    let mut entryless = false;
    let analyzed = compiler.compile(declarations, |headers| {
        let (unit, observed) = intake.check_observed(
            resident,
            Some(sources),
            Some(headers),
            Some(native_name),
            None,
            Some(observation),
        );
        let observed = observed.unwrap_or_default();
        let mut unit = match unit {
            Ok(unit) => unit,
            Err(failure) => {
                let message = failure.to_string();
                entryless = matches!(failure, CheckFailure::Refused(_)) && message == without_main;
                checked = Some((if entryless { Ok(()) } else { Err(failure) }, observed));
                return Err(message);
            }
        };
        checked = Some((Ok(()), observed));
        drop(unit.program.manifest.take());
        let prepared = unit
            .prepare_checked_native(&arguments)
            .map_err(|error| error.to_string())
            .inspect_err(|message| entryless = *message == without_main)?;
        Ok(prepared.into_mixed(None))
    });
    // ---- 3. The report ----
    let diagnostics = diagnostics.take();
    let native_failure = if entryless {
        None
    } else {
        analyzed.as_ref().err().map(ToString::to_string)
    };
    match (checked, analyzed) {
        (Some((Err(failure), observed)), _) => {
            super::super::checked_report_with_native(Err(failure), observed, diagnostics, None)
        }
        (Some((Ok(()), observed)), _) => {
            super::super::checked_report_with_native(Ok(()), observed, diagnostics, native_failure)
        }
        (None, Err(refusal)) if diagnostics.is_empty() => Ok((
            CheckOutput::refused(refusal.to_string(), 1, Vec::new()),
            CheckedBodies::default(),
        )),
        (None, Err(_)) => {
            super::super::checked_report_with_native(Ok(()), CheckObservation::default(), diagnostics, native_failure)
        }
        (None, Ok(_)) => Err("the shared Rust session never reached the Incan bodies".into()),
    }
}
