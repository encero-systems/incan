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
    leader: i64,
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
            let leader = i64::from(child.id());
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
            crate::kill_process_group(self.leader)
        }
        #[cfg(windows)]
        {
            self.job.kill()
        }
    }
}

/// Whether `status` is the one a [`ProcessGroup::kill`] leaves, rather than the child's own exit.
///
/// Unix reports the kill signal. Windows has no signals: the kill sets one exit code that no ordinary program returns.
pub fn ended_by_group_kill(status: ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;

        status.signal() == Some(libc::SIGKILL)
    }
    #[cfg(windows)]
    {
        status.code() == Some(crate::windows_host::GROUP_KILL_EXIT_CODE)
    }
}

#[cfg(test)]
mod tests {
    use super::{ProcessGroup, ended_by_group_kill};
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
        assert!(ended_by_group_kill(child.wait()?));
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
        assert!(!ended_by_group_kill(status));
        Ok(())
    }

    /// A program that cannot start is an error, with no group left behind.
    #[test]
    fn a_missing_program_starts_no_group() {
        assert!(ProcessGroup::spawn(&mut Command::new("incan-no-such-program")).is_err());
    }
}
