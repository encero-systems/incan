//! Which files are programs a caller may start, and where a search path holds one.

use std::path::{Path, PathBuf};

use crate::split_search_path;

/// The extensions Windows starts without a program that opens the file: the ones `CreateProcessW` and `cmd` know.
#[cfg(windows)]
const STARTED_DIRECTLY: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

/// Whether `path` is a file this host starts as a program.
///
/// On Unix that is a regular file with an execute bit for anyone. Windows keeps no such bit: there it is a file whose
/// extension `PATHEXT` lists and Windows starts directly, which is `.com`, `.exe`, `.bat` or `.cmd`. A script that
/// needs another program to open it is not one, although `PATHEXT` lists several such extensions. A link is followed.
/// The access list is not read, so a start can still be refused.
pub fn is_program(path: &str) -> bool {
    host::is_program(Path::new(path))
}

/// The first program called `name` in the folders of the search path `search`, with its folder.
///
/// Only the listed folders are searched: Windows itself also looks beside the running program and in the current
/// folder, which this does not. Empty entries are passed over. On Windows a name without its extension also finds the
/// file with one, in the order of `PATHEXT` within each folder, so `rustc` finds `rustc.exe`; the result carries the
/// extension, which a start of a `.bat` or `.cmd` file needs. A name with a folder or a drive in it finds nothing.
pub fn find_program(name: &str, search: &str) -> Option<String> {
    let plain = !name.is_empty()
        && !name.contains(if cfg!(windows) {
            &['/', '\\', ':'][..]
        } else {
            &['/'][..]
        });
    if !plain {
        return None;
    }
    let names = host::file_names(name);
    split_search_path(search)
        .iter()
        .filter(|folder| !folder.is_empty())
        .flat_map(|folder| names.iter().map(move |name| Path::new(folder).join(name)))
        .find(|path| host::is_program(path))
        .and_then(|path: PathBuf| path.into_os_string().into_string().ok())
}

/// The Unix side: permission bits.
#[cfg(unix)]
mod host {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// A regular file that its owner, its group or others may execute.
    pub(super) fn is_program(path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    }

    /// A program's file has the program's name.
    pub(super) fn file_names(name: &str) -> Vec<String> {
        vec![name.to_owned()]
    }
}

/// The Windows side: extensions.
#[cfg(windows)]
mod host {
    use std::path::Path;

    use super::STARTED_DIRECTLY;

    /// A file with a program's extension. The alias of an installed app, which can be started but not opened, counts as
    /// a file too.
    pub(super) fn is_program(path: &Path) -> bool {
        has_extension(path, &extensions(std::env::var("PATHEXT").ok().as_deref()))
            && std::fs::metadata(path).is_ok_and(|found| found.is_file())
    }

    /// The name itself, and the name with each extension of a program.
    pub(super) fn file_names(name: &str) -> Vec<String> {
        let extensions = extensions(std::env::var("PATHEXT").ok().as_deref());
        std::iter::once(name.to_owned())
            .chain(extensions.iter().map(|extension| format!("{name}{extension}")))
            .collect()
    }

    /// The extensions of `PATHEXT` that Windows starts directly, in the order given; all four where the variable is
    /// missing or empty.
    pub(super) fn extensions(listed: Option<&str>) -> Vec<String> {
        let listed = listed.unwrap_or_default();
        if listed.trim_matches([';', ' ']).is_empty() {
            return STARTED_DIRECTLY.map(str::to_owned).to_vec();
        }
        listed
            .split(';')
            .map(|extension| extension.trim().to_ascii_lowercase())
            .filter(|extension| STARTED_DIRECTLY.contains(&extension.as_str()))
            .collect()
    }

    /// Whether the last extension of `path` is one of `extensions`, in any case.
    fn has_extension(path: &Path, extensions: &[String]) -> bool {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|found| extensions.iter().any(|known| known[1..].eq_ignore_ascii_case(found)))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{find_program, is_program};
    use crate::join_search_path;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What a program's file name ends in on this host.
    const EXTENSION: &str = if cfg!(windows) { ".exe" } else { "" };

    /// Run `body` in a new folder and remove the folder again.
    fn in_folder(name: &str, body: impl FnOnce(&Path) -> TestResult) -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-programs-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let result = body(&folder);
        std::fs::remove_dir_all(&folder)?;
        result
    }

    /// A path as text.
    fn text(path: &Path) -> Result<String, &'static str> {
        path.to_str().map(str::to_owned).ok_or("a path is not Unicode")
    }

    /// Write a file that this host would start, whatever it holds.
    fn write_program(path: &Path) -> TestResult {
        std::fs::write(path, "")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    /// The running test is a program; a folder, a plain file and a missing file are not.
    #[test]
    fn a_program_is_told_from_other_files() -> TestResult {
        assert!(is_program(&text(&std::env::current_exe()?)?));
        in_folder("kinds", |folder| {
            let named_like_one = folder.join(format!("folder{EXTENSION}"));
            std::fs::create_dir(&named_like_one)?;
            std::fs::write(folder.join("notes.txt"), "x")?;
            for other in [named_like_one, folder.join("notes.txt"), folder.join("missing.exe")] {
                assert!(!is_program(&text(&other)?), "{} is a program", other.display());
            }
            Ok(())
        })
    }

    /// The first folder that holds the program wins; a folder of its name, a file that is no program and an empty entry
    /// are passed over; a name with a folder in it is not searched for.
    #[test]
    fn the_first_program_on_the_search_path_is_found() -> TestResult {
        in_folder("order", |folder| {
            let folders = ["a", "b", "c", "d"].map(|name| folder.join(name));
            for made in &folders {
                std::fs::create_dir(made)?;
            }
            let file = format!("tool-x{EXTENSION}");
            std::fs::create_dir(folders[0].join(&file))?;
            std::fs::write(folders[1].join("tool-x"), "no program")?;
            write_program(&folders[2].join(&file))?;
            write_program(&folders[3].join(&file))?;
            let mut entries = vec![String::new()];
            for made in &folders {
                entries.push(text(made)?);
            }
            let search = join_search_path(entries)?;
            let expected = Some(text(&folders[2].join(&file))?);
            assert_eq!(find_program("tool-x", &search), expected);
            assert_eq!(find_program(&file, &search), expected);
            for name in ["tool-y", "", "c/tool-x"] {
                assert_eq!(find_program(name, &search), None, "found `{name}`");
            }
            assert_eq!(find_program("tool-x", ""), None);
            Ok(())
        })
    }

    /// An execute bit for the group alone makes a program; none at all does not.
    #[cfg(unix)]
    #[test]
    fn any_execute_bit_makes_a_program() -> TestResult {
        use std::os::unix::fs::PermissionsExt;

        in_folder("bits", |folder| {
            let file = folder.join("tool");
            std::fs::write(&file, "")?;
            for (mode, starts) in [(0o600, false), (0o700, true), (0o610, true), (0o601, true)] {
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode))?;
                assert_eq!(is_program(&text(&file)?), starts, "mode {mode:o}");
            }
            Ok(())
        })
    }

    /// `PATHEXT` sets the order, and what it lists beyond the four that Windows starts directly is left out.
    #[cfg(windows)]
    #[test]
    fn extensions_follow_the_environment() {
        use super::host::extensions;

        assert_eq!(extensions(None), [".com", ".exe", ".bat", ".cmd"]);
        assert_eq!(extensions(Some(" ; ")), [".com", ".exe", ".bat", ".cmd"]);
        assert_eq!(extensions(Some(".CMD;.JS; .Exe ;.MSC")), [".cmd", ".exe"]);
        assert!(extensions(Some(".JS")).is_empty());
    }

    /// In one folder `.exe` comes before `.cmd`, a script of another program is not found, and a `.cmd` file is found
    /// under its full name and starts from there.
    #[cfg(windows)]
    #[test]
    fn a_command_script_is_found_and_starts() -> TestResult {
        in_folder("scripts", |folder| {
            let search = text(folder)?;
            std::fs::write(folder.join("tool-x.js"), "")?;
            assert_eq!(find_program("tool-x", &search), None);
            assert!(!is_program(&text(&folder.join("tool-x.js"))?));
            std::fs::write(folder.join("tool-x.cmd"), "@exit /b 7\r\n")?;
            let script = find_program("tool-x", &search).ok_or("the script was not found")?;
            assert!(script.ends_with("tool-x.cmd"), "{script}");
            assert_eq!(std::process::Command::new(&script).status()?.code(), Some(7));
            std::fs::write(folder.join("tool-x.EXE"), "")?;
            let program = find_program("tool-x", &search).ok_or("the program was not found")?;
            assert!(program.ends_with("tool-x.exe"), "{program}");
            assert!(is_program(&text(&folder.join("tool-x.EXE"))?));
            Ok(())
        })
    }
}
