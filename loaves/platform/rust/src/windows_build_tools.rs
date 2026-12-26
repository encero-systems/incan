//! Which Windows SDK and which Microsoft C++ build tools a link on this computer uses.
//!
//! The linker reads import libraries from the folders in `LIB`, and `rustc` builds that list before each link, for its
//! own `rust-lld` as well. This module builds the same list by the same rules and reads the versions from the folders
//! that hold the libraries, so the answer changes exactly when a link would read other files. `rustc` 1.98 takes the
//! rules from the crate `find-msvc-tools`. In order:
//!
//! 1. In a developer prompt (`VCINSTALLDIR` or `VSTEL_MSBuildProjectFullPath` is set) for this processor, with a
//!    `link.exe` on `PATH`, `LIB` is used as it is. In a prompt for another processor (`VSCMD_ARG_TGT_ARCH`), the
//!    Visual Studio of the prompt (`VSINSTALLDIR`) is used as in step 2.
//! 2. Otherwise the newest installed Visual Studio with a `link.exe` for this processor, as the installer's query
//!    interface lists them, or `vswhere.exe` where that interface is missing. Its build tools are `VCToolsVersion`,
//!    else the version in its default file, else its newest folder. The C runtime is the newest below the registry's
//!    `KitsRoot10`. The SDK is `WindowsSdkDir` with `WindowsSDKVersion`, else the newest below the registry's
//!    `InstallationFolder`. `LIB` follows these folders.
//! 3. Without any of these, `LIB` alone.
//!
//! `rustc` also still accepts Visual Studio 2015 and the SDK for Windows 8.1. Neither is looked for here, so a computer
//! that has nothing newer is refused rather than described wrongly.

use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

mod setup_query;

/// `DETACHED_PROCESS`: a console program gets no console at all, not even a hidden one, which takes longer to make than
/// the program takes to start. It suits only a program that uses its streams alone and starts no console program, since
/// one started without a console to share would open a window.
const NO_CONSOLE: u32 = 0x8;

/// The name Microsoft's folders give the processor this program is built for.
const PROCESSOR: &str = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };

/// One installed Visual Studio: its version and its folder.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Instance {
    version: String,
    folder: PathBuf,
}

/// What the lookups of this computer answer.
struct Answers<'a> {
    /// The value of an environment variable.
    variable: &'a dyn Fn(&str) -> Option<String>,
    /// The installed versions of Visual Studio, asked for only when they are needed.
    instances: &'a dyn Fn() -> Vec<Instance>,
    /// The registry's folder of the C runtime libraries (`KitsRoot10`).
    runtime_root: Option<PathBuf>,
    /// The registry's folder of the Windows SDK (`InstallationFolder`).
    sdk_root: Option<PathBuf>,
}

/// The Windows SDK version and the build tools version that a link by `rustc` uses here.
pub(super) fn versions() -> io::Result<(String, String)> {
    let answers = Answers {
        variable: &|name| std::env::var(name).ok(),
        instances: &installed,
        runtime_root: setup_query::registry_folder(r"SOFTWARE\Microsoft\Windows Kits\Installed Roots", "KitsRoot10"),
        sdk_root: setup_query::registry_folder(
            r"SOFTWARE\Microsoft\Microsoft SDKs\Windows\v10.0",
            "InstallationFolder",
        ),
    };
    read_versions(&library_folders(&answers))
}

/// The installed versions of Visual Studio, from the installer's query interface or else from `vswhere.exe`.
fn installed() -> Vec<Instance> {
    setup_query::instances().unwrap_or_else(|| ask_vswhere().into_iter().collect())
}

/// The newest installed Visual Studio with build tools, from `vswhere.exe` where that is installed. No window opens.
fn ask_vswhere() -> Option<Instance> {
    let programs = std::env::var_os("ProgramFiles(x86)").or_else(|| std::env::var_os("ProgramFiles"))?;
    ask_vswhere_in(Path::new(&programs))
}

/// The same answer from the `vswhere.exe` below the folder `programs`; none where that file is missing.
fn ask_vswhere_in(programs: &Path) -> Option<Instance> {
    let program = programs.join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    if !program.is_file() {
        return None;
    }
    let mut command = Command::new(program);
    command
        .args(["-latest", "-products", "*", "-requires", vswhere_component()])
        .args(["-format", "text", "-nologo"]);
    vswhere_instance(&answer_without_console(&mut command).ok()?)
}

/// Run `command` to its end without a console and return everything it wrote to its output.
fn answer_without_console(command: &mut Command) -> io::Result<String> {
    let answer = command.creation_flags(NO_CONSOLE).stdin(Stdio::null()).output()?;
    Ok(String::from_utf8_lossy(&answer.stdout).into_owned())
}

/// The part of Visual Studio that holds the build tools for this processor.
fn vswhere_component() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "Microsoft.VisualStudio.Component.VC.Tools.ARM64"
    } else {
        "Microsoft.VisualStudio.Component.VC.Tools.x86.x64"
    }
}

/// The instance that `vswhere.exe -format text` describes, one `name: value` on each line.
fn vswhere_instance(answer: &str) -> Option<Instance> {
    let value = |name: &str| {
        answer
            .lines()
            .filter_map(|line| line.split_once(": "))
            .find(|(found, _)| *found == name)
            .map(|(_, value)| value.trim_end().to_owned())
    };
    Some(Instance {
        version: value("installationVersion")?,
        folder: value("installationPath")?.into(),
    })
}

/// The folders that `rustc` puts in `LIB`, in its order.
fn library_folders(answers: &Answers) -> Vec<PathBuf> {
    let given: Vec<PathBuf> = (answers.variable)("LIB")
        .map(|list| std::env::split_paths(&list).collect())
        .unwrap_or_default();
    let set = |name: &str| (answers.variable)(name).is_some();
    let mut found = None;

    // ---- A developer prompt ----
    if set("VCINSTALLDIR") || set("VSTEL_MSBuildProjectFullPath") {
        if (answers.variable)("VSCMD_ARG_TGT_ARCH").is_some_and(|processor| processor != PROCESSOR) {
            found = (answers.variable)("VSINSTALLDIR").and_then(|folder| instance_folders(Path::new(&folder), answers));
        } else if on_search_path("link.exe", answers) {
            return given;
        }
    }

    // ---- The newest installed Visual Studio ----
    let mut folders = found
        .or_else(|| {
            (answers.instances)()
                .into_iter()
                .filter_map(|instance| {
                    let version = parse_version(&instance.version)?;
                    Some((version, instance_folders(&instance.folder, answers)?))
                })
                .max_by_key(|(version, _)| *version)
                .map(|(_, folders)| folders)
        })
        .unwrap_or_default();
    folders.extend(given);
    folders
}

/// Whether a folder of `PATH` holds `file`.
fn on_search_path(file: &str, answers: &Answers) -> bool {
    (answers.variable)("PATH").is_some_and(|list| std::env::split_paths(&list).any(|folder| folder.join(file).exists()))
}

/// The library folders of one Visual Studio with those of the C runtime and the SDK, or nothing when it has no linker
/// for this processor.
fn instance_folders(instance: &Path, answers: &Answers) -> Option<Vec<PathBuf>> {
    let tools = instance.join(r"VC\Tools\MSVC").join(tools_version(instance, answers)?);
    let linker = ["Hostx64", "Hostarm64", "Hostx86"]
        .iter()
        .any(|host| tools.join("bin").join(host).join(PROCESSOR).join("link.exe").is_file());
    if !linker {
        return None;
    }
    let hardened = (answers.variable)("VSCMD_ARG_VCVARS_SPECTRE").is_some_and(|kind| kind == "spectre");
    let libraries = if hardened { r"lib\spectre" } else { "lib" };
    let runtime_libraries = answers.runtime_root.as_ref()?.join("lib");
    let runtime = newest_kit(&runtime_libraries, |kit| kit.join("ucrt").is_dir())?;
    let mut folders = vec![
        tools.join(libraries).join(PROCESSOR),
        runtime_libraries.join(runtime).join("ucrt").join(PROCESSOR),
    ];
    if let Some(sdk) = sdk_folder(answers) {
        folders.push(sdk.join("um").join(PROCESSOR));
    }
    Some(folders)
}

/// The version of the build tools that one Visual Studio uses unless told otherwise.
fn tools_version(instance: &Path, answers: &Answers) -> Option<String> {
    if let Some(chosen) = (answers.variable)("VCToolsVersion") {
        return Some(chosen);
    }
    let build = instance.join(r"VC\Auxiliary\Build");
    let default = std::fs::read_to_string(build.join("Microsoft.VCToolsVersion.default.txt")).or_else(|_| {
        // The file of the newest toolset, such as `Microsoft.VCToolsVersion.v143.default.txt`.
        let newest = names(&build)
            .into_iter()
            .filter(|name| name.starts_with("Microsoft.VCToolsVersion.v") && name.ends_with(".default.txt"))
            .max()
            .ok_or(io::ErrorKind::NotFound)?;
        std::fs::read_to_string(build.join(newest))
    });
    if let Ok(version) = default {
        return Some(version.trim_end().to_owned());
    }
    let tools = instance.join(r"VC\Tools\MSVC");
    names(&tools)
        .into_iter()
        .filter(|name| tools.join(name).join("bin").exists())
        .max_by_key(|name| parse_version(name))
}

/// The library folder of the SDK, with its version.
fn sdk_folder(answers: &Answers) -> Option<PathBuf> {
    if let (Some(root), Some(version)) = (
        (answers.variable)("WindowsSdkDir"),
        (answers.variable)("WindowsSDKVersion"),
    ) {
        return Some(Path::new(&root).join("lib").join(version.trim_end_matches('\\')));
    }
    let libraries = answers.sdk_root.as_ref()?.join("lib");
    // The x64 library is the sign of a complete SDK for every processor.
    let newest = newest_kit(&libraries, |kit| kit.join(r"um\x64\kernel32.lib").is_file())?;
    Some(libraries.join(newest))
}

/// The last name, in text order, of a folder in `libraries` that starts like a Windows 10 version and is `complete`.
fn newest_kit(libraries: &Path, complete: impl Fn(&Path) -> bool) -> Option<String> {
    names(libraries)
        .into_iter()
        .filter(|name| name.starts_with("10.") && complete(&libraries.join(name)))
        .max()
}

/// The names in a folder; none when it cannot be read.
fn names(folder: &Path) -> Vec<String> {
    std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Up to four numbers of a version, for comparison.
fn parse_version(version: &str) -> Option<[u16; 4]> {
    let mut numbers = [0; 4];
    for (number, part) in numbers.iter_mut().zip(version.split('.')) {
        *number = part.parse().ok()?;
    }
    Some(numbers)
}

/// The SDK and build tools versions of the first folders that hold their libraries, as the linker searches them.
fn read_versions(folders: &[PathBuf]) -> io::Result<(String, String)> {
    let holder = |library: &str| folders.iter().find(|folder| folder.join(library).is_file());
    // An SDK keeps a library in `<version>\um\<processor>`, or `ucrt` for the C runtime.
    let kit = |library: &str| {
        holder(library)
            .and_then(|folder| folder.parent()?.parent())
            .and_then(version_name)
            .ok_or_else(|| missing(library, "Windows SDK"))
    };
    // Visual Studio keeps it in `<version>\lib\<processor>`, with a further folder for some variants.
    let tools = holder("msvcrt.lib")
        .and_then(|folder| folder.ancestors().skip(2).take(2).find_map(version_name))
        .ok_or_else(|| missing("msvcrt.lib", "Microsoft C++ build tools"))?;
    let (sdk, runtime) = (kit("kernel32.lib")?, kit("ucrt.lib")?);
    if sdk == runtime {
        Ok((sdk, tools))
    } else {
        Ok((format!("{sdk}+ucrt.{runtime}"), tools))
    }
}

/// The name of a folder when it is a version.
fn version_name(folder: &Path) -> Option<String> {
    let name = folder.file_name()?.to_str()?;
    (name.contains('.') && parse_version(name).is_some()).then(|| name.to_owned())
}

/// The refusal when no folder with a version holds a library.
fn missing(library: &str, product: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("no installed {product} with a version was found: no folder a link searches holds its {library}"),
    )
}

#[cfg(test)]
mod tests;
