//! A started child and everything it starts, ended as one.
//!
//! Unix has process groups, which a number names. Windows has no group that a process number names; there a Job Object
//! holds the child and its descendants, and only its handle reaches it. [`ProcessGroup`] is the one shape both fit.

use std::io;
use std::process::{Child, Command, ExitStatus};

/// The child [`ProcessGroup::spawn`] started and every process that child has started since.
///
/// Dropping the group ends nothing. On Unix a process leaves the group by starting its own; on Windows none leaves the
/// job.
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
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;

            let child = crate::process_boundary::spawn_unmasked(command.process_group(0))?;
            let leader = libc::pid_t::try_from(child.id()).map_err(io::Error::other)?;
            Ok((child, Self { leader }))
        }
        #[cfg(windows)]
        {
            let (child, job) = crate::windows_host::spawn_in_job(command)?;
            Ok((child, Self { job }))
        }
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

/// Send `SIGKILL` to every process of the group `leader` leads. A group with no process left is not an error.
///
/// Darwin refuses a group whose processes have all ended but are not yet reaped with `EPERM`, where Linux reports
/// `ESRCH`. That refusal counts as an ended group only while the leader itself has ended and waits to be reaped: a
/// group with any live process left would have been signaled. Every other refusal is an error.
#[cfg(unix)]
fn kill_unix_group(leader: libc::pid_t) -> io::Result<()> {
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
    use super::{ProcessGroup, ended_by_kill, exit_code, exit_signal, kill_child, signal_name};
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

    /// The child of the test above: it runs until its owner ends it.
    #[test]
    #[ignore = "started as a child by another test"]
    fn sleeps_when_asked() {
        std::thread::sleep(Duration::from_secs(30));
    }

    /// Unix names its signals; no host names a number that is not one.
    #[test]
    fn a_signal_number_has_its_name() {
        let expected = if cfg!(unix) { Some("SIGKILL".to_owned()) } else { None };
        assert_eq!(signal_name(9), expected);
        assert_eq!(signal_name(0), None);
    }
}
