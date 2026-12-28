//! Publish a second command name for one installed executable, with the host's supported naming mechanism.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// The host file name of a program stem.
fn program(directory: &Path, stem: &str) -> PathBuf {
    directory.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX))
}

/// Require an existing alias to be the executable or an equal copy, reading at most two fixed buffers at a time.
fn admit_alias(alias: &Path, executable: &Path) -> io::Result<()> {
    if !alias.try_exists()? && fs::symlink_metadata(alias).is_err() {
        return Ok(());
    }
    // ---- Existing alias identity ----
    let mut left = fs::File::open(alias)?;
    let mut right = fs::File::open(executable)?;
    let (a, b) = (
        incan_std_primitives::file_status::FileStatus::of_file(&left)?,
        incan_std_primitives::file_status::FileStatus::of_file(&right)?,
    );
    if a.same_file(&b) {
        return Ok(());
    }

    // ---- Equal copies of different files ----
    let mut left_buffer = [0; 65536];
    let mut right_buffer = [0; 65536];
    loop {
        let count = left.read(&mut left_buffer)?;
        let mut read = 0;
        while read < count {
            let next = right.read(&mut right_buffer[read..count])?;
            if next == 0 {
                return Err(foreign_alias(alias));
            }
            read += next;
        }
        if left_buffer[..count] != right_buffer[..count] {
            return Err(foreign_alias(alias));
        }
        if count == 0 {
            return if right.read(&mut right_buffer[..1])? == 0 {
                Ok(())
            } else {
                Err(foreign_alias(alias))
            };
        }
    }
}

/// A refusal of a command name owned by another executable.
fn foreign_alias(alias: &Path) -> io::Error {
    io::Error::other(format!(
        "{} exists and names another executable; remove it before publishing this command name",
        alias.display()
    ))
}

/// Admit an existing second command name before replacing the primary executable. Unix publishes a relative symbolic
/// link now; Windows admits its hard link or equal copy and publishes the replacement after the primary is placed.
pub fn prepare_program_alias(directory: &Path, primary: &str, alias: &str) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let entry = program(directory, alias);
    #[cfg(unix)]
    if fs::read_link(&entry).is_ok_and(|target| target == Path::new(primary)) {
        return Ok(());
    }
    admit_alias(&entry, &program(directory, primary))?;
    #[cfg(unix)]
    {
        let pending = directory.join(format!(".{alias}.next"));
        if fs::symlink_metadata(&pending).is_ok() {
            fs::remove_file(&pending)?;
        }
        std::os::unix::fs::symlink(primary, &pending)?;
        fs::rename(pending, entry)?;
    }
    Ok(())
}

/// Publish the second name after the primary executable is placed. An open Windows alias is retired by rename, then
/// removed when no longer open. Other hosts already have the relative link from preparation and do no work here.
pub fn publish_program_alias(directory: &Path, primary: &str, alias: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        // ---- Earlier aliases that no longer run ----
        let installed = program(directory, primary);
        let entry = program(directory, alias);
        let prefix = format!(".{alias}.old-");
        for earlier in fs::read_dir(directory)? {
            let earlier = earlier?;
            if earlier.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = fs::remove_file(earlier.path());
            }
        }

        // ---- A name already bound to this executable ----
        if entry.try_exists()? {
            let left = incan_std_primitives::file_status::FileStatus::of_path(&entry, true)?;
            let right = incan_std_primitives::file_status::FileStatus::of_path(&installed, true)?;
            if left.same_file(&right) {
                return Ok(());
            }
        }

        // ---- Prepare and publish the replacement name ----
        let pending = program(directory, &format!(".{alias}.next"));
        if pending.try_exists()? {
            fs::remove_file(&pending)?;
        }
        if fs::hard_link(&installed, &pending).is_err() {
            fs::copy(&installed, &pending)?;
        }
        if entry.try_exists()? {
            let aside = program(directory, &format!("{prefix}{}", std::process::id()));
            fs::rename(&entry, &aside)?;
            fs::rename(&pending, &entry)?;
            let _ = fs::remove_file(aside);
        } else {
            fs::rename(&pending, &entry)?;
        }
    }
    #[cfg(not(windows))]
    let _ = (directory, primary, alias);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{prepare_program_alias, program, publish_program_alias};

    /// Existing foreign names are refused; an admitted name follows replacement and preparation is repeatable.
    #[test]
    fn an_alias_follows_its_primary_and_refuses_a_foreign_file() -> Result<(), Box<dyn std::error::Error>> {
        let folder = crate::test_folder::TestFolder::new("program-alias")?;
        let primary = program(folder.path(), "incan");
        let alias = program(folder.path(), "oven");
        std::fs::write(&primary, "first")?;
        std::fs::write(&alias, "foreign")?;
        assert!(prepare_program_alias(folder.path(), "incan", "oven").is_err());
        assert_eq!(std::fs::read_to_string(&alias)?, "foreign");
        std::fs::remove_file(&alias)?;
        prepare_program_alias(folder.path(), "incan", "oven")?;
        std::fs::remove_file(&primary)?;
        std::fs::write(&primary, "second")?;
        publish_program_alias(folder.path(), "incan", "oven")?;
        assert_eq!(std::fs::read_to_string(&alias)?, "second");
        prepare_program_alias(folder.path(), "incan", "oven")?;
        Ok(())
    }
}
