//! One spelling for a physical path, one for a published path and one for an authored path, shared by the driver, the
//! frontend and the code graph so that the same sources give the same records and the same diagnostics on every host.
//!
//! An authored path is the path as the developer and the unit name it, not resolved through links or case, with the
//! host's separator between its components, so that a root and the names joined to it never mix separators. A
//! diagnostic names its file by it.
//!
//! A physical path is what the compiler compares and opens: the canonical path, without the verbatim prefix Windows
//! adds to every canonical path. A published path is text that leaves the process or keys a record: it uses `/`
//! whatever the host. Both steps are pure text functions of the host's separator, so their tests run on every host;
//! where the separator is `/` they return the text as it is, because a backslash is an ordinary file name character
//! there.
//!
//! Where the separator is `\`, a name that Windows cannot address without the verbatim prefix (one that ends in a dot
//! or a space, is a reserved device name, or has a colon outside a drive designator) has no physical spelling:
//! its plain spelling opens another file, a device or a hidden stream, and its verbatim spelling compares unequal to
//! every plain root. A path that is not valid Unicode has no plain spelling at all. [`physical`] refuses both.

use std::borrow::Cow;
use std::fmt;
use std::io;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};

/// The verbatim prefix of a Windows path, which turns off the Windows path rules for the rest of the text.
const VERBATIM: &str = r"\\?\";
/// The verbatim prefix of a network path, which stands for the two leading separators of `\\server\share`.
const VERBATIM_UNC: &str = r"\\?\UNC\";
/// Device names Windows reserves in every folder, with or without an extension, in any case.
const RESERVED_DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
/// Device names Windows reserves when followed by one digit from 1 to 9, or a superscript one, two or three.
const RESERVED_NUMBERED_DEVICES: [&str; 2] = ["COM", "LPT"];

/// A path with a component that Windows cannot address without the verbatim prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnaddressableName {
    /// The path as it was given to the spelling step; its lossy spelling, with U+FFFD, when it is not valid Unicode.
    pub path: String,
    /// The component Windows would misread, spelled the same way.
    pub component: String,
    /// Why Windows misreads it.
    pub reason: &'static str,
}

impl fmt::Display for UnaddressableName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cannot use {}: its component `{}` {}, so it has no plain spelling that names this file",
            self.path, self.component, self.reason
        )
    }
}

impl std::error::Error for UnaddressableName {}

/// Canonicalize a path and spell it as the compiler compares it: on a host whose separator is `\`, without the
/// verbatim prefix the canonical form carries. A path with a name Windows cannot address without that prefix is
/// refused with an [`UnaddressableName`] error of kind `InvalidInput` (see [`is_unaddressable`]). The path is checked
/// as given, before it is resolved, because Windows resolves such a name to another file or a device (or fails on
/// it), and checked again as resolved, because a link can lead to a folder with such a name. A path that is not
/// valid Unicode is refused on a `\` host and resolved as before elsewhere.
pub fn physical(path: &Path) -> io::Result<PathBuf> {
    match path.to_str() {
        Some(given) => {
            physical_spelling(given, MAIN_SEPARATOR).map_err(refused)?;
        }
        None => refuse_non_unicode(&path.to_string_lossy(), MAIN_SEPARATOR).map_err(refused)?,
    }
    let canonical = path.canonicalize()?;
    let Some(text) = canonical.to_str() else {
        refuse_non_unicode(&canonical.to_string_lossy(), MAIN_SEPARATOR).map_err(refused)?;
        return Ok(canonical);
    };
    match physical_spelling(text, MAIN_SEPARATOR) {
        Ok(Cow::Owned(text)) => Ok(PathBuf::from(text)),
        Ok(Cow::Borrowed(_)) => Ok(canonical),
        Err(refusal) => Err(refused(refusal)),
    }
}

/// The refusal of a name as the `io::Error` [`physical`] returns.
fn refused(refusal: UnaddressableName) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, refusal)
}

/// [`physical`] for a caller that keeps a path it cannot resolve (one that does not exist yet, or cannot be read) as
/// it was given, and reports that failure when it reads the file. A refused name is never kept, whether or not the
/// path resolves: it is the error.
pub fn physical_or_unresolved(path: &Path) -> io::Result<PathBuf> {
    match physical(path) {
        Err(error) if !is_unaddressable(&error) => Ok(path.to_path_buf()),
        resolved => resolved,
    }
}

/// Whether `error` is [`physical`]'s refusal of a name Windows cannot address, not a failure to resolve the path.
pub fn is_unaddressable(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<UnaddressableName>())
}

/// Spell a path as it is published or used as a record key: `/` between components on every host.
pub fn portable(path: &Path) -> String {
    portable_spelling(&path.to_string_lossy(), MAIN_SEPARATOR).into_owned()
}

/// Spell a path as the unit authors it: its own text, with the host's separator between its components.
pub fn authored(path: PathBuf) -> PathBuf {
    let respelled = match path.to_str().map(|text| authored_spelling(text, MAIN_SEPARATOR)) {
        Some(Cow::Owned(spelled)) => Some(spelled),
        _ => None,
    };
    respelled.map_or(path, PathBuf::from)
}

/// The separator step of [`authored`]: where `separator` is `\`, every `/` of a plain path becomes `\`, so that the
/// names Windows joins to it with `\` match it; a verbatim path, where `/` is an ordinary character, is returned as it
/// is. Where `separator` is not `\` the text is returned as it is.
pub fn authored_spelling(text: &str, separator: char) -> Cow<'_, str> {
    if separator != '\\' || text.starts_with(VERBATIM) || !text.contains('/') {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.replace('/', "\\"))
}

/// The prefix step of [`physical`]. Where `separator` is `\`: a drive or network path loses its verbatim prefix,
/// whatever its length, and any other verbatim text (a volume or device path, or `\\?\C:`, which has no separator
/// after its drive) is returned as it is; a plain result with a component that has a colon outside a drive
/// designator, ends in a dot or a space, or is a reserved device name is refused. Where `separator` is not `\`, every
/// text is returned as it is.
pub fn physical_spelling(text: &str, separator: char) -> Result<Cow<'_, str>, UnaddressableName> {
    if separator != '\\' {
        return Ok(Cow::Borrowed(text));
    }
    let spelled = plain_spelling(text, separator).map_or(Cow::Borrowed(text), Cow::Owned);
    if !spelled.starts_with(VERBATIM) {
        refuse_unaddressable(text, &spelled)?;
    }
    Ok(spelled)
}

/// Refuse, where `separator` is `\`, a path Windows cannot address by its plain spelling: first one that is not
/// valid Unicode, then one with a name [`physical_spelling`] refuses. Where `separator` is not `\` every path is
/// accepted. This is the check [`physical`] makes on the path as given, without resolving it, for a caller that
/// names a place before it exists.
pub fn check_addressable(path: &Path, separator: char) -> Result<(), UnaddressableName> {
    match path.to_str() {
        Some(text) => physical_spelling(text, separator).map(drop),
        None => refuse_non_unicode(&path.to_string_lossy(), separator),
    }
}

/// The separator step of [`portable`]: where `separator` is `\`, drop a drive or network path's verbatim prefix
/// whatever its length, because `/` is not accepted inside a verbatim path and a published path is read back through
/// the ordinary Windows path rules; then write `/` for every `\`. Where `separator` is not `\` the text is returned as
/// it is.
pub fn portable_spelling(text: &str, separator: char) -> Cow<'_, str> {
    if separator != '\\' {
        return Cow::Borrowed(text);
    }
    let plain = plain_spelling(text, separator).map_or(Cow::Borrowed(text), Cow::Owned);
    if plain.contains('\\') {
        Cow::Owned(plain.replace('\\', "/"))
    } else {
        plain
    }
}

/// A drive or network path's text without its verbatim prefix, or `None` when there is no such prefix to drop.
/// Device and volume paths (`\\?\Volume{…}\`) and a drive with no separator after its colon keep theirs.
fn plain_spelling(text: &str, separator: char) -> Option<String> {
    if separator != '\\' {
        return None;
    }
    if let Some(rest) = text.strip_prefix(VERBATIM_UNC) {
        return Some(format!(r"\\{rest}"));
    }
    let rest = text.strip_prefix(VERBATIM)?;
    let mut characters = rest.chars();
    let drive = characters.next().is_some_and(|letter| letter.is_ascii_alphabetic())
        && characters.next() == Some(':')
        && characters.next() == Some('\\');
    drive.then(|| rest.to_owned())
}

/// Refuse a plain Windows path with a component Windows reads as another name: a colon outside a drive designator
/// names a device or a hidden stream, a trailing dot or space is dropped, and a reserved device name opens the
/// device.
fn refuse_unaddressable(given: &str, plain: &str) -> Result<(), UnaddressableName> {
    let refused = |component: &str, reason| UnaddressableName {
        path: given.to_owned(),
        component: component.to_owned(),
        reason,
    };
    // A drive designator can lead the first component, or the first one after a device or verbatim prefix; a
    // rooted or network path has no drive position.
    let (rest, drive_position) = match after_device_prefix(plain) {
        Some(rest) => (rest, true),
        None => (plain, !plain.starts_with(['\\', '/'])),
    };
    for (index, component) in rest.split(['\\', '/']).enumerate() {
        let name = match component.get(2..) {
            Some(name) if index == 0 && drive_position && has_drive(component) => name,
            _ => component,
        };
        if name.is_empty() || matches!(name, "." | "..") {
            continue;
        }
        if name.contains(':') {
            return Err(refused(
                name,
                "contains a colon, which Windows reads as a device or a hidden stream",
            ));
        }
        if name.ends_with('.') {
            return Err(refused(name, "ends in a dot, which Windows may drop from a plain path"));
        }
        if name.ends_with(' ') {
            return Err(refused(
                name,
                "ends in a space, which Windows may drop from a plain path",
            ));
        }
        if is_reserved_device(name) {
            return Err(refused(name, "is a reserved device name"));
        }
    }
    Ok(())
}

/// The text after a device or verbatim prefix (`\\.\` or `\\?\`, with either separator), or `None` without one.
fn after_device_prefix(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let separator = |byte: u8| matches!(byte, b'\\' | b'/');
    (bytes.len() >= 4
        && separator(bytes[0])
        && separator(bytes[1])
        && matches!(bytes[2], b'.' | b'?')
        && separator(bytes[3]))
    .then(|| &text[4..])
}

/// Whether a component starts with a drive designator such as `C:`.
fn has_drive(component: &str) -> bool {
    let bytes = component.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Refuse, where `separator` is `\`, a path that is not valid Unicode: Windows has no plain spelling for it. `lossy`
/// is the path's lossy spelling, so the refusal names it with U+FFFD in place of what is not Unicode. Where
/// `separator` is not `\` nothing is refused.
fn refuse_non_unicode(lossy: &str, separator: char) -> Result<(), UnaddressableName> {
    if separator != '\\' {
        return Ok(());
    }
    let component = lossy
        .split(['\\', '/'])
        .find(|component| component.contains(char::REPLACEMENT_CHARACTER))
        .unwrap_or(lossy);
    Err(UnaddressableName {
        path: lossy.to_owned(),
        component: component.to_owned(),
        reason: "is not valid Unicode",
    })
}

/// Whether a component names a reserved device: its part before the first dot, without trailing spaces, is one of
/// the reserved names in any case.
fn is_reserved_device(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or_default().trim_end_matches(' ');
    if RESERVED_DEVICES.iter().any(|name| stem.eq_ignore_ascii_case(name)) {
        return true;
    }
    // Counted in characters: a superscript digit takes two bytes.
    let mut characters = stem.chars();
    let prefix = characters.by_ref().take(3).collect::<String>();
    let digit = characters.next();
    characters.next().is_none()
        && RESERVED_NUMBERED_DEVICES
            .iter()
            .any(|name| prefix.eq_ignore_ascii_case(name))
        && matches!(digit, Some('1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'))
}

#[cfg(test)]
mod tests {
    use super::{
        UnaddressableName, authored, authored_spelling, check_addressable, is_unaddressable, physical,
        physical_or_unresolved, physical_spelling, portable, portable_spelling, refuse_non_unicode,
    };
    use std::path::{MAIN_SEPARATOR, Path};

    /// The physical spelling of `text` on a `\` host, which must be accepted.
    fn plain(text: &str) -> String {
        match physical_spelling(text, '\\') {
            Ok(spelled) => spelled.into_owned(),
            Err(refusal) => panic!("{text} was refused: {refusal}"),
        }
    }

    /// The refusal of `text` on a `\` host, which must be refused.
    fn refusal(text: &str) -> UnaddressableName {
        match physical_spelling(text, '\\') {
            Ok(spelled) => panic!("{text} was accepted as {spelled}"),
            Err(refusal) => refusal,
        }
    }

    /// A drive path loses its verbatim prefix and keeps every other byte; a drive with no separator keeps it.
    #[test]
    fn drive_paths_drop_the_verbatim_prefix() {
        assert_eq!(plain(r"\\?\C:\work\main.incn"), r"C:\work\main.incn");
        assert_eq!(plain(r"\\?\d:\"), r"d:\");
        assert_eq!(plain(r"\\?\C:"), r"\\?\C:");
        assert_eq!(
            portable_spelling(r"\\?\C:\work\src\main.incn", '\\'),
            "C:/work/src/main.incn"
        );
    }

    /// An authored path takes the host's separator between its components and keeps every other byte; a verbatim
    /// path, and every path on a `/` host, keeps its text.
    #[test]
    fn an_authored_path_has_the_host_separator_only() {
        assert_eq!(
            authored_spelling("C:/work/src/main.incn", '\\'),
            r"C:\work\src\main.incn"
        );
        assert_eq!(
            authored_spelling(r"C:\work/src\main.incn", '\\'),
            r"C:\work\src\main.incn"
        );
        assert_eq!(
            authored_spelling("//server/share/main.incn", '\\'),
            r"\\server\share\main.incn"
        );
        assert_eq!(authored_spelling(r"\\?\C:\work/odd", '\\'), r"\\?\C:\work/odd");
        assert_eq!(authored_spelling(r"src/a\b.incn", '/'), r"src/a\b.incn");
    }

    /// On the host that runs this, an authored path compares equal to the one the host itself joins, and a path that is
    /// spelled that way already is kept.
    #[test]
    fn an_authored_path_is_the_one_the_host_joins() {
        let joined = Path::new("src").join("pages").join("main.incn");
        assert_eq!(authored("src/pages/main.incn".into()).as_os_str(), joined.as_os_str());
        assert_eq!(authored(joined.clone()).as_os_str(), joined.as_os_str());
    }

    /// A unit root authored with `/` and a member that Windows joins to it with `\` give a path with one separator:
    /// the root takes the host's separator when the unit is read, before anything is joined to it.
    #[test]
    fn a_root_and_the_members_joined_to_it_share_one_separator() {
        let root = authored_spelling("C:/work/project/src", '\\');
        let member = format!(r"{root}\{}", ["helpers", "text.incn"].join(r"\"));
        assert_eq!(member, r"C:\work\project\src\helpers\text.incn");
        assert!(!member.contains('/'));
    }

    /// A network path's verbatim prefix stands for its two leading separators.
    #[test]
    fn network_paths_get_back_their_leading_separators() {
        assert_eq!(plain(r"\\?\UNC\server\share\main.incn"), r"\\server\share\main.incn");
        assert_eq!(
            portable_spelling(r"\\?\UNC\server\share\main.incn", '\\'),
            "//server/share/main.incn"
        );
        assert_eq!(
            portable_spelling(r"\\server\share\main.incn", '\\'),
            "//server/share/main.incn"
        );
    }

    /// A deep path is spelled plainly whatever its length, so it stays under a plain root.
    #[test]
    fn long_paths_are_spelled_plainly() {
        for length in [256, 257, 300] {
            let long = format!(r"\\?\C:\work\{}", "a".repeat(length));
            assert_eq!(plain(&long), long[4..]);
            assert!(plain(&long).starts_with(&format!(r"{}\", plain(r"\\?\C:\work"))));
            assert_eq!(
                portable_spelling(&long, '\\'),
                format!("C:/work/{}", "a".repeat(length))
            );
        }
        let long_unc = format!(r"\\?\UNC\server\share\{}", "a".repeat(260));
        assert_eq!(plain(&long_unc), format!(r"\\server\share\{}", "a".repeat(260)));
    }

    /// Paths with no plain spelling, and plain paths, are left as they are.
    #[test]
    fn other_windows_paths_are_unchanged() {
        let volume = r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\work";
        assert_eq!(plain(volume), volume);
        assert_eq!(plain(r"\\?\pipe\name"), r"\\?\pipe\name");
        assert_eq!(plain(r"C:\work"), r"C:\work");
        assert_eq!(portable_spelling("C:/work/main.incn", '\\'), "C:/work/main.incn");
        assert_eq!(portable_spelling(r"src\main.incn", '\\'), "src/main.incn");
    }

    /// A trailing dot or space and every reserved device name are refused, naming the component and the reason.
    #[test]
    fn names_windows_cannot_address_plainly_are_refused() {
        let dot = refusal(r"\\?\C:\work\dot.");
        assert_eq!(
            (dot.component.as_str(), dot.path.as_str()),
            ("dot.", r"\\?\C:\work\dot.")
        );
        assert!(dot.reason.contains("dot"));
        assert!(refusal(r"\\?\C:\work\space \main.incn").reason.contains("space"));
        assert_eq!(refusal(r"\\?\UNC\server\share\dir.\main.incn").component, "dir.");
        for device in [
            "CON",
            "con",
            "Prn",
            "aux",
            "NUL",
            "nul.txt",
            "NUL.tar.gz",
            "nul .txt",
            "COM1",
            "com9.incn",
            "LPT1",
            "lpt5.log",
            "CONIN$",
            "conout$.txt",
            "COM\u{00B9}",
            "lpt\u{00B2}.log",
            "Com\u{00B3}",
        ] {
            let refused = refusal(&format!(r"\\?\C:\work\{device}"));
            assert_eq!(refused.component, device);
            assert_eq!(refused.reason, "is a reserved device name");
        }
        assert!(
            refusal(r"C:\work\nul")
                .to_string()
                .contains("`nul` is a reserved device name")
        );
    }

    /// Names that only look like the refused ones are addressable and keep their plain spelling.
    #[test]
    fn neighbors_of_refused_names_are_accepted() {
        for name in [
            "dot.txt",
            "console.incn",
            "nullable.incn",
            "auxiliary",
            "com",
            "com0",
            "com10",
            "lpt",
            "con_fig.incn",
            ".hidden",
            "a.b",
            "conin",
            "conout$x",
            "conin$$",
            "com\u{2074}",
            "com\u{00B9}\u{00B9}",
            "lpt\u{2070}",
        ] {
            let path = format!(r"\\?\C:\work\{name}");
            assert_eq!(plain(&path), path[4..]);
        }
        assert_eq!(plain(r"C:\work\.\src\..\main.incn"), r"C:\work\.\src\..\main.incn");
    }

    /// Where the separator is `/`, a backslash is a file name character: no text changes and none is refused.
    #[test]
    fn unix_text_is_never_changed() {
        for text in [
            "/work/src/main.incn",
            r"/work/a\b.incn",
            r"\\?\C:\work",
            r"\\?\UNC\server\share",
            "/work/dot.",
            "/work/space ",
            "/work/nul",
            "/work/CON.txt",
            "/work/CONIN$",
            "/work/com\u{00B9}",
            "/work/a.txt:s",
            "C:NUL",
            "NUL:",
            "src/main.incn",
            "",
        ] {
            assert_eq!(physical_spelling(text, '/'), Ok(text.into()));
            assert_eq!(portable_spelling(text, '/'), text);
        }
    }

    /// On this host the helpers agree with the pure steps; on a `/` host they equal the canonical path and its text.
    #[test]
    fn helpers_follow_the_host_separator() -> std::io::Result<()> {
        let here = std::env::temp_dir();
        let here = here.as_path();
        let canonical = here.canonicalize()?;
        let physical = physical(here)?;
        assert_eq!(
            physical_spelling(&canonical.to_string_lossy(), MAIN_SEPARATOR).map(|spelled| spelled.into_owned()),
            Ok(physical.to_string_lossy().into_owned())
        );
        assert_eq!(
            portable(&physical),
            portable_spelling(&physical.to_string_lossy(), MAIN_SEPARATOR)
        );
        if MAIN_SEPARATOR == '/' {
            assert_eq!(physical, canonical);
        }
        Ok(())
    }

    /// A path is checked as given, so a name that resolves to another file, a device or nothing is refused too.
    #[test]
    fn given_texts_are_checked_before_they_resolve() {
        for given in [
            r"src\..\src/./main.incn",
            ".",
            "..",
            r"C:\work\main.incn",
            r"missing\main.incn",
        ] {
            assert_eq!(plain(given), given);
        }
        for (given, component) in [
            ("NUL", "NUL"),
            ("COM1", "COM1"),
            (r"missing\NUL", "NUL"),
            (r"C:\work\dot.", "dot."),
            (r"C:\work\gone.", "gone."),
            (r"\\?\C:\work\gone.", "gone."),
        ] {
            assert_eq!(refusal(given).component, component);
        }
    }

    /// A colon outside a drive designator names a device or a hidden stream, and the rest of a drive component gets
    /// the name rules.
    #[test]
    fn colons_outside_a_drive_designator_are_refused() {
        let colon = "contains a colon, which Windows reads as a device or a hidden stream";
        for (given, component) in [
            ("NUL:", "NUL:"),
            (r"folder\NUL:", "NUL:"),
            ("CON:", "CON:"),
            ("COM1:", "COM1:"),
            ("a.txt:s", "a.txt:s"),
            ("a.txt::$DATA", "a.txt::$DATA"),
            (r"C:\work\a.txt:s", "a.txt:s"),
            (r"\\?\C:\work\a.txt:s", "a.txt:s"),
            (r"\\.\C:\work\a.txt:s", "a.txt:s"),
            ("//?/C:/work/a.txt:s", "a.txt:s"),
            (r"\\server\share\a:b", "a:b"),
            (r"\\?\UNC\server\share\a:b", "a:b"),
            (r"\work\C:x", "C:x"),
            (r"C:\work\D:", "D:"),
            ("C:a:b", "a:b"),
        ] {
            let refused = refusal(given);
            assert_eq!(
                (refused.component.as_str(), refused.reason),
                (component, colon),
                "{given}"
            );
        }
        for (given, component, reason) in [
            ("C:NUL", "NUL", "is a reserved device name"),
            ("c:com1.txt", "com1.txt", "is a reserved device name"),
            (
                "C:dot.",
                "dot.",
                "ends in a dot, which Windows may drop from a plain path",
            ),
            (r"\\.\C:\work\NUL", "NUL", "is a reserved device name"),
            ("//?/C:/work/NUL", "NUL", "is a reserved device name"),
        ] {
            let refused = refusal(given);
            assert_eq!(
                (refused.component.as_str(), refused.reason),
                (component, reason),
                "{given}"
            );
        }
    }

    /// Drive designators where a drive can stand, and paths with no plain spelling, are accepted as they are.
    #[test]
    fn drive_designators_and_device_paths_are_accepted() {
        for given in [
            "C:work",
            "C:src",
            r"C:\work",
            "c:",
            "C:.",
            r"\\.\C:\work",
            r"\\.\C:",
            "//?/C:/work",
            "//./C:/work",
            r"\\server\share\a",
            r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\work",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\work",
        ] {
            assert_eq!(plain(given), given);
        }
        assert_eq!(plain(r"\\?\C:\work"), r"C:\work");
    }

    /// A path that is not valid Unicode is refused where the separator is `\`, named by its lossy spelling.
    #[test]
    fn non_unicode_paths_are_refused_on_a_backslash_host() {
        let lossy = format!(r"C:\work\a{}b\main.incn", char::REPLACEMENT_CHARACTER);
        let Err(refused) = refuse_non_unicode(&lossy, '\\') else {
            panic!("{lossy} was accepted");
        };
        assert_eq!(refused.component, format!("a{}b", char::REPLACEMENT_CHARACTER));
        assert_eq!(refused.path, lossy);
        assert!(
            refused
                .to_string()
                .contains("is not valid Unicode, so it has no plain spelling")
        );
        assert_eq!(refuse_non_unicode(&lossy, '/'), Ok(()));
    }

    /// A path that is not valid Unicode, and one with a name Windows misreads, are refused before they exist where
    /// the separator is `\`, with the spelling step's reason; where it is `/` both are accepted.
    #[test]
    fn a_path_is_checked_before_it_exists() {
        #[cfg(unix)]
        let not_unicode = {
            use std::os::unix::ffi::OsStrExt;
            Path::new(std::ffi::OsStr::from_bytes(b"work/a\xffb/out")).to_path_buf()
        };
        #[cfg(windows)]
        let not_unicode = {
            use std::os::windows::ffi::OsStringExt;
            let mut units = r"C:\work\a".encode_utf16().collect::<Vec<_>>();
            units.extend([0xD800, u16::from(b'b')]);
            std::path::PathBuf::from(std::ffi::OsString::from_wide(&units))
        };
        let Err(refused) = check_addressable(&not_unicode, '\\') else {
            panic!("{} was accepted", not_unicode.display());
        };
        assert_eq!(refused.reason, "is not valid Unicode");
        assert_eq!(check_addressable(&not_unicode, '/'), Ok(()));
        let dotted = Path::new(r"C:\work\out.");
        let Err(refused) = check_addressable(dotted, '\\') else {
            panic!("{} was accepted", dotted.display());
        };
        assert_eq!(refused.component, "out.");
        assert_eq!(check_addressable(dotted, '/'), Ok(()));
        assert_eq!(check_addressable(Path::new(r"C:\work\out"), '\\'), Ok(()));
    }

    /// A path that does not resolve is kept as given by `physical_or_unresolved`; only a refusal is its error.
    #[test]
    fn unresolved_paths_are_kept_and_refusals_are_told_apart() -> std::io::Result<()> {
        let missing = std::env::temp_dir()
            .join("incan-path-spelling-missing")
            .join("main.incn");
        assert_eq!(physical_or_unresolved(&missing)?, missing);
        let Err(not_found) = physical(&missing) else {
            panic!("{} resolved", missing.display());
        };
        assert!(!is_unaddressable(&not_found));
        let refused = std::io::Error::new(std::io::ErrorKind::InvalidInput, refusal(r"C:\work\nul"));
        assert!(is_unaddressable(&refused));
        Ok(())
    }

    /// Every stored or published text that now goes through [`portable`] was the path's lossy text before: on a `/`
    /// host the two are equal byte for byte, so no record key, reference or report changes there.
    #[test]
    fn stored_texts_are_unchanged_where_the_separator_is_a_slash() {
        if MAIN_SEPARATOR != '/' {
            return;
        }
        for text in [
            "src/main.incn",
            "/work/project/src/main.incn",
            r"/work/a\b.incn",
            r"src\main.incn",
            "../../registry/entries/x",
            ".",
            "main.incn",
        ] {
            assert_eq!(portable(Path::new(text)), Path::new(text).to_string_lossy());
        }
    }
}

/// Checks that need Windows itself: real files whose names only the verbatim prefix can create. They run on Windows
/// alone; elsewhere these names are ordinary.
#[cfg(all(test, windows))]
mod windows_tests {
    use super::{is_unaddressable, physical, physical_or_unresolved};
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    /// A scratch folder of one test, created plainly and removed through its verbatim spelling.
    struct Scratch {
        plain: PathBuf,
        verbatim: String,
    }

    impl Scratch {
        /// A new scratch folder for `name` in the temporary directory, with its plain and verbatim spellings.
        fn new(name: &str) -> io::Result<Self> {
            let plain =
                physical(&std::env::temp_dir())?.join(format!("incan-path-spelling-{name}-{}", std::process::id()));
            fs::create_dir_all(&plain)?;
            let verbatim = format!(r"\\?\{}", plain.display());
            Ok(Self { plain, verbatim })
        }

        /// The verbatim spelling of `name` in the folder, which keeps a trailing dot.
        fn verbatim(&self, name: &str) -> PathBuf {
            PathBuf::from(format!(r"{}\{name}", self.verbatim))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.verbatim);
        }
    }

    /// Whether `path` is refused by both helpers.
    fn refused(path: &Path) -> bool {
        let refused = |result: io::Result<PathBuf>| result.is_err_and(|error| is_unaddressable(&error));
        refused(physical(path)) && refused(physical_or_unresolved(path))
    }

    /// A device name is refused whether it opens the device or nothing: it is never kept as an unresolved path.
    #[test]
    fn device_names_are_refused_whether_or_not_they_resolve() -> io::Result<()> {
        let scratch = Scratch::new("device")?;
        for path in [
            scratch.plain.join("NUL"),
            scratch.plain.join("missing").join("NUL"),
            PathBuf::from("NUL"),
            PathBuf::from("CON"),
            PathBuf::from("COM1"),
        ] {
            assert!(refused(&path), "{} was not refused", path.display());
        }
        Ok(())
    }

    /// A plain `dot.` beside a real `dot` is refused instead of resolving to the neighbor; the neighbor itself is
    /// accepted.
    #[test]
    fn a_trailing_dot_never_names_its_neighbor() -> io::Result<()> {
        let scratch = Scratch::new("dot")?;
        fs::write(scratch.plain.join("dot"), "neighbor")?;
        fs::write(scratch.verbatim("dot."), "dot")?;
        assert!(refused(&scratch.plain.join("dot.")));
        assert!(refused(&scratch.verbatim("dot.")));
        assert_eq!(physical(&scratch.plain.join("dot"))?, scratch.plain.join("dot"));
        Ok(())
    }

    /// A missing name with a trailing dot is refused in both spellings, before and after its neighbor appears.
    #[test]
    fn a_missing_trailing_dot_is_refused_in_both_spellings() -> io::Result<()> {
        let scratch = Scratch::new("gone")?;
        assert!(refused(&scratch.plain.join("gone.")));
        assert!(refused(&scratch.verbatim("gone.")));
        fs::write(scratch.plain.join("gone"), "neighbor")?;
        assert!(refused(&scratch.plain.join("gone.")));
        assert!(refused(&scratch.verbatim("gone.")));
        Ok(())
    }

    /// A hidden stream of a real file is refused by both helpers, while the file itself is accepted.
    #[test]
    fn a_hidden_stream_is_refused_and_its_file_accepted() -> io::Result<()> {
        let scratch = Scratch::new("stream")?;
        let file = scratch.plain.join("a.txt");
        fs::write(&file, "file")?;
        fs::write(scratch.plain.join("a.txt:s"), "stream")?;
        assert_eq!(fs::read_to_string(&file)?, "file");
        assert!(refused(&scratch.plain.join("a.txt:s")));
        assert!(refused(&scratch.plain.join("a.txt::$DATA")));
        assert_eq!(physical(&file)?, file);
        Ok(())
    }

    /// A device named with a colon, or after a drive designator, is refused whether or not it resolves.
    #[test]
    fn device_names_with_a_colon_or_a_drive_are_refused() -> io::Result<()> {
        let scratch = Scratch::new("colon")?;
        for path in [
            PathBuf::from("NUL:"),
            PathBuf::from("C:NUL"),
            scratch.plain.join("NUL:"),
            scratch.plain.join("missing").join("NUL:"),
        ] {
            assert!(refused(&path), "{} was not refused", path.display());
        }
        Ok(())
    }
}
