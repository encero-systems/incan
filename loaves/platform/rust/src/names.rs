//! Managed names for immutable files and folders, with the same meaning on every host.

use incan_std_primitives::file_status::FileStatus;
use std::fs;
#[cfg(windows)]
use std::fs::File;
use std::io;
#[cfg(windows)]
use std::io::Read;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;

#[cfg(windows)]
/// Resolve stored relative text from the name's parent, never from the process's working directory.
fn target_at(name: &Path, target: &Path) -> PathBuf {
    if target.is_absolute() {
        target.to_owned()
    } else {
        name.parent().unwrap_or_else(|| Path::new(".")).join(target)
    }
}

/// Give a sealed regular file another name. Unix keeps the supplied symbolic-link text. Windows makes a hard link
/// only after observing the open source as read-only, or a verified read-only copy for cross-volume/name-limit errors.
/// The publisher must keep its payload immutable and named throughout this call and every consumer's lifetime.
pub fn immutable_file_name(target: &str, name: &str) -> io::Result<()> {
    let (target, name) = (Path::new(target), Path::new(name));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, name)
    }
    #[cfg(windows)]
    {
        let source = target_at(name, target);
        let opened = File::open(&source)?;
        let status = FileStatus::of_file(&opened)?;
        if !status.regular || !status.readonly {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a sealed read-only file", source.display()),
            ));
        }
        match incan_std_primitives::links::create_hard_link(&source, name) {
            Ok(()) => {
                let linked = File::open(name)?;
                if FileStatus::of_file(&linked)?.same_file(&status) && FileStatus::of_file(&opened)?.readonly {
                    return Ok(());
                }
                remove_file_name(&name.to_string_lossy())?;
                Err(io::Error::other(format!(
                    "{} changed while it was named",
                    source.display()
                )))
            }
            // ERROR_NOT_SAME_DEVICE and ERROR_TOO_MANY_LINKS: other failures retain their cause.
            Err(error) if matches!(error.raw_os_error(), Some(17 | 1142)) => copy_sealed(opened, status, &source, name),
            Err(error) => Err(error),
        }
    }
}

/// Copy from an open immutable source into a new name, then verify both held files before sealing the copy. A failed
/// verification removes only this call's new file; it never replaces an existing destination.
#[cfg(windows)]
fn copy_sealed(mut source: File, before: FileStatus, source_name: &Path, name: &Path) -> io::Result<()> {
    let mut placed = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(name)?;
    let result = (|| {
        io::copy(&mut source, &mut placed)?;
        if !FileStatus::of_file(&source)?.readonly || FileStatus::of_file(&source)? != before {
            return Err(io::Error::other(format!(
                "{} changed during copying",
                source_name.display()
            )));
        }
        if !same_content(&mut source, &mut placed)? {
            return Err(io::Error::other(format!(
                "{} differs from {}",
                name.display(),
                source_name.display()
            )));
        }
        placed.set_permissions(source.metadata()?.permissions())
    })();
    drop(placed);
    if result.is_err() {
        remove_file_name(&name.to_string_lossy())?;
    }
    result
}

/// Compare held files in fixed-size buffers and reject a content observation whose file status changed. The buffers
/// bound memory independently of payload size; no whole-file allocation or serialization is used.
#[cfg(windows)]
fn same_content(left: &mut File, right: &mut File) -> io::Result<bool> {
    use std::io::{Seek, SeekFrom};
    let before = (FileStatus::of_file(left)?, FileStatus::of_file(right)?);
    if before.0.size != before.1.size {
        return Ok(false);
    }
    left.seek(SeekFrom::Start(0))?;
    right.seek(SeekFrom::Start(0))?;
    let (mut a, mut b) = ([0; 65536], [0; 65536]);
    loop {
        let count = left.read(&mut a)?;
        right.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Ok(false);
        }
        if count == 0 {
            return Ok(before == (FileStatus::of_file(left)?, FileStatus::of_file(right)?));
        }
    }
}

/// Whether a managed name reaches the selected object. A symbolic link or junction must resolve to that target. On
/// Windows regular files are compared by identity while both handles stay open; an independent read-only copy must
/// have equal checked content. Missing names are misses; unreadable names retain their path and OS error.
pub fn name_leads_to(name: &str, target: &str) -> io::Result<bool> {
    let (name, target) = (Path::new(name), Path::new(target));
    let result = leads_to(name, target);
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        other => other,
    }
}

/// Prove one name against its target without collapsing an access error into a missing binding.
fn leads_to(name: &Path, target: &Path) -> io::Result<bool> {
    let status = FileStatus::of_path(name, false)?;
    if status.link {
        return Ok(fs::canonicalize(name)? == fs::canonicalize(target)?);
    }
    #[cfg(unix)]
    {
        Ok(false)
    }
    #[cfg(windows)]
    {
        if !status.regular {
            return Ok(false);
        }
        let (mut named, mut selected) = (File::open(name)?, File::open(target)?);
        let (named_status, selected_status) = (FileStatus::of_file(&named)?, FileStatus::of_file(&selected)?);
        if !selected_status.regular {
            return Ok(false);
        }
        if named_status.same_file(&selected_status) {
            return Ok(true);
        }
        if !named_status.readonly || !selected_status.readonly {
            return Ok(false);
        }
        same_content(&mut named, &mut selected)
    }
}

/// Make a name for an existing folder. Unix preserves the supplied relative link text. Windows uses an unprivileged
/// junction and retains relative text in a sibling record so a home reader can repair that junction after a move.
pub fn folder_name(target: &str, name: &str, published_parent: &str) -> io::Result<()> {
    let (target, name) = (Path::new(target), Path::new(name));
    #[cfg(unix)]
    {
        let _ = published_parent;
        std::os::unix::fs::symlink(target, name)
    }
    #[cfg(windows)]
    {
        let selected = if published_parent.is_empty() {
            target_at(name, target)
        } else {
            Path::new(published_parent).join(target)
        };
        incan_std_primitives::links::create_junction(&selected, name)?;
        if !target.is_absolute() {
            let record = folder_record(name)?;
            if let Err(error) = fs::write(&record, target.as_os_str().as_encoded_bytes()) {
                incan_std_primitives::links::remove_junction(name)?;
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Resolve a managed folder name. Windows repairs a dangling junction once only when its saved relative target
/// exists inside this home's current physical root. An absent, external or otherwise broken target is an error that
/// names the folder; an ordinary directory or arbitrary reparse point is never removed to repair a name.
pub fn folder_name_target(name: &str, home: &str) -> io::Result<String> {
    let name = Path::new(name);
    #[cfg(unix)]
    let _ = home;
    match fs::canonicalize(name) {
        Ok(target) => {
            if !target.is_dir() {
                return Err(io::Error::other(format!("{} does not name a folder", name.display())));
            }
            incan_std_primitives::path_spelling::canonical_path(&name.to_string_lossy())
        }
        #[cfg(windows)]
        Err(error) if error.kind() == io::ErrorKind::NotFound => repair_folder(name, Path::new(home)),
        Err(error) => Err(io::Error::new(error.kind(), format!("{}: {error}", name.display()))),
    }
}

/// The sibling text record of a relative Windows folder name; Unix creates no record or extra directory entry.
#[cfg(windows)]
fn folder_record(name: &Path) -> io::Result<PathBuf> {
    let leaf = name
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "folder name has no leaf"))?;
    let mut record = std::ffi::OsString::from(".");
    record.push(leaf);
    record.push(".incan-folder");
    Ok(name.with_file_name(record))
}

/// Rebind only a dangling managed junction and only to an existing folder of the current home. The current home's
/// owner excludes concurrent installation; the saved text is a locator, not evidence that the target is trusted.
#[cfg(windows)]
fn repair_folder(name: &Path, home: &Path) -> io::Result<String> {
    let refused = |error| io::Error::other(format!("cannot resolve folder {}: {error}", name.display()));
    let relative = fs::read_to_string(folder_record(name)?).map_err(refused)?;
    if Path::new(&relative).is_absolute() || !FileStatus::of_path(name, false)?.link {
        return Err(refused(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a relative managed folder name",
        )));
    }
    let root = fs::canonicalize(home).map_err(refused)?;
    let candidate = fs::canonicalize(target_at(name, Path::new(&relative))).map_err(refused)?;
    if !candidate.starts_with(&root)
        || !candidate.is_dir()
        || !fs::canonicalize(name.parent().unwrap_or(home))?.starts_with(&root)
    {
        return Err(refused(io::Error::new(
            io::ErrorKind::InvalidInput,
            "relative target is outside this home",
        )));
    }
    // remove_junction refuses ordinary folders, other reparse points and volume mounts.
    incan_std_primitives::links::remove_junction(name).map_err(refused)?;
    incan_std_primitives::links::create_junction(&candidate, name).map_err(refused)?;
    incan_std_primitives::path_spelling::canonical_path(&name.to_string_lossy())
}

/// Remove one managed file name without ever clearing a shared payload's read-only attribute. Unix unlinks it;
/// Windows requests POSIX deletion with IGNORE_READONLY_ATTRIBUTE on the name's own handle. Folder names use the
/// primitives' junction-aware removal instead. There is no permission-changing fallback.
pub fn remove_file_name(name: &str) -> io::Result<()> {
    incan_std_primitives::filesystem::remove_entry(name)
}

/// Retire an unselected physical folder. Windows may retain the remainder while a program runs or a reader holds a
/// member; the next switch or collection retries the same name. The held-error numbers match the shared primitives'
/// running-program replacement boundary. Other errors are returned, and the folder is never renamed away from readers.
pub fn retire_folder(name: &str) -> io::Result<bool> {
    match incan_std_primitives::filesystem::remove_directory_tree(Path::new(name)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        #[cfg(windows)]
        Err(error) if matches!(error.raw_os_error(), Some(5 | 32 | 1224)) => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[path = "names/tests.rs"]
mod tests;
