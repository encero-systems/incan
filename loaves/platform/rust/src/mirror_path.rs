//! The one place of an absolute path below a mirror root, for every program that writes or reads such a mirror.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Where an absolute path lies below a mirror root.
///
/// On Unix it is the path without its leading `/`. On Windows `C:\a\b` lies at `C/a/b`, with its drive letter in upper
/// case, and `\\server\share\a` at `UNC/server/share/a`; the verbatim forms of both lie where their plain forms do.
///
/// The result only ever leads down from the root it is joined to. A relative path, a Windows device path, `..`, the
/// Unix root itself and a Windows name that holds `/` or `:` or ends in a dot or a space are refused: such a name could
/// stand for another path.
pub fn mirror_relative(path: &Path) -> io::Result<PathBuf> {
    let mut components = path.components();
    let mut names = host::root(&mut components).ok_or_else(|| refused(path))?;
    if components.next() != Some(Component::RootDir) {
        return Err(refused(path));
    }
    for component in components {
        match component {
            Component::Normal(name) => names.push(name.to_owned()),
            Component::CurDir => {}
            _ => return Err(refused(path)),
        }
    }
    if names.is_empty() || !names.iter().all(|name| host::plain(name)) {
        return Err(refused(path));
    }
    Ok(PathBuf::from(names.join(OsStr::new("/"))))
}

/// The error for a path that has no place in a mirror.
fn refused(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{} has no place below a mirror root", path.display()),
    )
}

/// The Unix side: every absolute path starts at one root.
#[cfg(unix)]
mod host {
    use super::{OsStr, OsString};
    use std::path::Components;

    /// The names that stand for the start of the path: none.
    #[allow(clippy::unnecessary_wraps)]
    pub(super) fn root(_: &mut Components<'_>) -> Option<Vec<OsString>> {
        Some(Vec::new())
    }

    /// Whether a name is only a name: every one is, once the path is taken apart.
    pub(super) fn plain(_: &OsStr) -> bool {
        true
    }
}

/// The Windows side: a path starts at a drive or at a share.
#[cfg(windows)]
mod host {
    use super::{Component, OsStr, OsString};
    use std::path::{Components, Prefix};

    /// Take the drive or share off the path, as the names that stand for it. Anything else has none.
    pub(super) fn root(components: &mut Components<'_>) -> Option<Vec<OsString>> {
        let Some(Component::Prefix(prefix)) = components.next() else {
            return None;
        };
        match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(vec![char::from(letter.to_ascii_uppercase()).to_string().into()])
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                Some(vec!["UNC".into(), server.to_owned(), share.to_owned()])
            }
            Prefix::Verbatim(_) | Prefix::DeviceNS(_) => None,
        }
    }

    /// Whether a name is only a name: not empty, no step up or in place, nothing that starts another path or separates
    /// two names, and no final dot or space, which Windows drops from a path that is not verbatim.
    pub(super) fn plain(name: &OsStr) -> bool {
        let bytes = name.as_encoded_bytes();
        !matches!(bytes.last(), None | Some(b'.' | b' '))
            && !bytes.iter().any(|byte| matches!(byte, b'/' | b'\\' | b':'))
    }
}

#[cfg(test)]
mod tests {
    use super::mirror_relative;
    use std::io;
    use std::path::Path;

    /// The place of `path` as text, or nothing when it is refused.
    fn place(path: &str) -> io::Result<Option<String>> {
        match mirror_relative(Path::new(path)) {
            Ok(place) => Ok(place.to_str().map(str::to_owned)),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Each path lies where the mirror's writers and readers both look for it.
    #[test]
    fn an_absolute_path_has_one_place() -> io::Result<()> {
        #[cfg(unix)]
        let expected = [
            ("/a/b", "a/b"),
            ("//a/./b/", "a/b"),
            ("/a b/ü.o", "a b/ü.o"),
            ("/a:b/c\\d", "a:b/c\\d"),
        ];
        #[cfg(windows)]
        let expected = [
            (r"C:\a\b", "C/a/b"),
            (r"c:\a\b", "C/a/b"),
            ("C:/a//./b/", "C/a/b"),
            (r"\\?\C:\a\b", "C/a/b"),
            (r"C:\a b\ü.o", "C/a b/ü.o"),
            (r"C:\", "C"),
            (r"\\server\share\a\b", "UNC/server/share/a/b"),
            ("//server/share/a/b", "UNC/server/share/a/b"),
            (r"\\?\UNC\server\share\a\b", "UNC/server/share/a/b"),
            (r"\\server\share", "UNC/server/share"),
            (r"\\?\C:\a\.\b", "C/a/b"),
        ];
        for (path, relative) in expected {
            assert_eq!(place(path)?.as_deref(), Some(relative), "{path}");
        }
        Ok(())
    }

    /// A path that could leave the mirror root, or that names no file by an absolute path, has no place.
    #[test]
    fn a_path_without_a_safe_place_is_refused() -> io::Result<()> {
        for path in ["", "a/b", "./a", "../a", "/a/../b", "/"] {
            assert_eq!(place(path)?, None, "{path}");
        }
        #[cfg(windows)]
        for path in [
            r"\a\b",
            "C:a",
            "C:",
            r"C:\a\..\b",
            r"\\?\C:\a\..\b",
            r"\\?\C:\a/../../b",
            r"C:\a\C:\b",
            r"C:\a\file:stream",
            r"\\.\C:\a",
            r"\\.\pipe\a",
            r"\\?\GLOBALROOT\Device\a",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\a",
            r"\\?\UNC\..\share\a",
            r"\\?\UNC\server\..\a",
            r"\\..\share\a",
            r"\\server",
            r"\\server\",
            r"\\?\UNC\server",
            // Windows drops a final dot or space from a plain path, so each of these would lie at another file's
            // place.
            r"\\?\C:\a\b.",
            r"\\?\C:\a\b ",
            r"\\?\C:\a\.. ",
            r"\\?\C:\a\...",
            r"C:\a\b.",
            r"C:\a.\b",
        ] {
            assert_eq!(place(path)?, None, "{path}");
        }
        Ok(())
    }
}
