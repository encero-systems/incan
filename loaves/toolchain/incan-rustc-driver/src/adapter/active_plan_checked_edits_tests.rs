//! Observe rustc query reuse over the authenticated checked inputs of a fresh native process.

use super::{
    CheckedUnitSpool, NATIVE_STATE, check_fixture_for, checked_fixture_callbacks, compilation_arguments, issue_fixture,
};
use crate::adapter::{Callbacks, active_plan};
use incan_driver::unit::UnitKind;
use incan_lowering::{
    PreparedOrdinaryFrames, RecordedLayouts, SourceInputs, namespace_nominal_frames, namespace_plan_frames,
};
use incan_mir_plan_native::with_native_positions;
use incan_semantics_core::native_positions::NativePositionMap;
use incan_semantics_core::semantic_digest::body_semantic_digest;
use rustc_driver::{Callbacks as RustcCallbacks, Compilation};
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

const EDIT_FIXTURE: &str = "INCAN_CHECKED_MIR_EDIT_TEST_FIXTURE";
const EDIT_SESSION: &str = "INCAN_CHECKED_MIR_EDIT_TEST_SESSION";
const EDIT_CASE: &str =
    "adapter::active_plan::checked_source_tests::edits::checked_native_inputs_reuse_equal_rustc_mir";
const LIBRARY: &str = "libchecked_edits.rlib";
const PLAN_REPORT: &str = "plan-report";
/// Holds how many checked executables the latest native process lowered from.
const OPENED: &str = "opened";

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
    let (native, checked) = checked_fixture_callbacks(directory)?;
    let mut callbacks = EditQueries(native);
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks))
        .map_err(|_| "checked edit's native session refused")?;
    std::fs::write(directory.join(OPENED), checked.spool.opened()?.to_string())?;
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

    // A stored header never tells that rustc has the frame. Without its saved session rustc asks for every function,
    // and gets the product each header holds.
    std::fs::create_dir(directory.join(NATIVE_STATE))?;
    std::fs::write(
        directory.join(NATIVE_STATE).join("producer-profile"),
        "edit test generation",
    )?;
    for lowered in ["2", "0"] {
        std::fs::remove_dir_all(directory.join("incremental"))?;
        let verdicts = observe_edit(directory)?;
        assert_eq!(std::fs::read_to_string(directory.join(OPENED))?, lowered, "{verdicts}");
        for owner in ["answer", "other"] {
            assert_eq!(query_row(&verdicts, owner, "mir_built")?.1, "true", "{verdicts}");
        }
        assert!(
            warm == std::fs::read(directory.join(LIBRARY))?,
            "archives differ after a build that lowered {lowered} functions"
        );
    }
    Ok(())
}

/// Where a fixture's frames come from: a checked namespace's graph, or the authored module of a library that its own
/// invocation checks and spools, with or without a Plan record report that positions its frames.
#[derive(Clone, Copy)]
enum FrameSource {
    Graph,
    Authored,
    Spooled,
}

/// Read each frame's checked input with the positioned witnesses and Plan frames that a checked namespace supplies,
/// once with authored coordinates and once in a producer digest that reads the native position map.
fn positioned_inputs(
    directory: &Path,
    source: &str,
) -> Result<[BTreeMap<String, String>; 2], Box<dyn std::error::Error>> {
    frame_inputs(directory, source, FrameSource::Graph)
}

/// Read each frame's checked input as `positioned_inputs` does, with the frames admitted from the selected source.
fn frame_inputs(
    directory: &Path,
    source: &str,
    frames: FrameSource,
) -> Result<[BTreeMap<String, String>; 2], Box<dyn std::error::Error>> {
    let mut module = check_fixture_for(source, Some("proof"))?;
    let admitted = module.bodies.iter().map(|body| &body.direct_call_id).collect();
    let witnesses = module
        .bodies
        .iter()
        .map(|body| Ok((body.direct_call_id.clone(), body_semantic_digest(&mut body.clone())?)))
        .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
    let mut layouts = RecordedLayouts::default();
    match frames {
        FrameSource::Graph => layouts.record_plan_frames(
            module.module_id.path(),
            namespace_plan_frames(&module, source, &admitted),
            namespace_nominal_frames(&module),
            "test".into(),
        )?,
        FrameSource::Authored | FrameSource::Spooled => {
            layouts.admit_authored_frames(&module);
            let positioned = matches!(frames, FrameSource::Authored);
            layouts.admit_authored_products(&module, source, &admitted, positioned)?;
        }
    }
    let lease = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("positioned fixture had no checked spool")?;
    let _spool = lease.install(directory, &mut layouts)?;
    let file = directory.join("lease.incn");
    let file = file.to_str().ok_or("invalid positioned fixture path")?.to_owned();
    let positions = Arc::new(BTreeMap::from([(file.clone(), native_positions(source)?)]));
    let inputs = SourceInputs {
        sources: vec![source.into()],
        files: vec![file],
        recorded_layouts: Arc::new(layouts),
        scalar_bodies: witnesses,
        ..Default::default()
    };
    let (prepared, _) = PreparedOrdinaryFrames::prepare(&[module], inputs, 0, "library")?;
    let read = || -> Result<BTreeMap<String, String>, String> {
        let mut inputs = BTreeMap::new();
        for (owner, input) in prepared.owners().zip(prepared.body_inputs()?) {
            let input = input.ok_or("positioned fixture frame has no checked input")?;
            inputs.insert(owner.to_owned(), input);
        }
        Ok(inputs)
    };
    Ok([read()?, with_native_positions(&positions, read)?])
}

/// Elide the fixture's docstring and comment lines, as the checked source capture does for native code.
fn native_positions(source: &str) -> Result<NativePositionMap, String> {
    let opening = source.find("\"\"\"").ok_or("fixture has no docstring")?;
    let closing = source[opening + 3..]
        .find("\"\"\"")
        .ok_or("fixture docstring is open")?
        + opening
        + 6;
    let mut comments = Vec::new();
    let mut start = 0;
    for line in source.split_inclusive('\n') {
        if line.trim_start().starts_with('#') {
            comments.push(start..start + line.len());
        }
        start += line.len();
    }
    NativePositionMap::from_checked_source(source, [opening..closing], comments)
}

/// The fixture provider with one documented function before the function whose input is compared.
fn documented_provider(documentation: &str, above: &str) -> String {
    format!(
        "pub def first() -> int:\n    \"\"\"{documentation}\"\"\"\n    return 1\n\n{above}pub def second(value: int) -> int:\n    if value < 0:\n        return 0\n    return value + 2\n"
    )
}

/// A longer one-line docstring moves every later declaration's bytes but none of its lines or columns.
#[test]
fn moved_declaration_bytes_keep_their_checked_inputs() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let [short, _] = positioned_inputs(directory.path(), &documented_provider("Short.", ""))?;
    let longer = documented_provider("A longer docstring on the same line.", "");
    let [longer, _] = positioned_inputs(directory.path(), &longer)?;
    assert!(short.contains_key("second"), "{short:?}");
    assert_eq!(short.get("second"), longer.get("second"));
    Ok(())
}

/// A provider whose documented function carries a default, a Callable and a generic neighbor before the compared one.
fn callable_provider(documentation: &str) -> String {
    format!(
        "pub def first(value: int = 3) -> int:\n    \"\"\"{documentation}\"\"\"\n    local: Callable[(int) -> int] = (amount) => amount + 1\n    return local(value)\n\npub def identity[T](value: T) -> T:\n    return value\n\npub def second(value: int) -> int:\n    local: Callable[(int) -> int] = (amount) => amount + 2\n    if value < 0:\n        return 0\n    return local(value)\n"
    )
}

/// A longer one-line docstring keeps every frame's native input, including Callables, defaults and generic frames,
/// whether a checked namespace or the library's own authored module supplies the frames, positioned or not.
#[test]
fn longer_documentation_keeps_every_native_checked_input() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    for frames in [FrameSource::Graph, FrameSource::Authored, FrameSource::Spooled] {
        let [_, short] = frame_inputs(directory.path(), &callable_provider("Short."), frames)?;
        let longer = callable_provider("A longer docstring on one line.");
        let [_, longer] = frame_inputs(directory.path(), &longer, frames)?;
        let changed = short
            .iter()
            .filter(|(owner, input)| longer.get(*owner) != Some(*input))
            .map(|(owner, _)| owner.as_str())
            .collect::<Vec<_>>();
        assert!(short.len() > 2, "{short:?}");
        assert!(
            changed.is_empty(),
            "{changed:?} of {:?}",
            short.keys().collect::<Vec<_>>()
        );
    }
    Ok(())
}

/// Documentation and comment lines move the authored lines of a later declaration but none of its native lines.
#[test]
fn documentation_and_trivia_lines_keep_native_checked_inputs() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let [authored, native] = positioned_inputs(directory.path(), &documented_provider("Short.", ""))?;
    let multiline = documented_provider("A description.\n\n    Another paragraph.", "");
    let commented = documented_provider("Short.", "# Above the next declaration.\n# And one more line.\n");
    for edited in [multiline, commented] {
        let [moved, projected] = positioned_inputs(directory.path(), &edited)?;
        assert_ne!(authored.get("second"), moved.get("second"), "{edited}");
        assert_eq!(native.get("second"), projected.get("second"), "{edited}");
    }
    Ok(())
}
