//! A Windows program finds its own file through `main_executable_path` after it has been moved.

use crate::test_folder::TestFolder;
use incan_std_primitives::__private::main_executable_path;

/// Names the file a copy of this test program moves itself to.
const MOVE_TO: &str = "INCAN_IMAGE_LOAD_TEST_MOVE_TO";

/// A running program that is moved, with another file put in its old place, still finds its own file. The test starts
/// a copy of its own program, which moves itself.
#[test]
fn a_moved_program_finds_its_own_file() -> Result<(), Box<dyn std::error::Error>> {
    let started = std::env::current_exe()?;
    if let Some(target) = std::env::var_os(MOVE_TO) {
        assert_eq!(main_executable_path()?.canonicalize()?, started.canonicalize()?);
        std::fs::rename(&started, &target)?;
        std::fs::write(&started, b"another program")?;
        assert_eq!(
            main_executable_path()?.canonicalize()?,
            std::path::Path::new(&target).canonicalize()?
        );
        return Ok(());
    }
    let directory = TestFolder::new("image-load")?;
    let copy = directory.path().join("moving_program.exe");
    std::fs::copy(&started, &copy)?;
    let moved = directory.path().join("moved_program.exe");
    let output = std::process::Command::new(&copy)
        .args([
            "--exact",
            "primitive_children::image_load::a_moved_program_finds_its_own_file",
        ])
        .env(MOVE_TO, &moved)
        .output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    assert!(moved.is_file(), "the copy did not run this test");
    assert_eq!(std::fs::read(&copy)?, b"another program");
    Ok(())
}
