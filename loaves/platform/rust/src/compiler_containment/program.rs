//! Project the selected program's physical grant into the shared platform containment.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::Grant;
use super::canonical_paths;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::process_boundary::spawn_unmasked;

/// Host rights already selected by the invocation's authority decision source.
pub struct ProgramContainment {
    /// Physical files or directory trees whose contents the program can read.
    pub read: Vec<String>,
    /// Physical files or directory trees the program can change.
    pub write: Vec<String>,
    /// Physical executable files available for further process launches.
    pub execute: Vec<String>,
    /// Files the program loads to start, such as its shared libraries, as recorded: readable, and never inside a write
    /// grant of the launch, neither where they resolve nor at any folder or link their recorded path passes through.
    pub startup: Vec<String>,
    /// The complete environment carried into the child.
    pub environment: Vec<(OsString, OsString)>,
}

/// Start one governed program with an explicit environment and three caller-owned streams.
///
/// The selected executable is supplied separately from the grant, and the initial start is allowed whatever the
/// process grants name: a spawn grant never has to name the launched executable. Callers must supply the already
/// filtered environment and exclude network grants that the host cannot enforce. A launch whose spawn grant names an
/// executable inside one of its write grants, under its own path or as a hard link, or that loads a startup file from
/// inside one, is refused before anything starts. The returned child is retained by the existing Oven launch owner.
pub fn contained_program(
    command: &mut Command,
    program: String,
    rights: ProgramContainment,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
) -> io::Result<Child> {
    let program = Path::new(&program).canonicalize()?;
    if program != Path::new(command.get_program()).canonicalize()? || !program.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the governed executable must be the selected physical regular file",
        ));
    }
    let mut execute = canonical_paths(rights.execute)?;
    if execute.iter().any(|path| !path.is_file()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host.process.spawn requires an executable file scope",
        ));
    }
    let write = canonical_paths(rights.write)?;
    refuse_writable_executables(&execute, &write)?;
    refuse_writable_startup(&rights.startup, &write)?;
    let startup = canonical_paths(rights.startup)?;
    // The process rights come from the grant alone. The launched executable belongs to the launch: the host executes it
    // inside the containment, so its execute rule is added here, with or without a grant to spawn.
    let may_spawn = !execute.is_empty();
    if !execute.contains(&program) {
        execute.push(program.clone());
    }
    let mut read = canonical_paths(rights.read)?;
    read.extend(startup);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let grant = Grant {
        read,
        directories: Vec::new(),
        write,
        execute,
        job_pipe: None,
    };
    command.env_clear().envs(rights.environment);
    #[cfg(target_os = "linux")]
    {
        super::linux::prepare_program(command, &program, &grant, may_spawn)?;
        command.stdin(stdin).stdout(stdout).stderr(stderr);
        spawn_unmasked(command)
            .map_err(|error| io::Error::new(error.kind(), format!("governed program start: {error}")))
    }
    #[cfg(target_os = "macos")]
    {
        let mut wrapped = super::macos::prepare_program(command, &grant, may_spawn)?;
        wrapped.stdin(stdin).stdout(stdout).stderr(stderr);
        spawn_unmasked(&mut wrapped)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (read, write, may_spawn, stdin, stdout, stderr);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no governed program containment mechanism for this host",
        ))
    }
}

/// Refuse the grants of a launch whose spawn grant names an executable inside one of its write grants, by the same rule
/// [`contained_program`] applies at the launch, with each path resolved as the launch resolves it. A launcher that
/// starts several launches under one selection, such as a test run, asks this once before its first launch. Returns
/// the refusal the launch would give, or an error for a path that does not resolve.
pub fn refuse_writable_executable_grants(write: Vec<String>, execute: Vec<String>) -> io::Result<()> {
    refuse_writable_executables(&canonical_paths(execute)?, &canonical_paths(write)?)
}

/// Refuse a launch whose spawn grant names an executable inside one of its write grants, under its own path or another
/// name: the program could change that file and then start whatever it wrote as the granted executable. Both lists are
/// canonical physical paths. The launched executable is not in `execute` here, because no grant names it.
fn refuse_writable_executables(execute: &[PathBuf], write: &[PathBuf]) -> io::Result<()> {
    for executable in execute {
        if let Some((writable, name)) = writable_name(executable, write)? {
            let other = if name == *executable {
                String::new()
            } else {
                format!(" as {}", name.display())
            };
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the launch grants host.process.spawn for {} and host.fs.write for {}, which contains it{other}: \
                     anything the program writes there could then be run as that executable. Grant an executable \
                     the program cannot write, or narrow the write grant so that it leaves {} out",
                    executable.display(),
                    writable.display(),
                    name.display(),
                ),
            ));
        }
    }
    Ok(())
}

/// The write grant that contains `executable` and the name it holds it by: the executable's own path, or on Unix a hard
/// link to the same file that the grant is or holds.
fn writable_name<'a>(executable: &Path, write: &'a [PathBuf]) -> io::Result<Option<(&'a Path, PathBuf)>> {
    if let Some(writable) = write.iter().find(|path| executable.starts_with(path)) {
        return Ok(Some((writable, executable.to_path_buf())));
    }
    #[cfg(unix)]
    {
        hard_link::writable_link(executable, write)
    }
    #[cfg(not(unix))]
    {
        Ok(None)
    }
}

/// The other names a Unix file can have, which a path comparison cannot see.
#[cfg(unix)]
mod hard_link {
    use std::ffi::CString;
    use std::fs::{self, Metadata};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    /// The write grant that holds another name of `executable`, and that name. Only a file with more than one name that
    /// this user may write is looked for, since a write through another name is refused for any other file; each grant
    /// is then walked on the file's own device, where its other names lie, one entry at a time.
    pub(super) fn writable_link<'a>(
        executable: &Path,
        write: &'a [PathBuf],
    ) -> io::Result<Option<(&'a Path, PathBuf)>> {
        let file = fs::metadata(executable)?;
        if file.nlink() < 2 || !writable_by_user(executable)? {
            return Ok(None);
        }
        for writable in write {
            if let Some(name) = name_within(&file, writable)? {
                return Ok(Some((writable, name)));
            }
        }
        Ok(None)
    }

    /// Whether this process's user may write the file at `path`, as the kernel would decide an open for writing.
    fn writable_by_user(path: &Path) -> io::Result<bool> {
        let spelled = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
        // SAFETY: access only reads the live NUL-terminated path.
        Ok(unsafe { libc::access(spelled.as_ptr(), libc::W_OK) } == 0)
    }

    /// The first entry at or below `grant` that is the file `file` describes, without following a link. A folder on
    /// another device cannot hold one of its names and is not entered. An entry removed during the walk holds no name,
    /// and a folder this user cannot list is passed over, as a contained program could not list it either.
    fn name_within(file: &Metadata, grant: &Path) -> io::Result<Option<PathBuf>> {
        let mut pending = vec![grant.to_path_buf()];
        while let Some(place) = pending.pop() {
            let found = match fs::symlink_metadata(&place) {
                Ok(found) => found,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if found.dev() != file.dev() {
                continue;
            }
            if found.ino() == file.ino() {
                return Ok(Some(place));
            }
            if !found.is_dir() {
                continue;
            }
            match fs::read_dir(&place) {
                Ok(entries) => {
                    for entry in entries {
                        pending.push(entry?.path());
                    }
                }
                Err(error) if matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

/// The most links one startup path may pass through before the launch is refused.
const STARTUP_LINK_LIMIT: usize = 40;

/// Refuse a launch that loads a file to start from inside one of its write grants: the program could change that file,
/// and the next program that loads it, one this program starts or a later launch, would run what it wrote. `startup`
/// is each file as recorded and `write` the canonical physical grants. A write grant that holds the resolved file under
/// another name, a hard link, refuses the launch as well. A recorded path that is relative, passes through an entry
/// that cannot be read, or through more than [`STARTUP_LINK_LIMIT`] links is refused too.
fn refuse_writable_startup(startup: &[String], write: &[PathBuf]) -> io::Result<()> {
    for file in startup {
        let refused = |reason: String| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("the launch loads {file} to start, and {reason}"),
            )
        };
        let places = startup_locations(Path::new(file)).map_err(refused)?;
        for place in &places {
            if let Some(writable) = write.iter().find(|path| place.starts_with(path)) {
                return Err(refused(format!(
                    "reaches it through {}, which its grant of host.fs.write for {} contains: the program could \
                     change what that path loads, and the next program that loads it would run what the program \
                     wrote there. Narrow the write grant so that it leaves {} out",
                    place.display(),
                    writable.display(),
                    place.display(),
                )));
            }
        }
        #[cfg(unix)]
        if let Some(resolved) = places.last()
            && let Some((writable, name)) = hard_link::writable_link(resolved, write)?
        {
            return Err(refused(format!(
                "{} is another name for that file, which its grant of host.fs.write for {} contains: the program \
                 could change the file through it, and the next program that loads it would run what the program \
                 wrote there. Narrow the write grant so that it leaves {} out",
                name.display(),
                writable.display(),
                name.display(),
            )));
        }
    }
    Ok(())
}

/// Every place the host's walk of `recorded` passes: each entry where it lies, a link before it is followed, and the
/// file it ends at. The walk takes one component at a time and follows each link's own text the same way, so a link
/// reached only through another link's target is found where it lies as well.
fn startup_locations(recorded: &Path) -> Result<Vec<PathBuf>, String> {
    if !recorded.is_absolute() {
        return Err("its recorded path is not absolute".to_owned());
    }
    let mut pending: VecDeque<Step> = steps(recorded).collect();
    let mut folder = PathBuf::from("/");
    let mut places = Vec::new();
    let mut links = 0;
    while let Some(component) = pending.pop_front() {
        let name = match component {
            Step::Volume(root) => {
                folder = root;
                continue;
            }
            Step::Root => {
                folder = folder.ancestors().last().unwrap_or(&folder).to_path_buf();
                continue;
            }
            Step::Up => {
                folder.pop();
                continue;
            }
            Step::Name(name) => name,
        };
        let entry = folder.join(&name);
        let unreadable = |error: io::Error| format!("{} on its path cannot be read: {error}", entry.display());
        let metadata = fs::symlink_metadata(&entry).map_err(unreadable)?;
        places.push(folder.canonicalize().map_err(unreadable)?.join(&name));
        if !metadata.file_type().is_symlink() {
            folder = entry;
            continue;
        }
        links += 1;
        if links > STARTUP_LINK_LIMIT {
            return Err(format!(
                "its recorded path passes through more than {STARTUP_LINK_LIMIT} links"
            ));
        }
        let target = fs::read_link(&entry).map_err(unreadable)?;
        let followed: Vec<Step> = steps(&target).collect();
        for step in followed.into_iter().rev() {
            pending.push_front(step);
        }
    }
    places.push(
        folder
            .canonicalize()
            .map_err(|error| format!("it cannot be resolved: {error}"))?,
    );
    Ok(places)
}

/// One step of a path walk.
enum Step {
    /// Start again at the root of the volume that a Windows path names, such as `D:\`.
    Volume(PathBuf),
    /// Go to the root of the volume that the walk is on.
    Root,
    /// Go to the folder's parent.
    Up,
    /// Enter the entry of this name.
    Name(OsString),
}

/// The steps of `path`, owned so a link's target can be queued in front of what is left.
fn steps(path: &Path) -> impl Iterator<Item = Step> + '_ {
    path.components().filter_map(|component| match component {
        Component::Prefix(volume) => {
            let mut root = volume.as_os_str().to_os_string();
            root.push(std::path::MAIN_SEPARATOR_STR);
            Some(Step::Volume(PathBuf::from(root)))
        }
        Component::RootDir => Some(Step::Root),
        Component::ParentDir => Some(Step::Up),
        Component::CurDir => None,
        Component::Normal(name) => Some(Step::Name(name.to_os_string())),
    })
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

/// Windows and every other host have no containment, so the rights `tests` proves separate do not exist there; what
/// they promise instead is that a governed program never runs without them.
#[cfg(all(test, not(any(target_os = "linux", target_os = "macos"))))]
mod refusal_tests {
    use std::process::{Command, Stdio};

    use super::{ProgramContainment, contained_program, refuse_writable_executable_grants, startup_locations};

    /// A spawn grant for a file inside a write grant is refused in every spelling of either path, and one beside it is
    /// not.
    #[test]
    fn an_executable_the_program_can_write_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-writable-executable-{}", std::process::id()));
        let (tools, beside) = (folder.join("Tools"), folder.join("Tools-kept"));
        for place in [&tools, &beside] {
            std::fs::create_dir_all(place)?;
            std::fs::write(place.join("Run.exe"), "")?;
        }
        let check = |write: &std::path::Path, execute: &std::path::Path| {
            let text = |path: &std::path::Path| vec![path.to_string_lossy().into_owned()];
            refuse_writable_executable_grants(text(write), text(execute)).map_err(|error| error.kind())
        };
        let refused = check(&tools, &tools.join("Run.exe"));
        let other_case = check(&folder.join("TOOLS"), &tools.join("run.EXE"));
        let slashes = check(&tools, &folder.join("Tools/../Tools/Run.exe"));
        let allowed = check(&tools, &beside.join("Run.exe"));
        std::fs::remove_dir_all(&folder)?;
        assert_eq!(refused, Err(std::io::ErrorKind::InvalidInput));
        assert_eq!(slashes, refused);
        #[cfg(windows)]
        assert_eq!(other_case, refused);
        #[cfg(not(windows))]
        let _ = other_case;
        assert_eq!(allowed, Ok(()));
        Ok(())
    }

    /// The walk to a startup file stays on the drive that its path names: the same folders on this process's own drive
    /// say nothing about a file on another one.
    #[cfg(windows)]
    #[test]
    fn a_startup_file_is_looked_for_on_its_own_drive() -> Result<(), Box<dyn std::error::Error>> {
        let program = std::env::current_exe()?;
        let places = startup_locations(&program)?;
        assert_eq!(places.last(), Some(&program.canonicalize()?));
        assert_eq!(
            places.first().and_then(|place| place.parent()),
            places[0].ancestors().last()
        );
        let text = program.to_str().ok_or("the test program's path is not Unicode")?;
        let (_, below) = text.split_once(':').ok_or("the test program is on no drive")?;
        let free = ('D'..='Z')
            .find(|letter| !std::path::Path::new(&format!(r"{letter}:\")).exists())
            .ok_or("every drive letter is in use")?;
        let elsewhere = format!("{free}:{below}");
        let refused = startup_locations(std::path::Path::new(&elsewhere))
            .err()
            .ok_or("a file on a drive that does not exist was found")?;
        assert!(refused.contains(&format!(r"{free}:\")), "{refused}");
        Ok(())
    }

    /// A junction on the way to a startup file is reported where it lies, and so is the folder it leads to.
    #[cfg(windows)]
    #[test]
    fn a_startup_path_through_a_junction_names_both_places() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-startup-junction-{}", std::process::id()));
        let (target, junction) = (folder.join("target"), folder.join("junction"));
        std::fs::create_dir_all(&target)?;
        std::fs::write(target.join("startup.dll"), "")?;
        let made = Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([&junction, &target])
            .stdout(Stdio::null())
            .status()?;
        let physical = folder.canonicalize()?;
        let places = startup_locations(&junction.join("startup.dll"));
        std::fs::remove_dir(&junction)?;
        std::fs::remove_dir_all(&folder)?;
        assert!(made.success());
        let places = places?;
        for expected in ["junction", "target", r"target\startup.dll"] {
            assert!(
                places.contains(&physical.join(expected)),
                "{expected} is not in {places:?}"
            );
        }
        Ok(())
    }

    /// Names the file the governed copy of this test writes when it runs.
    const RAN: &str = "INCAN_TEST_PROGRAM_RAN";

    /// A governed program is refused as unsupported and never starts, while the same command started plainly runs. A
    /// wrong selection is still named first.
    #[test]
    fn a_governed_program_is_refused_and_never_starts() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-program-refusal-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let (governed, plain) = (folder.join("governed"), folder.join("plain"));
        let program = std::env::current_exe()?;
        let (_, module) = module_path!().split_once("::").ok_or("no module path")?;
        let writer = format!("{module}::writes_that_it_ran");
        let mut command = Command::new(&program);
        command.args(["--exact", &writer, "--ignored"]);
        let mut start = |selected: &std::path::Path| {
            let rights = ProgramContainment {
                read: Vec::new(),
                write: vec![folder.to_string_lossy().into_owned()],
                execute: Vec::new(),
                environment: vec![(RAN.into(), governed.clone().into())],
                startup: Vec::new(),
            };
            let selected = selected.to_string_lossy().into_owned();
            contained_program(
                &mut command,
                selected,
                rights,
                Stdio::null(),
                Stdio::null(),
                Stdio::null(),
            )
            .map(|mut child| child.wait())
            .map_err(|error| error.kind())
        };
        assert!(matches!(start(&folder), Err(std::io::ErrorKind::InvalidInput)));
        assert!(matches!(start(&program), Err(std::io::ErrorKind::Unsupported)));
        let ran = command.env(RAN, &plain).stdout(Stdio::null()).status()?;
        let written = (governed.exists(), plain.exists());
        std::fs::remove_dir_all(&folder)?;
        assert!(ran.success());
        assert_eq!(written, (false, true));
        Ok(())
    }

    /// The program of the test above: it leaves a file where its environment says.
    #[test]
    #[ignore = "started by the refusal test"]
    fn writes_that_it_ran() -> Result<(), Box<dyn std::error::Error>> {
        Ok(std::fs::write(std::env::var_os(RAN).ok_or("no file named")?, "ran")?)
    }
}
