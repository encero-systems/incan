//! Recorded-folder expansion, direct-entry rules, and a real native contained launch.

use std::fs;
use std::io;
use std::process::{Command, Stdio};

use super::super::{ProgramContainment, contained_program, loader_environment};
use super::{startup_refusal, tool_folder};

/// Recorded folders use the existing overlap policy on both hosts. Linux shares the environment's legacy traversal;
/// macOS judges the folder and direct files, while both expansion rules retain the recording parents and the child's
/// directory.
pub(super) fn recorded_search_scope(root: &std::path::Path) -> io::Result<()> {
    let recording = root.join("carrier/library");
    let program = root.join("program/main");
    let directory = root.join("working");
    for (linux, entries, expected) in [
        (
            true,
            vec!["$ORIGIN/lib:${ORIGIN}/other:relative:".to_owned()],
            vec![
                root.join("carrier/lib"),
                root.join("carrier/other"),
                root.join("carrier/relative"),
                directory.join("relative"),
                root.join("carrier"),
                directory.clone(),
            ],
        ),
        (
            false,
            vec!["@loader_path/lib".to_owned(), "@executable_path/lib".to_owned()],
            vec![root.join("carrier/lib"), root.join("program/lib")],
        ),
    ] {
        let locations = super::super::recorded_folders::locations(
            &entries,
            [&recording; 2],
            [&program; 2],
            || Ok(directory.to_path_buf()),
            linux,
        )?;
        assert_eq!(
            locations.iter().map(|location| &location.path).collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );
        super::super::startup::check_loader(&locations, &mut super::super::write_names::WriteNames::new(&[]))?;
        for path in &expected {
            let grants = [path.to_path_buf()];
            let refused = super::super::startup::check_loader(
                &locations,
                &mut super::super::write_names::WriteNames::new(&grants),
            );
            assert!(refused.is_err(), "recorded folder {} admitted", path.display());
        }
        for entry in if linux {
            vec!["$LIB", "$ORIGIN_SUFFIX", "${PLATFORM}"]
        } else {
            vec!["@rpath/lib", "@loader_path_suffix"]
        } {
            assert!(
                super::super::recorded_folders::locations(
                    &[entry.to_owned()],
                    [&recording; 2],
                    [&program; 2],
                    || Ok(directory.to_path_buf()),
                    linux
                )
                .is_err()
            );
        }
    }
    for entry in ["/opt/homebrew/opt/openssl@3/lib", "relative/@loader_path"] {
        let locations = super::super::recorded_folders::locations(
            &[entry.to_owned()],
            [&recording; 2],
            [&program; 2],
            || Ok(directory.to_path_buf()),
            false,
        )?;
        assert_eq!(
            locations[0].path,
            recording.parent().ok_or(io::ErrorKind::InvalidInput)?.join(entry)
        );
    }
    relative_recorded_entries(root, &recording, &program, &directory)?;
    direct_recorded_entries(root, &recording, &program)
}

/// Relative entries cover the working directory and both recording parents; tokens cover both program parents.
fn relative_recorded_entries(
    root: &std::path::Path,
    recording: &std::path::Path,
    program: &std::path::Path,
    directory: &std::path::Path,
) -> io::Result<()> {
    // Split first, then refuse any origin whose own colon could be interpreted as another separator.
    let colon = root.join("origin:second/carrier");
    let refused = super::super::recorded_folders::locations(
        &["$ORIGIN/lib".to_owned()],
        [&colon; 2],
        [program; 2],
        || Ok(directory.to_path_buf()),
        true,
    )
    .err()
    .ok_or_else(|| io::Error::other("ambiguous origin admitted"))?;
    assert!(refused.to_string().contains("ambiguous colon"));
    // Relative and empty entries judge all three parents, including the child's independently selected directory.
    let resolved = root.join("resolved/carrier");
    for linux in [true, false] {
        for entry in ["relative", ""] {
            let locations = super::super::recorded_folders::locations(
                &[entry.to_owned()],
                [recording, &resolved],
                [program; 2],
                || Ok(directory.to_path_buf()),
                linux,
            )?;
            assert_eq!(locations.len(), 3);
            for path in [
                root.join("carrier").join(entry),
                directory.join(entry),
                root.join("resolved").join(entry),
            ] {
                assert!(locations.iter().any(|location| location.path == path));
                assert!(
                    super::super::startup::check_loader(
                        &locations,
                        &mut super::super::write_names::WriteNames::new(&[path]),
                    )
                    .is_err()
                );
            }
        }
    }
    let resolved_program = root.join("resolved-program/main");
    let locations = super::super::recorded_folders::locations(
        &["@executable_path/lib".to_owned()],
        [recording; 2],
        [program, &resolved_program],
        || Ok(directory.to_path_buf()),
        false,
    )?;
    assert_eq!(
        locations
            .iter()
            .map(|location| location.path.as_path())
            .collect::<Vec<_>>(),
        [root.join("program/lib"), root.join("resolved-program/lib")]
    );
    Ok(())
}

/// macOS recorded folders judge direct files and aliases without taking on Linux's subfolder rules.
fn direct_recorded_entries(
    root: &std::path::Path,
    recording: &std::path::Path,
    program: &std::path::Path,
) -> io::Result<()> {
    let folder = root.join("recorded-root");
    fs::create_dir(&folder)?;
    fs::create_dir(folder.join("data"))?;
    std::os::unix::fs::symlink(folder.join("data"), folder.join("data-alias"))?;
    fs::create_dir(folder.join("tls"))?;
    let entry = folder.to_string_lossy().into_owned();
    for linux in [true, false] {
        let locations = super::super::recorded_folders::locations(
            &[entry.clone()],
            [recording; 2],
            [program; 2],
            || Ok(root.to_path_buf()),
            linux,
        )?;
        let data = [folder.join("data")];
        super::super::startup::check_loader(&locations, &mut super::super::write_names::WriteNames::new(&data))?;
        let legacy = [folder.join("tls")];
        let result =
            super::super::startup::check_loader(&locations, &mut super::super::write_names::WriteNames::new(&legacy));
        assert_eq!(result.is_err(), linux, "only Linux judges legacy subfolders");
    }
    let library = folder.join("library");
    fs::write(&library, "library")?;
    let locations = super::super::recorded_folders::locations(
        &[entry],
        [recording; 2],
        [program; 2],
        || Ok(root.to_path_buf()),
        false,
    )?;
    for grant in [&folder, &library] {
        assert!(
            super::super::startup::check_loader(
                &locations,
                &mut super::super::write_names::WriteNames::new(&[grant.to_path_buf()])
            )
            .is_err()
        );
    }
    let written = root.join("recorded-written");
    fs::create_dir(&written)?;
    let target = written.join("library");
    fs::write(&target, "target")?;
    for hard in [false, true] {
        let alias = folder.join("alias");
        if hard {
            fs::hard_link(&target, &alias)?;
        } else {
            std::os::unix::fs::symlink(&target, &alias)?;
        }
        assert!(
            super::super::startup::check_loader(
                &locations,
                &mut super::super::write_names::WriteNames::new(&[written.clone()])
            )
            .is_err()
        );
        fs::remove_file(alias)?;
    }
    recorded_folder_boundaries(root, recording, program)?;
    Ok(())
}

/// Missing folders use prospective overlap; unreadable recorded folders have one recorded-folder remedy.
fn recorded_folder_boundaries(
    root: &std::path::Path,
    recording: &std::path::Path,
    program: &std::path::Path,
) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let missing = root.join("missing-recorded");
    let denied = root.join("unreadable-recorded");
    fs::create_dir(&denied)?;
    fs::create_dir(denied.join("nested"))?;
    for linux in [true, false] {
        let entry = missing.to_string_lossy().into_owned();
        let locations = super::super::recorded_folders::locations(
            &[entry],
            [recording; 2],
            [program; 2],
            || Ok(root.to_path_buf()),
            linux,
        )?;
        super::super::startup::check_loader(&locations, &mut super::super::write_names::WriteNames::new(&[]))?;
        assert!(
            super::super::startup::check_loader(
                &locations,
                &mut super::super::write_names::WriteNames::new(&[root.to_path_buf()]),
            )
            .is_err()
        );
        // SAFETY: geteuid reads the effective user identity and takes no pointers.
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("SKIPPED unlistable recorded-folder assertions: root can list mode 000 folders");
            continue;
        }
        for unreadable in [&denied, &denied.join("nested")] {
            let entry = unreadable.to_string_lossy().into_owned();
            let locations = super::super::recorded_folders::locations(
                &[entry.clone()],
                [recording; 2],
                [program; 2],
                || Ok(root.to_path_buf()),
                linux,
            )?;
            fs::set_permissions(&denied, fs::Permissions::from_mode(0o000))?;
            let result =
                super::super::startup::check_loader(&locations, &mut super::super::write_names::WriteNames::new(&[]));
            fs::set_permissions(&denied, fs::Permissions::from_mode(0o700))?;
            let message = result
                .err()
                .ok_or_else(|| io::Error::other("unreadable recorded folder admitted"))?
                .to_string();
            for expected in [
                recording.to_string_lossy().as_ref(),
                &entry,
                "make the folder readable to this user or record another folder",
            ] {
                assert!(message.contains(expected), "{message}");
            }
            assert_eq!(message.matches("make the folder readable").count(), 1, "{message}");
            assert!(
                !message.contains("loader variable") && !message.contains("grant"),
                "{message}"
            );
        }
    }
    let search = root.join("framework-search");
    let framework = search.join("Example.framework");
    let nested = framework.join("Versions/A/Resources/deep/inner/leaf");
    fs::create_dir_all(&nested)?;
    let alias = search.join("Alias.framework");
    std::os::unix::fs::symlink(&framework, &alias)?;
    let locations = super::super::recorded_folders::locations(
        &[search.to_string_lossy().into_owned()],
        [recording; 2],
        [program; 2],
        || Ok(root.to_path_buf()),
        false,
    )?;
    // No contents of a framework are needed, even when an inner directory cannot be listed.
    fs::set_permissions(&nested, fs::Permissions::from_mode(0o000))?;
    let admitted =
        super::super::startup::check_loader(&locations, &mut super::super::write_names::WriteNames::new(&[]));
    fs::set_permissions(&nested, fs::Permissions::from_mode(0o700))?;
    admitted?;
    for grant in [&nested, &framework, &search] {
        let message = super::super::startup::check_loader(
            &locations,
            &mut super::super::write_names::WriteNames::new(&[grant.to_path_buf()]),
        )
        .err()
        .ok_or_else(|| io::Error::other("writable framework overlap admitted"))?
        .to_string();
        assert!(message.contains(&grant.to_string_lossy().to_string()), "{message}");
        assert_eq!(message.matches("Narrow").count(), 1, "{message}");
    }
    let outside = root.join("framework-binary");
    fs::write(&outside, "binary")?;
    let version = framework.join("Versions/A/Example");
    std::os::unix::fs::symlink(&outside, &version)?;
    std::os::unix::fs::symlink("Versions/A/Example", framework.join("Example"))?;
    let message =
        super::super::startup::check_loader(&locations, &mut super::super::write_names::WriteNames::new(&[outside]))
            .err()
            .ok_or_else(|| io::Error::other("writable linked framework binary admitted"))?
            .to_string();
    assert!(message.contains("framework-binary"), "{message}");
    assert_eq!(message.matches("Narrow").count(), 1, "{message}");
    Ok(())
}

/// A real scratch native program with a recorded folder runs under containment without that write grant, and is refused
/// when the grant covers the folder. The same file is also judged as a witness carrier and as an explicit loader file.
#[test]
fn recorded_native_launch() -> io::Result<()> {
    use std::io::Write;
    match Command::new("cc").arg("--version").output() {
        Ok(output) if output.status.success() => {}
        result => {
            eprintln!("SKIPPED recorded_native_launch: no usable C compiler (cc --version: {result:?})");
            return Ok(());
        }
    }
    let folder = tool_folder("recorded-native-launch")?;
    let program = folder.0.join("native");
    let search = folder.0.join("libraries");
    fs::create_dir(&search)?;
    #[cfg(target_os = "macos")]
    let entry = "@loader_path/libraries";
    #[cfg(target_os = "linux")]
    let entry = "$ORIGIN/libraries";
    let mut compiler = Command::new("cc")
        .args(["-x", "c", "-", "-o"])
        .arg(&program)
        .arg(format!("-Wl,-rpath,{entry}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    compiler
        .stdin
        .take()
        .ok_or(io::ErrorKind::BrokenPipe)?
        .write_all(b"int main(void) { return 0; }\n")?;
    let output = compiler.wait_with_output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    #[cfg(target_os = "macos")]
    let recorded = super::super::super::macho_loader::read(&program)?;
    #[cfg(target_os = "linux")]
    let recorded = super::super::super::elf_loader::read(&program)?
        .ok_or(io::ErrorKind::InvalidData)?
        .folders;
    assert!(recorded.iter().any(|recorded| recorded == entry), "{recorded:?}");
    for write in [Vec::new(), vec![search.to_string_lossy().into_owned()]] {
        let mut command = Command::new(&program);
        let should_run = write.is_empty();
        let result = contained_program(
            &mut command,
            program.to_string_lossy().into_owned(),
            ProgramContainment {
                receipts: None,
                read: Vec::new(),
                write,
                execute: Vec::new(),
                startup: Vec::new(),
                environment: Vec::new(),
            },
            Stdio::null(),
            Stdio::piped(),
            Stdio::piped(),
        );
        if should_run {
            let output = result?.wait_with_output()?;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        } else {
            let error = result
                .err()
                .ok_or_else(|| io::Error::other("recorded writable folder admitted"))?;
            let message = error.to_string();
            assert!(
                message.contains(&format!("host.fs.write for {}", search.display())),
                "{message}"
            );
            assert!(message.contains("Narrow the write grant"), "{message}");
        }
    }
    recorded_carriers(&folder.0, &program, &search, entry)?;
    explicit_loader_files(&program, &search)?;
    deleted_working_directory(&folder.0, &program, entry)?;
    // Change only scratch metadata and check the refusal; this file is never executed.
    let mut bytes = fs::read(&program)?;
    let start = bytes
        .windows(entry.len())
        .position(|bytes| bytes == entry.as_bytes())
        .ok_or(io::ErrorKind::InvalidData)?;
    #[cfg(target_os = "macos")]
    let token = b"@unknown_bad".as_slice();
    #[cfg(target_os = "linux")]
    let token = b"$OTHERX".as_slice();
    bytes[start..start + token.len()].copy_from_slice(token);
    let invalid = folder.0.join("invalid-entry");
    fs::write(&invalid, bytes)?;
    let refusal = startup_refusal(Vec::new(), Vec::new(), vec![invalid])?;
    assert_eq!(
        refusal.matches("cannot expand recorded loader entry").count(),
        1,
        "{refusal}"
    );
    assert_eq!(refusal.matches("rebuild the file").count(), 1, "{refusal}");
    Ok(())
}

/// Both path spellings are judged, even when a carrier's physical metadata was already read earlier in the launch.
fn recorded_carriers(
    folder: &std::path::Path,
    program: &std::path::Path,
    search: &std::path::Path,
    entry: &str,
) -> io::Result<()> {
    let refused = startup_refusal(Vec::new(), vec![search.to_path_buf()], vec![program.to_path_buf()])?;
    for expected in [
        program.to_string_lossy().as_ref(),
        entry,
        search.to_string_lossy().as_ref(),
        "Narrow",
    ] {
        assert!(refused.contains(expected), "{refused}");
    }
    // Expanding a second alias still uses its recorded parent after the physical file was already inspected.
    let linked = folder.join("linked");
    fs::create_dir(&linked)?;
    let linked_program = linked.join("native");
    std::os::unix::fs::symlink(&program, &linked_program)?;
    let linked_search = linked.join("libraries");
    fs::create_dir(&linked_search)?;
    for files in [
        vec![linked_program.to_path_buf()],
        vec![program.to_path_buf(), linked_program.to_path_buf()],
    ] {
        for grant in [search, linked_search.as_path()] {
            let refused = startup_refusal(Vec::new(), vec![grant.to_path_buf()], files.clone())?;
            assert!(refused.contains(&grant.to_string_lossy().to_string()), "{refused}");
            assert!(refused.contains(entry), "{refused}");
            if grant == linked_search {
                assert!(
                    refused.contains(&linked_program.to_string_lossy().to_string()),
                    "{refused}"
                );
            }
        }
    }
    Ok(())
}

/// Explicit loader files use recorded-folder validation even when the current test host does not act on their
/// variables.
fn explicit_loader_files(program: &std::path::Path, search: &std::path::Path) -> io::Result<()> {
    // Explicit loader-file inputs use this same projection even on a host that does not act on these variables.
    let executable = std::env::current_exe()?.canonicalize()?;
    let command = Command::new(&executable);
    for key in ["LD_PRELOAD", "LD_AUDIT"] {
        let environment = vec![(key.into(), program.as_os_str().to_os_string())];
        let locations = loader_environment::locations(&command, &environment)?;
        let grants = [search.to_path_buf()];
        let mut names = super::super::write_names::WriteNames::new(&grants);
        super::super::startup::check(std::iter::once(executable.as_path()), &mut names)?;
        let error = super::super::startup::check_recorded(
            &executable,
            &executable,
            std::iter::once(executable.as_path()),
            locations,
            &mut names,
            &command,
        )
        .err()
        .ok_or_else(|| io::Error::other(format!("{key} recorded writable folder admitted")))?;
        let message = error.to_string();
        assert!(
            message.contains(&format!("host.fs.write for {}", search.display())),
            "{message}"
        );
        assert!(message.contains("Narrow the write grant"), "{message}");
    }
    Ok(())
}

/// Check a deleted parent directory in a separate process, leaving the test runner's directory unchanged.
fn deleted_working_directory(root: &std::path::Path, program: &std::path::Path, entry: &str) -> io::Result<()> {
    let mut bytes = fs::read(program)?;
    let start = bytes
        .windows(entry.len())
        .position(|bytes| bytes == entry.as_bytes())
        .ok_or(io::ErrorKind::InvalidData)?;
    // This carrier is inspected only; its relative and empty entries must request the child's directory.
    for relative in ["relative", ""] {
        bytes[start..start + entry.len()].fill(0);
        bytes[start..start + relative.len()].copy_from_slice(relative.as_bytes());
        let carrier = root.join("relative-carrier");
        fs::write(&carrier, &bytes)?;
        let executable = std::env::current_exe()?.canonicalize()?;
        let (_, module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
        let module = module.strip_suffix("::recorded").ok_or(io::ErrorKind::InvalidData)?;
        let output = Command::new(executable)
            .args([
                "--exact",
                &format!("{module}::owned_program_probe"),
                "--ignored",
                "--nocapture",
            ])
            .env("INCAN_TEST_DELETED_DIRECTORY", root)
            .env("INCAN_TEST_RELATIVE_CARRIER", &carrier)
            .output()?;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(())
}

/// The isolated parent can launch an absolute program from an unusable directory, while a relative carrier names
/// its recording and entry and gives one working-directory remedy before launch.
pub(super) fn deleted_directory_probe(root: std::path::PathBuf) -> io::Result<()> {
    let carrier = std::env::var_os("INCAN_TEST_RELATIVE_CARRIER").ok_or(io::ErrorKind::NotFound)?;
    let deleted = root.join("deleted-working");
    fs::create_dir(&deleted)?;
    std::env::set_current_dir(&deleted)?;
    fs::remove_dir(&deleted)?;
    assert!(std::env::current_dir().is_err());
    for relative in [false, true] {
        let mut command = Command::new("/usr/bin/true");
        let result = contained_program(
            &mut command,
            "/usr/bin/true".to_owned(),
            ProgramContainment {
                receipts: None,
                read: Vec::new(),
                write: Vec::new(),
                execute: Vec::new(),
                startup: if relative {
                    vec![carrier.to_string_lossy().into_owned()]
                } else {
                    Vec::new()
                },
                environment: Vec::new(),
            },
            Stdio::null(),
            Stdio::piped(),
            Stdio::piped(),
        );
        if relative {
            let message = result
                .err()
                .ok_or_else(|| io::Error::other("relative entry needs a working folder"))?
                .to_string();
            assert!(message.contains(&carrier.to_string_lossy().to_string()), "{message}");
            assert!(message.contains("entry "), "{message}");
            assert_eq!(
                message
                    .matches("set a working folder for the launch or record an absolute folder")
                    .count(),
                1,
                "{message}"
            );
            assert!(!message.contains("rebuild the file"), "{message}");
        } else {
            let output = result?.wait_with_output()?;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
    }
    std::env::set_current_dir(root)?;
    Ok(())
}
