//! The key of a source file below its project or Loaf root: its path relative to the root, spelled with `/` on every
//! host, so that records, receipts and digests keyed by it are the same wherever the project lies and on every host.
//!
//! The root and the file may arrive in two spellings of one place on Windows: the canonical one with the verbatim
//! prefix (`\\?\C:\…`) and the plain one. Both are first given their physical spelling
//! (`incan_loaf_names::path_spelling::physical_spelling`), which drops that prefix, and the rest is given its
//! published spelling (`incan_loaf_names::path_spelling::portable_spelling`). Neither step reads the file system. Where
//! the separator is `/` both steps return the text as it is, so a Unix key is the relative path's text, as before.
//!
//! Windows resolves every way to write a path to one text, but a module's path keeps the case it was reached by, such
//! as the lower-case drive an editor sends, and is compared with a root that was resolved. So there names are compared
//! without the case of ASCII letters, and the key keeps the file's own spelling.

use std::path::{MAIN_SEPARATOR, Path};

/// The key of `file` below `root`, or `None` when `file` is not below `root` (or either is not valid Unicode on a
/// host whose separator is `\`, where neither has a physical spelling).
pub(crate) fn source_key(root: &Path, file: &Path) -> Option<String> {
    if MAIN_SEPARATOR == '/' {
        return file
            .strip_prefix(root)
            .ok()
            .map(|relative| relative.to_string_lossy().into_owned());
    }
    key_below(root.to_str()?, file.to_str()?, MAIN_SEPARATOR)
}

/// The key of `file` from `root` where `file` may also lie beside `root` (an explicit source root that is a sibling
/// of the project): its key below `root`, or else `..` once for each component of `root` after the part the two
/// share, then the rest of `file`, joined by `/`. `None` when they share nothing, not even a drive or a root.
/// Where the separator is `/` the key is the relative path's own text, as before; a name that is not valid Unicode
/// has none.
pub(crate) fn relative_key(root: &Path, file: &Path) -> Option<String> {
    if MAIN_SEPARATOR == '/' {
        return relative_path(root, file)?.to_str().map(str::to_owned);
    }
    relative_key_text(root.to_str()?, file.to_str()?, MAIN_SEPARATOR)
}

/// The path of `file` from `root` by their components, for a host whose separator is `/`: below `root`, or `..` once
/// for each component of `root` after the part the two share, then the rest of `file`. `None` when they share nothing.
fn relative_path(root: &Path, file: &Path) -> Option<std::path::PathBuf> {
    if let Ok(relative) = file.strip_prefix(root) {
        return Some(relative.to_path_buf());
    }
    let mut root = root.components().peekable();
    let mut file = file.components().peekable();
    if root.peek() != file.peek() {
        return None;
    }
    while root.peek().is_some() && root.peek() == file.peek() {
        root.next();
        file.next();
    }
    let mut path = std::path::PathBuf::new();
    for _ in root {
        path.push("..");
    }
    path.extend(file);
    Some(path)
}

/// [`relative_key`] over text, for a host whose separator is `separator`.
pub(crate) fn relative_key_text(root: &str, file: &str, separator: char) -> Option<String> {
    let root = incan_loaf_names::path_spelling::physical_spelling(root, separator).ok()?;
    let file = incan_loaf_names::path_spelling::physical_spelling(file, separator).ok()?;
    let mut root_components = components(&root, separator).peekable();
    let mut file_components = components(&file, separator).peekable();
    let mut shared = 0;
    while let (Some(first), Some(second)) = (root_components.peek(), file_components.peek())
        && same_name(first, second, separator)
    {
        root_components.next();
        file_components.next();
        shared += 1;
    }
    if shared == 0 {
        return None;
    }
    let parts: Vec<&str> = root_components.map(|_| "..").chain(file_components).collect();
    Some(incan_loaf_names::path_spelling::portable_spelling(&parts.join("/"), separator).into_owned())
}

/// `path` in its physical spelling, without resolving it: on Windows a drive or network path loses the verbatim
/// prefix, so it compares equal to the plain spelling of the same place. A path that has no physical spelling is
/// returned as it is; it then matches no plain path.
pub(crate) fn plain(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::borrow::Cow;
    match path.to_str().map(|text| plain_text(text, MAIN_SEPARATOR)) {
        Some(Cow::Owned(text)) => Cow::Owned(text.into()),
        _ => Cow::Borrowed(path),
    }
}

/// [`plain`] over text, for a host whose separator is `separator`.
pub(crate) fn plain_text(text: &str, separator: char) -> std::borrow::Cow<'_, str> {
    incan_loaf_names::path_spelling::physical_spelling(text, separator).unwrap_or(std::borrow::Cow::Borrowed(text))
}

/// Whether `first` and `second` name one place by their physical spelling: the same path, or on Windows the same path
/// with and without the verbatim prefix. Neither is resolved; text that has no physical spelling matches nothing.
pub(crate) fn same_place(first: &Path, second: &Path) -> bool {
    if MAIN_SEPARATOR == '/' {
        return first == second;
    }
    match (first.to_str(), second.to_str()) {
        (Some(first), Some(second)) => same_place_text(first, second, MAIN_SEPARATOR),
        _ => false,
    }
}

/// [`same_place`] over text, for a host whose separator is `separator`.
pub(crate) fn same_place_text(first: &str, second: &str, separator: char) -> bool {
    match (
        incan_loaf_names::path_spelling::physical_spelling(first, separator),
        incan_loaf_names::path_spelling::physical_spelling(second, separator),
    ) {
        (Ok(first), Ok(second)) => {
            let mut second = components(&second, separator);
            components(&first, separator)
                .all(|name| second.next().is_some_and(|other| same_name(name, other, separator)))
                && second.next().is_none()
        }
        _ => false,
    }
}

/// [`source_key`] over text, for a host whose separator is `separator`: the components of `file` after those of
/// `root`, joined by `/`. The components are compared by [`same_name`], after the physical spelling of both.
pub(crate) fn key_below(root: &str, file: &str, separator: char) -> Option<String> {
    let root = incan_loaf_names::path_spelling::physical_spelling(root, separator).ok()?;
    let file = incan_loaf_names::path_spelling::physical_spelling(file, separator).ok()?;
    let mut root_components = components(&root, separator);
    let mut file_components = components(&file, separator);
    loop {
        match root_components.next() {
            None => break,
            Some(component)
                if file_components
                    .next()
                    .is_some_and(|name| same_name(component, name, separator)) => {}
            Some(_) => return None,
        }
    }
    let rest: Vec<&str> = file_components.collect();
    let rest = rest.join("/");
    Some(incan_loaf_names::path_spelling::portable_spelling(&rest, separator).into_owned())
}

/// Whether two names are the same where the separator is `separator`: with `\`, on
/// Windows, in any case of their ASCII letters, else only when they are equal. Names that differ in the case of other
/// letters are told apart although Windows joins them; such a file is then outside the root.
fn same_name(first: &str, second: &str, separator: char) -> bool {
    first == second || separator == '\\' && first.eq_ignore_ascii_case(second)
}

/// The components of a path's text: a leading empty component stands for the root, later empty and `.` components
/// are dropped, as `Path::components` drops them.
fn components(text: &str, separator: char) -> impl Iterator<Item = &str> {
    text.split(move |character| character == separator || character == '/')
        .enumerate()
        .filter(|(index, component)| *index == 0 || !matches!(*component, "" | "."))
        .map(|(_, component)| component)
}

#[cfg(test)]
mod tests {
    use super::{key_below, plain_text, relative_key_text, same_place_text, source_key};
    use std::path::Path;

    /// Both Windows spellings of one root give the same `/` key, which is also the key a Unix host gives.
    #[test]
    fn a_source_key_is_one_text_for_every_spelling_of_its_root() {
        let verbatim = r"\\?\C:\Users\dev\proj";
        let plain = r"C:\Users\dev\proj";
        for root in [verbatim, plain] {
            for file in [r"\\?\C:\Users\dev\proj\src\a\b.incn", r"C:\Users\dev\proj\src\a\b.incn"] {
                assert_eq!(
                    key_below(root, file, '\\').as_deref(),
                    Some("src/a/b.incn"),
                    "{root} {file}"
                );
            }
        }
        assert_eq!(
            key_below(verbatim, r"c:\users\Dev\proj\Src\A.incn", '\\').as_deref(),
            Some("Src/A.incn")
        );
        assert_eq!(key_below("/home/dev", "/home/Dev/a.incn", '/'), None);
        assert_eq!(key_below(plain, r"C:\Users\dev\proj2\a.incn", '\\'), None);
        assert_eq!(key_below(plain, r"D:\Users\dev\proj\a.incn", '\\'), None);
        assert_eq!(
            key_below(r"\\server\share\p", r"\\?\UNC\server\share\p\m.incn", '\\').as_deref(),
            Some("m.incn")
        );
        assert_eq!(
            key_below("/home/dev/proj", "/home/dev/proj/src/a.incn", '/').as_deref(),
            Some("src/a.incn")
        );
        assert_eq!(key_below("/home/dev/proj", "/home/dev/project/a.incn", '/'), None);
        assert_eq!(
            key_below("/p", r"/p/odd\name.incn", '/').as_deref(),
            Some(r"odd\name.incn")
        );
        assert_eq!(
            source_key(Path::new("/home/dev/proj"), Path::new("/home/dev/proj/src/a.incn")).as_deref(),
            Some("src/a.incn")
        );
    }

    /// A module in a sibling source root is named from the project in either Windows spelling, as on Unix.
    #[test]
    fn a_sibling_source_is_named_from_the_project() {
        let project = r"\\?\C:\work\app";
        assert_eq!(
            relative_key_text(project, r"C:\work\app\src\m.incn", '\\').as_deref(),
            Some("src/m.incn")
        );
        assert_eq!(
            relative_key_text(project, r"C:\work\shared\m.incn", '\\').as_deref(),
            Some("../shared/m.incn")
        );
        assert_eq!(
            relative_key_text(project, r"c:\Work\shared\m.incn", '\\').as_deref(),
            Some("../shared/m.incn")
        );
        assert_eq!(relative_key_text(project, r"D:\shared\m.incn", '\\'), None);
        assert_eq!(
            relative_key_text("/work/app", "/work/shared/m.incn", '/').as_deref(),
            Some("../shared/m.incn")
        );
    }

    /// On this host a source beside the project is keyed the way it always was here: `/`-separated text on Unix.
    #[cfg(unix)]
    #[test]
    fn a_sibling_source_keeps_its_unix_key() {
        let key = |file: &str| super::relative_key(Path::new("/work/app"), Path::new(file));
        assert_eq!(key("/work/app/src/m.incn").as_deref(), Some("src/m.incn"));
        assert_eq!(key("/work/shared/lib/m.incn").as_deref(), Some("../shared/lib/m.incn"));
        assert_eq!(key("/other/m.incn").as_deref(), Some("../../other/m.incn"));
        assert_eq!(
            super::relative_key(Path::new("work/app"), Path::new("/work/m.incn")),
            None
        );
    }

    /// The name rustc is given for a source, and so what `file!()`, panic locations and debug information show, is the
    /// plain spelling a developer types: a verbatim drive or share path loses its prefix, anything else is kept.
    #[test]
    fn a_source_is_named_to_rustc_in_its_plain_spelling() {
        assert_eq!(
            plain_text(r"\\?\C:\work\app\src\main.incn", '\\'),
            r"C:\work\app\src\main.incn"
        );
        assert_eq!(
            plain_text(r"\\?\UNC\server\share\a.incn", '\\'),
            r"\\server\share\a.incn"
        );
        assert_eq!(plain_text(r"C:\work\a.incn", '\\'), r"C:\work\a.incn");
        assert_eq!(plain_text(r"\\?\C:\work\a.incn", '/'), r"\\?\C:\work\a.incn");
        assert_eq!(plain_text("/work/app/main.incn", '/'), "/work/app/main.incn");
    }

    /// A program entry resolved to the verbatim form is the collected module of the plain form, and no other.
    #[test]
    fn one_place_matches_in_either_windows_spelling() {
        assert!(same_place_text(r"\\?\C:\p\main.incn", r"C:\p\main.incn", '\\'));
        assert!(same_place_text(r"C:\p\main.incn", r"C:\p\main.incn", '\\'));
        assert!(same_place_text(r"\\?\C:\P\main.incn", r"c:\p\main.incn", '\\'));
        assert!(same_place_text(r"C:\p\src\main.incn", r"C:\p/src/main.incn", '\\'));
        assert!(!same_place_text(r"C:\p", r"C:\p\main.incn", '\\'));
        assert!(!same_place_text(r"C:\p\main.incn", r"C:\p", '\\'));
        assert!(!same_place_text("/p/main.incn", "/P/main.incn", '/'));
        assert!(!same_place_text(r"C:\p\main.incn", r"C:\p\other.incn", '\\'));
        assert!(!same_place_text(r"\\?\C:\p\main.incn", r"C:\p\main.incn", '/'));
    }

    /// On a real folder every way to write the root resolves to one text, so the resolved pair always has the key:
    /// the root as typed, in another case, in the verbatim form and through a junction. A module path that was not
    /// resolved has the same key below the resolved root.
    #[cfg(windows)]
    #[test]
    fn a_windows_root_gives_one_key_however_it_is_written() -> Result<(), Box<dyn std::error::Error>> {
        use incan_loaf_names::physical;

        let folder = tempfile::tempdir()?;
        let root = folder.path().join("Project Root");
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(root.join("src").join("a.incn"), b"")?;
        let junction = folder.path().join("junction");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&junction, &root])
            .output()?;
        assert!(made.status.success(), "{made:?}");
        let typed = root.to_str().ok_or("the folder has no text")?;
        let resolved = physical(&root)?;
        for written in [
            typed.to_owned(),
            typed.to_ascii_lowercase(),
            typed.to_ascii_uppercase(),
            format!(r"\\?\{typed}"),
            junction.to_string_lossy().into_owned(),
        ] {
            let written = Path::new(&written);
            assert_eq!(physical(written)?, resolved, "{}", written.display());
            let module = physical(&written.join("src/a.incn"))?;
            assert_eq!(source_key(&resolved, &module).as_deref(), Some("src/a.incn"));
        }
        let unresolved = Path::new(&typed.to_ascii_lowercase()).join("src/a.incn");
        assert_eq!(source_key(&resolved, &unresolved).as_deref(), Some("src/a.incn"));
        let outside = physical(folder.path())?.join("outside.incn");
        assert_eq!(source_key(&resolved, &outside), None);
        Ok(())
    }
}
