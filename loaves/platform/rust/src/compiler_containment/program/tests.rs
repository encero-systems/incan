use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use super::{ProgramContainment, contained_program};

/// A fixture directory or file owned by one test invocation.
struct Fixture(PathBuf);

impl Drop for Fixture {
    /// Remove only the test's own directory or file, including after an assertion fails.
    fn drop(&mut self) {
        if fs::remove_dir_all(&self.0).is_err() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

/// Start the governed test child with independently selected read, write, and environment rights.
#[test]
fn governed_program_keeps_read_write_and_environment_separate() -> io::Result<()> {
    let path = std::env::temp_dir().join(format!("incan-program-authority-{}", std::process::id()));
    fs::create_dir(&path)?;
    let fixture = Fixture(path.canonicalize()?);
    let readable = fixture.0.join("readable");
    let writable = fixture.0.join("writable");
    let denied = fixture.0.join("denied");
    fs::write(&readable, "readable")?;
    fs::write(&writable, "initial")?;
    fs::write(&denied, "denied")?;

    let program = std::env::current_exe()?.canonicalize()?.to_string_lossy().into_owned();
    let (_, test_module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
    let child_test = format!("{test_module}::owned_program_probe");
    let mut command = Command::new(&program);
    command
        .args(["--exact", &child_test, "--ignored", "--nocapture"])
        .env("INCAN_TEST_EXCLUDED", "ambient");
    let child = contained_program(
        &mut command,
        program,
        ProgramContainment {
            read: vec![readable.to_string_lossy().into_owned()],
            write: vec![writable.to_string_lossy().into_owned()],
            execute: Vec::new(),
            environment: vec![("INCAN_TEST_PROGRAM_FIXTURE".into(), fixture.0.as_os_str().to_owned())],
        },
        Stdio::null(),
        Stdio::piped(),
        Stdio::piped(),
    )?;
    let output = child.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(fs::read_to_string(writable)?, "changed");
    Ok(())
}

/// Exercise the governed rights from a real owned child and verify that it can still create a thread.
#[test]
#[ignore = "started by the governed program launch test"]
fn owned_program_probe() -> io::Result<()> {
    let root = PathBuf::from(std::env::var_os("INCAN_TEST_PROGRAM_FIXTURE").ok_or(io::ErrorKind::NotFound)?);
    assert!(std::env::var_os("INCAN_TEST_EXCLUDED").is_none());
    assert_eq!(fs::read_to_string(root.join("readable"))?, "readable");
    assert!(fs::read_to_string(root.join("denied")).is_err());
    assert!(fs::read_to_string(root.join("writable")).is_err());
    assert!(fs::write(root.join("readable"), "out of scope").is_err());
    assert!(std::net::TcpListener::bind("127.0.0.1:0").is_err());
    if let Ok(mut child) = Command::new(std::env::current_exe()?).arg("--list").spawn() {
        child.wait()?;
        return Err(io::Error::other("an ungranted process was started"));
    }
    fs::write(root.join("writable"), "changed")?;
    assert!(std::thread::spawn(|| true).join().is_ok_and(|value| value));
    Ok(())
}

/// Start the governed child with a spawn grant that names only another executable, never the launched one.
#[test]
fn a_spawn_grant_need_not_name_the_launched_executable() -> io::Result<()> {
    let program = std::env::current_exe()?.canonicalize()?.to_string_lossy().into_owned();
    let (_, test_module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
    let child_test = format!("{test_module}::spawning_program_probe");
    let mut execute = vec![GRANTED.to_owned()];
    // A Linux spawn of a dynamic executable also executes the host loader, which a spawn grant names explicitly.
    if cfg!(target_os = "linux") {
        execute.push(host_loader()?);
    }
    let mut command = Command::new(&program);
    command.args(["--exact", &child_test, "--ignored", "--nocapture"]);
    let child = contained_program(
        &mut command,
        program,
        ProgramContainment {
            read: Vec::new(),
            write: Vec::new(),
            execute,
            environment: Vec::new(),
        },
        Stdio::null(),
        Stdio::piped(),
        Stdio::piped(),
    )?;
    let output = child.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    Ok(())
}

/// The executable the spawn test grants.
const GRANTED: &str = "/bin/echo";

/// The canonical path of this host's ELF loader.
fn host_loader() -> io::Result<String> {
    let loader = if cfg!(target_arch = "aarch64") {
        "/lib/ld-linux-aarch64.so.1"
    } else {
        "/lib64/ld-linux-x86-64.so.2"
    };
    Ok(PathBuf::from(loader).canonicalize()?.to_string_lossy().into_owned())
}

/// Start the granted executable and fail to start an executable the grant does not name.
#[test]
#[ignore = "started by the spawn grant launch test"]
fn spawning_program_probe() -> io::Result<()> {
    // `std.process.run` closes standard input with a pipe: a contained program has no `/dev/null` to open.
    let output = Command::new(GRANTED).arg("granted").stdin(Stdio::piped()).output()?;
    assert!(output.status.success() && output.stdout == b"granted\n");
    if let Ok(mut child) = Command::new("/bin/ls").spawn() {
        child.wait()?;
        return Err(io::Error::other("an ungranted process was started"));
    }
    Ok(())
}

/// The launched executable is part of the launch, and nothing beside it is: with a spawn grant the program may start
/// its own executable again, and an executable in the same folder that no grant names is refused.
///
/// Coverage of the stated self-start rule: the containment already behaved so when the rule was written down, so this
/// test guards the rule against a widening rather than proving a fix.
#[test]
fn the_launch_admits_exactly_its_own_executable() -> io::Result<()> {
    let program = std::env::current_exe()?.canonicalize()?;
    let folder = program.parent().ok_or(io::ErrorKind::InvalidData)?;
    let sibling = Fixture(folder.join(format!("incan-sibling-{}", std::process::id())));
    // A copy of this executable: a copied system executable may not start outside its system folder.
    fs::copy(&program, &sibling.0)?;
    // Uncontained, the sibling starts, so its refusal below is the containment's.
    let control = Command::new(&sibling.0).arg("--list").stdin(Stdio::piped()).output()?;
    assert!(control.status.success(), "the sibling does not start uncontained");
    let (_, test_module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
    let child_test = format!("{test_module}::own_executable_probe");
    let mut execute = vec![GRANTED.to_owned()];
    if cfg!(target_os = "linux") {
        execute.push(host_loader()?);
    }
    let program = program.to_string_lossy().into_owned();
    let mut command = Command::new(&program);
    command.args(["--exact", &child_test, "--ignored", "--nocapture"]);
    let child = contained_program(
        &mut command,
        program,
        ProgramContainment {
            read: Vec::new(),
            write: Vec::new(),
            execute,
            environment: vec![("INCAN_TEST_SIBLING".into(), sibling.0.as_os_str().to_owned())],
        },
        Stdio::null(),
        Stdio::piped(),
        Stdio::piped(),
    )?;
    let output = child.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    Ok(())
}

/// Start this executable again, then fail to start the executable beside it.
#[test]
#[ignore = "started by the own executable launch test"]
fn own_executable_probe() -> io::Result<()> {
    let sibling = PathBuf::from(std::env::var_os("INCAN_TEST_SIBLING").ok_or(io::ErrorKind::NotFound)?);
    let again = Command::new(std::env::current_exe()?)
        .arg("--list")
        .stdin(Stdio::piped())
        .output()?;
    assert!(
        again.status.success(),
        "the launched executable could not start itself again"
    );
    match Command::new(&sibling).arg("--list").stdin(Stdio::piped()).output() {
        Ok(output) if output.status.success() => Err(io::Error::other("an executable beside the launched one started")),
        _ => Ok(()),
    }
}

/// A fresh canonical folder for one test, with an executable file `tool` and an ordinary file `notes` in it.
fn tool_folder(name: &str) -> io::Result<Fixture> {
    let path = std::env::temp_dir().join(format!("incan-{name}-{}", std::process::id()));
    fs::create_dir(&path)?;
    let folder = Fixture(path.canonicalize()?);
    fs::copy(GRANTED, folder.0.join("tool"))?;
    fs::write(folder.0.join("notes"), "notes")?;
    Ok(folder)
}

/// Launch this executable's empty probe with the given spawn and write grants. A Linux spawn grant also names the
/// host loader, as the other spawn tests do.
fn launch_with(mut execute: Vec<PathBuf>, write: Vec<PathBuf>) -> io::Result<std::process::Output> {
    let program = std::env::current_exe()?.canonicalize()?.to_string_lossy().into_owned();
    let (_, test_module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
    let child_test = format!("{test_module}::writable_launch_probe");
    if cfg!(target_os = "linux") {
        execute.push(PathBuf::from(host_loader()?));
    }
    let text = |paths: Vec<PathBuf>| {
        paths
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    };
    let mut command = Command::new(&program);
    command.args(["--exact", &child_test, "--ignored"]);
    let child = contained_program(
        &mut command,
        program,
        ProgramContainment {
            read: Vec::new(),
            write: text(write),
            execute: text(execute),
            environment: Vec::new(),
        },
        Stdio::null(),
        Stdio::piped(),
        Stdio::piped(),
    )?;
    child.wait_with_output()
}

/// The refusal of a launch, or a failure if the launch started.
fn refusal(execute: Vec<PathBuf>, write: Vec<PathBuf>) -> io::Result<String> {
    match launch_with(execute, write) {
        Ok(output) => Err(io::Error::other(format!("the launch started: {}", output.status))),
        Err(error) => Ok(error.to_string()),
    }
}

/// Fail unless the launch started and its probe succeeded.
fn admitted(execute: Vec<PathBuf>, write: Vec<PathBuf>) -> io::Result<()> {
    let output = launch_with(execute, write)?;
    assert!(
        output.status.success(),
        "{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// A spawn grant for an executable inside a write grant is refused, and the refusal names both grants.
#[test]
fn a_granted_executable_inside_a_write_grant_is_refused() -> io::Result<()> {
    let folder = tool_folder("writable-tool")?;
    let tool = folder.0.join("tool");
    let message = refusal(vec![tool.clone()], vec![folder.0.clone()])?;
    assert!(
        message.contains(&format!("host.process.spawn for {}", tool.display()))
            && message.contains(&format!("host.fs.write for {}", folder.0.display())),
        "{message}"
    );
    Ok(())
}

/// A write grant that is the granted executable's own path is refused too.
#[test]
fn a_write_grant_on_the_granted_executable_itself_is_refused() -> io::Result<()> {
    let folder = tool_folder("written-tool")?;
    let tool = folder.0.join("tool");
    let message = refusal(vec![tool.clone()], vec![tool.clone()])?;
    assert!(
        message.contains(&format!("host.fs.write for {}", tool.display())),
        "{message}"
    );
    Ok(())
}

/// A granted executable beside a written file in the same folder, not under it, is admitted.
#[test]
fn a_granted_executable_beside_a_write_grant_is_admitted() -> io::Result<()> {
    let folder = tool_folder("beside-tool")?;
    admitted(vec![folder.0.join("tool")], vec![folder.0.join("notes")])
}

/// The launched executable is no grant's executable: a write grant on its own folder does not refuse the launch.
#[test]
fn the_launched_executable_inside_a_write_grant_is_not_refused() -> io::Result<()> {
    let program = std::env::current_exe()?.canonicalize()?;
    let folder = program.parent().ok_or(io::ErrorKind::InvalidData)?.to_path_buf();
    admitted(vec![PathBuf::from(GRANTED)], vec![folder])
}

/// A launcher's private temporary folder, made fresh for the launch, is a write grant no granted executable lies in.
#[test]
fn a_private_temporary_folder_does_not_refuse_the_launch() -> io::Result<()> {
    let scratch = tool_folder("private-scratch")?;
    let private = scratch.0.join("0.tmp");
    fs::create_dir(&private)?;
    admitted(vec![PathBuf::from(GRANTED)], vec![private])
}

/// On a volume that ignores letter case, a write grant spelled in other letters than the granted executable's folder
/// names that folder, and the launch is refused as for the same spelling. On a volume that tells case apart the two
/// spellings name different folders, the other one does not exist, and there is nothing to refuse.
#[cfg(target_os = "macos")]
#[test]
fn a_write_grant_spelled_in_other_letter_case_is_refused() -> io::Result<()> {
    let folder = tool_folder("case-tool")?;
    let tool = folder.0.join("tool");
    let name = folder.0.file_name().ok_or(io::ErrorKind::InvalidData)?;
    let respelled = folder.0.with_file_name(name.to_string_lossy().to_uppercase());
    if !respelled.exists() {
        return Ok(());
    }
    let message = refusal(vec![tool.clone()], vec![respelled])?;
    assert!(
        message.contains(&format!("host.process.spawn for {}", tool.display()))
            && message.contains(&format!("host.fs.write for {}", folder.0.display())),
        "{message}"
    );
    Ok(())
}

/// The empty child of the write grant tests: it only has to start.
#[test]
#[ignore = "started by the write grant launch tests"]
fn writable_launch_probe() {}
