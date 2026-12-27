use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::{
    io::Read,
    os::fd::{AsRawFd, FromRawFd},
    os::unix::process::CommandExt,
};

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

/// Start the governed test child with independently selected read, write, and environment rights. On Linux its
/// standard input is its controlling terminal, which it must not type into, and its user's keyring holds a key of the
/// launcher, which it must not find.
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
    #[cfg(target_os = "linux")]
    let (terminal, input) = controlling_terminal(&mut command)?;
    #[cfg(target_os = "linux")]
    let _key = UserKey::add(&format!("incan-launcher-{}", std::process::id()))?;
    #[cfg(not(target_os = "linux"))]
    let input = Stdio::null();
    let child = contained_program(
        &mut command,
        program,
        ProgramContainment {
            read: vec![readable.to_string_lossy().into_owned()],
            write: vec![writable.to_string_lossy().into_owned()],
            execute: Vec::new(),
            startup: Vec::new(),
            environment: vec![
                ("INCAN_TEST_PROGRAM_FIXTURE".into(), fixture.0.as_os_str().to_owned()),
                (
                    "INCAN_TEST_PROGRAM_PARENT".into(),
                    std::process::id().to_string().into(),
                ),
            ],
        },
        input,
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
    #[cfg(target_os = "linux")]
    {
        let mut typed = [0u8; 16];
        let read = (&terminal).read(&mut typed);
        assert!(
            matches!(&read, Err(error) if error.kind() == io::ErrorKind::WouldBlock),
            "the contained program typed into its terminal: {read:?} {typed:?}"
        );
    }
    Ok(())
}

/// The type and the keyring of the test's keys: a user key in the keyring every process of its user can reach.
#[cfg(target_os = "linux")]
const KEY_TYPE: &std::ffi::CStr = c"user";
#[cfg(target_os = "linux")]
const USER_KEYRING: libc::c_long = -4;
#[cfg(target_os = "linux")]
const KEYCTL_INVALIDATE: libc::c_long = 21;

/// A key that the launching test holds in its user's keyring while it lives, named by its process.
#[cfg(target_os = "linux")]
struct UserKey(libc::c_long);

#[cfg(target_os = "linux")]
impl UserKey {
    /// Add the key `name` with a value only the launcher knows.
    fn add(name: &str) -> io::Result<Self> {
        let name = std::ffi::CString::new(name).map_err(io::Error::other)?;
        let value = b"held by the launcher";
        // SAFETY: add_key reads the live NUL-terminated type and name and `value.len()` bytes of the value.
        let key = unsafe {
            libc::syscall(
                libc::SYS_add_key,
                KEY_TYPE.as_ptr(),
                name.as_ptr(),
                value.as_ptr(),
                value.len(),
                USER_KEYRING,
            )
        };
        if key < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(key))
    }

    /// Find the key `name` in this user's keyrings, as any process of the user can when nothing refuses it.
    fn find(name: &str) -> io::Result<libc::c_long> {
        let name = std::ffi::CString::new(name).map_err(io::Error::other)?;
        // SAFETY: request_key reads the live NUL-terminated type and name; it is given no callout text.
        let key = unsafe {
            libc::syscall(
                libc::SYS_request_key,
                KEY_TYPE.as_ptr(),
                name.as_ptr(),
                std::ptr::null::<libc::c_char>(),
                0,
            )
        };
        if key < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(key)
    }
}

#[cfg(target_os = "linux")]
impl Drop for UserKey {
    /// Invalidate the key, also after an assertion fails, so it leaves the user's keyring.
    fn drop(&mut self) {
        // SAFETY: keyctl takes the scalar operation and key id.
        unsafe { libc::syscall(libc::SYS_keyctl, KEYCTL_INVALIDATE, self.0) };
    }
}

/// A new pseudo-terminal that `command`'s child starts on as its standard input and controlling terminal, as a program
/// launched from an interactive shell does: the nonblocking side that reads what is typed into the terminal, and the
/// child's input.
#[cfg(target_os = "linux")]
fn controlling_terminal(command: &mut Command) -> io::Result<(fs::File, Stdio)> {
    // SAFETY: posix_openpt takes flags only and returns a new descriptor, which `master` then owns.
    let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC | libc::O_NONBLOCK) };
    if master < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor was just returned to this function and nothing else owns it.
    let master = unsafe { fs::File::from_raw_fd(master) };
    // SAFETY: unlockpt and TIOCGPTPEER act on the live master; TIOCGPTPEER returns a new descriptor for its terminal.
    let terminal = unsafe {
        if libc::unlockpt(master.as_raw_fd()) != 0 {
            return Err(io::Error::last_os_error());
        }
        libc::ioctl(
            master.as_raw_fd(),
            libc::TIOCGPTPEER,
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        )
    };
    if terminal < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the terminal descriptor is new and its ownership moves into the child's input.
    let input = unsafe { Stdio::from_raw_fd(terminal) };
    // SAFETY: the callback runs in the forked child before the containment is installed, and makes only the
    // async-signal-safe calls that start a session whose controlling terminal is the child's standard input.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok((master, input))
}

/// Exercise the governed rights from a real owned child and verify that it can still create a thread, while its
/// launcher's signals, its user's keyrings and the input of its terminal stay out of its reach.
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
    // Its signals stay inside the containment: the launcher outside it cannot be reached.
    // SAFETY: kill with signal 0 only checks whether the signal could be sent.
    #[cfg(target_os = "linux")]
    assert!(
        unsafe { libc::kill(libc::getppid(), 0) } != 0,
        "the launcher can be signaled"
    );
    // Its user's keyrings lie outside every grant: it neither finds the launcher's key nor leaves one of its own.
    #[cfg(target_os = "linux")]
    {
        let parent = std::env::var("INCAN_TEST_PROGRAM_PARENT").map_err(io::Error::other)?;
        let found = UserKey::find(&format!("incan-launcher-{parent}"));
        assert!(found.is_err(), "the launcher's key was found: {found:?}");
        let planted = UserKey::add(&format!("incan-planted-{}", std::process::id()));
        assert!(planted.is_err(), "a key was added to the user's keyring");
    }
    // Typing into its terminal would run what it typed in the launching shell, outside the containment, in any
    // spelling of the request: the kernel reads only its low 32 bits.
    #[cfg(target_os = "linux")]
    for request in [libc::TIOCSTI, libc::TIOCSTI | (1 << 32), libc::TIOCLINUX] {
        let typed = 0u8;
        // SAFETY: the request reads one byte from the live `typed`; standard input is this program's terminal.
        let result = unsafe { libc::ioctl(0, request, &raw const typed) };
        assert!(result < 0, "the terminal request {request:#x} was admitted");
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
            startup: Vec::new(),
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
/// its own executable again, and an executable in the same folder that no grant names is refused. On Linux what the
/// program starts ends as it would uncontained: a copy that aborts ends by `SIGABRT`, and one the program kills by its
/// kill.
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
            startup: Vec::new(),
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

/// Start this executable again, on Linux end copies of it by an abort and by a kill, then fail to start the executable
/// beside it.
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
    #[cfg(target_os = "linux")]
    ends_what_it_started()?;
    match Command::new(&sibling).arg("--list").stdin(Stdio::piped()).output() {
        Ok(output) if output.status.success() => Err(io::Error::other("an executable beside the launched one started")),
        _ => Ok(()),
    }
}

/// In the own executable probe: start two copies of this executable, one that aborts and one this kills, and require
/// that each ends by its own signal.
#[cfg(target_os = "linux")]
fn ends_what_it_started() -> io::Result<()> {
    use std::os::unix::process::ExitStatusExt;

    let (_, test_module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
    let ending = |end: &str| -> io::Result<std::process::Child> {
        Command::new(std::env::current_exe()?)
            .args(["--exact", &format!("{test_module}::ending_probe"), "--ignored"])
            .env(END_VARIABLE, end)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    let aborted = ending("abort")?.wait_with_output()?.status;
    assert_eq!(aborted.signal(), Some(libc::SIGABRT), "an abort ended as {aborted}");
    let mut waiting = ending("wait")?;
    waiting.kill()?;
    let killed = waiting.wait_with_output()?.status;
    assert_eq!(killed.signal(), Some(libc::SIGKILL), "a kill ended as {killed}");
    Ok(())
}

/// Names how the ending probe ends: `abort`, or anything else to wait for the end of its input.
const END_VARIABLE: &str = "INCAN_TEST_END";

/// The copy that the own executable probe ends: it aborts without leaving a core file, or waits until its input
/// closes or it is killed.
#[test]
#[ignore = "started by the own executable probe"]
fn ending_probe() -> io::Result<()> {
    if std::env::var_os(END_VARIABLE).is_some_and(|end| end == "abort") {
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: setrlimit only reads the live limit.
        if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &raw const none) } != 0 {
            return Err(io::Error::last_os_error());
        }
        std::process::abort();
    }
    io::copy(&mut io::stdin(), &mut io::sink())?;
    Ok(())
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
fn launch_with(execute: Vec<PathBuf>, write: Vec<PathBuf>) -> io::Result<std::process::Output> {
    launch_loading(execute, write, Vec::new())
}

/// Launch as [`launch_with`] does, with `startup` as the files the program loads to start.
fn launch_loading(
    mut execute: Vec<PathBuf>,
    write: Vec<PathBuf>,
    startup: Vec<PathBuf>,
) -> io::Result<std::process::Output> {
    let program = std::env::current_exe()?.canonicalize()?.to_string_lossy().into_owned();
    let (_, test_module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
    let child_test = format!("{test_module}::writable_launch_probe");
    if cfg!(target_os = "linux") && !execute.is_empty() {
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
            startup: text(startup),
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

/// A spawn grant for an executable inside a write grant is refused, and the refusal names both grants. So is every
/// other spelling of that write grant: a trailing slash, a `..`, a linked parent folder, and a write grant that holds
/// the executable as a hard link of its own, or is one. Writing through any of them changes the granted executable.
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
    let linked = folder
        .0
        .with_file_name(format!("incan-linked-tool-{}", std::process::id()));
    std::os::unix::fs::symlink(&folder.0, &linked)?;
    let _linked = Fixture(linked.clone());
    let written = folder.0.join("written");
    fs::create_dir(&written)?;
    let other_name = written.join("tool-link");
    fs::hard_link(&tool, &other_name)?;
    let spellings = [
        PathBuf::from(format!("{}/", folder.0.display())),
        folder.0.join("written").join(".."),
        linked,
        written.clone(),
        other_name.clone(),
    ];
    for write in spellings {
        let message = refusal(vec![tool.clone()], vec![write.clone()])
            .map_err(|error| io::Error::other(format!("{}: {error}", write.display())))?;
        assert!(
            message.contains(&format!("host.process.spawn for {}", tool.display())),
            "{}: {message}",
            write.display()
        );
    }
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

/// A file the program loads to start, inside a write grant of the launch, is refused with or without a spawn grant:
/// the next program to load it would run what this one wrote. The refusal names the file and the write grant. A write
/// grant that holds the file under another name, a hard link, is refused too, and its refusal names that link.
#[test]
fn a_startup_file_inside_a_write_grant_is_refused() -> io::Result<()> {
    let folder = tool_folder("writable-startup")?;
    let library = folder.0.join("notes");
    let written = folder.0.join("written");
    fs::create_dir(&written)?;
    fs::hard_link(&library, written.join("notes-link"))?;
    for execute in [vec![PathBuf::from(GRANTED)], Vec::new()] {
        for (write, named) in [(&folder.0, &folder.0), (&written, &written.join("notes-link"))] {
            let refused = startup_refusal(execute.clone(), vec![write.clone()], vec![library.clone()])
                .map_err(|error| io::Error::other(format!("{}: {error}", write.display())))?;
            assert!(
                refused.contains(&format!("loads {} to start", library.display()))
                    && refused.contains(&format!("host.fs.write for {}", write.display()))
                    && refused.contains(&format!("leaves {} out", named.display())),
                "{refused}"
            );
        }
    }
    Ok(())
}

/// A startup file reached through a link inside a write grant is refused, though the file it names lies outside: the
/// program could repoint the link. The refusal names the first writable place on the recorded path, the granted folder
/// that holds the link.
#[test]
fn a_startup_file_through_a_link_inside_a_write_grant_is_refused() -> io::Result<()> {
    let folder = tool_folder("linked-startup")?;
    let written = folder.0.join("written");
    fs::create_dir(&written)?;
    let link = written.join("libraries");
    std::os::unix::fs::symlink(&folder.0, &link)?;
    let refused = startup_refusal(Vec::new(), vec![written.clone()], vec![link.join("notes")])?;
    assert!(
        refused.contains(&format!("loads {} to start", link.join("notes").display()))
            && refused.contains(&format!("through {},", written.display()))
            && refused.contains(&format!("host.fs.write for {}", written.display())),
        "{refused}"
    );
    Ok(())
}

/// A startup file reached through two links, where only the second lies inside a write grant, is refused: the second
/// link is reached through the first one's target alone, and the program could repoint it.
#[test]
fn a_startup_file_through_a_second_link_inside_a_write_grant_is_refused() -> io::Result<()> {
    let folder = tool_folder("second-link-startup")?;
    let written = folder.0.join("written");
    fs::create_dir(&written)?;
    let second = written.join("libraries");
    std::os::unix::fs::symlink(&folder.0, &second)?;
    let first = folder.0.join("first");
    std::os::unix::fs::symlink(&second, &first)?;
    let refused = startup_refusal(Vec::new(), vec![written.clone()], vec![first.join("notes")])?;
    assert!(
        refused.contains(&format!("loads {} to start", first.join("notes").display()))
            && refused.contains(&format!("host.fs.write for {}", written.display())),
        "{refused}"
    );
    Ok(())
}

/// A startup path that is relative, or that passes through an entry that does not exist, is refused, and the refusal
/// names the recorded file.
#[test]
fn a_startup_path_that_cannot_be_walked_is_refused() -> io::Result<()> {
    let folder = tool_folder("unwalked-startup")?;
    let missing = folder.0.join("missing").join("notes");
    for recorded in [PathBuf::from("libraries/notes"), missing] {
        let refused = startup_refusal(Vec::new(), Vec::new(), vec![recorded.clone()])?;
        assert!(
            refused.contains(&format!("the launch loads {} to start, and ", recorded.display())),
            "{refused}"
        );
    }
    Ok(())
}

/// A startup file beside a write grant is admitted, with a spawn grant and without.
#[test]
fn a_startup_file_beside_a_write_grant_is_admitted() -> io::Result<()> {
    let folder = tool_folder("beside-startup")?;
    let written = folder.0.join("written");
    fs::create_dir(&written)?;
    for execute in [vec![PathBuf::from(GRANTED)], Vec::new()] {
        let output = launch_loading(execute, vec![written.clone()], vec![folder.0.join("notes")])?;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(())
}

/// The refusal of a launch loading `startup`, or a failure if the launch started.
fn startup_refusal(execute: Vec<PathBuf>, write: Vec<PathBuf>, startup: Vec<PathBuf>) -> io::Result<String> {
    match launch_loading(execute, write, startup) {
        Ok(output) => Err(io::Error::other(format!("the launch started: {}", output.status))),
        Err(error) => Ok(error.to_string()),
    }
}

/// A contained program cannot make a hard link, in a folder it may write, to a file it may only read: the link would
/// be a second name, inside its write grant, for a file outside it. The test makes its own scratch file to read.
#[test]
fn a_hard_link_from_a_read_only_file_into_a_write_grant_is_refused() -> io::Result<()> {
    let folder = tool_folder("hard-link")?;
    let written = folder.0.join("written");
    fs::create_dir(&written)?;
    let readable = folder.0.join("notes");
    let program = std::env::current_exe()?.canonicalize()?.to_string_lossy().into_owned();
    let (_, test_module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
    let child_test = format!("{test_module}::hard_link_probe");
    let mut command = Command::new(&program);
    command.args(["--exact", &child_test, "--ignored", "--nocapture"]);
    let child = contained_program(
        &mut command,
        program,
        ProgramContainment {
            read: vec![readable.to_string_lossy().into_owned()],
            write: vec![written.to_string_lossy().into_owned()],
            execute: Vec::new(),
            startup: Vec::new(),
            environment: vec![
                ("INCAN_TEST_LINK_SOURCE".into(), readable.into_os_string()),
                ("INCAN_TEST_LINK_FOLDER".into(), written.clone().into_os_string()),
            ],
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
    assert!(
        !written.join("linked").exists(),
        "the contained program made the hard link"
    );
    Ok(())
}

/// Try to hard-link the readable file into the writable folder, and succeed only when the host refuses it, while a
/// plain file can still be written there.
#[test]
#[ignore = "started by the hard link test"]
fn hard_link_probe() -> io::Result<()> {
    let source = PathBuf::from(std::env::var_os("INCAN_TEST_LINK_SOURCE").ok_or(io::ErrorKind::NotFound)?);
    let folder = PathBuf::from(std::env::var_os("INCAN_TEST_LINK_FOLDER").ok_or(io::ErrorKind::NotFound)?);
    assert_eq!(fs::read_to_string(&source)?, "notes");
    fs::write(folder.join("written"), "written")?;
    match fs::hard_link(&source, folder.join("linked")) {
        Ok(()) => Err(io::Error::other(
            "a hard link to a read-only file was made in a write grant",
        )),
        Err(_) => Ok(()),
    }
}

/// The empty child of the write grant tests: it only has to start.
#[test]
#[ignore = "started by the write grant launch tests"]
fn writable_launch_probe() {}
