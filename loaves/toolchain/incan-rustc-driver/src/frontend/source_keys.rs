//! The key of a source file below its project or Loaf root: its path relative to the root, spelled with `/` on every
//! host, so that records, receipts and digests keyed by it are the same wherever the project lies and on every host.
//!
//! The root and the file may arrive in two spellings of one place on Windows: the canonical one with the verbatim
//! prefix (`\\?\C:\…`) and the plain one. Both are first given their physical spelling
//! (`incan_loaf_names::path_spelling::physical_spelling`), which drops that prefix, and the rest is given its
//! published spelling (`incan_loaf_names::path_spelling::portable_spelling`). Neither step reads the file system. Where
//! the separator is `/` both steps return the text as it is, so a Unix key is the relative path's text, as before.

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
    if root_components.peek() != file_components.peek() {
        return None;
    }
    while root_components.peek().is_some() && root_components.peek() == file_components.peek() {
        root_components.next();
        file_components.next();
    }
    let parts: Vec<&str> = root_components.map(|_| "..").chain(file_components).collect();
    Some(incan_loaf_names::path_spelling::portable_spelling(&parts.join("/"), separator).into_owned())
}

/// `path` in its physical spelling, without resolving it: on Windows a drive or network path loses the verbatim
/// prefix, so it compares equal to the plain spelling of the same place. A path that has no physical spelling is
/// returned as it is; it then matches no plain path.
pub(crate) fn plain(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::borrow::Cow;
    match path
        .to_str()
        .map(|text| incan_loaf_names::path_spelling::physical_spelling(text, MAIN_SEPARATOR))
    {
        Some(Ok(Cow::Owned(text))) => Cow::Owned(text.into()),
        _ => Cow::Borrowed(path),
    }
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
        (Ok(first), Ok(second)) => first == second,
        _ => false,
    }
}

/// [`source_key`] over text, for a host whose separator is `separator`: the components of `file` after those of
/// `root`, joined by `/`. A component is compared as it is spelled, after the physical spelling of both.
pub(crate) fn key_below(root: &str, file: &str, separator: char) -> Option<String> {
    let root = incan_loaf_names::path_spelling::physical_spelling(root, separator).ok()?;
    let file = incan_loaf_names::path_spelling::physical_spelling(file, separator).ok()?;
    let mut root_components = components(&root, separator);
    let mut file_components = components(&file, separator);
    loop {
        match root_components.next() {
            None => break,
            Some(component) if file_components.next() == Some(component) => {}
            Some(_) => return None,
        }
    }
    let rest: Vec<&str> = file_components.collect();
    let rest = rest.join("/");
    Some(incan_loaf_names::path_spelling::portable_spelling(&rest, separator).into_owned())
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
    use super::{key_below, relative_key_text, same_place_text, source_key};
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

    /// A program entry resolved to the verbatim form is the collected module of the plain form, and no other.
    #[test]
    fn one_place_matches_in_either_windows_spelling() {
        assert!(same_place_text(r"\\?\C:\p\main.incn", r"C:\p\main.incn", '\\'));
        assert!(same_place_text(r"C:\p\main.incn", r"C:\p\main.incn", '\\'));
        assert!(!same_place_text(r"C:\p\main.incn", r"C:\p\other.incn", '\\'));
        assert!(!same_place_text(r"\\?\C:\p\main.incn", r"C:\p\main.incn", '/'));
    }
}
