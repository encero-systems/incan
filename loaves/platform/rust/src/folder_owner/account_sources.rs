//! Whether every account source of the host is local, so that a walk of its account list meets every account. A
//! directory service (SSSD, LDAP, NIS, Active Directory) may answer lookups of accounts it does not list; on a host
//! that has one, a walk that finds no other account in a group proves nothing.
//!
//! On Linux and the other Unix hosts the `passwd` and `group` lines of `/etc/nsswitch.conf` name the sources; on macOS
//! the search path of Directory Services' authentication node does, read with the public OpenDirectory framework. The
//! answer is read once per process, which in a resident engine keeps it as [`super::group_members`] says. A C library
//! that reads no `nsswitch.conf` (musl) asks the `nscd` socket for accounts it does not list, so there the sources are
//! local only where that socket is absent.

use std::sync::OnceLock;

/// The answer this process read.
static LOCAL: OnceLock<bool> = OnceLock::new();

/// Whether every account source of this host is local. A source that cannot be read is not.
pub(super) fn sources_are_local() -> bool {
    *LOCAL.get_or_init(read_sources)
}

/// [`sources_are_local`], read from the host.
#[cfg(target_os = "macos")]
fn read_sources() -> bool {
    search_path::nodes().is_ok_and(|nodes| local_search_path(&nodes))
}

/// [`sources_are_local`], read from the host.
#[cfg(not(any(target_os = "macos", target_env = "musl")))]
fn read_sources() -> bool {
    use std::path::Path;
    local_in_file(
        Path::new("/etc/nsswitch.conf"),
        Path::new("/etc/passwd"),
        Path::new("/etc/group"),
    )
}

/// [`sources_are_local`], read from the host: musl reads only the files, and asks `nscd` for any account they lack.
#[cfg(target_env = "musl")]
fn read_sources() -> bool {
    std::fs::symlink_metadata("/var/run/nscd/socket").is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// The sources of the C library's name service that read the host's own files. `compat` also reads a directory
/// service for each `+` line of its file, which [`local_sources`] checks.
#[cfg(any(not(target_os = "macos"), test))]
const LOCAL_SOURCES: [&str; 5] = ["files", "compat", "systemd", "altfiles", "db"];

/// The databases whose sources name accounts and groups, with the files `compat` reads for them.
#[cfg(any(not(target_os = "macos"), test))]
const DATABASES: [&str; 2] = ["passwd", "group"];

/// Whether the name service configuration at `path` names only local sources for accounts and groups, with the
/// account file `accounts` and group file `groups` that `compat` reads. A missing configuration leaves each database to
/// the C library's default, which may be `compat`; a configuration that cannot be read is not local.
#[cfg(any(not(target_os = "macos"), test))]
fn local_in_file(path: &std::path::Path, accounts: &std::path::Path, groups: &std::path::Path) -> bool {
    let compat_local = |database: &str| !has_plus_line(if database == "passwd" { accounts } else { groups });
    match std::fs::read_to_string(path) {
        Ok(text) => local_sources(&text, compat_local),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => local_sources("", compat_local),
        Err(_) => false,
    }
}

/// Whether the account or group file at `path` holds a line that begins with `+`, which `compat` looks up in a
/// directory service. A file that cannot be read may hold one.
#[cfg(any(not(target_os = "macos"), test))]
fn has_plus_line(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path).map_or(true, |text| text.lines().any(|line| line.starts_with('+')))
}

/// Whether the name service configuration `text` names only local sources on its `passwd` and `group` lines, the
/// database names read without regard to case. A `compat` source is local only where `compat_local` says its file for
/// that database (`passwd` or `group`) holds no `+` line. A database without a line keeps the C library's default,
/// which may be `compat`, and is judged as `compat`. The actions in brackets (`[NOTFOUND=return]`) are not sources, and
/// a source written against one (`[NOTFOUND=return]ldap`) still is; a line that names no source, or leaves a bracket
/// open, cannot be read and is not local.
#[cfg(any(not(target_os = "macos"), test))]
fn local_sources(text: &str, compat_local: impl Fn(&str) -> bool) -> bool {
    let mut named_databases = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let Some((database, sources)) = line.split_once(':') else {
            continue;
        };
        let Some(database) = DATABASES
            .iter()
            .find(|known| known.eq_ignore_ascii_case(database.trim()))
        else {
            continue;
        };
        named_databases.push(*database);
        let Some(sources) = without_actions(sources) else {
            return false;
        };
        let mut named = 0;
        for word in sources.split_whitespace() {
            if !LOCAL_SOURCES.contains(&word) || (word == "compat" && !compat_local(database)) {
                return false;
            }
            named += 1;
        }
        if named == 0 {
            return false;
        }
    }
    DATABASES
        .iter()
        .all(|database| named_databases.contains(database) || compat_local(database))
}

/// The sources of a configuration line with each bracketed action replaced by a space; none where a bracket is left
/// open or closed without one.
#[cfg(any(not(target_os = "macos"), test))]
fn without_actions(sources: &str) -> Option<String> {
    let mut kept = String::with_capacity(sources.len());
    let mut in_action = false;
    for character in sources.chars() {
        match (character, in_action) {
            ('[', false) => in_action = true,
            (']', true) => {
                in_action = false;
                kept.push(' ');
            }
            ('[' | ']', _) => return None,
            (_, true) => {}
            (character, false) => kept.push(character),
        }
    }
    (!in_action).then_some(kept)
}

/// Whether the authentication search path `nodes` holds only local nodes: the local directory (`/Local/...`) and the
/// host's own flat files (`/BSD/local`). An empty search path is not read as local.
#[cfg(any(target_os = "macos", test))]
fn local_search_path(nodes: &[String]) -> bool {
    !nodes.is_empty()
        && nodes
            .iter()
            .all(|node| node.starts_with("/Local/") || node == "/BSD/local")
}

/// The search path of Directory Services' authentication node, read with OpenDirectory's public C routines
/// (`CFOpenDirectory`).
#[cfg(target_os = "macos")]
mod search_path {
    use std::ffi::{c_char, c_void};
    use std::io;

    /// A Core Foundation object.
    type Object = *const c_void;

    /// The node that every authentication and account lookup searches.
    const AUTHENTICATION_NODE: u32 = 0x2201;
    /// `kCFStringEncodingUTF8`.
    const UTF8: u32 = 0x0800_0100;
    /// The longest node name read.
    const NAME_BUFFER: usize = 1024;

    #[link(name = "OpenDirectory", kind = "framework")]
    unsafe extern "C" {
        /// The default session of Directory Services.
        static kODSessionDefault: Object;
        /// A new reference to the node of `node_type`; null with `error` set on failure.
        fn ODNodeCreateWithNodeType(allocator: Object, session: Object, node_type: u32, error: *mut Object) -> Object;
        /// A new array of the names of the nodes `node` searches; null with `error` set on failure.
        fn ODNodeCopySubnodeNames(node: Object, error: *mut Object) -> Object;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        /// The number of values in an array.
        fn CFArrayGetCount(array: Object) -> isize;
        /// The value at `index` of an array, not retained.
        fn CFArrayGetValueAtIndex(array: Object, index: isize) -> Object;
        /// Writes a string into `buffer` as terminated text in `encoding`; nonzero on success.
        fn CFStringGetCString(string: Object, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        /// Releases a reference this code owns.
        fn CFRelease(object: Object);
    }

    /// A reference this code owns, released when dropped; an error reference is released too.
    struct Owned(Object);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a non-null owned reference from a Create or Copy routine, released once.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    /// The names of the nodes on the authentication search path, in order.
    pub(super) fn nodes() -> io::Result<Vec<String>> {
        let mut error: Object = std::ptr::null();
        // SAFETY: the default session is a valid session reference; `error` is writable.
        let node = Owned(unsafe {
            ODNodeCreateWithNodeType(std::ptr::null(), kODSessionDefault, AUTHENTICATION_NODE, &mut error)
        });
        let _error = Owned(error);
        if node.0.is_null() {
            return Err(unread("the authentication node cannot be opened"));
        }
        let mut error: Object = std::ptr::null();
        // SAFETY: `node` is a live node reference; `error` is writable.
        let names = Owned(unsafe { ODNodeCopySubnodeNames(node.0, &mut error) });
        let _error = Owned(error);
        if names.0.is_null() {
            return Err(unread("the authentication search path cannot be read"));
        }
        // SAFETY: `names` is a live array.
        let count = unsafe { CFArrayGetCount(names.0) };
        let mut nodes = Vec::with_capacity(usize::try_from(count).unwrap_or_default());
        for index in 0..count {
            // SAFETY: `index` is inside the array, whose values are strings that live as long as it does.
            let name = unsafe { CFArrayGetValueAtIndex(names.0, index) };
            let mut buffer = [0 as c_char; NAME_BUFFER];
            // SAFETY: `name` is a string and `buffer` holds `NAME_BUFFER` writable bytes.
            if unsafe { CFStringGetCString(name, buffer.as_mut_ptr(), NAME_BUFFER as isize, UTF8) } == 0 {
                return Err(unread("a node name on the authentication search path cannot be read"));
            }
            // SAFETY: on success the buffer holds terminated text.
            nodes.push(unsafe { super::super::group_members::text(buffer.as_ptr()) });
        }
        Ok(nodes)
    }

    /// The error of a search path that cannot be read.
    fn unread(what: &str) -> io::Error {
        io::Error::other(what.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{local_in_file, local_search_path, local_sources};
    use crate::folder_owner::tests::{TestResult, in_fresh};

    /// Files alone, with the systemd source and the actions between sources, are local; a directory service anywhere
    /// on the account or group line is not; other databases do not count.
    #[test]
    fn a_configuration_naming_a_directory_service_is_not_local() {
        let no_plus = |_: &str| true;
        assert!(local_sources("passwd: files\ngroup: files\n", no_plus));
        assert!(local_sources(
            "# comment\npasswd:  files systemd\ngroup: files [SUCCESS=merge] systemd\n",
            no_plus
        ));
        assert!(local_sources(
            "passwd: files\nhosts: files dns\nnetgroup: nis\n",
            no_plus
        ));
        assert!(local_sources("", no_plus));
        assert!(!local_sources("passwd: files sss\ngroup: files sss\n", no_plus));
        assert!(!local_sources(
            "passwd: files\ngroup: files ldap # directory groups\n",
            no_plus
        ));
        assert!(!local_sources("passwd: [NOTFOUND=return] winbind\n", no_plus));
        assert!(!local_sources("passwd:\n", no_plus));
        assert!(!local_sources("passwd: files [NOTFOUND=return\n", no_plus));
        assert!(!local_sources(
            "passwd: files [NOTFOUND=return]ldap\ngroup: files\n",
            no_plus
        ));
        assert!(!local_sources(
            "passwd: files [ NOTFOUND=return ]ldap [x=y]\ngroup: files\n",
            no_plus
        ));
        assert!(!local_sources("PASSWD: files sss\ngroup: files\n", no_plus));
        assert!(!local_sources("passwd: files ]\ngroup: files\n", no_plus));
    }

    /// `compat` is local where its file holds no `+` line, for the account and the group database each, whatever a
    /// `_compat` line says.
    #[test]
    fn compat_is_local_only_without_a_plus_line() {
        let text = "passwd: compat\ngroup: compat\npasswd_compat: nis\n";
        assert!(local_sources(text, |_| true));
        assert!(!local_sources(text, |database| database != "group"));
        assert!(!local_sources(text, |database| database != "passwd"));
        assert!(local_sources("passwd: files\ngroup: files\n", |_| false));
        // A database without a line keeps the default, which may be `compat`.
        assert!(local_sources("passwd: files\n", |_| true));
        assert!(!local_sources("passwd: files\n", |database| database != "group"));
        assert!(!local_sources("hosts: files dns\n", |database| database != "passwd"));
    }

    /// A missing configuration is the C library's default, local where its files hold no `+` line; one that cannot be
    /// read is not. `compat` reads the account and group files: a `+` line in either, or a file that cannot be read, is
    /// not local.
    #[test]
    fn a_missing_configuration_is_local_and_an_unreadable_one_is_not() -> TestResult {
        in_fresh("nsswitch", |root, _| {
            let accounts = root.join("passwd");
            let groups = root.join("group");
            std::fs::write(
                &accounts,
                "root:x:0:0::/root:/bin/sh\nalice:x:1000:1000::/home/alice:/bin/sh\n",
            )?;
            std::fs::write(&groups, "root:x:0:\nalice:x:1000:\n")?;
            let local = |named: &std::path::Path| local_in_file(named, &accounts, &groups);
            assert!(local(&root.join("absent.conf")));
            // A folder in its place cannot be read as text, whoever runs the test.
            assert!(!local(root));
            let named = root.join("nsswitch.conf");
            std::fs::write(&named, "passwd: files\ngroup: files\n")?;
            assert!(local(&named));
            std::fs::write(&named, "passwd: files sss\ngroup: files sss\n")?;
            assert!(!local(&named));
            std::fs::write(&named, "passwd: compat\ngroup: compat\n")?;
            assert!(local(&named));
            std::fs::write(&groups, "root:x:0:\n+\n")?;
            assert!(!local(&named));
            std::fs::write(&groups, "root:x:0:\n")?;
            std::fs::write(&accounts, "root:x:0:0::/root:/bin/sh\n+@staff::::::\n")?;
            assert!(!local(&named));
            // Without a configuration the default may be `compat`, which reads the `+` line too.
            assert!(!local(&root.join("absent.conf")));
            std::fs::remove_file(&accounts)?;
            assert!(!local(&named));
            Ok(())
        })
    }

    /// Only local Directory Services nodes make a local search path.
    #[test]
    fn a_search_path_with_a_network_node_is_not_local() {
        assert!(local_search_path(&["/Local/Default".to_owned()]));
        assert!(local_search_path(&[
            "/Local/Default".to_owned(),
            "/BSD/local".to_owned()
        ]));
        assert!(!local_search_path(&[
            "/Local/Default".to_owned(),
            "/LDAPv3/ldap.example.com".to_owned()
        ]));
        assert!(!local_search_path(
            &["/Active Directory/EXAMPLE/All Domains".to_owned()]
        ));
        assert!(!local_search_path(&[]));
    }

    /// The authentication search path of this Mac can be read, and starts with the local directory.
    #[cfg(target_os = "macos")]
    #[test]
    fn this_macs_search_path_is_read() -> Result<(), std::io::Error> {
        let nodes = super::search_path::nodes()?;
        assert_eq!(nodes.first().map(String::as_str), Some("/Local/Default"));
        Ok(())
    }
}
