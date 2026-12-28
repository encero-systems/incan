//! A program started under another name, as a multi-call executable reads its role from the name it was started by.

#[cfg(windows)]
use incan_std_primitives::program_files::startable_program;
use std::path::Path;
use std::process::Command;

/// A command that runs `program` as the program whose name is `stem`.
///
/// On Unix the executable at `program` starts with `stem` as its `argv[0]`. Windows passes no separate first argument,
/// so there the command runs the file beside `program` named `stem`, adding the executable suffix only when absent,
/// such as the hard link `oven.exe` beside `incan.exe` for either `oven` or `oven.exe`. Pass `program` as a full path:
/// a bare `incan.exe` gives a bare `oven.exe`, which Windows then searches for. A Windows path of 260 or more
/// characters starts too ([`startable_program`]).
pub fn named_program(program: &Path, stem: &str) -> Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        let mut command = Command::new(program);
        command.arg0(stem);
        command
    }
    #[cfg(windows)]
    {
        let has_suffix = Path::new(stem)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
        let name = if has_suffix {
            stem.to_owned()
        } else {
            format!("{stem}{}", std::env::consts::EXE_SUFFIX)
        };
        let named = program.with_file_name(name);
        Command::new(startable_program(&named))
    }
}

#[cfg(test)]
mod tests {
    use super::named_program;
    use std::path::Path;

    /// The Unix child runs the given executable and reads the given name as its own.
    #[cfg(unix)]
    #[test]
    fn a_unix_child_reads_the_name_it_was_started_by() -> Result<(), Box<dyn std::error::Error>> {
        let mut command = named_program(Path::new("/bin/sh"), "incan-named");
        assert_eq!(command.get_program(), "/bin/sh");
        let output = command.args(["-c", "printf %s \"$0\""]).output()?;
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout)?, "incan-named");
        Ok(())
    }

    /// What a copy of the test program does, as the child of the test below.
    #[cfg(unix)]
    const ROLE: &str = "INCAN_TEST_NAMED_ROLE";
    /// The name the service of the test below is started under.
    #[cfg(unix)]
    const NAME: &str = "incan-named-service";
    /// How long that service lives when nothing ends it.
    #[cfg(unix)]
    const LIFE: std::time::Duration = std::time::Duration::from_secs(12);

    /// A copy of the test program that plays `role` when started as `command`.
    #[cfg(unix)]
    fn plays(mut command: std::process::Command, role: &str) -> std::process::Command {
        command.args(["named_program::tests::a_copy_plays_its_role", "--exact", "--nocapture"]);
        command.env(ROLE, role);
        command
    }

    /// The child: a starter starts the service under [`NAME`] through `spawn_detached` and prints its process id; the
    /// service sleeps. A run without a role does nothing.
    #[cfg(unix)]
    #[test]
    fn a_copy_plays_its_role() -> Result<(), Box<dyn std::error::Error>> {
        match std::env::var(ROLE).as_deref() {
            Ok("service") => std::thread::sleep(LIFE),
            Ok("starter") => {
                let mut service = plays(named_program(&std::env::current_exe()?, NAME), "service");
                println!("service {}.", crate::spawn_detached(&mut service, None)?.id());
            }
            _ => {}
        }
        Ok(())
    }

    /// A program started under another name through `spawn_detached` leads a process group of its own, carries that
    /// name, and does not keep a reader of its starter's output waiting.
    #[cfg(unix)]
    #[test]
    fn a_named_service_leads_its_own_group_and_outlives_its_starter_s_reader() -> Result<(), Box<dyn std::error::Error>>
    {
        let begun = std::time::Instant::now();
        let starter = plays(std::process::Command::new(std::env::current_exe()?), "starter")
            .stdin(std::process::Stdio::null())
            .output()?;
        assert!(begun.elapsed() < LIFE / 2, "the reader waited for the service");
        let printed = String::from_utf8(starter.stdout)?;
        let id: libc::pid_t = printed
            .split_once("service ")
            .and_then(|(_, rest)| rest.split_once('.'))
            .ok_or("no service was started")?
            .0
            .parse()?;
        // SAFETY: `getpgid` takes a plain integer and reads one process's group.
        let group = unsafe { libc::getpgid(id) };
        let shown = std::process::Command::new("/bin/ps")
            .args(["-o", "args=", "-p", &id.to_string()])
            .output()?;
        assert_eq!(group, id, "the service does not lead a group of its own");
        // SAFETY: the service leads its own group, as just checked, so this ends that group alone.
        unsafe { libc::killpg(id, libc::SIGKILL) };
        let shown = String::from_utf8(shown.stdout)?;
        assert!(shown.trim_start().starts_with(NAME), "{shown}");
        Ok(())
    }

    /// The Windows command runs the executable of that stem beside the program.
    #[cfg(windows)]
    #[test]
    fn a_windows_child_runs_the_file_of_its_name() {
        let command = named_program(Path::new(r"C:\home\bin\incan.exe"), "oven");
        assert_eq!(command.get_program(), r"C:\home\bin\oven.exe");
        for name in ["oven.exe", "OVEN.EXE"] {
            let command = named_program(Path::new(r"C:\home\bin\incan.exe"), name);
            assert_eq!(command.get_program(), Path::new(r"C:\home\bin").join(name));
        }
    }

    /// A program starts from folders with awkward names and from a path that Windows starts only when it is verbatim.
    #[cfg(windows)]
    #[test]
    fn a_program_starts_from_an_awkward_folder() -> Result<(), Box<dyn std::error::Error>> {
        let root = crate::test_folder::TestFolder::new("named-program")?;
        let long = ["x"; 3].map(|part| part.repeat(100)).join(r"\");
        for folder in ["a b  c", "\u{e9} \u{65e5}", "50% & (x)^!;,=", "CON", long.as_str()] {
            let folder = root.path().join(folder);
            std::fs::create_dir_all(&folder)?;
            let copy = folder.join("incan-named-copy.exe");
            std::fs::copy(std::env::current_exe()?, &copy)?;
            let listed = named_program(&folder.join("incan.exe"), "incan-named-copy")
                .args(["--list", "--exact", "no such test"])
                .output()?;
            assert!(listed.status.success(), "{}", copy.display());
            if copy.as_os_str().len() >= 260 {
                let plain = std::process::Command::new(&copy).arg("--list").output();
                assert!(
                    plain.is_err(),
                    "Rust now starts a long plain path, so the helper is not needed"
                );
            }
        }
        Ok(())
    }
}
