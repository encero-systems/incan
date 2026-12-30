//! The linker command line on Windows, which the system limits to 32,767 characters and rustc therefore keeps in a
//! file.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

use super::windows_link_names::FixedNames;

/// Read the arguments rustc listed for its linker: UTF-16 text, one argument in quotes on each line, and only a quote
/// inside an argument escaped. A file of any other shape is refused rather than guessed at.
pub(super) fn read(listed: &Path) -> io::Result<Vec<String>> {
    let refused = |why: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("linker arguments {}: {why}", listed.display()),
        )
    };
    let bytes = fs::read(listed)?;
    let text = match bytes.strip_prefix(&[0xFF, 0xFE]) {
        Some(units) if units.len() % 2 == 0 => String::from_utf16(
            &units
                .as_chunks::<2>()
                .0
                .iter()
                .map(|unit| u16::from_le_bytes(*unit))
                .collect::<Vec<_>>(),
        )
        .map_err(|_| refused("not valid UTF-16"))?,
        _ => return Err(refused("not UTF-16 text with a byte order mark")),
    };
    text.lines()
        .map(|line| {
            line.strip_prefix('"')
                .and_then(|line| line.strip_suffix('"'))
                .map(|argument| argument.replace("\\\"", "\""))
                .ok_or_else(|| refused("an argument is not in quotes"))
        })
        .collect()
}

/// What the linker reads while it runs; dropping it removes the files.
pub(super) struct Passed {
    /// The file with the arguments.
    _listed: tempfile::TempPath,
    /// The fixed names of the paths in them, for LLVM's linker.
    _names: Option<FixedNames>,
}

/// Give `link` its arguments through a file of the same kind, which must outlive the linker. `rust-lld` is several
/// linkers in one program and reads which one from its first two arguments, never from the file. LLVM's linker writes
/// the paths it is given into the program's debug file, so it gets fixed names in their place; see [`FixedNames`].
pub(super) fn pass(link: &mut Command, arguments: &[String], store: &Path) -> io::Result<Passed> {
    let program = Path::new(link.get_program()).to_owned();
    let is = |name: &str| program.file_stem().is_some_and(|stem| stem.eq_ignore_ascii_case(name));
    let (names, arguments) = if is("rust-lld") || is("lld-link") {
        let (names, renamed) = FixedNames::new(arguments, store)?;
        names.run_in(link, &program)?;
        (Some(names), renamed)
    } else {
        (None, arguments.to_vec())
    };
    if is("rust-lld") {
        link.args(["-flavor", "link"]);
    }
    let mut listed = tempfile::Builder::new().prefix("incan-link-arguments-").tempfile()?;
    let text: String = arguments.iter().map(|argument| quoted(argument) + "\n").collect();
    let units: Vec<u8> = std::iter::once(0xFEFF)
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    listed.write_all(&units)?;
    let listed = listed.into_temp_path();
    link.arg(format!("@{}", listed.display()));
    Ok(Passed {
        _listed: listed,
        _names: names,
    })
}

/// Quote one argument by the Windows rule: backslashes are literal unless a quote follows them, so those before a quote
/// and before the closing one are doubled.
fn quoted(argument: &str) -> String {
    let mut line = String::with_capacity(argument.len() + 2);
    line.push('"');
    let mut backslashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                line.push_str(&"\\".repeat(backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        line.push(character);
    }
    line.push_str(&"\\".repeat(backslashes));
    line.push('"');
    line
}

#[cfg(test)]
mod tests {
    use super::{pass, quoted, read};
    use std::path::Path;
    use std::process::Command;

    /// The rule linkers read by: a folder may end in a backslash, and an argument may hold a quote or a space.
    #[test]
    fn arguments_are_quoted_by_the_windows_rule() {
        assert_eq!(quoted("/OUT:C:\\a b\\p.exe"), "\"/OUT:C:\\a b\\p.exe\"");
        assert_eq!(quoted("C:\\libs\\"), "\"C:\\libs\\\\\"");
        assert_eq!(quoted("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quoted("a\\\"b"), "\"a\\\\\\\"b\"");
        assert_eq!(quoted(""), "\"\"");
    }

    /// A list longer than any Windows command line is read back whole, and what is no list is refused.
    #[test]
    fn a_long_argument_list_travels_in_a_file() -> Result<(), Box<dyn std::error::Error>> {
        let arguments: Vec<String> = (0..2000).map(|index| format!("C:\\objects é\\{index}.o")).collect();
        for (linker, before) in [("link.exe", &[][..]), ("rust-lld.exe", &["-flavor", "link"])] {
            let mut link = Command::new(Path::new("C:\\tools").join(linker));
            let passed = pass(&mut link, &arguments, Path::new("C:\\store"))?;
            let listed = &passed._listed;
            let given: Vec<_> = link
                .get_args()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect();
            let mut expected: Vec<String> = before.iter().map(|&argument| argument.to_owned()).collect();
            expected.push(format!("@{}", listed.display()));
            assert_eq!(given, expected);
            // No folder of these names exists, so each path stays as it was given. LLVM's linker gets the folder the
            // link was started in before them.
            let first = usize::from(!before.is_empty());
            assert_eq!(read(listed)?[first..][..arguments.len()], arguments);
            std::fs::write(listed, "/OUT:a.exe")?;
            assert!(read(listed).is_err());
        }
        Ok(())
    }
}
