//! Tests of replacing a running program. They start copies of this test program written into a temporary folder,
//! which a contained test run refuses; the Platform's tests run uncontained.

use super::replace_running_program;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// What a fallible test returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Tells a child process of this file what to do.
const TASK: &str = "INCAN_TEST_PROGRAM_TASK";

/// A folder of one test's own, removed with what it holds when the test ends.
struct Folder(PathBuf);

impl Folder {
    /// Where the folder is.
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    /// Remove the folder; a program that still runs from it may keep a file there on Windows.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Make a new empty folder under the host's temporary folder.
fn tempdir() -> std::io::Result<Folder> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("incan-replace-{}-{number}", std::process::id()));
    fs::create_dir(&path)?;
    Ok(Folder(path))
}

/// The name of a program on this host.
fn program_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Write a copy of this test program that ends in `mark`, one byte.
fn write_program(path: &Path, mark: u8) -> TestResult {
    fs::copy(std::env::current_exe()?, path)?;
    let mut file = fs::OpenOptions::new().append(true).open(path)?;
    std::io::Write::write_all(&mut file, &[mark])?;
    Ok(())
}

/// The last byte of a file.
fn mark_of(path: &Path) -> Result<u8, Box<dyn std::error::Error>> {
    Ok(*fs::read(path)?.last().ok_or("empty")?)
}

/// Start one of the child tests of `program` with its task.
fn start(program: &Path, test: &str, task: &str) -> std::io::Result<Child> {
    let started = Instant::now();
    loop {
        let child = Command::new(program)
            .args([
                &format!("program_replacement::tests::{test}"),
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env(TASK, task)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        match child {
            // On Linux a child that another test is starting still holds the file this test wrote.
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && started.elapsed() < Duration::from_secs(5) =>
            {
                std::thread::yield_now();
            }
            started => return started,
        }
    }
}

/// Start the program so that it runs until its input is closed, and wait until it runs.
fn start_waiting(program: &Path) -> Result<Child, Box<dyn std::error::Error>> {
    let mut child = start(program, "a_program_that_waits", "wait")?;
    let output = child.stdout.as_mut().ok_or("no output")?;
    let mut seen = Vec::new();
    while !seen.ends_with(b"program runs") {
        let mut byte = [0];
        output.read_exact(&mut byte)?;
        seen.push(byte[0]);
    }
    Ok(child)
}

/// Let a waiting program end, and say whether it ended well.
fn finish(mut child: Child) -> std::io::Result<bool> {
    drop(child.stdin.take());
    Ok(child.wait_with_output()?.status.success())
}

/// The names in a folder that start with a dot.
fn hidden(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = fs::read_dir(folder)?.collect::<Result<Vec<_>, _>>()?;
    let hidden = |path: &PathBuf| path.file_name().is_some_and(|name| name.as_encoded_bytes()[0] == b'.');
    Ok(entries.iter().map(fs::DirEntry::path).filter(hidden).collect())
}

/// Started by the tests below: say that it runs, then wait for the end of its input.
#[test]
#[ignore = "started as a child process by the tests of this file"]
fn a_program_that_waits() -> TestResult {
    if std::env::var(TASK).is_ok_and(|task| task == "wait") {
        print!("program runs");
        std::io::Write::flush(&mut std::io::stdout())?;
        std::io::stdin().read_to_end(&mut Vec::new())?;
    }
    Ok(())
}

/// A program is replaced twice while its earlier versions run; each version runs to its end, the new one starts by
/// the same name, and the old files are gone once their programs have ended.
#[test]
fn a_running_program_is_replaced() -> TestResult {
    let directory = tempdir()?;
    let (program, staged) = (
        directory.path().join(program_name("tool")),
        directory.path().join("staged"),
    );
    let mut running = Vec::new();
    write_program(&program, b'1')?;
    for mark in *b"23" {
        running.push(start_waiting(&program)?);
        write_program(&staged, mark)?;
        replace_running_program(&staged, &program)?;
        assert_eq!(mark_of(&program)?, mark);
        assert!(!staged.exists());
    }
    assert_eq!(hidden(directory.path())?.len(), if cfg!(windows) { 2 } else { 0 });
    // Another program's old file is not this program's to delete.
    let other = directory.path().join(format!(".{}.old-1-1", program_name("tool2")));
    fs::write(&other, "x")?;
    running.push(start_waiting(&program)?);
    for child in running {
        assert!(finish(child)?);
    }
    write_program(&staged, b'4')?;
    replace_running_program(&staged, &program)?;
    assert_eq!(hidden(directory.path())?, [other]);
    assert_eq!(mark_of(&program)?, b'4');
    Ok(())
}

/// When the new file cannot take the name, the old program has it again and nothing is left aside.
#[cfg(windows)]
#[test]
fn a_failed_replacement_restores_the_program() -> TestResult {
    use std::os::windows::fs::OpenOptionsExt;

    let directory = tempdir()?;
    let (program, staged) = (directory.path().join("tool.exe"), directory.path().join("staged"));
    write_program(&program, b'1')?;
    write_program(&staged, b'2')?;
    let running = start_waiting(&program)?;
    // A file that is open without sharing cannot be renamed.
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(&staged)?;
    let error = replace_running_program(&staged, &program).err().ok_or("replaced")?;
    assert_eq!(error.raw_os_error(), Some(32));
    assert_eq!(mark_of(&program)?, b'1');
    assert!(hidden(directory.path())?.is_empty());
    drop(held);
    assert!(finish(running)?);
    assert!(finish(start_waiting(&program)?)?);
    Ok(())
}

/// A process that still runs may be between its two renames, so its old file stays; so does the only copy.
#[cfg(windows)]
#[test]
fn an_old_file_that_may_be_needed_stays() -> TestResult {
    let directory = tempdir()?;
    let (program, staged) = (directory.path().join("tool"), directory.path().join("staged"));
    let publisher = start_waiting(&std::env::current_exe()?)?;
    let theirs = directory.path().join(format!(".tool.old-{}-0", publisher.id()));
    fs::write(&theirs, "x")?;
    fs::write(&program, "old")?;
    fs::write(&staged, "new")?;
    replace_running_program(&staged, &program)?;
    assert!(theirs.exists());
    assert!(finish(publisher)?);
    fs::remove_file(&program)?;
    assert!(replace_running_program(&staged, &program).is_err());
    assert!(theirs.exists());
    fs::write(&program, "old")?;
    assert!(replace_running_program(&staged, &program).is_err());
    assert!(!theirs.exists());
    Ok(())
}

/// Started by the test below: publish a program many times while it runs.
#[test]
#[ignore = "started as a child process by two_processes_replace_one_running_program"]
fn a_process_that_publishes() -> TestResult {
    let task = std::env::var(TASK)?;
    let (mark, folder) = task.split_at(1);
    let folder = Path::new(folder);
    let (program, staged) = (folder.join(program_name("tool")), folder.join(format!("staged-{mark}")));
    let started = Instant::now();
    while !folder.join("go").exists() && started.elapsed() < Duration::from_secs(20) {
        std::thread::yield_now();
    }
    let (mut published, mut refused, mut running) = (0, 0, Vec::new());
    for _ in 0..8 {
        write_program(&staged, mark.as_bytes()[0])?;
        match replace_running_program(&staged, &program) {
            Ok(()) => published += 1,
            Err(error) => {
                // The plain refusal: access denied, or the file is in use. Nothing else, and never a lost program.
                assert!(
                    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 1224)),
                    "{error}"
                );
                refused += 1;
            }
        }
        // The other process may have the name empty at this moment.
        if let Ok(child) = start(&program, "a_program_that_waits", "wait") {
            running.push(child);
        }
    }
    for child in running {
        assert!(finish(child)?);
    }
    println!("published {published}, refused {refused}");
    assert!(published > 0);
    Ok(())
}

/// Two processes publish the same running program at once: each replacement succeeds or is refused cleanly, and a
/// complete program is there at the end.
#[test]
fn two_processes_replace_one_running_program() -> TestResult {
    let directory = tempdir()?;
    let program = directory.path().join(program_name("tool"));
    write_program(&program, b'0')?;
    let first = start_waiting(&program)?;
    let folder = directory.path().to_str().ok_or("not Unicode")?;
    let publishers = ["a", "b"].map(|mark| {
        std::env::current_exe().and_then(|own| start(&own, "a_process_that_publishes", &format!("{mark}{folder}")))
    });
    fs::write(directory.path().join("go"), "")?;
    for publisher in publishers {
        let output = publisher?.wait_with_output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        println!("{text}");
        assert!(output.status.success() && text.contains("published"), "{text}");
    }
    assert!(finish(first)?);
    assert!(matches!(mark_of(&program)?, b'a' | b'b'));
    assert!(finish(start_waiting(&program)?)?);
    Ok(())
}
