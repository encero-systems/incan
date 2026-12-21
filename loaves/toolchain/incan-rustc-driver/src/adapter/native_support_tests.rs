//! Compile distinct primitive generations and check support compatibility before any external call is verified.

use std::path::Path;

use rustc_driver::{Callbacks, Compilation};
use rustc_middle::ty::TyCtxt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Native metadata reports the stale support dependency once, and rebuilding support restores compatibility.
#[test]
fn native_support_names_a_changed_standard_loaf() -> TestResult {
    // ---- Private native source closure ----
    let _lease = crate::adapter::COMPILATION.lock().map_err(|error| error.to_string())?;
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let scratch = tempfile::tempdir()?;
    let directory = scratch.path();
    let primitive = directory.join("primitive.rs");
    let support = directory.join("support.rs");
    let consumer = directory.join("consumer.rs");
    std::fs::write(
        &primitive,
        "pub mod validation { pub struct ValidationError { pub message: String } }\n",
    )?;
    std::fs::write(
        &support,
        "extern crate incan_std_primitives;\npub use incan_std_primitives::validation::ValidationError as ValidationErrorCarrier;\n",
    )?;
    std::fs::write(
        &consumer,
        "extern crate incan_std_primitives;\nextern crate incan_native_runtime;\n",
    )?;
    let old = directory.join("libincan_std_primitives_old.rlib");
    let new = directory.join("libincan_std_primitives_new.rlib");
    let runtime = directory.join("libincan_native_runtime.rlib");

    // ---- Matching support and primitive generations ----
    build(&identity.sysroot, &primitive, "incan_std_primitives", &old, "old", &[])?;
    build(
        &identity.sysroot,
        &support,
        "incan_native_runtime",
        &runtime,
        "support-old",
        &[("incan_std_primitives", old.as_path())],
    )?;
    assert!(check(&identity.sysroot, &consumer, &old, &runtime)?.is_none());

    // ---- A primitive edit leaves the loaded support stale ----
    // The exported struct is unchanged; the native dependency identity alone invalidates the support library.
    std::fs::write(
        &primitive,
        "pub mod validation { pub struct ValidationError { pub message: String } }\npub fn added() {}\n",
    )?;
    build(&identity.sysroot, &primitive, "incan_std_primitives", &new, "new", &[])?;
    let diagnostic = check(&identity.sysroot, &consumer, &new, &runtime)?
        .ok_or("native support accepted primitives from a different build")?;
    assert!(
        diagnostic.starts_with("native support library `incan_native_runtime`"),
        "{diagnostic}"
    );
    assert!(diagnostic.contains("standard Loaf `std/primitives`"), "{diagnostic}");
    assert!(
        diagnostic.contains("built against") && diagnostic.contains("selected"),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains("rebuild the toolchain's native support"),
        "{diagnostic}"
    );
    // ---- Rebuilding support restores the shared storage identity ----
    build(
        &identity.sysroot,
        &support,
        "incan_native_runtime",
        &runtime,
        "support-new",
        &[("incan_std_primitives", new.as_path())],
    )?;
    assert!(check(&identity.sysroot, &consumer, &new, &runtime)?.is_none());
    Ok(())
}

/// Compile a fixture provider with the exact dependency and producer generation selected by the test.
fn build(
    sysroot: &Path,
    source: &Path,
    name: &str,
    output: &Path,
    generation: &str,
    dependencies: &[(&str, &Path)],
) -> TestResult {
    let mut args = arguments(sysroot, source, name);
    args.extend([
        "-o".into(),
        output.to_string_lossy().into_owned(),
        format!("-Cmetadata={generation}"),
    ]);
    for (name, path) in dependencies {
        args.extend(["--extern".into(), format!("{name}={}", path.display())]);
    }
    compile(&args, &mut Build)
}

/// Read both crate generations through rustc, stopping after the ordinary expansion-time compatibility check.
fn check(sysroot: &Path, source: &Path, primitive: &Path, runtime: &Path) -> TestResult<Option<String>> {
    let mut args = arguments(sysroot, source, "support_consumer");
    args.extend([
        "--extern".into(),
        format!("incan_std_primitives={}", primitive.display()),
        "--extern".into(),
        format!("incan_native_runtime={}", runtime.display()),
    ]);
    let mut checks = Check { result: None };
    compile(&args, &mut checks)?;
    checks.result.ok_or_else(|| "native support check did not run".into())
}

/// Keep every fixture within its private directory and on the test harness's pinned Rust sysroot.
fn arguments(sysroot: &Path, source: &Path, name: &str) -> Vec<String> {
    vec![
        "rustc".into(),
        "--edition=2024".into(),
        "--crate-type=rlib".into(),
        "--sysroot".into(),
        sysroot.to_string_lossy().into_owned(),
        "--crate-name".into(),
        name.into(),
        "-L".into(),
        format!(
            "dependency={}",
            source.parent().map_or(Path::new("."), |path| path).display()
        ),
        source.to_string_lossy().into_owned(),
    ]
}

/// Fail the fixture when rustc cannot load or build its requested metadata closure.
fn compile(args: &[String], callbacks: &mut (dyn Callbacks + Send)) -> TestResult {
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(args, callbacks))
        .map_err(|_| "native support fixture compilation failed".into())
}

/// Allow fixture providers to finish code generation.
struct Build;

impl Callbacks for Build {}

/// Capture the production compatibility diagnostic without asking any external function to trigger it.
struct Check {
    result: Option<Option<String>>,
}

impl Callbacks for Check {
    /// Use the same extern binding and compatibility boundary as the native plan callback.
    fn after_expansion(&mut self, _: &rustc_interface::interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        crate::native_crates::bind_extern_crates(tcx);
        self.result = Some(super::verify(tcx).err().map(|error| error.to_string()));
        crate::native_crates::release_extern_crates();
        Compilation::Stop
    }
}
