//! A started child and everything it starts, ended as one.
//!
//! Unix has process groups, which a number names. Windows has no group that a process number names; there a Job Object
//! holds the child and its descendants, and only its handle reaches it. [`ProcessGroup`] is the one shape both fit.

use std::io;
use std::process::{Child, Command, ExitStatus};

/// `CREATE_NO_WINDOW`: a console program gets a console of its own that is never shown, and so does what it starts.
#[cfg(windows)]
pub(crate) const NO_WINDOW: u32 = 0x0800_0000;

/// Let `command` open no console window when it is started, for a caller that runs a program once and waits for it,
/// with no group of its own.
///
/// On Windows the program gets a console of its own that is never shown, so a caller without a console opens no
/// window; this replaces any creation flags `command` carried. Unix has no such windows, and `command` is unchanged: it
/// gets no process group and no signal mask of its own.
pub fn without_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        command.creation_flags(NO_WINDOW);
    }
    command
}

/// The child [`ProcessGroup::spawn`] started and every process that child has started since.
///
/// Dropping the group ends nothing, and the group outlives a starter that is ended, unless `end_with_owner`, which only
/// Windows has, was called. On Unix a process leaves the group by starting its own; on Windows none leaves the job.
#[derive(Debug)]
pub struct ProcessGroup {
    /// The process group, named by its leader's process id.
    #[cfg(unix)]
    leader: libc::pid_t,
    /// The Job Object that holds the child and its descendants.
    #[cfg(windows)]
    job: crate::windows_host::Job,
}

impl ProcessGroup {
    /// Start `command` in a new group of its own.
    ///
    /// On Unix the child leads a new process group and starts with an empty signal mask. On Windows the child starts
    /// suspended and runs only once the job holds it, so it cannot start a process outside the job; this replaces any
    /// creation flags `command` carried. A child that cannot enter its group is ended and reported as an error.
    pub fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        Self::start(command, true)
    }

    /// Start `command` as [`ProcessGroup::spawn`] does, for a tool that talks to its caller through pipes only.
    ///
    /// On Windows it gets a console of its own that is never shown, so a caller without a console opens no window, and
    /// the child and what it starts cannot reach the caller's console. Unix has no such windows, and the start is the
    /// same. A program of the user's keeps the console and is started with [`ProcessGroup::spawn`].
    pub fn spawn_without_window(command: &mut Command) -> io::Result<(Child, Self)> {
        Self::start(command, false)
    }

    /// Start `command` in a new group; `window` is whether it may use or open a shown console, which only Windows asks.
    fn start(command: &mut Command, window: bool) -> io::Result<(Child, Self)> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;

            let _ = window;
            let child = crate::process_boundary::spawn_unmasked(command.process_group(0))?;
            let leader = libc::pid_t::try_from(child.id()).map_err(io::Error::other)?;
            Ok((child, Self { leader }))
        }
        #[cfg(windows)]
        {
            let (child, job) = crate::windows_host::spawn_in_job(command, window)?;
            Ok((child, Self { job }))
        }
    }

    /// From now on, end every process of the group when this value is dropped, or when this process ends, however it
    /// ends. Without it a child outlives an owner that is ended from outside, and one with a hidden console also
    /// outlives the interrupt that ends its owner.
    ///
    /// Such an end leaves the status 0, which [`ended_by_kill`] does not recognize: an owner that still waits for the
    /// child calls [`ProcessGroup::kill`]. Only Windows can do this; Unix has no group that ends with its starter.
    #[cfg(windows)]
    pub fn end_with_owner(&self) -> io::Result<()> {
        self.job.end_with_its_handle()
    }

    /// End every process of the group at once. A group whose processes have all ended is not an error.
    ///
    /// Call this before the child is waited on: on Unix its process id names the group, and a reaped id can be reused.
    pub fn kill(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            kill_unix_group(self.leader)
        }
        #[cfg(windows)]
        {
            self.job.kill()
        }
    }
}

/// Start the foreground program whose launcher waits for it, retaining its host-specific lifetime owner.
///
/// Unix keeps the inherited foreground process group and empty signal mask; force-ending the launcher leaves the
/// program running. Windows holds the child in an owner-bound job before resuming it, so even an interrupt that
/// arrives before the child joins the console ends it with the launcher. The returned group stays through wait.
pub(crate) fn start_run(command: &mut Command) -> io::Result<(Child, Option<ProcessGroup>)> {
    #[cfg(unix)]
    {
        Ok((crate::spawn_unmasked(command)?, None))
    }
    #[cfg(windows)]
    {
        let (child, job) = crate::windows_host::spawn_in_owned_job(command)?;
        Ok((child, Some(ProcessGroup { job })))
    }
}

/// Start the program a run is waiting for and return its complete host exit status.
///
/// The interrupt that ends the launcher ends its program. On macOS and Linux the child stays in the foreground
/// process group, as with a plain unmasked start; a launcher ended by force leaves the program running. On Windows
/// the child is held in a group that ends with its owner, because an interrupt can miss a newly started child before
/// it joins the console; a launcher ended by force therefore ends its program too. The group is held until wait ends.
/// With `wait` false, Unix replaces the launcher instead, returning only an exec error; Windows has no replacement
/// and always waits under the same owner-bound job. No stream, working directory, environment, argument or program
/// selection is changed.
pub fn run_program(command: &mut Command, wait: bool) -> io::Result<ExitStatus> {
    #[cfg(unix)]
    if !wait {
        use std::os::unix::process::CommandExt;

        return Err(command.exec());
    }
    #[cfg(windows)]
    let _ = wait;
    let (mut child, _group) = start_run(command)?;
    child.wait()
}

/// Send `SIGKILL` to every process of the group `leader` leads. A group with no process left is not an error.
///
/// Darwin refuses a group whose processes have all ended but are not yet reaped with `EPERM`, where Linux reports
/// `ESRCH`. That refusal counts as an ended group only while the leader itself has ended and waits to be reaped: a
/// group with any live process left would have been signaled. Every other refusal is an error.
///
/// A number below 1 names no group a child leads: 0 is the caller's own group, and a negative one is not a group. It is
/// refused before anything is signaled.
#[cfg(unix)]
fn kill_unix_group(leader: libc::pid_t) -> io::Result<()> {
    if leader < 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("process group {leader} is not a group of a started child"),
        ));
    }
    // SAFETY: `killpg` takes plain integers and signals only the processes of the group `leader` leads.
    if unsafe { libc::killpg(leader, libc::SIGKILL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    let ended = match error.raw_os_error() {
        Some(libc::ESRCH) => true,
        Some(libc::EPERM) => leader_awaits_reaping(leader),
        _ => false,
    };
    if ended {
        return Ok(());
    }
    Err(io::Error::other(format!("process group {leader}: {error}")))
}

/// Whether the child `leader` has ended and is not yet reaped. Its status stays for the owner's own wait.
#[cfg(unix)]
fn leader_awaits_reaping(leader: libc::pid_t) -> bool {
    // SAFETY: an all-zero `siginfo_t` is a valid value; `waitid` writes it for the caller's own child and, with
    // `WNOWAIT`, leaves that child waitable.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let id = libc::id_t::try_from(leader).unwrap_or(0);
    // SAFETY: `info` is a live, writable `siginfo_t` for the call's duration.
    let found = unsafe {
        libc::waitid(
            libc::P_PID,
            id,
            &raw mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    // SAFETY: `si_pid` reads the field `waitid` filled; it stays zero when no child had ended.
    found == 0 && id != 0 && unsafe { info.si_pid() } == leader
}

/// End `child` alone, so that [`ended_by_kill`] recognizes its status. A child that has already ended is not an error.
///
/// Windows needs this instead of the standard kill, whose exit code 1 is also an ordinary program's own failure.
pub fn kill_child(child: &mut Child) -> io::Result<()> {
    #[cfg(unix)]
    {
        child.kill()
    }
    #[cfg(windows)]
    {
        crate::windows_host::kill_child(child)
    }
}

/// Whether `status` is the one a [`ProcessGroup::kill`] or [`kill_child`] leaves, rather than the child's own exit.
///
/// Unix reports the kill signal. Windows has no signals: the kill sets one exit code that no ordinary program returns.
pub fn ended_by_kill(status: ExitStatus) -> bool {
    #[cfg(unix)]
    {
        exit_signal(status) == Some(libc::SIGKILL)
    }
    #[cfg(windows)]
    {
        status.code() == Some(crate::windows_host::KILL_EXIT_CODE)
    }
}

/// The signal that ended a child; none for a child that exited, and always none on Windows, which has no signals.
pub fn exit_signal(status: ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;

        status.signal()
    }
    #[cfg(windows)]
    {
        let _ = status;
        None
    }
}

/// The status code a child exited with. A Unix status that is neither an exit nor a signal gives its raw wait status.
/// On Windows a program the system stopped, as for an invalid memory access, has the system's negative error code.
pub fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;

        status.code().unwrap_or_else(|| status.into_raw())
    }
    #[cfg(windows)]
    {
        // Every Windows status has a code; the fallback is a failure and is never reached.
        status.code().unwrap_or(-1)
    }
}

/// What ended a child whose exit code no program chooses for itself, such as `access violation` for 0xC0000005; none
/// for a code that the child may have returned itself, and always none on Unix, whose signals [`signal_name`] names.
///
/// Windows reports a crash, an interrupt and a kill as exit codes too. One without a name here is `unknown 0x…`.
///
/// Two ends cannot be told by their code. A kill by another program, such as the Task Manager, gives 1, as an ordinary
/// failure does. A job that ends its processes because its last handle closed gives 0, as success does: only the owner
/// of the job can name that end.
pub fn exit_code_name(code: i32) -> Option<String> {
    #[cfg(unix)]
    {
        let _ = code;
        None
    }
    #[cfg(windows)]
    {
        /// The codes from here on are the small negative numbers that a program itself returns, such as -1.
        const OWN_NEGATIVE: u32 = 0xFFFF_0000;

        let status = code.cast_unsigned();
        if code >= 0 || status >= OWN_NEGATIVE {
            return None;
        }
        let name = match status {
            _ if code == crate::windows_host::KILL_EXIT_CODE => "kill",
            0xC000_013A => "Ctrl+C",
            0xC000_0005 => "access violation",
            0xC000_00FD => "stack overflow",
            0xC000_0409 => "abort",
            0xC000_001D => "illegal instruction",
            0xC000_0374 => "heap corruption",
            0xC000_0135 => "missing library",
            _ => return Some(format!("unknown {status:#010X}").replace("0X", "0x")),
        };
        Some(name.to_owned())
    }
}

/// The name this host gives a signal number, such as `SIGSEGV` for 11; none for a number it does not name, and always
/// none on Windows.
pub fn signal_name(signal: i32) -> Option<String> {
    #[cfg(unix)]
    {
        let names = [
            (libc::SIGHUP, "SIGHUP"),
            (libc::SIGINT, "SIGINT"),
            (libc::SIGQUIT, "SIGQUIT"),
            (libc::SIGILL, "SIGILL"),
            (libc::SIGTRAP, "SIGTRAP"),
            (libc::SIGABRT, "SIGABRT"),
            (libc::SIGBUS, "SIGBUS"),
            (libc::SIGFPE, "SIGFPE"),
            (libc::SIGKILL, "SIGKILL"),
            (libc::SIGUSR1, "SIGUSR1"),
            (libc::SIGSEGV, "SIGSEGV"),
            (libc::SIGUSR2, "SIGUSR2"),
            (libc::SIGPIPE, "SIGPIPE"),
            (libc::SIGALRM, "SIGALRM"),
            (libc::SIGTERM, "SIGTERM"),
            (libc::SIGCHLD, "SIGCHLD"),
            (libc::SIGCONT, "SIGCONT"),
            (libc::SIGSTOP, "SIGSTOP"),
            (libc::SIGTSTP, "SIGTSTP"),
            (libc::SIGTTIN, "SIGTTIN"),
            (libc::SIGTTOU, "SIGTTOU"),
            (libc::SIGURG, "SIGURG"),
            (libc::SIGXCPU, "SIGXCPU"),
            (libc::SIGXFSZ, "SIGXFSZ"),
            (libc::SIGVTALRM, "SIGVTALRM"),
            (libc::SIGPROF, "SIGPROF"),
            (libc::SIGWINCH, "SIGWINCH"),
            (libc::SIGIO, "SIGIO"),
            (libc::SIGSYS, "SIGSYS"),
            #[cfg(target_os = "linux")]
            (libc::SIGSTKFLT, "SIGSTKFLT"),
            #[cfg(target_os = "linux")]
            (libc::SIGPWR, "SIGPWR"),
        ];
        names
            .iter()
            .find(|(number, _)| *number == signal)
            .map(|(_, name)| (*name).to_owned())
    }
    #[cfg(windows)]
    {
        let _ = signal;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ProcessGroup, ended_by_kill, exit_code, exit_code_name, exit_signal, kill_child, run_program, signal_name,
        without_window,
    };
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    /// A shell that starts a second program, which keeps the inherited output open for about half a minute.
    fn parent_of_a_sleeper() -> Command {
        #[cfg(unix)]
        {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "echo ready; sleep 30; true"]);
            command
        }
        #[cfg(windows)]
        {
            let mut command = Command::new("cmd");
            command.args(["/d", "/c", "echo ready& ping -n 30 127.0.0.1 & rem"]);
            command
        }
    }

    /// A shell that ends at once with status 3.
    fn short_child() -> Command {
        let (shell, option) = if cfg!(windows) {
            ("cmd", "/c")
        } else {
            ("/bin/sh", "-c")
        };
        let mut command = Command::new(shell);
        command.args([option, "exit 3"]);
        command
    }

    /// Ending a group ends the child and the program the child started: the output they share reaches its end while the
    /// program would still sleep, and the child's status names the kill.
    #[test]
    fn a_group_kill_ends_what_the_child_started() -> Result<(), Box<dyn std::error::Error>> {
        let (mut child, group) =
            ProcessGroup::spawn(parent_of_a_sleeper().stdin(Stdio::null()).stdout(Stdio::piped()))?;
        let mut output = child.stdout.take().ok_or("the child has no output pipe")?;
        let mut first = [0_u8; 5];
        output.read_exact(&mut first)?;
        // The second program starts right after the first line.
        std::thread::sleep(Duration::from_millis(500));
        let (sent, received) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut rest = Vec::new();
            let _ = sent.send(output.read_to_end(&mut rest).is_ok());
        });
        assert!(
            received.recv_timeout(Duration::from_millis(200)).is_err(),
            "the output ended before the kill"
        );
        group.kill()?;
        assert_eq!(received.recv_timeout(Duration::from_secs(10)), Ok(true));
        reader.join().map_err(|_| "the reader panicked")?;
        assert!(ended_by_kill(child.wait()?));
        Ok(())
    }

    /// A child that ended on its own keeps its own status, also when its group is ended afterwards.
    #[test]
    fn an_own_exit_is_not_taken_for_a_kill() -> Result<(), Box<dyn std::error::Error>> {
        const CODE: &str = "INCAN_TEST_RUN_EXIT_CODE";
        if let Ok(code) = std::env::var(CODE) {
            std::process::exit(code.parse()?);
        }
        for code in [3, 256, 70_000, 0xC000_0005_u32.cast_signed()] {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .args(["--exact", "process_group::tests::an_own_exit_is_not_taken_for_a_kill"])
                .env(CODE, code.to_string())
                .stdout(Stdio::null());
            let expected = if cfg!(windows) { code } else { code & 255 };
            assert_eq!(exit_code(run_program(&mut command, true)?), expected);
        }
        let (mut child, group) = ProcessGroup::spawn(short_child().stdout(Stdio::piped()))?;
        let mut output = child.stdout.take().ok_or("the child has no output pipe")?;
        // The pipe ends when the child does; the child is not reaped yet, so its group still names it.
        output.read_to_end(&mut Vec::new())?;
        std::thread::sleep(Duration::from_millis(200));
        group.kill()?;
        let status = child.wait()?;
        assert_eq!(status.code(), Some(3));
        assert!(!ended_by_kill(status));
        Ok(())
    }

    /// A program that cannot start is an error, with no group left behind.
    #[test]
    fn a_missing_program_starts_no_group() {
        assert!(ProcessGroup::spawn(&mut Command::new("incan-no-such-program")).is_err());
    }

    /// Ending one child leaves a status its owner recognizes, and ending it twice is not an error. Its own exit gives
    /// its own code and no signal.
    #[test]
    fn a_child_ended_alone_is_told_from_its_own_exit() -> Result<(), Box<dyn std::error::Error>> {
        let mut running = Command::new(std::env::current_exe()?);
        running.args(["--exact", "process_group::tests::sleeps_when_asked", "--ignored"]);
        let mut child = running.stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        kill_child(&mut child)?;
        kill_child(&mut child)?;
        assert!(ended_by_kill(child.wait()?));
        kill_child(&mut child)?;
        for code in ["0", "1", "3"] {
            let (shell, option) = if cfg!(windows) {
                ("cmd", "/c")
            } else {
                ("/bin/sh", "-c")
            };
            let status = Command::new(shell).args([option, &format!("exit {code}")]).status()?;
            assert_eq!(exit_code(status).to_string(), code);
            assert_eq!(exit_signal(status), None);
            assert!(!ended_by_kill(status));
        }
        Ok(())
    }

    /// The caller's own group (0) and a negative number are refused before anything is signaled; this test process
    /// would end with its own group otherwise.
    #[cfg(unix)]
    #[test]
    fn a_group_that_no_child_leads_is_refused() {
        for leader in [0, -1] {
            let refused = super::kill_unix_group(leader).err().map(|error| error.kind());
            assert_eq!(refused, Some(std::io::ErrorKind::InvalidInput), "group {leader}");
        }
    }

    /// Without a window, a Unix command is the same command: no group, no signal mask, nothing else set.
    #[cfg(unix)]
    #[test]
    fn a_unix_command_without_a_window_is_unchanged() -> Result<(), Box<dyn std::error::Error>> {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 3"]).env("INCAN_WINDOW_TEST", "1");
        let before = format!("{command:?}");
        assert_eq!(format!("{:?}", without_window(&mut command)), before);
        assert_eq!(exit_code(command.status()?), 3);
        Ok(())
    }

    /// A program run once without a window has a console of its own that no window shows.
    #[cfg(windows)]
    #[test]
    fn a_program_without_a_window_has_a_hidden_console() -> Result<(), Box<dyn std::error::Error>> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--exact", "process_group::tests::reports_its_console", "--ignored"])
            .args(["--nocapture", "--quiet"])
            .env("INCAN_CONSOLE_TEST", std::process::id().to_string())
            .stdout(Stdio::piped());
        let output = String::from_utf8(without_window(&mut command).output()?.stdout)?;
        let found = output.lines().find_map(|line| line.split_once("console: "));
        assert_eq!(
            found.ok_or("the child reported nothing")?.1,
            "own=true shared=false window=false"
        );
        Ok(())
    }

    /// The child of the test above: it runs until its owner ends it.
    #[test]
    #[ignore = "started as a child by another test"]
    fn sleeps_when_asked() {
        std::thread::sleep(Duration::from_secs(30));
    }

    /// A child without a window has a console of its own, apart from this process's, and is ended with its group. An
    /// ordinary one shares this process's console, or has none to share when this process has none.
    #[cfg(windows)]
    #[test]
    fn a_child_without_a_window_has_a_hidden_console() -> Result<(), Box<dyn std::error::Error>> {
        let shown = |without_window: bool| -> Result<String, Box<dyn std::error::Error>> {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .args(["--exact", "process_group::tests::reports_its_console", "--ignored"])
                .args(["--nocapture", "--quiet"])
                .env("INCAN_CONSOLE_TEST", std::process::id().to_string())
                .stdout(Stdio::piped());
            let (child, _group) = if without_window {
                ProcessGroup::spawn_without_window(&mut command)?
            } else {
                ProcessGroup::spawn(&mut command)?
            };
            let output = String::from_utf8(child.wait_with_output()?.stdout)?;
            let found = output.lines().find_map(|line| line.split_once("console: "));
            Ok(found.ok_or("the child reported nothing")?.1.to_owned())
        };
        assert_eq!(shown(true)?, "own=true shared=false window=false");
        // Only a starter with a console has one to share; without one Windows would open a window for the child.
        if !console_processes()?.is_empty() {
            assert!(shown(false)?.contains("shared=true"));
        }
        Ok(())
    }

    /// The child of the test above: it says whether it has a console, whether its starter is in it, and whether a
    /// window shows it.
    #[cfg(windows)]
    #[test]
    #[ignore = "started as a child by another test"]
    fn reports_its_console() -> Result<(), Box<dyn std::error::Error>> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// The window of this process's console; null when it has none.
            fn GetConsoleWindow() -> *mut std::ffi::c_void;
        }
        let starter: u32 = std::env::var("INCAN_CONSOLE_TEST")?.parse()?;
        let processes = console_processes()?;
        // SAFETY: the call takes nothing and returns a handle that is only compared.
        let window = !unsafe { GetConsoleWindow() }.is_null();
        println!(
            "console: own={} shared={} window={window}",
            !processes.is_empty(),
            processes.contains(&starter)
        );
        Ok(())
    }

    /// The processes that use this process's console; none when it has no console.
    #[cfg(windows)]
    fn console_processes() -> Result<Vec<u32>, std::num::TryFromIntError> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Write the processes that use this process's console and return how many there are; 0 without a console.
            fn GetConsoleProcessList(processes: *mut u32, count: u32) -> u32;
        }
        let mut processes = vec![0; 256];
        // SAFETY: the list is writable for the count given.
        let count = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 256) };
        processes.truncate(usize::try_from(count)?);
        Ok(processes)
    }

    /// Unix names its signals, and Linux also the two that only it has; no host names a number that is not one.
    #[test]
    fn a_signal_number_has_its_name() {
        let expected = if cfg!(unix) { Some("SIGKILL".to_owned()) } else { None };
        assert_eq!(signal_name(9), expected);
        assert_eq!(signal_name(0), None);
        #[cfg(target_os = "linux")]
        assert_eq!(
            [libc::SIGSTKFLT, libc::SIGPWR].map(signal_name),
            [Some("SIGSTKFLT".to_owned()), Some("SIGPWR".to_owned())]
        );
    }

    /// A code that a program returns itself has no name on any host, and on Windows a crash and an interrupt have one.
    #[test]
    fn an_exit_code_that_no_program_chooses_has_a_name() {
        for own in [0, 1, 3, 101, 256, i32::MAX, -1, -65_536] {
            assert_eq!(exit_code_name(own), None, "{own}");
        }
        for (status, name) in [
            (0xC000_013A_u32, "Ctrl+C"),
            (0xC000_0005, "access violation"),
            (0xC000_00FD, "stack overflow"),
            (0xC000_0409, "abort"),
            (0xC000_0ABC, "unknown 0xC0000ABC"),
            (0x8000_0003, "unknown 0x80000003"),
        ] {
            let expected = cfg!(windows).then(|| name.to_owned());
            assert_eq!(exit_code_name(status.cast_signed()), expected, "{status:#x}");
        }
    }

    /// The name of a real end: a child that aborts and one that its owner kills.
    #[cfg(windows)]
    #[test]
    fn a_child_that_did_not_exit_by_itself_has_a_named_end() -> Result<(), Box<dyn std::error::Error>> {
        const ABORTS: &str = "INCAN_TEST_ABORTS";
        if std::env::var_os(ABORTS).is_some() {
            std::process::abort();
        }
        let aborted = Command::new(std::env::current_exe()?)
            .arg("a_child_that_did_not_exit_by_itself_has_a_named_end")
            .env(ABORTS, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        assert_eq!(exit_code_name(exit_code(aborted)).as_deref(), Some("abort"));
        let (mut child, group) = ProcessGroup::spawn(parent_of_a_sleeper().stdout(Stdio::null()))?;
        group.kill()?;
        assert_eq!(exit_code_name(exit_code(child.wait()?)).as_deref(), Some("kill"));
        Ok(())
    }
}
