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
    DEFAULT_LIBRARY,
    LIBRARY_FOLDER,
];
/// The option that names a folder to search for libraries.
const LIBRARY_FOLDER: &str = "/LIBPATH:";
/// The option that names a library to search for, as an object's own directive does.
const DEFAULT_LIBRARY: &str = "/DEFAULTLIB:";
/// The name of the store of link inputs.
const STORE: &str = "store";
/// The name of the folder the link was started in.
const START: &str = "start";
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
    ///
    /// A linker searches the folder it runs in, then the `/LIBPATH:` folders, then those of `LIB`. This one runs in
    /// another folder than the link was started in, so that folder is named first, before every other `/LIBPATH:`.
    pub(super) fn new(arguments: &[String], store: &Path) -> io::Result<(Self, Vec<String>)> {
        let mut names = Self {
            folder: tempfile::Builder::new().prefix("incan-link-").tempdir()?,
            junctions: Vec::new(),
            libraries: OsString::new(),
        };
        let stored = names.lead(STORE.to_owned(), store);
        let mut renamed = Vec::with_capacity(arguments.len() + EQUAL_OUTPUT.len() + 1);
        let start = std::env::current_dir()?;
        let start = names.lead(START.to_owned(), &start).unwrap_or(start);
        renamed.push(format!("{LIBRARY_FOLDER}{}", start.display()));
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
    // A default library without a folder stays a name, by which the linker searches for it and may leave it out.
    if option.eq_ignore_ascii_case(DEFAULT_LIBRARY) && path.file_name() == Some(path.as_os_str()) {
        return (option, None);
    }
    // The linker runs in another folder than this process, so a relative path is completed here.
    let named = path.is_absolute() || written || path.exists();
    (option, named.then(|| std::path::absolute(path).ok()).flatten())
}

#[cfg(test)]
mod tests {
    use super::{EQUAL_OUTPUT, FixedNames, START, split};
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
                renamed[..=given.len()],
                [
                    "/LIBPATH:start",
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
            assert_eq!(renamed[given.len() + 1..], EQUAL_OUTPUT);
            let folder = names.folder.path().to_owned();
            assert_eq!(fs::read_to_string(folder.join(&renamed[2]))?, "object");
            assert_eq!(fs::read_to_string(folder.join(&renamed[3]))?, "library");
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
        assert_eq!(renamed[1..3], given);
        let made: Vec<_> = fs::read_dir(names.folder.path())?.collect::<Result<_, _>>()?;
        assert!(made.iter().all(|entry| entry.file_name() == START), "{made:?}");
        Ok(())
    }

    /// Set for the copy of the test program that links, which runs in a folder of its own.
    const LINKING: &str = "INCAN_TEST_WINDOWS_LINK";
    /// Where the only copy of the library lies, seen from the folder the link is started in.
    const VENDOR: &str = "vendor\\lib";

    /// The smallest x86-64 object a program can be linked from: one `ret`, named `symbol`, and the linker options
    /// `directive` in its `.drectve` section. A linker takes an object under a library's name as well.
    fn object(symbol: &[u8; 8], directive: &str) -> Result<Vec<u8>, std::num::TryFromIntError> {
        let length = u32::try_from(directive.len())?;
        let numbers = [
            // Header: the machine and two sections, no time, one symbol after the contents.
            &[0x0002_8664, 0, 101 + length, 1, 0][..],
            // Section `.text`: one byte at byte 100, executable and readable.
            &[0x7865_742E, 0x74, 0, 0, 1, 100, 0, 0, 0, 0x6000_0020],
            // Section `.drectve`: the options behind that byte, which are not part of the program.
            &[0x6572_642E, 0x6576_7463, 0, 0, length, 101, 0, 0, 0, 0x0000_0A00],
        ];
        let mut object: Vec<u8> = numbers.concat().into_iter().flat_map(u32::to_le_bytes).collect();
        object.push(0xC3);
        object.extend(directive.as_bytes());
        // Symbol: at the start of section 1, a function, external. Then an empty table of long names.
        object.extend(symbol);
        object.extend(b"\0\0\0\0\x01\0\x20\0\x02\0\x04\0\0\0");
        Ok(object)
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

    /// Link `inputs` into a program with each linker, in a copy of this test program that starts in `start` with `LIB`
    /// as given. The copy runs the test `name` alone, which must begin with [`links_as_told`].
    fn link(name: &str, start: &Path, inputs: &[&str], libraries: &[&Path]) -> TestResult {
        let copy = Command::new(std::env::current_exe()?)
            .args([name, "--nocapture"])
            .current_dir(start)
            .env(LINKING, inputs.join("\n"))
            .env("LIB", std::env::join_paths(libraries)?)
            .output()?;
        if copy.status.success() && String::from_utf8_lossy(&copy.stdout).contains("1 passed") {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&copy.stderr);
        Err(format!("{inputs:?} with LIB {libraries:?}: {said}").into())
    }

    /// In a copy that [`link`] started, link what it was told to and return true.
    fn links_as_told() -> Result<bool, Box<dyn std::error::Error>> {
        let Ok(inputs) = std::env::var(LINKING) else {
            return Ok(false);
        };
        for (linker, flavor) in linkers()? {
            let output = std::path::absolute("p.exe")?;
            let mut given = ["/NOLOGO", "/MACHINE:X64", "/ENTRY:entry", "/SUBSYSTEM:CONSOLE"]
                .map(str::to_owned)
                .to_vec();
            given.extend(inputs.lines().map(str::to_owned));
            given.push(format!("/OUT:{}", output.display()));
            let (names, renamed) = FixedNames::new(&given, Path::new("C:\\no such store"))?;
            let mut link = Command::new(&linker);
            names.run_in(&mut link, &linker)?;
            let linked = link.args(flavor).args(renamed).output()?;
            let said = String::from_utf8_lossy(&linked.stderr);
            assert!(linked.status.success(), "{}: {said}", linker.display());
            fs::remove_file(output)?;
        }
        Ok(true)
    }

    /// A relative folder in `LIB` is searched from the folder the link was started in, although the linker runs in
    /// another: a library that only such a folder holds is found, whichever way the folder is written relative.
    #[test]
    fn a_relative_library_folder_is_searched_from_where_the_link_started() -> TestResult {
        if links_as_told()? {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let start = root.path().join("start");
        let (vendor, sdk) = (start.join(VENDOR), root.path().join("sdk"));
        fs::create_dir_all(&vendor)?;
        fs::create_dir(&sdk)?;
        fs::write(vendor.join("only.lib"), object(b"entry\0\0\0", "")?)?;
        let mut without_drive = vendor.components();
        without_drive.next();
        for relative in [
            &Path::new(".").join(VENDOR),
            &Path::new("..\\start").join(VENDOR),
            without_drive.as_path(),
        ] {
            link(
                "a_relative_library_folder_is_searched_from_where_the_link_started",
                &start,
                &["only.lib"],
                &[relative, Path::new(""), &sdk],
            )?;
        }
        Ok(())
    }

    /// The folder the link was started in is searched before the `/LIBPATH:` folders, and those before `LIB`, as a
    /// linker that runs there does. A library that an object asks for is found so, with and without its ending. A copy
    /// that comes later in the order is no library, so a link that takes it fails.
    #[test]
    fn the_start_folder_is_searched_first() -> TestResult {
        if links_as_told()? {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let [start, named, environment] = ["start", "named", "environment"].map(|name| root.path().join(name));
        for folder in [&start, &named, &environment] {
            fs::create_dir(folder)?;
        }
        let library = object(b"library\0", "")?;
        fs::write(start.join("here.lib"), &library)?;
        fs::write(start.join("first.lib"), &library)?;
        fs::write(named.join("first.lib"), "no library")?;
        fs::write(named.join("second.lib"), &library)?;
        fs::write(environment.join("second.lib"), "no library")?;
        let folder = format!("/LIBPATH:{}", named.display());
        let linked = |inputs: &[&str]| link("the_start_folder_is_searched_first", &start, inputs, &[&environment]);
        fs::write(start.join("plain.obj"), object(b"entry\0\0\0", "")?)?;
        for name in ["here", "first", "second"] {
            for name in [name.to_owned(), format!("{name}.lib")] {
                let option = format!("/DEFAULTLIB:{name}");
                fs::write(start.join("asks.obj"), object(b"entry\0\0\0", &option)?)?;
                linked(&["asks.obj", &folder])?;
                linked(&["plain.obj", &folder, &option])?;
            }
        }
        // A default library that the link leaves out is known by the name it was given.
        fs::write(start.join("left.lib"), "no library")?;
        linked(&["plain.obj", "/DEFAULTLIB:left.lib", "/NODEFAULTLIB:left.lib"])?;
        Ok(())
    }
}
