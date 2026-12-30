//! How a path is spelled to the program that asked for it: a resolved path, the home folder and its marker.
//!
//! The Incan path modules call these on every host. On Unix each one gives what those modules always gave.

use std::io;
use std::path::Path;

/// The longest plain path, in UTF-16 units, that a Windows call opens without the long path declaration.
const MAX_PLAIN_UNITS: usize = 259;
/// The prefix Windows puts before a path it must not normalize.
const VERBATIM: &str = r"\\?\";
/// The verbatim prefix of a network share.
const VERBATIM_SHARE: &str = r"\\?\UNC\";

/// The canonical absolute path of `path`, after every link, in its plain spelling where that spelling is valid.
///
/// Windows gives a canonical path the verbatim prefix `\\?\`, which a program that prints, compares or extends the path
/// does not expect, and which `git` refuses. The prefix is kept only where the plain spelling would name another file
/// or would be too long to open: a final dot or space, a device name such as `nul`, a `/` inside a name, or more than
/// 259 UTF-16 units.
///
/// A Windows name can hold half a character pair, which no text can. Such a path is refused with
/// [`io::ErrorKind::InvalidData`], since a text with another character there would name another file.
pub fn canonical_path(path: &str) -> io::Result<String> {
    let resolved = host::path_text(std::fs::canonicalize(path)?)?;
    Ok(plain_spelling(&resolved, host::spells_itself))
}

/// `text` without its verbatim prefix when the plain spelling is the same path, which `spells_itself` decides.
///
/// 1. Only `\\?\X:\…` and `\\?\UNC\…` have a plain spelling: the rest, or `\\` and the rest.
/// 2. The plain spelling must be its own absolute form on the running Windows, which knows its device names.
/// 3. It must open without the long path declaration.
fn plain_spelling(text: &str, spells_itself: impl Fn(&str) -> bool) -> String {
    let plain = if let Some(rest) = text.strip_prefix(VERBATIM_SHARE) {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(VERBATIM).filter(|rest| drive_rooted(rest)) {
        rest.to_owned()
    } else {
        return text.to_owned();
    };
    if plain.encode_utf16().count() <= MAX_PLAIN_UNITS && spells_itself(&plain) {
        plain
    } else {
        text.to_owned()
    }
}

/// Whether `text` starts with a drive and its root, such as `C:\`.
fn drive_rooted(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
}

/// Refuse to create `path` where Windows would silently put something else than that name in the folder.
///
/// The running Windows is asked, since its versions differ. It refuses none of these itself:
///
/// 1. A device name, such as `NUL`: what is written disappears. A bare `NUL` without a folder is the device and passes.
/// 2. A final dot or space, which Windows drops: `end.` would create or overwrite `end`.
/// 3. A colon: `12:30.txt` would create an empty file `12` and keep the contents in a hidden stream of it.
///
/// Only the last name is judged. A path with the verbatim prefix `\\?\` is taken as it is, so a caller who means one
/// of these can say so. Nothing is touched. Unix keeps every such name, and there this always passes.
pub fn check_new_name(path: &Path) -> io::Result<()> {
    host::check_new_name(path)
}

/// The path below the home folder that `path` names with a leading home marker, or nothing when it has none: an empty
/// text for `~` alone, else what follows `~/` (on Windows also `~\`).
pub fn home_relative(path: &str) -> Option<String> {
    if path == "~" {
        return Some(String::new());
    }
    host::HOME_MARKERS
        .iter()
        .find_map(|marker| path.strip_prefix(marker))
        .map(str::to_owned)
}

/// The home folder of the user running the program.
pub fn home_directory() -> io::Result<String> {
    host::home_directory()
}

/// The Unix side: what the Incan modules did themselves.
#[cfg(unix)]
mod host {
    use std::io;
    use std::path::{Path, PathBuf};

    /// The home markers of a path.
    pub(super) const HOME_MARKERS: [&str; 1] = ["~/"];

    /// A Unix path has no verbatim form, so every spelling is its own.
    pub(super) fn spells_itself(_plain: &str) -> bool {
        true
    }

    /// The path as the modules always gave it, with a replacement for what is no text.
    pub(super) fn path_text(path: PathBuf) -> io::Result<String> {
        Ok(path.to_string_lossy().into_owned())
    }

    /// Unix stores a name as it is given.
    pub(super) fn check_new_name(_path: &Path) -> io::Result<()> {
        Ok(())
    }

    /// The `HOME` variable, as the modules read it.
    pub(super) fn home_directory() -> io::Result<String> {
        std::env::var("HOME").map_err(|error| io::Error::new(io::ErrorKind::NotFound, error))
    }
}

/// The Windows side.
#[cfg(windows)]
mod host {
    use std::io;
    use std::path::{Component, Path, PathBuf, Prefix};

    /// Windows separates with either slash.
    pub(super) const HOME_MARKERS: [&str; 2] = ["~/", r"~\"];

    /// The path as text, or a refusal where it is none.
    pub(super) fn path_text(path: PathBuf) -> io::Result<String> {
        path.into_os_string().into_string().map_err(|name| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not Unicode", name.to_string_lossy()),
            )
        })
    }

    /// Ask the running Windows for the absolute form of the plain spelling: it is the path only when nothing changes.
    /// The texts are compared, since paths are equal also where one has `/` for the other's `\`.
    pub(super) fn spells_itself(plain: &str) -> bool {
        std::path::absolute(plain).is_ok_and(|absolute| absolute.as_os_str() == plain)
    }

    /// Compare the last name with the one in the absolute form that the running Windows gives the path.
    pub(super) fn check_new_name(path: &Path) -> io::Result<()> {
        if let Some(Component::Prefix(prefix)) = path.components().next()
            && (prefix.kind().is_verbatim() || matches!(prefix.kind(), Prefix::DeviceNS(_)))
        {
            return Ok(());
        }
        let Some(name) = path.file_name() else {
            return Ok(());
        };
        let refused = |why: &str| {
            Err(io::Error::new(
                io::ErrorKind::InvalidFilename,
                format!("{} cannot be created on Windows: {why}", path.display()),
            ))
        };
        let absolute = std::path::absolute(path)?;
        if let Some(Component::Prefix(prefix)) = absolute.components().next()
            && matches!(prefix.kind(), Prefix::DeviceNS(_))
        {
            return if path.as_os_str() == name {
                Ok(())
            } else {
                refused("its last name is a device, which keeps nothing that is written to it")
            };
        }
        if name.as_encoded_bytes().contains(&b':') {
            return refused(
                "a name cannot hold a colon, after which Windows names a hidden part of the file before it",
            );
        }
        if absolute.file_name() != Some(name) {
            return refused("a name cannot end in a dot or a space, which Windows drops");
        }
        Ok(())
    }

    /// The profile folder (`USERPROFILE`); `HOME` is usually unset on Windows.
    pub(super) fn home_directory() -> io::Result<String> {
        std::env::home_dir()
            .filter(|folder| !folder.as_os_str().is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the user has no profile folder"))
            .and_then(path_text)
    }
}

#[cfg(test)]
mod tests {
    use super::{canonical_path, home_relative, plain_spelling};

    /// A stand-in for the running Windows of 24 Dec 2026 (build 26300), for the cases measured there: a final dot or
    /// space, `nul` and a `/` change the path; `con`, `aux` and `com1` are ordinary names there.
    fn measured_windows(plain: &str) -> bool {
        !plain.contains('/')
            && plain
                .split('\\')
                .filter(|name| !name.is_empty())
                .skip(1)
                .all(|name| !name.ends_with('.') && !name.ends_with(' ') && !name.eq_ignore_ascii_case("nul"))
    }

    /// The measured cases, as text: which give the plain spelling and which keep the prefix.
    #[test]
    fn a_verbatim_path_is_plain_where_the_plain_spelling_is_the_same_path() {
        for name in [
            "file.txt",
            "a b",
            "x..y",
            ".hidden",
            "é",
            "\u{1F600}",
            "con",
            "CON.txt",
            "nul.txt",
            "aux",
            "com1",
            "lpt9.x",
        ] {
            let text = format!(r"\\?\C:\work\{name}");
            assert_eq!(
                plain_spelling(&text, measured_windows),
                format!(r"C:\work\{name}"),
                "{name}"
            );
        }
        for name in ["trail.", "trail ", "...", "nul"] {
            let text = format!(r"\\?\C:\work\{name}");
            assert_eq!(plain_spelling(&text, measured_windows), text, "{name}");
        }
        for (text, expected) in [
            (r"\\?\UNC\server\share\x", r"\\server\share\x"),
            (r"\\?\C:\", r"C:\"),
            (r"\\?\Volume{0b1c}\x", r"\\?\Volume{0b1c}\x"),
            (r"\\?\GLOBALROOT\x", r"\\?\GLOBALROOT\x"),
            (r"\\?\C:\a/b", r"\\?\C:\a/b"),
            ("/Users/someone/x", "/Users/someone/x"),
        ] {
            assert_eq!(plain_spelling(text, measured_windows), expected, "{text}");
        }
    }

    /// A plain spelling opens without the long path declaration up to 259 UTF-16 units; one more keeps the prefix.
    #[test]
    fn a_long_path_keeps_its_prefix() {
        let at_limit = format!(r"C:\{}", "a".repeat(256));
        assert_eq!(at_limit.encode_utf16().count(), 259);
        let verbatim = format!(r"\\?\{at_limit}");
        assert_eq!(plain_spelling(&verbatim, measured_windows), at_limit);
        let over = format!(r"\\?\{at_limit}b");
        assert_eq!(plain_spelling(&over, measured_windows), over);
        // An emoji counts as two units.
        let wide = format!(r"\\?\C:\{}{}", "a".repeat(255), '\u{1F600}');
        assert_eq!(plain_spelling(&wide, measured_windows), wide);
    }

    /// The running host's own canonical path of the temporary folder is plain and absolute.
    #[test]
    fn a_resolved_folder_is_spelled_plainly() -> Result<(), Box<dyn std::error::Error>> {
        let resolved = canonical_path(&std::env::temp_dir().to_string_lossy())?;
        assert!(!resolved.starts_with(r"\\?\"), "{resolved}");
        assert!(std::path::Path::new(&resolved).is_absolute());
        Ok(())
    }

    /// `~` and `~/` mark the home folder on every host; `~\` only on Windows, where it is a separator.
    #[test]
    fn the_home_marker_is_read_per_host() {
        assert_eq!(home_relative("~").as_deref(), Some(""));
        assert_eq!(home_relative("~/notes").as_deref(), Some("notes"));
        assert_eq!(home_relative("~user/notes"), None);
        assert_eq!(home_relative("notes/~"), None);
        let expected = cfg!(windows).then_some("notes");
        assert_eq!(home_relative(r"~\notes").as_deref(), expected);
    }

    /// On Windows the running system decides, for the names that the measurement showed it changes.
    #[cfg(windows)]
    #[test]
    fn the_running_windows_decides_the_plain_spelling() {
        for name in ["file.txt", "a b", "nul.txt"] {
            let text = format!(r"\\?\C:\work\{name}");
            assert_eq!(
                plain_spelling(&text, super::host::spells_itself),
                format!(r"C:\work\{name}"),
                "{name}"
            );
        }
        for name in ["trail.", "trail ", "nul", "a/b"] {
            let text = format!(r"\\?\C:\work\{name}");
            assert_eq!(plain_spelling(&text, super::host::spells_itself), text, "{name}");
        }
        for (text, expected) in [(r"\\?\C:\", r"C:\"), (r"\\?\UNC\server\share\x", r"\\server\share\x")] {
            assert_eq!(plain_spelling(text, super::host::spells_itself), expected);
        }
    }

    /// A path that leads to a name no text can hold is refused and not given as the name of another file.
    #[cfg(windows)]
    #[test]
    fn a_name_that_is_no_text_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::ffi::OsStringExt;

        let directory = incan_stdlib_tempfile::tempdir()?;
        let folder = directory.path().join(std::ffi::OsString::from_wide(&[0x61, 0xd800]));
        std::fs::create_dir(&folder)?;
        let link = directory.path().join("link");
        crate::links::create_junction(&folder, &link)?;
        let refused = canonical_path(link.to_str().ok_or("not Unicode")?)
            .err()
            .ok_or("another path was given")?;
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidData);
        Ok(())
    }

    /// What Windows would store under another name, or not at all, is refused before anything is touched; each case is
    /// first shown to be silent without the check.
    #[cfg(windows)]
    #[test]
    fn a_name_that_windows_changes_is_not_created() -> Result<(), Box<dyn std::error::Error>> {
        use super::check_new_name;
        use std::path::Path;

        let folder = tempfile::tempdir()?;
        for (name, stored) in [
            ("NUL", None),
            ("end.", Some("end")),
            ("last ", Some("last")),
            ("12:30.txt", Some("12")),
        ] {
            let path = folder.path().join(name);
            let refusal = check_new_name(&path).err().ok_or(name)?;
            assert_eq!(refusal.kind(), std::io::ErrorKind::InvalidFilename, "{name}");
            assert!(refusal.to_string().contains(name), "{refusal}");
            assert_eq!(std::fs::read_dir(folder.path())?.count(), 0);
            // Without the check the write succeeds, and the folder does not hold the name.
            std::fs::write(&path, "data")?;
            let held = std::fs::read_dir(folder.path())?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(
                held,
                stored.map(std::ffi::OsString::from).into_iter().collect::<Vec<_>>()
            );
            for name in held {
                std::fs::remove_file(folder.path().join(name))?;
            }
        }
        for name in [
            "con.txt",
            "a b",
            ".hidden",
            "x..y",
            "\u{e9} \u{65e5}.txt",
            "..",
            "sub\\",
            "sub/file",
        ] {
            check_new_name(&folder.path().join(name))?;
        }
        check_new_name(Path::new("NUL"))?;
        check_new_name(Path::new("file.txt"))?;
        check_new_name(Path::new(r"\\?\C:\work\end."))?;
        assert!(check_new_name(Path::new("end.")).is_err());
        assert!(check_new_name(&folder.path().join("x".repeat(200)).join("y".repeat(200))).is_ok());
        Ok(())
    }

    /// Every creating function of this crate asks: none writes a file, link or program under a changed name.
    #[cfg(windows)]
    #[test]
    fn no_function_creates_a_changed_name() -> Result<(), Box<dyn std::error::Error>> {
        use crate::{file::File, filesystem, links, ownership, program_files};

        let folder = tempfile::tempdir()?;
        let at = |name: &str| folder.path().join(name);
        std::fs::write(at("original"), "original")?;
        std::fs::create_dir(at("target"))?;
        let text = |name: &str| at(name).to_string_lossy().into_owned();
        for name in ["NUL", "end.", "12:30.txt"] {
            let refusals = [
                File::open_options_native(&text(name), false, true, false, true, true, false).err(),
                File::open_options_native(&text(name), false, true, false, false, false, true).err(),
                ownership::create_private(&text(name)).err(),
                ownership::create_private_folder(&text(name)).err(),
                links::create_hard_link(at("original"), at(name)).err(),
                links::create_junction(at("target"), at(name)).err(),
                filesystem::create_symlink(at("original"), at(name)).err(),
                program_files::replace_running_program(&at("original"), &at(name)).err(),
            ];
            for (index, refusal) in refusals.into_iter().enumerate() {
                let kind = refusal.map(|error| error.kind());
                assert_eq!(
                    kind,
                    Some(std::io::ErrorKind::InvalidFilename),
                    "{name}, function {index}"
                );
            }
        }
        assert_eq!(std::fs::read_dir(folder.path())?.count(), 2);
        Ok(())
    }
}
