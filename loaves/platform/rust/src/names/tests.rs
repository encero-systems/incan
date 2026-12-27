//! The managed-name contract, executed without a symbolic-link privilege on Windows.

use super::{folder_name, folder_name_target, immutable_file_name, name_leads_to, remove_file_name, retire_folder};
use crate::test_folder::TestFolder;
use std::fs;
use std::io;
use std::path::Path;

/// The UTF-8 test path the Incan boundary accepts.
fn text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other("test path is not Unicode"))
}

/// Seal a test payload as its store publisher does, before any second name exists.
fn sealed(path: &Path) -> io::Result<()> {
    fs::write(path, b"sealed payload")?;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions)
}

/// A file name reaches its sealed payload, preserves Unix link text and never makes the shared file writable.
#[test]
fn an_immutable_file_name_reaches_its_payload() -> io::Result<()> {
    let folder = TestFolder::new("immutable-name")?;
    let source = folder.path().join("payload");
    let alias = folder.path().join("alias");
    sealed(&source)?;
    immutable_file_name("payload", text(&alias)?)?;
    assert!(name_leads_to(text(&alias)?, text(&source)?)?);
    assert!(fs::metadata(&source)?.permissions().readonly());
    assert!(fs::metadata(&alias)?.permissions().readonly());
    #[cfg(unix)]
    assert_eq!(fs::read_link(&alias)?, Path::new("payload"));
    #[cfg(windows)]
    {
        assert!(!fs::symlink_metadata(&alias)?.is_symlink());
        assert!(fs::write(&alias, b"change").is_err());
    }
    let tree = folder.path().join("view");
    fs::create_dir(&tree)?;
    immutable_file_name("../payload", text(&tree.join("member"))?)?;
    incan_std_primitives::filesystem::remove_directory_tree(&tree)?;
    assert!(fs::metadata(&source)?.permissions().readonly());
    assert!(immutable_file_name("payload", text(&alias)?).is_err());
    remove_file_name(text(&alias)?)?;
    assert!(fs::metadata(&source)?.permissions().readonly());
    remove_file_name(text(&source)?)
}

/// A writable file is refused before a name is made; missing and different targets are misses, not matching names.
#[test]
fn a_name_requires_a_sealed_selected_file() -> io::Result<()> {
    let folder = TestFolder::new("name-refusal")?;
    let source = folder.path().join("payload");
    let alias = folder.path().join("alias");
    fs::write(&source, b"writable")?;
    #[cfg(windows)]
    {
        assert!(immutable_file_name("payload", text(&alias)?).is_err());
        assert!(!alias.exists());
    }
    assert!(!name_leads_to(text(&alias)?, text(&source)?)?);
    sealed(&source)?;
    immutable_file_name("payload", text(&alias)?)?;
    let other = folder.path().join("other");
    fs::write(&other, b"different")?;
    assert!(!name_leads_to(text(&alias)?, text(&other)?)?);
    remove_file_name(text(&alias)?)?;
    remove_file_name(text(&source)?)
}

/// A folder name resolves to its selected directory, keeps Unix relative text and does not require Developer Mode.
#[test]
fn a_folder_name_reaches_its_folder() -> io::Result<()> {
    let folder = TestFolder::new("folder-name")?;
    let target = folder.path().join("target");
    let alias = folder.path().join("alias");
    fs::create_dir(&target)?;
    folder_name("target", text(&alias)?, "")?;
    assert!(name_leads_to(text(&alias)?, text(&target)?)?);
    assert_eq!(
        Path::new(&folder_name_target(text(&alias)?, text(folder.path())?)?),
        Path::new(&incan_std_primitives::path_spelling::canonical_path(text(&target)?)?)
    );
    #[cfg(unix)]
    assert_eq!(fs::read_link(&alias)?, Path::new("target"));
    assert!(folder_name("target", text(&alias)?, "").is_err());
    let scratch = folder.path().join("scratch");
    fs::create_dir(&scratch)?;
    let staged = scratch.join("staged");
    folder_name("target", text(&staged)?, text(folder.path())?)?;
    let published = folder.path().join("published");
    fs::rename(&staged, &published)?;
    assert!(name_leads_to(text(&published)?, text(&target)?)?);
    assert!(retire_folder(text(&scratch)?)?);
    assert!(!scratch.exists());
    Ok(())
}

/// A moved home retains a relative folder name. Windows repairs its dangling junction exactly when the reader opens
/// it; Unix simply follows the relative symbolic link. A second read sees the repaired generation without rewriting.
#[test]
fn a_moved_home_repairs_its_folder_name() -> io::Result<()> {
    let folder = TestFolder::new("moved-folder-name")?;
    let before = folder.path().join("before");
    let after = folder.path().join("after");
    fs::create_dir_all(before.join("cache/runtime"))?;
    fs::create_dir_all(before.join("toolchains/generation"))?;
    fs::write(before.join("HOME"), "incan.home/1\n")?;
    folder_name(
        "../../cache/runtime",
        text(&before.join("toolchains/generation/sysroot"))?,
        "",
    )?;
    fs::rename(&before, &after)?;
    let alias = after.join("toolchains/generation/sysroot");
    let expected = std::path::PathBuf::from(incan_std_primitives::path_spelling::canonical_path(text(
        &after.join("cache/runtime"),
    )?)?);
    for _ in 0..2 {
        assert_eq!(Path::new(&folder_name_target(text(&alias)?, text(&after)?)?), expected);
        assert!(name_leads_to(text(&alias)?, text(&expected)?)?);
    }
    Ok(())
}

/// A broken folder never silently resolves elsewhere, and its error identifies the broken name.
#[test]
fn a_broken_folder_names_the_failure() -> io::Result<()> {
    let folder = TestFolder::new("broken-folder-name")?;
    let target = folder.path().join("target");
    let alias = folder.path().join("alias");
    fs::create_dir(&target)?;
    folder_name("target", text(&alias)?, "")?;
    fs::remove_dir(&target)?;
    let error = folder_name_target(text(&alias)?, text(folder.path())?)
        .err()
        .ok_or_else(|| io::Error::other("broken name resolved"))?;
    assert!(error.to_string().contains(text(&alias)?), "{error}");
    Ok(())
}

/// NTFS exhausts the file's hard-link names, then the remaining aliases are independent, verified read-only copies.
/// Deleting any alias leaves the payload read-only: no temporary permission change is permitted for removal.
#[cfg(windows)]
#[test]
fn a_payload_accepts_1025_names_without_becoming_writable() -> io::Result<()> {
    let folder = TestFolder::new("many-payload-names")?;
    let source = folder.path().join("payload");
    sealed(&source)?;
    let mut copies = 0;
    for number in 0..1025 {
        let alias = folder.path().join(format!("alias-{number}"));
        immutable_file_name("payload", text(&alias)?)?;
        assert!(name_leads_to(text(&alias)?, text(&source)?)?);
        let (original, named) = (fs::File::open(&source)?, fs::File::open(&alias)?);
        if !incan_std_primitives::file_status::FileStatus::of_file(&original)?
            .same_file(&incan_std_primitives::file_status::FileStatus::of_file(&named)?)
        {
            copies += 1;
        }
        assert!(fs::write(&alias, b"change").is_err());
    }
    assert!(copies >= 2, "NTFS name limit did not exercise the copy route");
    for number in 0..1025 {
        remove_file_name(text(&folder.path().join(format!("alias-{number}")))?)?;
        assert!(fs::metadata(&source)?.permissions().readonly());
    }
    remove_file_name(text(&source)?)
}

/// Replacing the source's name does not retarget a hard link. The proof therefore rejects an old alias even though
/// canonicalizing it still succeeds; an equal independent sealed copy is accepted by checked content.
#[cfg(windows)]
#[test]
fn a_file_proof_observes_identity_and_checked_copy_content() -> io::Result<()> {
    let folder = TestFolder::new("file-name-proof")?;
    let source = folder.path().join("payload");
    let alias = folder.path().join("alias");
    let copied = folder.path().join("copied");
    sealed(&source)?;
    immutable_file_name("payload", text(&alias)?)?;
    fs::copy(&source, &copied)?;
    assert!(name_leads_to(text(&copied)?, text(&source)?)?);
    remove_file_name(text(&source)?)?;
    fs::write(&source, b"replacement")?;
    let mut permissions = fs::metadata(&source)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&source, permissions)?;
    assert!(!name_leads_to(text(&alias)?, text(&source)?)?);
    let program = folder.path().join("program.exe");
    let command = folder.path().join("command.exe");
    fs::write(&program, b"writable executable fixture")?;
    fs::hard_link(&program, &command)?;
    assert!(name_leads_to(text(&command)?, text(&program)?)?);
    for name in [&program, &command] {
        remove_file_name(text(name)?)?;
    }
    for name in [&alias, &source, &copied] {
        remove_file_name(text(name)?)?;
    }
    Ok(())
}

/// The folder-name switch primitive leaves a program running from the old generation, an open old file and a reader
/// of the selected name intact. This proves the folder operation, not the installer's still executable-shaped selector.
#[cfg(windows)]
#[test]
fn a_folder_name_switch_keeps_its_running_program() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    // ---- Child: keep the old generation running ----
    if let Some(root) = std::env::var_os("INCAN_FOLDER_NAME_CHILD") {
        let root = std::path::PathBuf::from(root);
        fs::write(root.join("ready"), b"ready")?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while !root.join("release").exists() {
            if Instant::now() >= deadline {
                return Err("folder-name test child was not released".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        return Ok(());
    }
    // ---- Parent: stage both generations and start the old program ----
    let folder = TestFolder::new("running-folder-name")?;
    let root = folder.path();
    let (old, new, alias, pending) = (
        root.join("old"),
        root.join("new"),
        root.join("active"),
        root.join("pending"),
    );
    fs::create_dir(&old)?;
    fs::create_dir(&new)?;
    fs::write(old.join("payload"), b"old")?;
    fs::write(new.join("payload"), b"new")?;
    let runner = old.join("runner.exe");
    fs::copy(std::env::current_exe()?, &runner)?;
    folder_name(text(&old)?, text(&alias)?, "")?;
    let mut child = std::process::Command::new(alias.join("runner.exe"))
        .args([
            "--exact",
            "names::tests::a_folder_name_switch_keeps_its_running_program",
        ])
        .env("INCAN_FOLDER_NAME_CHILD", root)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("ready").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    // ---- Readers: retain an old handle and follow the selected name ----
    let mut held = fs::File::open(old.join("payload"))?;
    let stopped = Arc::new(AtomicBool::new(false));
    let reads = Arc::new(AtomicUsize::new(0));
    let reader = {
        let (stopped, reads, name) = (Arc::clone(&stopped), Arc::clone(&reads), alias.join("payload"));
        std::thread::spawn(move || -> io::Result<()> {
            while !stopped.load(Ordering::Acquire) {
                let content = fs::read(&name)?;
                if content != b"old" && content != b"new" {
                    return Err(io::Error::other("folder switch exposed different bytes"));
                }
                reads.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        })
    };
    // ---- Switch: publish the folder while every reader remains live ----
    let switched = (|| -> Result<(), Box<dyn std::error::Error>> {
        if !root.join("ready").exists() {
            return Err("generation program did not start".into());
        }
        while reads.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        folder_name(text(&new)?, text(&pending)?, "")?;
        fs::rename(&pending, &alias)?;
        assert_eq!(fs::read(alias.join("payload"))?, b"new");
        let mut content = String::new();
        std::io::Read::read_to_string(&mut held, &mut content)?;
        assert_eq!(content, "old");
        assert!(!retire_folder(text(&old)?)?, "running generation was removed");
        Ok(())
    })();
    // ---- Retirement: release the readers, then retry the old generation ----
    stopped.store(true, Ordering::Release);
    fs::write(root.join("release"), b"release")?;
    let status = child.wait()?;
    reader.join().map_err(|_| "folder reader panicked")??;
    assert!(status.success());
    assert!(reads.load(Ordering::Relaxed) > 0);
    assert!(retire_folder(text(&old)?)?);
    switched
}
