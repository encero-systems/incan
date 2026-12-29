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
    /// Carrier files the program loads to start, such as its shared libraries, as recorded: readable, and never inside
    /// a write grant of the launch, neither where they resolve nor at any folder or link their recorded path
    /// passes through.
    pub startup: Vec<String>,
    /// The complete environment carried into the child.
    pub environment: Vec<(OsString, OsString)>,
    /// The write end of the program's receipt pipe, when the launcher was asked for a run report: the one descriptor
    /// the program keeps besides its streams, named to it by its receipt channel.
    pub receipts: Option<fs::File>,
}

/// Start one governed program with an explicit environment and three caller-owned streams.
///
/// The selected executable is supplied separately from the grant, and the initial start is allowed whatever the
/// process grants name: a spawn grant never has to name the launched executable. Callers must supply the already
/// filtered environment and exclude network grants that the host cannot enforce. A launch whose spawn grant names an
/// executable inside one of its write grants, under its own path or as a hard link, or that loads a startup file from
/// inside one, is refused before anything starts. The program's recorded spelling and resolved file are checked first
/// as startup locations. On Linux, loader environment paths receive that same check without adding read grants.
/// Recorded library search folders in the program and startup carriers are checked on Linux and macOS.
/// The returned child is retained by the existing Oven launch owner.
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
    let selected = loader_program_path(command)?;
    let loaded = std::iter::once(selected.as_path()).chain(rights.startup.iter().map(Path::new));
    let mut names = write_names::WriteNames::new(&write);
    startup::check(loaded, &mut names)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let interpreter = {
        #[cfg(target_os = "linux")]
        let loader = loader_environment::locations(command, &rights.environment)?;
        #[cfg(target_os = "macos")]
        let loader = Vec::new();
        startup::check_recorded(
            &program,
            &selected,
            std::iter::once(selected.as_path()).chain(rights.startup.iter().map(Path::new)),
            loader,
            &mut names,
            command,
        )?
    };
    #[cfg(target_os = "macos")]
    let _ = interpreter;
    refuse_writable_executables(&execute, &mut names)?;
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
    let receipts = rights
        .receipts
        .map(crate::receipt_pipes::descriptor_channel)
        .transpose()?;
    if let Some((value, _)) = &receipts {
        command.env(incan_std_primitives::authority::RECEIPT_DESCRIPTOR_CHANNEL, value);
    }
    #[cfg(target_os = "linux")]
    {
        super::linux::prepare_program(command, &program, interpreter.as_deref(), &grant, may_spawn)?;
        // Kept after the containment sweep, so the receipt pipe is the one descriptor it leaves open.
        if let Some((_, pipe)) = receipts {
            crate::receipt_pipes::keep_descriptor(command, pipe);
        }
        command.stdin(stdin).stdout(stdout).stderr(stderr);
        spawn_unmasked(command)
            .map_err(|error| io::Error::new(error.kind(), format!("governed program start: {error}")))
    }
    #[cfg(target_os = "macos")]
    {
        let mut wrapped = super::macos::prepare_program(command, &grant, may_spawn)?;
        // Kept after the containment sweep, so the receipt pipe is the one descriptor it leaves open.
        if let Some((_, pipe)) = receipts {
            crate::receipt_pipes::keep_descriptor(&mut wrapped, pipe);
        }
        wrapped.stdin(stdin).stdout(stdout).stderr(stderr);
        spawn_unmasked(&mut wrapped)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (read, write, may_spawn, stdin, stdout, stderr, receipts);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no governed program containment mechanism for this host",
        ))
    }
}

/// Retain the path used to open the program without following links; the selected physical file is checked separately.
fn loader_program_path(command: &Command) -> io::Result<PathBuf> {
    let path = Path::new(command.get_program());
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

/// Refuse the grants of a launch whose spawn grant names an executable inside one of its write grants, by the same rule
/// [`contained_program`] applies at the launch, with each path resolved as the launch resolves it. A launcher that
/// starts several launches under one selection, such as a test run, asks this once before its first launch. Returns
/// the refusal the launch would give, or an error for a path that does not resolve.
pub fn refuse_writable_executable_grants(write: Vec<String>, execute: Vec<String>) -> io::Result<()> {
    let write = canonical_paths(write)?;
    refuse_writable_executables(&canonical_paths(execute)?, &mut write_names::WriteNames::new(&write))
}

/// Refuse a launch whose spawn grant names an executable inside one of its write grants, under its own path or another
/// name: the program could change that file and then start whatever it wrote as the granted executable. Both lists are
/// canonical physical paths. The launched executable is not in `execute` here, because no grant names it.
fn refuse_writable_executables(execute: &[PathBuf], names: &mut write_names::WriteNames<'_>) -> io::Result<()> {
    for executable in execute {
        if let Some((writable, name)) = names.get(executable)? {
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

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod recorded_folders;
mod startup;
mod write_names;

/// The most links one startup path may pass through before the launch is refused.
const STARTUP_LINK_LIMIT: usize = 40;

/// Every place the host's walk of `recorded` passes: each entry where it lies, a link before it is followed, and the
/// file it ends at. The walk takes one component at a time and follows each link's own text the same way, so a link
/// reached only through another link's target is found where it lies as well. Loader search paths may end at a
/// missing entry: its prospective target is still checked against write grants, but absence alone does not refuse it.
fn startup_locations(recorded: &Path, allow_missing: bool) -> Result<Vec<PathBuf>, String> {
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
        folder = match folder.canonicalize() {
            Ok(physical) => physical,
            Err(error)
                if allow_missing && matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) =>
            {
                folder
            }
            Err(error) => return Err(format!("{} on its path cannot be read: {error}", folder.display())),
        };
        let entry = folder.join(&name);
        let unreadable = |error: io::Error| format!("{} on its path cannot be read: {error}", entry.display());
        places.push(entry.clone());
        let metadata = match fs::symlink_metadata(&entry) {
            Ok(metadata) => metadata,
            Err(error)
                if allow_missing && matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) =>
            {
                folder = entry;
                continue;
            }
            Err(error) => return Err(unreadable(error)),
        };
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
    places.push(if allow_missing {
        folder
    } else {
        folder
            .canonicalize()
            .map_err(|error| format!("it cannot be resolved: {error}"))?
    });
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

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
mod loader_environment;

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
        let places = startup_locations(&program, false)?;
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
        let refused = startup_locations(std::path::Path::new(&elsewhere), false)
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
        let places = startup_locations(&junction.join("startup.dll"), false);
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
                receipts: None,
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
