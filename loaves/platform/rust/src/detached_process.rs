//! Services that outlive the command that starts them, and what each of them starts in turn.

use std::io;
use std::process::{Child, Command, Stdio};

/// Start `command` as a service that keeps nothing of its starter: null input and output, and no part in the starter's
/// interrupts.
///
/// `errors` names a file for what the service writes to its first error stream. Only Windows uses it. There a library
/// with a C runtime of its own, such as the compiler's, keeps the stream the process started with, whatever the
/// process points its standard error at later; on Unix it follows. A file of an earlier service at that path is
/// replaced. Only its owner can reach the file; when it cannot be made so, the stream is null as it is without a path.
/// Bounding the file is the service's own work.
///
/// On Unix the service leads a session of its own, and so a process group of its own, without a controlling terminal,
/// and starts with an empty signal mask: a terminal that the starter runs in neither signals the service nor stops it
/// when it reads or writes there. On Windows it has no console, and the starter's three standard handles can no longer
/// be inherited, now or later: a service would hold them open, and whoever reads the starter's output would wait for
/// the service to end. A stream that the starter passes to another child on purpose still reaches it. A service that is
/// started inside a job stays in it.
///
/// On Windows Ctrl+C, Ctrl+Break and a closing window in the starter's console do not reach the service, and it
/// outlives a starter that exits or is ended. Signing out ends it, and so does the end of a job that it was started in,
/// such as one that a terminal or a build server ends with its last program: Windows lets a process leave a job only
/// where the job allows it. The service and what it starts ignore Ctrl+C, also in a console of their own.
pub fn spawn_detached(command: &mut Command, errors: Option<String>) -> io::Result<Child> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        let _ = errors;
        // SAFETY: the callback runs in the child before it starts its program and makes only the system calls
        // `getsid`, `getpid` and `setsid`, which take no lock. A command started here before carries this callback
        // twice, and the first call has made the session already.
        unsafe {
            command.pre_exec(|| {
                if libc::getsid(0) != libc::getpid() && libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        crate::spawn_unmasked(command)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        if let Some(file) = errors.and_then(|path| windows::private_file(&path).ok()) {
            command.stderr(file);
        }
        windows::keep_standard_handles()?;
        let spawned = command.creation_flags(windows::DETACHED).spawn();
        // The command keeps neither the flags nor this process's handle to the file.
        command.creation_flags(0).stderr(Stdio::null());
        spawned
    }
}

#[cfg(windows)]
pub use windows::end_children_with_this_process;

/// The Windows side of a service's start and end.
#[cfg(windows)]
mod windows {
    use std::fs::{self, File};
    use std::io;
    use std::os::windows::io::RawHandle;
    use std::path::Path;

    use incan_std_primitives::held_files::replace_file_when_free;

    use crate::windows_host::Job;

    /// `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`: no console, and no interrupt from the starter's.
    pub(super) const DETACHED: u32 = 0x0800_0200;
    /// `HANDLE_FLAG_INHERIT`: a child started with inheritance gets the handle.
    const INHERIT: u32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Change the `mask` flags of a handle to `flags`; 0 on failure.
        fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    }

    /// Create the file at `path` for its owner alone, in place of an earlier one. A service that still writes to the
    /// earlier file keeps it, without a name. Of services that start at once each gets a file, and the last has the
    /// name. Windows can refuse the name while another start takes it, or a scanner reads the earlier file, so a
    /// refusal is tried again; without that the service would start with its errors going nowhere.
    pub(super) fn private_file(path: &str) -> io::Result<File> {
        let mut fresh = [0; 8];
        crate::windows_ownership::random(&mut fresh)?;
        let staged = format!("{path}.{:016x}", u64::from_ne_bytes(fresh));
        let file = crate::create_private(&staged)?;
        if let Err(error) = replace_file_when_free(Path::new(&staged), Path::new(path)) {
            drop(file);
            let _ = fs::remove_file(&staged);
            return Err(error);
        }
        Ok(file)
    }

    /// Stop children from inheriting this process's own standard handles. Every start in this process inherits what
    /// is inheritable, whichever streams the command names, because the standard library passes streams that way.
    pub(super) fn keep_standard_handles() -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;

        for handle in [
            io::stdin().as_raw_handle(),
            io::stdout().as_raw_handle(),
            io::stderr().as_raw_handle(),
        ] {
            // A process without a stream has null here, or the value of an invalid handle.
            if handle.is_null() || handle.addr() == usize::MAX {
                continue;
            }
            // SAFETY: the call changes one flag of a handle that this process holds, and closes nothing.
            if unsafe { SetHandleInformation(handle, INHERIT, 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    /// From now on, end every process that this one starts, and all they start, when this process ends, however it
    /// ends. Processes that already run are not affected. A service calls this once, at its start.
    pub fn end_children_with_this_process() -> io::Result<()> {
        let job = Job::new()?;
        job.end_with_its_handle()?;
        job.hold_this_process()?;
        // The system closes the only handle when this process ends, and that ends the job.
        std::mem::forget(job);
        Ok(())
    }
}

/// A console for the tests, read and typed into as a person would.
#[cfg(all(test, windows))]
mod console_tests;

/// What a starter leaves running.
#[cfg(all(test, windows))]
mod survival_tests;

#[cfg(test)]
mod tests {
    use super::spawn_detached;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// What a copy of the test program does, as the child of a test below.
    const ROLE: &str = "INCAN_TEST_DETACHED_ROLE";
    /// How long a service of these tests lives when nothing ends it.
    const LIFE: Duration = Duration::from_secs(12);

    /// A copy of the test program that plays `role`.
    fn copy(role: &str) -> std::io::Result<Command> {
        let mut command = Command::new(std::env::current_exe()?);
        command.args([
            "detached_process::tests::a_copy_plays_its_role",
            "--exact",
            "--nocapture",
        ]);
        command.env(ROLE, role);
        Ok(command)
    }

    /// The child. A run without a role does nothing.
    #[test]
    fn a_copy_plays_its_role() -> Result<(), Box<dyn std::error::Error>> {
        match std::env::var(ROLE).as_deref() {
            Ok("service") => std::thread::sleep(LIFE),
            Ok("starter") => {
                #[cfg(target_os = "linux")]
                take_terminal()?;
                let id = spawn_detached(&mut copy("service")?, None)?.id();
                println!("service {id}.");
                // Linux clears a session's terminal when its leader ends, so the service is read while its starter
                // runs.
                #[cfg(target_os = "linux")]
                {
                    let (session, terminal) = session_and_terminal(id)?;
                    println!("session {session} terminal {terminal}.");
                }
            }
            #[cfg(windows)]
            Ok("echo") => {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                println!("out {}.", line.trim_end());
                eprintln!("err {}.", line.trim_end());
            }
            #[cfg(windows)]
            Ok("runner") => run_after_a_service()?,
            #[cfg(windows)]
            Ok("console runner") => {
                let console = super::console_tests::Console::take()?;
                console.enter("typed\r")?;
                console.enter("typed\r")?;
                run_after_a_service()?;
                let shown = console.text()?;
                assert_eq!(shown.matches("out typed.").count(), 2, "{shown}");
                assert_eq!(shown.matches("err typed.").count(), 2, "{shown}");
            }
            #[cfg(windows)]
            Ok("speaker") => eprintln!("a last word"),
            #[cfg(windows)]
            Ok("owner") => {
                let earlier = copy("service")?.stdout(Stdio::null()).spawn()?.id();
                super::end_children_with_this_process()?;
                let later = copy("service")?.stdout(Stdio::null()).spawn()?.id();
                println!("earlier {earlier}, service {later}.");
                std::thread::sleep(LIFE);
            }
            _ => {}
        }
        Ok(())
    }

    /// The process id that a starter or an owner printed.
    fn service(output: &str) -> Option<u32> {
        output.split_once("service ")?.1.split_once('.')?.0.parse().ok()
    }

    /// Whether the process `id` is listed.
    #[cfg(windows)]
    fn lives(id: u32) -> std::io::Result<bool> {
        Ok(crate::process_arguments()?.iter().any(|(listed, _)| *listed == id))
    }

    /// The session and the controlling terminal of the process `id` as Linux lists them; a terminal of 0 is none.
    #[cfg(target_os = "linux")]
    fn session_and_terminal(id: u32) -> Result<(u32, i64), Box<dyn std::error::Error>> {
        let status = std::fs::read_to_string(format!("/proc/{id}/stat"))?;
        // The program name can hold spaces and parentheses; the fields after it are state, parent, group, session and
        // terminal.
        let (_, fields) = status.rsplit_once(')').ok_or("a malformed process status")?;
        let mut fields = fields.split_whitespace().skip(3);
        let session = fields.next().ok_or("no session")?.parse()?;
        let terminal = fields.next().ok_or("no terminal")?.parse()?;
        Ok((session, terminal))
    }

    /// Lead a session of its own whose controlling terminal is this process's input, as a program that a terminal
    /// window starts is in such a session. The starter does this itself rather than through a callback in the test's
    /// start of it: a callback makes the test process fork, and until the copy starts its program it holds files that
    /// other tests write and then run.
    #[cfg(target_os = "linux")]
    fn take_terminal() -> std::io::Result<()> {
        // SAFETY: both calls take plain integers and change only this process's session and terminal.
        if unsafe { libc::setsid() } == -1 || unsafe { libc::ioctl(0, libc::TIOCSCTTY, 0) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// A new pseudo-terminal: the side that keeps it open, and the side a program has as its terminal.
    #[cfg(target_os = "linux")]
    fn pseudo_terminal() -> std::io::Result<(std::fs::File, std::fs::File)> {
        use std::os::fd::FromRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        // SAFETY: the call takes plain flags and returns a new descriptor or -1.
        let opened = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
        if opened < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the descriptor is new and nothing else owns it.
        let controller = unsafe { std::fs::File::from_raw_fd(opened) };
        let mut name = [0 as libc::c_char; 128];
        // SAFETY: the descriptor is open for each call, and `name` is writable for its whole length.
        if unsafe { libc::grantpt(opened) } != 0
            || unsafe { libc::unlockpt(opened) } != 0
            || unsafe { libc::ptsname_r(opened, name.as_mut_ptr(), name.len()) } != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `ptsname_r` succeeded, so `name` holds a terminated path.
        let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
        let terminal = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(name.to_str().map_err(std::io::Error::other)?)?;
        Ok((controller, terminal))
    }

    /// A reader of the starter's output and errors is done when the starter is, though the service still runs. On
    /// Linux the starter runs from a terminal of its own, as one started in a terminal window does, and the service
    /// keeps neither the starter's session nor that terminal.
    #[test]
    fn a_service_does_not_hold_its_starter_s_output() -> Result<(), Box<dyn std::error::Error>> {
        let mut starter = copy("starter")?;
        // The starter takes its input as its terminal.
        #[cfg(target_os = "linux")]
        let _controller = {
            let (controller, terminal) = pseudo_terminal()?;
            starter.stdin(terminal);
            controller
        };
        #[cfg(not(target_os = "linux"))]
        starter.stdin(Stdio::piped());
        let begun = Instant::now();
        let output = starter.output()?;
        assert!(begun.elapsed() < LIFE / 2, "the reader waited for the service");
        let printed = String::from_utf8(output.stdout)?;
        let id = service(&printed).ok_or("no service was started")?;
        #[cfg(windows)]
        {
            assert!(lives(id)?);
            let stopped = Command::new("taskkill")
                .args(["/f", "/pid", &id.to_string()])
                .output()?;
            assert!(stopped.status.success());
        }
        #[cfg(unix)]
        {
            let group = libc::pid_t::try_from(id)?;
            // SAFETY: `killpg` takes plain integers; the service leads its own group, which holds nothing else.
            let ended = unsafe { libc::killpg(group, libc::SIGKILL) };
            assert_eq!(ended, 0, "the service does not lead a group of its own");
        }
        #[cfg(target_os = "linux")]
        assert!(
            printed.contains(&format!("session {id} terminal 0.")),
            "the service kept its starter's session or terminal: {printed}"
        );
        Ok(())
    }

    /// Start a service, then one child plainly and one in a job, both with this process's own three streams.
    #[cfg(windows)]
    fn run_after_a_service() -> Result<(), Box<dyn std::error::Error>> {
        let mut service = spawn_detached(&mut copy("service")?, None)?;
        let plain = copy("echo")?.status();
        let held = crate::ProcessGroup::spawn(&mut copy("echo")?).and_then(|(mut child, _group)| child.wait());
        service.kill()?;
        service.wait()?;
        assert!(plain?.success() && held?.success());
        Ok(())
    }

    /// A child that is started after a service with the starter's own streams reads its input and writes to its output
    /// and errors. The standard library gives such a child inheritable copies of the handles, whatever the state of
    /// the handles themselves, which is why the starter may keep them. The input holds one line, which the first of
    /// the two children reads; the second finds the end.
    #[cfg(windows)]
    #[test]
    fn a_later_child_has_its_starter_s_pipes_and_files() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;

        let mut starter = copy("runner")?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        starter
            .stdin
            .take()
            .ok_or("the starter has no input")?
            .write_all(b"given\n")?;
        let output = starter.wait_with_output()?;
        let (out, err) = (String::from_utf8(output.stdout)?, String::from_utf8(output.stderr)?);
        assert!(output.status.success(), "{err}");
        assert!(out.contains("out given.") && out.contains("out ."), "{out}");
        assert!(err.contains("err given.") && err.contains("err ."), "{err}");

        let folder = std::env::temp_dir().join(format!("incan-later-child-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let path = |name: &str| folder.join(name);
        std::fs::write(path("in"), "given\n")?;
        let status = copy("runner")?
            .stdin(std::fs::File::open(path("in"))?)
            .stdout(std::fs::File::create(path("out"))?)
            .stderr(std::fs::File::create(path("err"))?)
            .status()?;
        let (out, err) = (
            std::fs::read_to_string(path("out"))?,
            std::fs::read_to_string(path("err"))?,
        );
        std::fs::remove_dir_all(&folder)?;
        assert!(status.success(), "{err}");
        assert!(out.contains("out given.") && out.contains("out ."), "{out}");
        assert!(err.contains("err given.") && err.contains("err ."), "{err}");
        Ok(())
    }

    /// The same for a starter whose three streams are a console, which here has no window.
    #[cfg(windows)]
    #[test]
    fn a_later_child_has_its_starter_s_console() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::process::CommandExt;

        /// `CREATE_NO_WINDOW`: a console of its own that is not shown.
        const HIDDEN_CONSOLE: u32 = 0x0800_0000;
        let folder = std::env::temp_dir().join(format!("incan-console-child-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let status = copy("console runner")?
            .env(super::console_tests::REPORT, folder.join("report"))
            .creation_flags(HIDDEN_CONSOLE)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        let report = std::fs::read_to_string(folder.join("report")).unwrap_or_default();
        std::fs::remove_dir_all(&folder)?;
        assert!(status.success(), "the console showed: {report}");
        assert!(report.contains("out typed."), "the console showed: {report}");
        Ok(())
    }

    /// The service's error stream is a file that only its owner reaches and that replaces an earlier one. Without a
    /// folder to hold it the service starts all the same.
    #[cfg(windows)]
    #[test]
    fn a_service_s_errors_reach_a_private_file() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-detached-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let file = folder.join("service.errors");
        std::fs::write(&file, "of an earlier service, longer than the new text\n")?;
        let path = file.to_str().ok_or("the temporary folder is not Unicode")?;
        let mut command = copy("speaker")?;
        assert!(spawn_detached(&mut command, Some(path.to_owned()))?.wait()?.success());
        let text = std::fs::read_to_string(&file)?;
        let private = crate::only_owner_reaches(path)?;
        std::fs::remove_dir_all(&folder)?;
        assert_eq!(text, "a last word\n");
        assert!(private);
        assert!(spawn_detached(&mut command, Some(path.to_owned()))?.wait()?.success());
        assert!(!file.exists());
        Ok(())
    }

    /// An earlier error file that another program holds for a moment does not cost the service its own.
    #[cfg(windows)]
    #[test]
    fn a_held_error_file_is_waited_for() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        /// `FILE_SHARE_READ`: others may read, and neither write nor delete.
        const SHARE_READ: u32 = 1;
        let folder = std::env::temp_dir().join(format!("incan-detached-held-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let file = folder.join("service.errors");
        std::fs::write(&file, "of an earlier service\n")?;
        let path = file.to_str().ok_or("the temporary folder is not Unicode")?;
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(&file)?;
        let ended = std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(holder);
            });
            spawn_detached(&mut copy("speaker")?, Some(path.to_owned()))?.wait()
        });
        let text = std::fs::read_to_string(&file)?;
        std::fs::remove_dir_all(&folder)?;
        assert!(ended?.success());
        assert_eq!(text, "a last word\n");
        Ok(())
    }

    /// Services that start at once each get a private file for their errors, and one file stays at the name.
    #[cfg(windows)]
    #[test]
    fn services_that_start_at_once_each_keep_their_errors() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write;

        let folder = std::env::temp_dir().join(format!("incan-detached-many-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let file = folder.join("service.errors");
        let path = file.to_str().ok_or("the temporary folder is not Unicode")?;
        let made = std::thread::scope(|scope| {
            let starts = [(); 8].map(|()| {
                scope.spawn(|| (0..50).try_for_each(|_| super::windows::private_file(path)?.write_all(b"an error\n")))
            });
            starts.map(|start| start.join().map_err(|_| "a start panicked"))
        });
        let left = std::fs::read_dir(&folder)?.count();
        let (text, private) = (std::fs::read_to_string(&file), crate::only_owner_reaches(path));
        std::fs::remove_dir_all(&folder)?;
        for start in made {
            start??;
        }
        assert_eq!((left, text?.as_str(), private?), (1, "an error\n", true));
        Ok(())
    }

    /// What a service started ends with it, also when the service is ended from outside. What it had started before it
    /// asked for that lives on.
    #[cfg(windows)]
    #[test]
    fn what_a_service_started_ends_with_it() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Read;

        let mut owner = copy("owner")?.stdout(Stdio::piped()).spawn()?;
        let mut output = owner.stdout.take().ok_or("the owner has no output")?;
        let mut text = String::new();
        let mut byte = [0_u8; 1];
        while service(&text).is_none() && output.read(&mut byte)? == 1 {
            text.push(char::from(byte[0]));
        }
        let id = service(&text).ok_or("no service was started")?;
        let earlier = text.split_once("earlier ").and_then(|(_, rest)| rest.split_once(','));
        let earlier: u32 = earlier.ok_or("no earlier process was started")?.0.parse()?;
        assert!(lives(id)? && lives(earlier)?);
        owner.kill()?;
        owner.wait()?;
        let ended = Instant::now() + Duration::from_secs(5);
        while lives(id)? && Instant::now() < ended {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (ended, kept) = (!lives(id)?, lives(earlier)?);
        let stopped = Command::new("taskkill")
            .args(["/f", "/pid", &earlier.to_string()])
            .output()?;
        assert!(ended && kept && stopped.status.success(), "{ended} {kept}");
        Ok(())
    }
}
