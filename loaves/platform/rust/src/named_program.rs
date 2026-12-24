//! A program started under another name, as a multi-call executable reads its role from the name it was started by.

use std::path::Path;
use std::process::Command;

/// A command that runs `program` as the program whose name is `stem`.
///
/// On Unix the executable at `program` starts with `stem` as its `argv[0]`. Windows passes no separate first argument,
/// so there the command runs the file beside `program` named `stem` with the host's executable suffix, such as the hard
/// link `oven.exe` beside `incan.exe` for the stem `oven`.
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
        Command::new(program.with_file_name(format!("{stem}{}", std::env::consts::EXE_SUFFIX)))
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

    /// The Windows command runs the executable of that stem beside the program.
    #[cfg(windows)]
    #[test]
    fn a_windows_child_runs_the_file_of_its_name() {
        let command = named_program(Path::new(r"C:\home\bin\incan.exe"), "oven");
        assert_eq!(command.get_program(), r"C:\home\bin\oven.exe");
    }
}
