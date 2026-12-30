//! The link plan recorder: rustc's linker for a final link that the target host makes (RFC 163, compile-only output
//! for a target whose support says the target host links).
//!
//! rustc runs its whole link step and calls this program in place of the target's linker. The recorder links
//! nothing. It keeps what the link would read, in rustc's order: every file an argument names is copied under a plain
//! file name, and each argument is written as one entry of a listing beside the output rustc asked for. Oven reads that
//! listing once, admits the files by digest and writes the typed plan record; the listing and copies are its input
//! only. The files rustc creates for the link alone (`symbols.o`, `rmeta.o`, `lib.def`, raw-import libraries) exist
//! only while this program runs, which is why the link step records them and nothing assembles them beforehand.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The link argument that selects plan mode. It is constant, so it adds nothing to a unit's identity per build.
pub(crate) const PLAN_ARGUMENT: &str = "--incan-link-plan";
/// The suffix of the directory written beside the output rustc names, `<output>.inputs`: the copied input files under
/// their plain names, and the listing.
pub(crate) const PLAN_DIRECTORY_SUFFIX: &str = ".inputs";
/// The listing among the inputs, one entry per argument in rustc's order. No input rustc names starts with a dot.
pub(crate) const LISTING: &str = ".arguments";
/// The path variables of the Darwin linker, as they follow the `@` of an install name or a run path.
const DARWIN_PATH_VARIABLES: [&str; 3] = ["rpath", "loader_path", "executable_path"];
/// The plain name of the long path declaration every Windows program links.
pub(crate) const LONG_PATH_RESOURCE: &str = "long-paths.res";
/// The application manifest that opts a Windows program into paths longer than 260 characters.
const LONG_PATH_MANIFEST: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n",
    "<assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\" manifestVersion=\"1.0\">\r\n",
    "  <application xmlns=\"urn:schemas-microsoft-com:asm.v3\">\r\n",
    "    <windowsSettings xmlns:ws2=\"http://schemas.microsoft.com/SMI/2016/WindowsSettings\">\r\n",
    "      <ws2:longPathAware>true</ws2:longPathAware>\r\n",
    "    </windowsSettings>\r\n",
    "  </application>\r\n",
    "</assembly>\r\n",
);

/// One argument of rustc's link, as the plan listing writes it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    /// A file the link reads, by its plain file name among the inputs.
    Input(String),
    /// The output rustc asked for, by its plain file name.
    Output(String),
    /// Any other argument, as rustc wrote it: a system library's bare name or a linker option.
    Argument(String),
}

impl Entry {
    /// The entry as one listing line: a tag, a tab and the value.
    fn line(&self) -> String {
        match self {
            Entry::Input(name) => format!("input\t{name}\n"),
            Entry::Output(name) => format!("output\t{name}\n"),
            Entry::Argument(text) => format!("argument\t{text}\n"),
        }
    }
}

/// Whether rustc's arguments select plan mode; response files are read first, since rustc moves long argument lists
/// into one.
pub(crate) fn requested(arguments: &[String]) -> io::Result<bool> {
    Ok(expanded(arguments)?.iter().any(|argument| argument == PLAN_ARGUMENT))
}

/// Record the link of `arguments` beside its output, and return the plan directory. A `/LIBPATH:` argument is refused:
/// it names a folder of this host, which no plan may hold, and the target host chooses its own library folders.
pub(crate) fn record(arguments: &[String]) -> Result<PathBuf, String> {
    let arguments = expanded(arguments).map_err(|error| format!("cannot read the link's response file: {error}"))?;
    let windows = arguments.iter().any(|argument| output_path(argument).is_some());
    let output = linked_output(&arguments).ok_or("the link names no output (`/OUT:` or `-o`)")?;
    let directory = PathBuf::from(format!("{}{PLAN_DIRECTORY_SUFFIX}", output.display()));
    if directory.exists() {
        incan_std_primitives::held_files::when_free(&[&directory], || fs::remove_dir_all(&directory))
            .map_err(|error| format!("{}: {error}", directory.display()))?;
    }
    let inputs = directory.clone();
    fs::create_dir_all(&inputs).map_err(|error| format!("{}: {error}", inputs.display()))?;
    let mut listing = String::new();
    for argument in arguments
        .iter()
        .filter(|argument| !matches!(argument.as_str(), PLAN_ARGUMENT | "-o"))
    {
        let entry = match Path::new(argument) == output {
            true => Entry::Output(plain_name(&output)?),
            false => classify(argument, &inputs)?,
        };
        listing.push_str(&entry.line());
    }
    // A Windows program carries the long path declaration as one more input; a library does not.
    if windows && !arguments.iter().any(|argument| argument.eq_ignore_ascii_case("/DLL")) {
        let path = inputs.join(LONG_PATH_RESOURCE);
        fs::write(&path, long_path_resource()).map_err(|error| format!("{}: {error}", path.display()))?;
        listing.push_str(&Entry::Input(LONG_PATH_RESOURCE.to_owned()).line());
    }
    let path = directory.join(LISTING);
    fs::write(&path, listing).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(directory)
}

/// Classify one argument, copying the file it names into `inputs`. Two inputs with one plain name are refused, since
/// the plan names each input by its plain name.
fn classify(argument: &str, inputs: &Path) -> Result<Entry, String> {
    if argument.to_ascii_uppercase().starts_with("/LIBPATH:") {
        return Err(format!("the link names a library folder of this host: {argument}"));
    }
    if let Some(output) = output_path(argument) {
        return Ok(Entry::Output(plain_name(&output)?));
    }
    let path = Path::new(argument);
    if !path.is_file() {
        return Ok(Entry::Argument(argument.to_owned()));
    }
    let name = plain_name(path)?;
    let copy = inputs.join(&name);
    if copy.exists() {
        return Err(format!("the link reads two inputs named {name}"));
    }
    fs::copy(path, &copy).map_err(|error| format!("cannot keep link input {}: {error}", path.display()))?;
    Ok(Entry::Input(name))
}

/// The output a link writes: the value of its `/OUT:` argument, or the argument after `-o`.
fn linked_output(arguments: &[String]) -> Option<PathBuf> {
    arguments
        .iter()
        .enumerate()
        .find_map(|(index, argument)| match argument.as_str() {
            "-o" => arguments.get(index + 1).map(PathBuf::from),
            _ => output_path(argument),
        })
}

/// The compiled resource file of a Windows program's manifest that declares long path support: one empty resource
/// record, then the manifest (type 24, name 1, language 1033), each with a 32-byte header, the data padded to 4 bytes.
pub(crate) fn long_path_resource() -> Vec<u8> {
    let manifest = LONG_PATH_MANIFEST.as_bytes();
    let mut bytes = Vec::new();
    for (size, kind, name, flags, language) in [(0, 0, 0, 0, 0), (manifest.len(), 24, 1, 0x0030, 1033)] {
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        bytes.extend(size.to_le_bytes());
        bytes.extend(32u32.to_le_bytes());
        bytes.extend([0xFF, 0xFF]);
        bytes.extend(u16::to_le_bytes(kind));
        bytes.extend([0xFF, 0xFF]);
        bytes.extend(u16::to_le_bytes(name));
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(u16::to_le_bytes(flags));
        bytes.extend(u16::to_le_bytes(language));
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
    }
    bytes.extend(manifest);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes
}

/// The output path of a `/OUT:` argument.
fn output_path(argument: &str) -> Option<PathBuf> {
    let prefix = argument.get(..5)?;
    prefix
        .eq_ignore_ascii_case("/OUT:")
        .then(|| PathBuf::from(&argument[5..]))
}

/// The file name of `path`, which must be valid text.
fn plain_name(path: &Path) -> Result<String, String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("link input {} has no plain file name", path.display()))
}

/// The arguments with each `@file` replaced by the arguments it holds. rustc writes an MSVC response file as UTF-16LE
/// with a byte order mark, one argument per line, quoted.
fn expanded(arguments: &[String]) -> io::Result<Vec<String>> {
    let mut result = Vec::new();
    for argument in arguments {
        match response_file(argument) {
            Some(file) => result.extend(response_arguments(&fs::read(file)?)),
            None => result.push(argument.clone()),
        }
    }
    Ok(result)
}

/// The response file `argument` names, if it names one. A Darwin link gives an install name or a run path that starts
/// with one of the linker's path variables, such as `@rpath/libname.dylib`: that is a value, not a file to read.
fn response_file(argument: &str) -> Option<&str> {
    let file = argument.strip_prefix('@')?;
    let first = file.split('/').next().unwrap_or(file);
    match DARWIN_PATH_VARIABLES.contains(&first) {
        true => None,
        false => Some(file),
    }
}

/// The arguments one response file holds, one on each line. In a quoted line rustc escapes only a quote, and in a bare
/// one only a backslash and a space, so a backslash before anything else is itself.
fn response_arguments(bytes: &[u8]) -> Vec<String> {
    let text = match bytes.strip_prefix(&[0xFF, 0xFE]) {
        Some(wide) => {
            let units: Vec<u16> = wide
                .chunks(2)
                .map(|pair| u16::from_le_bytes([pair[0], *pair.get(1).unwrap_or(&0)]))
                .collect();
            String::from_utf16_lossy(&units)
        }
        None => String::from_utf8_lossy(bytes).into_owned(),
    };
    text.lines()
        .map(
            |line| match line.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
                Some(quoted) => quoted.replace("\\\"", "\""),
                None => unescaped(line),
            },
        )
        .filter(|argument| !argument.is_empty())
        .collect()
}

/// A bare line of a response file without the backslashes that escape a backslash or a space.
fn unescaped(line: &str) -> String {
    let mut argument = String::with_capacity(line.len());
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        let escaped = character == '\\' && matches!(characters.peek(), Some('\\' | ' '));
        argument.extend(if escaped { characters.next() } else { Some(character) });
    }
    argument
}

#[cfg(test)]
mod tests {
    use super::{
        Entry, LISTING, LONG_PATH_MANIFEST, LONG_PATH_RESOURCE, PLAN_ARGUMENT, long_path_resource, record, requested,
        response_arguments,
    };
    use std::fs;

    /// A UTF-16 response file with quoted lines gives its arguments in order.
    #[test]
    fn a_wide_response_file_gives_its_arguments() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "\"/NOLOGO\"\r\n\"C:\\a b\\symbols.o\"\r\nkernel32.lib\r\n".encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        assert_eq!(
            response_arguments(&bytes),
            ["/NOLOGO", "C:\\a b\\symbols.o", "kernel32.lib"]
        );
    }

    /// Each argument is recorded as rustc wrote it, not as it was escaped in the file, in both of rustc's forms.
    #[test]
    fn a_response_file_gives_arguments_without_their_escapes() {
        let manifest = "/MANIFESTUAC:\"level='asInvoker' uiAccess='false'\"";
        let mut bytes = vec![0xFF, 0xFE];
        for unit in format!("\"{}\"\n\"/PDBALTPATH:C:\\a\\\"\n", manifest.replace('"', "\\\"")).encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        assert_eq!(response_arguments(&bytes), [manifest, "/PDBALTPATH:C:\\a\\"]);
        assert_eq!(
            response_arguments(b"/a\\ b/c\\\\d.o\n\n-lm\nC:\\plain\\e.o\n"),
            ["/a b/c\\d.o", "-lm", "C:\\plain\\e.o"]
        );
    }

    /// A Darwin install name or run path that starts with a linker path variable is an argument, not a response file.
    #[test]
    fn a_darwin_path_variable_is_not_a_response_file() -> Result<(), String> {
        let arguments = [
            "-install_name".to_owned(),
            "@rpath/libname.dylib".to_owned(),
            "-rpath".to_owned(),
            "@loader_path".to_owned(),
            "-rpath".to_owned(),
            "@executable_path/../lib".to_owned(),
        ];
        assert!(!requested(&arguments).map_err(|error| error.to_string())?);
        let missing = ["@no-such-response-file".to_owned()];
        assert!(requested(&missing).is_err());
        Ok(())
    }

    /// A recorded link keeps each input under its plain name, in rustc's order, and the output by its name.
    #[test]
    fn a_recorded_link_lists_inputs_options_and_output_in_order() -> Result<(), String> {
        let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
        let object = scratch.path().join("main.rcgu.o");
        fs::write(&object, b"object").map_err(|error| error.to_string())?;
        let output = scratch.path().join("main.exe.link-plan");
        let response = scratch.path().join("linker-arguments");
        fs::write(&response, format!("{}\nkernel32.lib\n", object.display())).map_err(|error| error.to_string())?;
        let arguments = [
            "/NOLOGO".to_owned(),
            format!("@{}", response.display()),
            PLAN_ARGUMENT.to_owned(),
            format!("/OUT:{}", output.display()),
        ];
        assert!(requested(&arguments).map_err(|error| error.to_string())?);
        let directory = record(&arguments)?;
        assert_eq!(directory, scratch.path().join("main.exe.link-plan.inputs"));
        let listing = fs::read_to_string(directory.join(LISTING)).map_err(|error| error.to_string())?;
        let expected: String = [
            Entry::Argument("/NOLOGO".into()),
            Entry::Input("main.rcgu.o".into()),
            Entry::Argument("kernel32.lib".into()),
            Entry::Output("main.exe.link-plan".into()),
            Entry::Input(LONG_PATH_RESOURCE.into()),
        ]
        .iter()
        .map(Entry::line)
        .collect();
        assert_eq!(listing, expected);
        assert_eq!(
            fs::read(directory.join("main.rcgu.o")).map_err(|error| error.to_string())?,
            b"object"
        );
        assert!(!output.exists());
        Ok(())
    }

    /// The long path resource holds an empty record, then the manifest as resource type 24, name 1, language 1033.
    #[test]
    fn the_long_path_resource_holds_one_manifest() {
        let bytes = long_path_resource();
        let word = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        assert_eq!(
            (word(0), word(4), &bytes[8..32]),
            (
                0,
                32,
                &[
                    0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
                ][..]
            )
        );
        let length = LONG_PATH_MANIFEST.len();
        assert_eq!((word(32) as usize, word(36)), (length, 32));
        assert_eq!(&bytes[40..48], &[0xFF, 0xFF, 24, 0, 0xFF, 0xFF, 1, 0]);
        assert_eq!(&bytes[52..56], &[0x30, 0, 0x09, 0x04]);
        assert_eq!(&bytes[64..64 + length], LONG_PATH_MANIFEST.as_bytes());
        assert_eq!(bytes.len(), (64 + length).next_multiple_of(4));
        assert!(LONG_PATH_MANIFEST.contains("<ws2:longPathAware>true</ws2:longPathAware>"));
    }

    /// A host library folder never reaches a plan.
    #[test]
    fn a_host_library_folder_is_refused() -> Result<(), String> {
        let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
        let output = scratch.path().join("main.exe");
        let arguments = [format!("/OUT:{}", output.display()), "/LIBPATH:/opt/sdk/lib".to_owned()];
        let refused = record(&arguments).err().unwrap_or_default();
        assert!(refused.contains("/LIBPATH:/opt/sdk/lib"), "{refused}");
        Ok(())
    }
}
