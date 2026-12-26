//! The helpers `incan test` writes beside a test module's cases, compiled and run as an ordinary program.

use super::program_tests::verify_checked_program;
use crate::test_entries::{Builtin, PREFIX, directory_helper, outcome_raise};
use crate::test_groups::{GROUP, raise_helper};

/// The imports the helpers below name, as the test writer spells them.
fn helper_imports() -> String {
    format!(
        concat!(
            "from rust::incan_std_testing import fail_t as {p}_fail, remove_at_exit as {p}_remove_at_exit\n",
            "from rust::std::env import temp_dir as {p}_temp_dir, set_current_dir as {p}_set_current_dir\n",
            "from rust::std::fs import create_dir_all as {p}_create_dir_all\n",
            "from rust::std::path import PathBuf\n",
            "from rust::std::process import id as {p}_process_id\n",
        ),
        p = PREFIX
    )
}

/// Every helper that turns a failure into a test failure leaves no type to infer: the directory fixtures, a `yield`
/// fixture body's outcome and a shared group's outcome are checked, lowered and run in one program. Each failing
/// arm returns the failure, so the generic failure call takes the helper's own return type.
#[test]
fn the_written_failure_helpers_check_and_run() -> Result<(), Box<dyn std::error::Error>> {
    let mut program = helper_imports();
    program.push_str(&directory_helper(
        Builtin::TmpPath,
        "PathBuf",
        &format!("{PREFIX}_directory_0"),
    ));
    program.push_str(&directory_helper(
        Builtin::TmpWorkdir,
        "PathBuf",
        &format!("{PREFIX}_directory_1"),
    ));
    program.push_str(&outcome_raise(&format!("{PREFIX}_0_body_raise"), "Result[None, str]"));
    program.push_str(&raise_helper(0, "Result[None, str]"));
    program.push_str(&format!(
        concat!(
            "\n\ndef main() -> None:\n",
            "    assert {p}_directory_0(\"path\").is_dir()\n",
            "    assert {p}_directory_1(\"workdir\").is_dir()\n",
            "    {p}_0_body_raise(Ok(None))\n",
            "    {g}_raise_0(Ok(None))\n",
        ),
        p = PREFIX,
        g = GROUP
    ));
    verify_checked_program(&program, "written-failure-helpers")
}
