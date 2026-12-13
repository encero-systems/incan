//! Observe rustc query reuse over the authenticated checked inputs of a fresh native process.

use super::{checked_fixture_callbacks, compilation_arguments, issue_fixture};
use crate::adapter::{Callbacks, active_plan};
use incan_driver::unit::UnitKind;
use rustc_driver::{Callbacks as RustcCallbacks, Compilation};
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use std::path::Path;
use std::process::Command;

const EDIT_FIXTURE: &str = "INCAN_CHECKED_MIR_EDIT_TEST_FIXTURE";
const EDIT_SESSION: &str = "INCAN_CHECKED_MIR_EDIT_TEST_SESSION";
const EDIT_CASE: &str =
    "adapter::active_plan::checked_source_tests::edits::checked_native_inputs_reuse_equal_rustc_mir";
const LIBRARY: &str = "libchecked_edits.rlib";
const PLAN_REPORT: &str = "plan-report";

/// Run a native-only activation, opening the same checked record transport as the order fixture.
fn compile_checked_edit(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let session = std::env::var_os(EDIT_SESSION).ok_or("checked fixture has no native session path")?;
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let output = directory.join(LIBRARY);
    let mut args = compilation_arguments(
        "checked_edits",
        &output,
        &identity,
        UnitKind::Library,
        false,
        &[],
        "2024",
        crate::adapter::SYNTHETIC_SOURCE_NAME,
    );
    let session = session.to_str().ok_or("invalid checked fixture session path")?;
    args.extend(["-C".to_owned(), format!("incremental={session}")]);
    let (native, _) = checked_fixture_callbacks(directory)?;
    let mut callbacks = EditQueries(native);
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks))
        .map_err(|_| "checked edit's native session refused")?;
    Ok(())
}

/// Keep the same native callbacks and ensure rustc demands both owners' optimized MIR before sampling.
struct EditQueries(Callbacks);

impl RustcCallbacks for EditQueries {
    /// Install the normal MIR provider and its checked input alias owners.
    fn config(&mut self, config: &mut interface::Config) {
        self.0.config(config);
    }

    /// Declare both checked callable signatures through the normal native declaration producer.
    fn after_crate_root_parsing(
        &mut self,
        compiler: &interface::Compiler,
        krate: &mut rustc_ast::Crate,
    ) -> Compilation {
        self.0.after_crate_root_parsing(compiler, krate)
    }

    /// Admit external metadata and release the preflight reader under the normal placement rules.
    fn after_expansion(&mut self, compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        self.0.after_expansion(compiler, tcx)
    }

    /// Demand the same two downstream nodes in each session, before the normal verdict report reads them.
    fn after_analysis(&mut self, compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        let reader = active_plan().unwrap_or_else(|why| tcx.dcx().fatal(why.to_string()));
        for name in ["other", "answer"] {
            let owner = reader
                .item(tcx, name)
                .unwrap_or_else(|| tcx.dcx().fatal(format!("missing checked edit owner {name}")));
            tcx.optimized_mir(owner);
        }
        self.0.after_analysis(compiler, tcx)
    }
}

/// Read the installed query report's existing color and provider status for an exact rustc owner.
fn query_row<'a>(report: &'a str, owner: &str, query: &str) -> Result<(&'a str, &'a str), String> {
    for row in report.lines() {
        let fields: Vec<_> = row.split('\t').collect();
        if let ["query", kind, name, _, color, _, evaluated] = fields.as_slice()
            && *kind == query
            && *name == owner
        {
            return Ok((color, evaluated));
        }
    }
    Err(format!("missing checked native query {query} for {owner}"))
}

/// Run the sealed checked receipt in a new native process at the same physical output path.
fn observe_edit(directory: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let report = directory.join("report");
    std::fs::write(&report, "")?;
    let child = Command::new(std::env::current_exe()?)
        .args(["--exact", EDIT_CASE, "--nocapture"])
        .env(EDIT_FIXTURE, directory)
        .env(EDIT_SESSION, directory.join("incremental"))
        .env("INCAN_NATIVE_TIMING", "incremental")
        .env("INCAN_NATIVE_FINGERPRINT_REPORT", &report)
        .env("INCAN_NATIVE_PLAN_REPORT", directory.join(PLAN_REPORT))
        .output()?;
    assert!(
        child.status.success(),
        "checked native edit refused\n{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    Ok(std::fs::read_to_string(report)?)
}

/// Reuse equal MIR, invalidate an edited result, and compare the incremental archive with an independent build.
#[test]
fn checked_native_inputs_reuse_equal_rustc_mir() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(directory) = std::env::var_os(EDIT_FIXTURE) {
        return compile_checked_edit(Path::new(&directory));
    }
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    let source = |discarded: i64, answer: i64| {
        format!(
            "pub def other() -> int:\n    return 23\n\npub def answer() -> int:\n    {discarded}\n    return {answer}\n"
        )
    };
    issue_fixture(directory, &source(1, 17))?;
    observe_edit(directory)?;
    issue_fixture(directory, &source(2, 17))?;
    let verdicts = observe_edit(directory)?;
    assert_eq!(
        query_row(&verdicts, "answer", "mir_built")?,
        ("green", "true"),
        "{verdicts}"
    );
    assert_eq!(
        query_row(&verdicts, "other", "mir_built")?,
        ("green", "false"),
        "{verdicts}"
    );
    for owner in ["answer", "other"] {
        for kind in ["fn_sig", "mir_drops_elaborated_and_const_checked", "optimized_mir"] {
            assert_eq!(query_row(&verdicts, owner, kind)?, ("green", "false"), "{verdicts}");
        }
    }

    let previous = std::fs::read(directory.join(LIBRARY))?;
    issue_fixture(directory, &source(2, 19))?;
    let verdicts = observe_edit(directory)?;
    assert_eq!(query_row(&verdicts, "answer", "mir_built")?, ("red", "true"));
    assert_eq!(query_row(&verdicts, "other", "mir_built")?, ("green", "false"));
    let warm = std::fs::read(directory.join(LIBRARY))?;
    let warm_plan = std::fs::read(directory.join(PLAN_REPORT))?;
    assert!(previous != warm, "the edited library must publish a new archive");

    std::fs::rename(directory.join("incremental"), directory.join("retained"))?;
    observe_edit(directory)?;
    assert!(
        warm == std::fs::read(directory.join(LIBRARY))?,
        "checked incremental and independently fresh archives differ after the result edit"
    );
    assert!(
        warm_plan == std::fs::read(directory.join(PLAN_REPORT))?,
        "checked incremental and independently fresh Plan reports differ after the result edit"
    );
    Ok(())
}
