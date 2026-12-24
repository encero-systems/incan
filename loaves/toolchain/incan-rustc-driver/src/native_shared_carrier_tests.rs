//! A carrier's bytes follow its recipe, not the directory of the process that provisions it.

use super::{Recipe, carrier_arguments, compile_carrier};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NAME: &str = "native_shared::carrier_tests::one_recipe_gives_one_carrier_from_any_working_directory";
/// Set in the provisioning processes the test starts: the fixture crate the carrier reexports.
const ROOT: &str = "INCAN_TEST_CARRIER_ROOT";
/// Set in the provisioning processes the test starts: where the carrier's metadata is written.
const OUTPUT: &str = "INCAN_TEST_CARRIER_OUTPUT";

/// Two processes in two working directories compile one recipe's carrier; its metadata, which carries the crate's
/// hash every executable linking it records, is the same bytes. The working directory is the process's own, so each
/// compile runs in a process of this test binary started there.
#[test]
fn one_recipe_gives_one_carrier_from_any_working_directory() -> TestResult {
    if let (Some(root), Some(output)) = (std::env::var_os(ROOT), std::env::var_os(OUTPUT)) {
        return provision(Path::new(&root), Path::new(&output));
    }
    let scratch = tempfile::tempdir()?;
    let root = fixture(scratch.path())?;
    let mut carriers = Vec::new();
    for requester in ["first", "second/requester"] {
        let directory = scratch.path().join(requester);
        fs::create_dir_all(&directory)?;
        let output = scratch.path().join(format!("{}.rmeta", requester.replace('/', "-")));
        let status = Command::new(std::env::current_exe()?)
            .args(["--exact", NAME, "--test-threads=1"])
            .env(ROOT, &root)
            .env(OUTPUT, &output)
            .current_dir(&directory)
            .status()?;
        assert!(
            status.success(),
            "the carrier did not compile from {}",
            directory.display()
        );
        carriers.push(fs::read(&output)?);
    }
    assert!(
        carriers[0] == carriers[1],
        "one recipe's carrier has other bytes when another working directory provisions it"
    );
    Ok(())
}

/// Compile the carrier's metadata as provisioning does, from this process's working directory.
fn provision(root: &Path, output: &Path) -> TestResult {
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let store = output.parent().ok_or("the output has no directory")?;
    let recipe = Recipe {
        key: "0".repeat(64),
        inputs: Vec::new(),
        linker: None,
    };
    let mut args = carrier_arguments(&recipe, &identity, store, output, &[])?;
    args.push("--emit=metadata".into());
    let directory = root.parent().ok_or("the fixture has no directory")?.to_path_buf();
    let externs = [("carrier_root".to_owned(), root.to_path_buf())];
    compile_carrier(args, "carrier_root", Vec::new(), &externs, &[directory], &[])?;
    Ok(())
}

/// The library crate the carrier reexports, compiled once for both provisioning processes.
fn fixture(scratch: &Path) -> TestResult<PathBuf> {
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let source = scratch.join("carrier_root.rs");
    fs::write(&source, "pub fn answer() -> u32 {\n    42\n}\n")?;
    let rlib = scratch.join("libcarrier_root.rlib");
    let args = [
        "rustc".to_owned(),
        "--edition=2024".into(),
        "--crate-type=rlib".into(),
        "--sysroot".into(),
        identity.sysroot.display().to_string(),
        "--crate-name".into(),
        "carrier_root".into(),
        "-o".into(),
        rlib.display().to_string(),
        source.display().to_string(),
    ];
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut Fixture))
        .map_err(|_| "the carrier's fixture crate did not compile")?;
    Ok(rlib)
}

/// Compile the fixture crate as rustc does.
struct Fixture;

impl rustc_driver::Callbacks for Fixture {}
