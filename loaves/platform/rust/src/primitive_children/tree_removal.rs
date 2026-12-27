//! `remove_tree_when_free` with a file or a program in the tree held by another process.

use crate::test_folder::TestFolder;
use incan_std_primitives::held_files::replace_file_when_free;
use incan_std_primitives::tree_removal::remove_tree_when_free;
use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// What a fallible test returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Gives the child process below a time in milliseconds and the file to hold.
const TASK: &str = "INCAN_TEST_TREE_TASK";

/// Started by the tests below: hold a file open for a time.
#[test]
#[ignore = "started as a child process by the tests of this file"]
fn a_process_that_holds_a_file() -> TestResult {
    let task = std::env::var(TASK)?;
    let (time, path) = task.split_once(' ').ok_or("no task")?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1);
    let held = options.open(path)?;
    fs::write(format!("{path}.held"), "")?;
    std::thread::sleep(Duration::from_millis(time.parse()?));
    drop(held);
    Ok(())
}

/// Start `program`, a copy of this test program, holding `file` for `time` milliseconds, and wait until it does.
fn hold(program: &Path, file: &Path, time: u32) -> Result<Child, Box<dyn std::error::Error>> {
    let mut child = Command::new(program)
        .args([
            "primitive_children::tree_removal::a_process_that_holds_a_file",
            "--exact",
            "--ignored",
        ])
        .env(TASK, format!("{time} {}", file.to_str().ok_or("not Unicode")?))
        .stdout(Stdio::null())
        .spawn()?;
    let mut mark = file.as_os_str().to_owned();
    mark.push(".held");
    while !Path::new(&mark).exists() {
        if child.try_wait()?.is_some() {
            return Err("the child ended".into());
        }
        std::thread::yield_now();
    }
    Ok(child)
}

/// A folder with files in it and below it.
fn tree(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path.join("sub"))?;
    fs::write(path.join("file"), "x")?;
    fs::write(path.join("sub").join("file"), "x")
}

/// The number of entries in a folder.
fn entries(path: &Path) -> std::io::Result<usize> {
    Ok(fs::read_dir(path)?.count())
}

/// A file that another process holds for a short while delays the removal, and nothing stays.
#[test]
fn a_tree_held_for_a_short_while_is_removed() -> TestResult {
    let directory = TestFolder::new("tree-removal")?;
    let path = directory.path().join("tree");
    tree(&path)?;
    let mut child = hold(&std::env::current_exe()?, &path.join("sub").join("file"), 400)?;
    remove_tree_when_free(&path)?;
    assert_eq!(entries(directory.path())?, 0);
    child.wait()?;
    Ok(())
}

/// A file held for longer is an error while the folder is there, and the next call removes it.
#[test]
fn a_tree_held_for_longer_is_reported() -> TestResult {
    let directory = TestFolder::new("tree-removal")?;
    let path = directory.path().join("tree");
    tree(&path)?;
    let mut child = hold(&std::env::current_exe()?, &path.join("sub").join("file"), 60_000)?;
    let removed = remove_tree_when_free(&path);
    assert_eq!(removed.is_ok(), !path.exists());
    assert_eq!(removed.is_err(), cfg!(windows));
    child.kill()?;
    child.wait()?;
    if cfg!(windows) {
        remove_tree_when_free(&path)?;
    }
    assert_eq!(entries(directory.path())?, 0);
    Ok(())
}

/// A tree whose program runs leaves its name at once; what stays aside goes with a later call.
#[test]
fn a_tree_with_a_running_program_leaves_its_name() -> TestResult {
    let directory = TestFolder::new("tree-removal")?;
    let (path, other) = (directory.path().join("tree"), directory.path().join("other"));
    tree(&path)?;
    fs::write(&other, "x")?;
    let program = path.join("sub").join(format!("tool{}", std::env::consts::EXE_SUFFIX));
    fs::copy(std::env::current_exe()?, &program)?;
    let mut child = hold(&program, &other, 60_000)?;
    remove_tree_when_free(&path)?;
    assert!(!path.exists());
    child.kill()?;
    child.wait()?;
    tree(&path)?;
    remove_tree_when_free(&path)?;
    // The other file and its mark.
    assert_eq!(entries(directory.path())?, 2);
    Ok(())
}

/// A view swap waits for a file inside the old view on Windows; Unix renames the open tree on its first attempt.
#[test]
fn a_view_swap_waits_for_a_held_file() -> TestResult {
    let directory = TestFolder::new("view-swap")?;
    let (old, staged, retired) = (
        directory.path().join("view"),
        directory.path().join("staged"),
        directory.path().join("retired"),
    );
    tree(&old)?;
    tree(&staged)?;
    fs::write(staged.join("file"), "new")?;
    let mut child = hold(&std::env::current_exe()?, &old.join("sub").join("file"), 400)?;
    let moved = replace_file_when_free(&old, &retired);
    let settled = child.wait();
    moved?;
    assert!(settled?.success());
    replace_file_when_free(&staged, &old)?;
    assert_eq!(fs::read_to_string(old.join("file"))?, "new");
    assert!(retired.join("sub").join("file").exists());
    Ok(())
}

/// The bound leaves the old view in place and says that a program holds a file; release allows the next move.
#[cfg(windows)]
#[test]
fn a_view_swap_reports_a_file_held_past_the_bound() -> TestResult {
    let directory = TestFolder::new("view-swap-bound")?;
    let (old, retired) = (directory.path().join("view"), directory.path().join("retired"));
    tree(&old)?;
    let mut child = hold(&std::env::current_exe()?, &old.join("file"), 4000)?;
    let moved = replace_file_when_free(&old, &retired);
    child.kill()?;
    child.wait()?;
    let error = moved.err().ok_or("a held directory was renamed")?;
    assert!(error.to_string().contains("a program still holds a file"), "{error}");
    assert!(old.is_dir() && !retired.exists());
    replace_file_when_free(&old, &retired)?;
    Ok(())
}
