//! Host conventions behind operations whose callers must not select an operating system.

use std::io;
use std::path::Path;
use std::process::Command;

/// The platform triple of the running tool, independently of any selected deliverable target.
pub fn host_triple() -> String {
    let arch = std::env::consts::ARCH;
    if cfg!(target_os = "macos") {
        format!("{arch}-apple-darwin")
    } else if cfg!(target_os = "linux") {
        format!("{arch}-unknown-linux-gnu")
    } else if cfg!(windows) {
        format!("{arch}-pc-windows-msvc")
    } else {
        format!("{arch}-unknown-{}", std::env::consts::OS)
    }
}

/// The name a child starts with after a target-selection reentry: Windows requires its executable suffix.
pub fn invocation_name(argument: &str) -> String {
    if cfg!(windows) {
        if let Some(stem) = Path::new(argument).file_stem() {
            return format!("{}{}", stem.to_string_lossy(), std::env::consts::EXE_SUFFIX);
        }
    }
    argument.to_owned()
}

/// Whether a multi-call program's invoked file names `stem` on `host`, without changing other program names.
pub fn same_program_name(program: &str, stem: &str, host: &str) -> bool {
    if host == "windows" {
        program.eq_ignore_ascii_case(stem) || program.eq_ignore_ascii_case(&format!("{stem}.exe"))
    } else {
        program == stem
    }
}

/// The host archive tool: Windows' system bsdtar rather than a PATH entry that treats a drive as a remote host.
pub fn archive_program() -> String {
    if cfg!(windows) {
        Path::new(&std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
            .join("System32/tar.exe")
            .to_string_lossy()
            .into_owned()
    } else {
        "tar".to_owned()
    }
}

/// The host's empty file for commands whose configuration must read no global file.
pub fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

/// A tar listing line's member text: Windows' carriage return terminates the line rather than the member name.
pub fn listed_member(line: &str, host: &str) -> String {
    if host == "windows" {
        line.strip_suffix('\r').unwrap_or(line).to_owned()
    } else {
        line.to_owned()
    }
}

/// The environment names a configured child must retain on `host` so system programs can start.
pub fn kept_variables(host: &str) -> Vec<String> {
    if host == "windows" {
        ["SystemRoot", "TEMP", "TMP"].map(str::to_owned).to_vec()
    } else {
        Vec::new()
    }
}

/// The variables that point a child's temporary-file APIs to one directory on `host`.
pub fn temporary_variables(host: &str) -> Vec<String> {
    if host == "windows" {
        ["TMPDIR", "TMP", "TEMP"].map(str::to_owned).to_vec()
    } else {
        vec!["TMPDIR".to_owned()]
    }
}

/// The minimal executable search path of a compiler child, using the caller's observed Windows system root.
pub fn search_path_minimum(host: &str, system_root: &str) -> String {
    if host == "windows" {
        format!("{system_root}\\System32;{system_root}")
    } else {
        "/usr/bin:/bin".to_owned()
    }
}

/// Additional environment names the host's compiler and linker consult.
pub fn compiler_environment_names() -> Vec<String> {
    if cfg!(windows) {
        ["SystemRoot", "PATHEXT", "INCLUDE", "LIB", "LIBPATH"]
            .map(str::to_owned)
            .to_vec()
    } else {
        Vec::new()
    }
}

/// The currently implemented compiler containment mechanism's evidence name on `host`.
pub fn containment_mechanism(host: &str) -> &'static str {
    match host {
        "macos" => "sandbox-exec",
        "linux" => "Landlock/seccomp",
        _ => "none",
    }
}

/// Interpret a Windows exception exit code; ordinary exits and hosts that report crashes as signals give none.
pub fn exception_text(code: i64, host: &str) -> Option<String> {
    if host != "windows" {
        return None;
    }
    let unsigned = if code < 0 { code.checked_add(1_i64 << 32)? } else { code };
    if !(0xC000_0000..=0xFFFF_FFFF).contains(&unsigned) {
        return None;
    }
    let detail = match unsigned {
        0xC000_0005 => " (access violation)",
        0xC000_001D => " (illegal instruction)",
        0xC000_0094 => " (integer division by zero)",
        0xC000_00FD => " (stack overflow)",
        0xC000_0374 => " (heap corruption)",
        0xC000_0409 => " (stack buffer overrun)",
        _ => "",
    };
    Some(format!("exception 0x{unsigned:08X}{detail}"))
}

/// A resident command with its identity in argv[0] where the host permits a separate first argument.
pub fn resident_program(program: &Path, label: &str) -> Command {
    #[cfg(unix)]
    {
        crate::named_program(program, label)
    }
    #[cfg(windows)]
    {
        let _ = label;
        Command::new(incan_std_primitives::program_files::startable_program(program))
    }
}

/// Append the resident's already encoded scope as the final argument on hosts without a separate argv[0].
pub fn finish_resident_arguments(command: &mut Command, scope: &str) {
    #[cfg(windows)]
    if !scope.is_empty() {
        command.arg(scope);
    }
    #[cfg(not(windows))]
    let _ = (command, scope);
}

/// A test harness keeps its logical name where argv[0] is independent, otherwise it reads its executable's name.
pub fn harness_program(program: &Path, logical: &str) -> Command {
    resident_program(program, logical)
}

/// The Unix permission bits in a previously observed FileStatus mode word; Windows' attribute word is not a mode.
pub fn unix_status_mode(mode: i64) -> Option<i64> {
    if cfg!(unix) { Some(mode) } else { None }
}

/// Unix permission bits from metadata already held by the caller; none on a host without Unix mode bits. This is a
/// projection, not another filesystem observation.
pub fn unix_metadata_mode(info: &std::fs::Metadata) -> Option<i64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(i64::from(info.permissions().mode()))
    }
    #[cfg(windows)]
    {
        let _ = info;
        None
    }
}

/// Unix mode bits of a file or link; the host that has no mode bits gives none without looking up the file.
pub fn unix_mode(path: &Path, follow: bool) -> io::Result<Option<i64>> {
    #[cfg(unix)]
    {
        let info = if follow {
            std::fs::metadata(path)?
        } else {
            std::fs::symlink_metadata(path)?
        };
        Ok(unix_metadata_mode(&info))
    }
    #[cfg(windows)]
    {
        let _ = (path, follow);
        Ok(None)
    }
}

/// A staged member's executable and read-only flags, projected from the held file's already observed metadata.
pub fn member_attributes(info: &std::fs::Metadata, name: &str) -> (bool, bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = name;
        let mode = info.permissions().mode();
        (mode & 0o111 != 0, mode & 0o200 == 0)
    }
    #[cfg(windows)]
    {
        (
            name.to_ascii_lowercase().ends_with(".exe"),
            info.permissions().readonly(),
        )
    }
}

/// The hint accompanying a failed directory swap on hosts that refuse it while a member is open.
pub fn open_member_hint() -> &'static str {
    if cfg!(windows) {
        "; a file in the view may be open in another program, such as an editor or a virus scan"
    } else {
        ""
    }
}

/// The default system link program; Darwin's driver chooses its own SDK link route.
pub fn default_link_program() -> Option<String> {
    if cfg!(target_os = "macos") {
        None
    } else {
        Some("cc".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{exception_text, kept_variables, listed_member, same_program_name, temporary_variables};

    /// Explicit-host conventions can be checked on every host, including their negative cases.
    #[test]
    fn conventions_preserve_the_host_boundary() {
        assert_eq!(kept_variables("windows"), ["SystemRoot", "TEMP", "TMP"]);
        assert!(kept_variables("linux").is_empty());
        assert_eq!(temporary_variables("macos"), ["TMPDIR"]);
        assert_eq!(temporary_variables("windows"), ["TMPDIR", "TMP", "TEMP"]);
        assert_eq!(listed_member("file\r", "windows"), "file");
        assert_eq!(listed_member("file\r", "macos"), "file\r");
        assert!(same_program_name("OVEN.EXE", "oven", "windows"));
        assert!(!same_program_name("oven.exe", "oven", "linux"));
        assert_eq!(
            exception_text(-1073741819, "windows").as_deref(),
            Some("exception 0xC0000005 (access violation)")
        );
        assert_eq!(
            exception_text(3221225477, "windows"),
            exception_text(-1073741819, "windows")
        );
        assert_eq!(exception_text(-1073741819, "linux"), None);
        assert_eq!(exception_text(1, "windows"), None);
    }
}
