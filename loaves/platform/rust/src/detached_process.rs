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
/// On Unix the service leads a process group of its own and starts with an empty signal mask. On Windows it has no
/// console, and the starter's three standard handles can no longer be inherited, now or later: a service would hold
/// them open, and whoever reads the starter's output would wait for the service to end. A stream that the starter
/// passes to another child on purpose still reaches it. A service that is started inside a job stays in it.
pub fn spawn_detached(command: &mut Command, errors: Option<String>) -> io::Result<Child> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        let _ = errors;
        crate::spawn_unmasked(command.process_group(0))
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
    /// earlier file keeps it, without a name.
    pub(super) fn private_file(path: &str) -> io::Result<File> {
        match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => crate::create_private(path),
        }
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
            Ok("starter") => println!("service {}.", spawn_detached(&mut copy("service")?, None)?.id()),
            #[cfg(windows)]
            Ok("speaker") => eprintln!("a last word"),
            #[cfg(windows)]
            Ok("owner") => {
                super::end_children_with_this_process()?;
                println!("service {}.", copy("service")?.stdout(Stdio::null()).spawn()?.id());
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

    /// A reader of the starter's output and errors is done when the starter is, though the service still runs.
    #[test]
    fn a_service_does_not_hold_its_starter_s_output() -> Result<(), Box<dyn std::error::Error>> {
        let begun = Instant::now();
        let output = copy("starter")?.stdin(Stdio::piped()).output()?;
        assert!(begun.elapsed() < LIFE / 2, "the reader waited for the service");
        let id = service(&String::from_utf8(output.stdout)?).ok_or("no service was started")?;
        #[cfg(windows)]
        {
            assert!(lives(id)?);
            let stopped = Command::new("taskkill")
                .args(["/f", "/pid", &id.to_string()])
                .output()?;
            assert!(stopped.status.success());
        }
        #[cfg(unix)]
        assert!(id > 0);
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

    /// What a service started ends with it, also when the service is ended from outside.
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
        assert!(lives(id)?);
        owner.kill()?;
        owner.wait()?;
        let ended = Instant::now() + Duration::from_secs(5);
        while lives(id)? && Instant::now() < ended {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!lives(id)?);
        Ok(())
    }
}
