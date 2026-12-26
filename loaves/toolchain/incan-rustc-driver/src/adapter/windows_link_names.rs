//! Fixed names for the paths of a Windows link, so that equal inputs give equal programs in every folder.
//!
//! LLVM's linker writes what it is given into the debug file (PDB): the path of each object and archive, the output,
//! the command line, the working folder and its own path. The program carries an identifier made from that file, and
//! `/Brepro` a hash of the program, so a folder's name reaches the program's own bytes. No linker option leaves them
//! out. The linker therefore runs in a new folder of its own in which each folder of the link has a junction with a
//! fixed name, and it is given paths through those.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use incan_std_primitives::links::{create_junction, remove_junction};

/// The linker options whose value is the path of a file or folder.
const PATH_OPTIONS: [&str; 9] = [
    "/OUT:",
    "/PDB:",
    "/IMPLIB:",
    "/DEF:",
    "/NATVIS:",
    "/WHOLEARCHIVE:",
    "/MANIFESTINPUT:",
    "/DEFAULTLIB:",
    LIBRARY_FOLDER,
];
/// The option that names a folder to search for libraries.
const LIBRARY_FOLDER: &str = "/LIBPATH:";
/// The name of the store of link inputs.
const STORE: &str = "store";
/// The time stamp is a hash of the program, and the paths in the debug file stay relative instead of being joined to
/// the working folder.
const EQUAL_OUTPUT: [&str; 2] = ["/Brepro", "/PDBSOURCEPATH:."];

/// A folder of junctions, one for each path of a link, which the linker runs in. The junctions are removed with it.
///
/// A path is named by its place among the arguments and by its last component, and an input in the store by its name
/// there, so the names depend on the link and not on where its folders lie. A folder that no junction can lead to, as
/// one on a network drive, keeps its full path: the link works, and its program depends on that path.
pub(super) struct FixedNames {
    folder: tempfile::TempDir,
    junctions: Vec<PathBuf>,
    /// The library folders of the environment (`LIB`), by their fixed names.
    libraries: OsString,
}

impl FixedNames {
    /// Name the paths in `arguments`, and return the arguments with those names and with the options for equal output.
    pub(super) fn new(arguments: &[String], store: &Path) -> io::Result<(Self, Vec<String>)> {
        let mut names = Self {
            folder: tempfile::Builder::new().prefix("incan-link-").tempdir()?,
            junctions: Vec::new(),
            libraries: OsString::new(),
        };
        let stored = names.lead(STORE.to_owned(), store);
        let mut renamed = Vec::with_capacity(arguments.len() + EQUAL_OUTPUT.len());
        for (place, argument) in arguments.iter().enumerate() {
            let (option, path) = split(argument);
            let renamed_path = match (path, &stored) {
                (None, _) => None,
                (Some(path), Some(stored)) if path.starts_with(store) => {
                    path.strip_prefix(store).ok().map(|inside| stored.join(inside))
                }
                (Some(path), _) if option.eq_ignore_ascii_case(LIBRARY_FOLDER) => names.lead(place.to_string(), &path),
                (Some(path), _) => names.file(place, &path),
            };
            renamed.push(match renamed_path {
                Some(path) => format!("{option}{}", path.display()),
                None => argument.clone(),
            });
        }
        let folders: Vec<PathBuf> = std::env::var_os("LIB")
            .map(|folders| std::env::split_paths(&folders).collect())
            .unwrap_or_default();
        let mut libraries = Vec::with_capacity(folders.len());
        for folder in folders.iter().filter(|folder| !folder.as_os_str().is_empty()) {
            // The linker runs in another folder than this process, so a relative folder is completed here.
            let folder = std::path::absolute(folder)?;
            let name = format!("lib{}", libraries.len());
            libraries.push(names.lead(name, &folder).unwrap_or(folder));
        }
        names.libraries = std::env::join_paths(libraries).map_err(io::Error::other)?;
        renamed.extend(EQUAL_OUTPUT.map(str::to_owned));
        Ok((names, renamed))
    }

    /// Make `link` run `program` in this folder. The program is found through the search path, because its path would
    /// otherwise be its first argument, which the debug file holds too.
    pub(super) fn run_in(&self, link: &mut Command, program: &Path) -> io::Result<()> {
        if let (Some(folder), Some(name)) = (program.parent(), program.file_name()) {
            let mut search = vec![folder.to_owned()];
            if let Some(path) = std::env::var_os("PATH") {
                search.extend(std::env::split_paths(&path));
            }
            *link = Command::new(name);
            link.env("PATH", std::env::join_paths(search).map_err(io::Error::other)?);
        }
        link.current_dir(self.folder.path()).env("LIB", &self.libraries);
        Ok(())
    }

    /// The fixed name of the file at `path`, which need not exist yet.
    fn file(&mut self, place: usize, path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?;
        Some(self.lead(place.to_string(), path.parent()?)?.join(name))
    }

    /// Give `folder` the fixed name `name`; `None` where no junction can lead to it.
    fn lead(&mut self, name: String, folder: &Path) -> Option<PathBuf> {
        let junction = self.folder.path().join(&name);
        create_junction(folder, &junction).ok()?;
        self.junctions.push(junction);
        Some(PathBuf::from(name))
    }
}

impl Drop for FixedNames {
    /// Remove the junctions, which leaves the folders they lead to. The folder that held them goes with its own drop.
    fn drop(&mut self) {
        for junction in &self.junctions {
            let _ = remove_junction(junction);
        }
    }
}

/// The option of `argument`, empty for a file by itself, and the full path it names; `None` where it names none, as a
/// library that the linker searches for.
fn split(argument: &str) -> (&str, Option<PathBuf>) {
    let option = PATH_OPTIONS.iter().find_map(|option| {
        let given = argument.get(..option.len())?;
        given.eq_ignore_ascii_case(option).then_some(given)
    });
    let option = option.unwrap_or_default();
    let path = Path::new(&argument[option.len()..]);
    let written = ["/OUT:", "/PDB:", "/IMPLIB:"]
        .iter()
        .any(|written| option.eq_ignore_ascii_case(written));
    // The linker runs in another folder than this process, so a relative path is completed here.
    let named = path.is_absolute() || written || path.exists();
    (option, named.then(|| std::path::absolute(path).ok()).flatten())
}

#[cfg(test)]
mod tests {
    use super::{EQUAL_OUTPUT, FixedNames, split};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// What a fallible test returns.
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// One link in two folders whose layout differs has the same arguments, each path in them opens the file it stood
    /// for, and nothing but the names goes when the link has ended.
    #[test]
    fn a_link_has_the_same_arguments_in_every_folder() -> TestResult {
        let root = tempfile::tempdir()?;
        let mut seen = Vec::new();
        for (home, libraries) in [("one", "lib"), ("another é, longer", "deep\\er\\lib")] {
            let home = root.path().join(home);
            let (store, output, libraries) = (home.join("store"), home.join("out"), home.join(libraries));
            for folder in [&store.join("sha256\\ab"), &output, &libraries] {
                fs::create_dir_all(folder)?;
            }
            let (object, library) = (store.join("sha256\\ab\\ab12.o"), libraries.join("libstd.rlib"));
            fs::write(&object, "object")?;
            fs::write(&library, "library")?;
            let given = [
                "/NOLOGO".to_owned(),
                object.display().to_string(),
                library.display().to_string(),
                "kernel32.lib".into(),
                format!("/NATVIS:{}", library.display()),
                format!("/libpath:{}", libraries.display()),
                "/PDBALTPATH:%_PDB%".into(),
                format!("/OUT:{}", output.join("p.exe").display()),
            ];
            let (names, renamed) = FixedNames::new(&given, &store)?;
            assert_eq!(
                renamed[..given.len()],
                [
                    "/NOLOGO",
                    "store\\sha256\\ab\\ab12.o",
                    "2\\libstd.rlib",
                    "kernel32.lib",
                    "/NATVIS:4\\libstd.rlib",
                    "/libpath:5",
                    "/PDBALTPATH:%_PDB%",
                    "/OUT:7\\p.exe",
                ]
            );
            assert_eq!(renamed[given.len()..], EQUAL_OUTPUT);
            let folder = names.folder.path().to_owned();
            assert_eq!(fs::read_to_string(folder.join(&renamed[1]))?, "object");
            assert_eq!(fs::read_to_string(folder.join(&renamed[2]))?, "library");
            fs::write(folder.join("7\\p.exe"), "program")?;
            drop(names);
            assert!(!folder.exists());
            assert_eq!(fs::read_to_string(output.join("p.exe"))?, "program");
            assert!(object.exists() && library.exists());
            seen.push(renamed);
        }
        assert_eq!(seen[0], seen[1]);
        Ok(())
    }

    /// The linker starts under its bare name, whatever folder it lies in, and runs beside the fixed names.
    #[test]
    fn the_linker_does_not_learn_its_own_folder() -> TestResult {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("tools; and é");
        fs::create_dir(&folder)?;
        let program = folder.join("rust-lld.exe");
        fs::copy(std::env::current_exe()?, &program)?;
        let (names, _) = FixedNames::new(&[], root.path())?;
        let mut link = Command::new(&program);
        names.run_in(&mut link, &program)?;
        assert_eq!(link.get_program(), "rust-lld.exe");
        assert_eq!(link.get_current_dir(), Some(names.folder.path()));
        assert!(link.arg("--list").output()?.status.success());
        Ok(())
    }

    /// Only arguments that name a file or folder are renamed: an output also before it exists, and a relative path from
    /// the folder of this process.
    #[test]
    fn an_argument_is_split_at_the_path_it_names() -> TestResult {
        let here = std::env::current_dir()?;
        assert_eq!(split("/OUT:p.exe"), ("/OUT:", Some(here.join("p.exe"))));
        assert_eq!(split("/out:C:\\a\\p.exe"), ("/out:", Some("C:\\a\\p.exe".into())));
        assert_eq!(split("C:\\a\\b.lib"), ("", Some("C:\\a\\b.lib".into())));
        for plain in [
            "/DEBUG",
            "/OPT:REF,NOICF",
            "/PDBALTPATH:C:\\a.pdb",
            "/DEFAULTLIB:libcmt",
            "kernel32.lib",
            "é",
        ] {
            assert_eq!(split(plain).1, None, "{plain}");
        }
        Ok(())
    }

    /// A folder that no junction can lead to leaves its path as it was given.
    #[test]
    fn a_path_without_a_junction_stays_whole() -> TestResult {
        let given = [
            "C:\\no such folder\\b.lib".to_owned(),
            "/OUT:C:\\no such folder\\b.exe".into(),
        ];
        let (names, renamed) = FixedNames::new(&given, Path::new("C:\\no such store"))?;
        assert_eq!(renamed[..2], given);
        assert_eq!(fs::read_dir(names.folder.path())?.count(), 0);
        Ok(())
    }

    /// Set for the copy of the test program that links, which runs in a folder of its own.
    const LINKING: &str = "INCAN_TEST_RELATIVE_LIBRARY_FOLDER";
    /// Where the only copy of the library lies, seen from the folder the link is started in.
    const VENDOR: &str = "vendor\\lib";

    /// The smallest x86-64 object a program can be linked from: one `ret`, named `entry`. A linker takes an object
    /// under a library's name as well.
    fn object() -> Vec<u8> {
        let mut object = Vec::new();
        let mut numbers = |numbers: &[u32]| object.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
        // Header: the machine and one section, no time, one symbol at byte 61.
        numbers(&[0x0001_8664, 0, 61, 1, 0]);
        // Section `.text`: one byte at byte 60, executable and readable.
        numbers(&[0x7865_742E, 0x74, 0, 0, 1, 60, 0, 0, 0, 0x6000_0020]);
        object.push(0xC3);
        // Symbol: at the start of section 1, a function, external. Then an empty table of long names.
        object.extend(b"entry\0\0\0\0\0\0\0\x01\0\x20\0\x02\0\x04\0\0\0");
        object
    }

    /// The two names of the Rust toolchain's linker, both of which run under fixed names.
    fn linkers() -> Result<[(PathBuf, &'static [&'static str]); 2], Box<dyn std::error::Error>> {
        let found = Command::new("rustc").args(["--print", "sysroot"]).output()?;
        let folder = Path::new(String::from_utf8(found.stdout)?.trim_end())
            .join("lib\\rustlib")
            .join(format!("{}-pc-windows-msvc", std::env::consts::ARCH))
            .join("bin");
        Ok([
            (folder.join("rust-lld.exe"), &["-flavor", "link"]),
            (folder.join("gcc-ld\\lld-link.exe"), &[]),
        ])
    }

    /// A relative folder in `LIB` is searched from the folder the link was started in, although the linker runs in
    /// another: a library that only such a folder holds is found, whichever way the folder is written relative.
    #[test]
    fn a_relative_library_folder_is_searched_from_where_the_link_started() -> TestResult {
        if std::env::var_os(LINKING).is_some() {
            for (linker, flavor) in linkers()? {
                let output = std::path::absolute("p.exe")?;
                let given = [
                    "/NOLOGO".to_owned(),
                    "/MACHINE:X64".into(),
                    "/ENTRY:entry".into(),
                    "/SUBSYSTEM:CONSOLE".into(),
                    "only.lib".into(),
                    format!("/OUT:{}", output.display()),
                ];
                let (names, renamed) = FixedNames::new(&given, Path::new("C:\\no such store"))?;
                let mut link = Command::new(&linker);
                names.run_in(&mut link, &linker)?;
                let linked = link.args(flavor).args(renamed).output()?;
                let said = String::from_utf8_lossy(&linked.stderr);
                assert!(linked.status.success(), "{}: {said}", linker.display());
                fs::remove_file(output)?;
            }
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let start = root.path().join("start");
        let (vendor, sdk) = (start.join(VENDOR), root.path().join("sdk"));
        fs::create_dir_all(&vendor)?;
        fs::create_dir(&sdk)?;
        fs::write(vendor.join("only.lib"), object())?;
        let mut without_drive = vendor.components();
        without_drive.next();
        for relative in [
            Path::new(".").join(VENDOR),
            Path::new("..\\start").join(VENDOR),
            without_drive.as_path().to_owned(),
        ] {
            let copy = Command::new(std::env::current_exe()?)
                .args([
                    "a_relative_library_folder_is_searched_from_where_the_link_started",
                    "--nocapture",
                ])
                .current_dir(&start)
                .env(LINKING, "1")
                .env("LIB", std::env::join_paths([&relative, Path::new(""), &sdk])?)
                .output()?;
            let said = String::from_utf8_lossy(&copy.stderr);
            assert!(copy.status.success(), "{}: {said}", relative.display());
            assert!(String::from_utf8_lossy(&copy.stdout).contains("1 passed"));
        }
        Ok(())
    }
}
