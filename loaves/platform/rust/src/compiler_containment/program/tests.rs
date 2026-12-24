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
