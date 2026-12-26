//! The host's rules for search paths such as `PATH`: how one is split and joined.

use std::io;
use std::path::PathBuf;

/// The folders of a search path, in its order: divided at `:` on Unix and at `;` on Windows, where a folder in double
/// quotes may hold the separator and is returned without the quotes.
///
/// Empty and relative entries are kept as they are, so a caller can refuse them or pass over them. An empty search path
/// is one empty entry on every host.
pub fn split_search_path(search: &str) -> Vec<String> {
    std::env::split_paths(search)
        .map(|folder| folder.to_string_lossy().into_owned())
        .collect()
}

/// The search path that [`split_search_path`] divides into `folders` again. A folder that no entry can express is
/// refused: one that holds `:` on Unix, or a double quote on Windows.
pub fn join_search_path(folders: Vec<String>) -> io::Result<String> {
    let joined = std::env::join_paths(folders.iter().map(PathBuf::from))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    joined
        .into_string()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a search path is not Unicode"))
}

#[cfg(test)]
mod tests {
    use super::{join_search_path, split_search_path};
    use std::io::ErrorKind;

    /// The separator of this host, written out so that the test does not repeat the code it checks.
    const SEPARATOR: &str = if cfg!(windows) { ";" } else { ":" };

    /// Folders come back in their order, with empty and relative entries where they were.
    #[test]
    fn a_search_path_keeps_every_entry() -> std::io::Result<()> {
        let folders = ["/first", "", "relative", "/with space", ""].map(str::to_owned);
        let search = folders.join(SEPARATOR);
        assert_eq!(split_search_path(&search), folders);
        assert_eq!(join_search_path(folders.to_vec())?, search);
        assert_eq!(split_search_path(""), [""]);
        assert_eq!(split_search_path("/one"), ["/one"]);
        Ok(())
    }

    /// A folder that would be read back as something else is refused.
    #[test]
    fn a_folder_that_no_entry_can_express_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let folder = if cfg!(windows) { "C:\\a\"b" } else { "/a:b" };
        let refused = join_search_path(vec![folder.to_owned()])
            .err()
            .ok_or("the folder was joined")?;
        assert_eq!(refused.kind(), ErrorKind::InvalidInput);
        Ok(())
    }

    /// A drive's colon divides nothing, and a folder whose name holds the separator goes in quotes and comes out bare.
    #[cfg(windows)]
    #[test]
    fn windows_folders_survive_the_separator() -> std::io::Result<()> {
        let folders = [r"C:\Windows".to_owned(), r"D:\a;b".to_owned()];
        let search = join_search_path(folders.to_vec())?;
        assert_eq!(search, r#"C:\Windows;"D:\a;b""#);
        assert_eq!(split_search_path(&search), folders);
        Ok(())
    }
}
