//! Count the checked bodies that compiling a unit encodes: none for a program, each one once for a library.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::provider_count_tests::{authored_source_request, describe_provider, test_sysroot};
use super::{UnitCompiled, UnitDescription, compile_unit};

/// Names the kind of unit that the child process compiles.
const CHILD_KIND: &str = "INCAN_TEST_ARCHIVED_UNIT_KIND";
const CHILD_ROOT: &str = "INCAN_TEST_ARCHIVED_UNIT_ROOT";
const CASE: &str = "frontend::checked_archive_count_tests::only_a_library_encodes_its_checked_bodies";
/// One callable that the packages depending on the library instantiate, and one that they only call.
const SHELF: &str = concat!(
    "pub def same[T](value: T) -> T:\n    return value\n\n\n",
    "pub def twice(value: int) -> int:\n    return value + value\n",
);
const ENTRY: &str = concat!(
    "from shelf import same, twice\n\n\n",
    "pub def total(value: int) -> int:\n    return same(twice(value))\n",
);
const MAIN: &str = "\n\ndef main() -> None:\n    assert total(2) == 4\n";

/// A program hands its bodies to native lowering and writes none of them. A library writes each of its three once,
/// into one archive for the packages that depend on it.
#[test]
fn only_a_library_encodes_its_checked_bodies() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(kind) = std::env::var_os(CHILD_KIND) {
        let root = std::env::var_os(CHILD_ROOT).ok_or("the child has no unit directory")?;
        return compile_shelf(Path::new(&root), kind.to_str().ok_or("invalid unit kind")?);
    }
    for (kind, archives) in [("program", vec![]), ("library", vec!["3"])] {
        let scratch = tempfile::tempdir()?;
        let trace = scratch.path().join("trace");
        let result = Command::new(std::env::current_exe()?)
            .args(["--exact", CASE])
            .env(CHILD_KIND, kind)
            .env(CHILD_ROOT, scratch.path())
            .env_remove("INCAN_ENGINE_TRACE")
            .env("INCAN_NATIVE_TIMING", "1")
            .env("INCAN_NATIVE_TIMING_FILE", &trace)
            .output()?;
        assert!(
            result.status.success(),
            "{kind} compile failed: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr),
        );
        let trace = fs::read_to_string(trace)?;
        let archived: Vec<_> = trace
            .lines()
            .filter_map(|line| line.strip_prefix("checked-archive\t"))
            .collect();
        assert_eq!(archived, archives, "{kind}");
    }
    Ok(())
}

/// Compile the two-module fixture as one kind of unit.
fn compile_shelf(root: &Path, kind: &str) -> Result<(), Box<dyn std::error::Error>> {
    fs::write(root.join("shelf.incn"), SHELF)?;
    let output = root.join("archived-shelf.out");
    let (unit, options) = if kind == "library" {
        let unit = describe_provider(root, "archived_shelf", ENTRY)?;
        let authored = authored_source_request(root, &["lib.incn", "shelf.incn"])?;
        (unit, vec!["--native-library-reuse-request".to_owned(), authored])
    } else {
        describe_program(root)?
    };
    let mut arguments = vec![
        unit.to_string_lossy().into_owned(),
        "archived_shelf".to_owned(),
        output.to_string_lossy().into_owned(),
        test_sysroot()?,
        "--no-codegraph".to_owned(),
    ];
    arguments.extend(options);
    // A program whose runtime needs macros leaves its settled bodies for a fresh native process.
    let native = match compile_unit(&arguments, false, None)? {
        UnitCompiled::InProcess => output,
        UnitCompiled::HandedOff(packet) => packet,
    };
    assert!(native.is_file(), "the {kind} did not finish");
    Ok(())
}

/// Describe the fixture's program against the installed runtime that its entry needs, with the options that name the
/// installation.
fn describe_program(root: &Path) -> Result<(PathBuf, Vec<String>), Box<dyn std::error::Error>> {
    let source = root.join("main.incn");
    fs::write(&source, [ENTRY, MAIN].concat())?;
    let description = crate::adapter::tests::describe_native_fixture(&source, "debug")?;
    let toolchain = UnitDescription::parse(&description, &source)
        .map_err(|why| why.message)?
        .loaves
        .iter()
        .filter(|loaf| loaf.standard)
        .find_map(|loaf| loaf.dir.ancestors().find(|dir| dir.join("toolchain.json").is_file()))
        .ok_or("the program has no installed standard Loaf")?
        .to_string_lossy()
        .into_owned();
    let unit = root.join("program.unit.comic");
    fs::write(&unit, description)?;
    let bakery = root.join("bakery");
    fs::create_dir(&bakery)?;
    let bakery = bakery.to_string_lossy().into_owned();
    let options = vec!["--bakery-root".into(), bakery, "--toolchain-root".into(), toolchain];
    Ok((unit, options))
}
