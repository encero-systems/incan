//! Host facts for Oven's filesystem observations that a file status cannot carry: the physical volume a Darwin object
//! lives on, an entry's stored name on macOS and Windows, a Darwin volume's scratch directory and a Linux anonymous
//! inode's clock. The status itself is `FileStatus` from the standard primitives. RFC 005 excludes direct calls to
//! these unsafe Rust APIs; proof selection and witness lifetime stay in Incan.

use std::fs::File;
use std::io;

const NANOSECONDS: i64 = 1_000_000_000;

/// The physical volume of the followed object at `path` that a status observed as `device` and `inode`.
///
/// Darwin gives its real filesystem ID, or the verified boot snapshot's generation. A path that now names another
/// object, or a reply without a real filesystem ID, gives `darwin/unverified`, which cannot certify reuse. Every other
/// host gives no volume: there the device number is the identity.
pub fn followed_volume(path: &str, device: i64, inode: i64) -> String {
    #[cfg(target_os = "macos")]
    {
        let found = std::ffi::CString::new(path)
            .ok()
            .and_then(|path| darwin::volume(darwin::AttributeSource::Path(&path)));
        darwin::label(found, device, inode)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, device, inode);
        String::new()
    }
}

/// The physical volume of the open file a status observed as `device` and `inode`, under the rules of
/// [`followed_volume`].
pub fn opened_volume(file: &File, device: i64, inode: i64) -> String {
    #[cfg(target_os = "macos")]
    {
        darwin::label(darwin::volume(darwin::AttributeSource::File(file)), device, inode)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (file, device, inode);
        String::new()
    }
}

/// Join seconds and nanoseconds into nanoseconds since the Unix epoch. A time outside 1677 to 2262 does not fit and
/// becomes 0, which means "time unknown, do not trust a stamp".
pub fn timestamp_ns(seconds: i64, nanos: i64) -> i64 {
    seconds
        .checked_mul(NANOSECONDS)
        .and_then(|time| time.checked_add(nanos))
        .unwrap_or(0)
}

/// Read an entry's stored name and whether it is a regular file or a link, without following a final link, on macOS
/// and Windows. A case-insensitive lookup that finds the entry under another spelling returns the stored one; on
/// Windows that includes a short 8.3 name and a name whose final dots or spaces the path rules drop, and a junction is
/// a link. A missing entry, one below a path that is no directory, the root of a volume on Windows, and every other
/// host give no entry. A case-insensitive directory on another host can still find an entry under another spelling,
/// and only the directory's listing names the stored one.
pub fn named_entry(path: &str) -> io::Result<Option<(String, bool, bool)>> {
    #[cfg(target_os = "macos")]
    {
        match darwin::named_entry(path) {
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
            result => result,
        }
    }
    #[cfg(windows)]
    {
        windows::named_entry(std::path::Path::new(path))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        Ok(None)
    }
}

/// Open an anonymous inode in a Linux directory without changing the directory's membership. Return the actual device
/// and the older timestamp of that inode, or no witness when this directory cannot create one.
pub fn anonymous_input_clock(directory: &str) -> Option<(i64, i64)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

        let file = std::fs::OpenOptions::new()
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_TMPFILE | libc::O_EXCL)
            .open(directory)
            .ok()?;
        let info = file.metadata().ok()?;
        let modified = timestamp_ns(info.mtime(), info.mtime_nsec());
        let changed = timestamp_ns(info.ctime(), info.ctime_nsec());
        Some((info.dev().cast_signed(), modified.min(changed)))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = directory;
        None
    }
}

/// Ask macOS for scratch appropriate to the followed object's volume. The caller owns the returned directory.
pub fn volume_scratch(path: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        darwin::volume_scratch(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

#[cfg(windows)]
mod windows {
    //! The directory entry Windows finds for one path.

    use std::ffi::{OsStr, OsString, c_void};
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Path, Prefix};

    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    /// The bit of a reparse tag that marks a link: a symbolic link or a junction, not a cloud or compressed file.
    const NAME_SURROGATE: u32 = 0x2000_0000;
    const INVALID_HANDLE_VALUE: isize = -1;
    /// The answers that mean no such entry: file or path not found, a name Windows does not allow, a parent that is
    /// not a folder.
    const NO_ENTRY: [i32; 4] = [2, 3, 123, 267];

    /// `WIN32_FIND_DATAW`.
    #[repr(C)]
    struct FindData {
        attributes: u32,
        times: [u32; 6],
        size: [u32; 2],
        reparse_tag: u32,
        reserved: u32,
        name: [u16; 260],
        short_name: [u16; 14],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Read a file's entry in its folder, which keeps the name as the folder stores it.
        fn FindFirstFileW(name: *const u16, found: *mut FindData) -> *mut c_void;
        /// Close the search that read the entry.
        fn FindClose(search: *mut c_void) -> i32;
    }

    /// Return the last component's stored name, and whether it is a regular file or a link.
    pub(super) fn named_entry(path: &Path) -> io::Result<Option<(String, bool, bool)>> {
        let path = std::path::absolute(path)?;
        let Some(name) = path.file_name() else {
            return Ok(None);
        };
        // The search takes these as patterns, and no stored name contains one.
        if name
            .encode_wide()
            .any(|unit| "*?<>\"\0".encode_utf16().any(|pattern| pattern == unit))
        {
            return Ok(None);
        }
        let mut found = FindData {
            attributes: 0,
            times: [0; 6],
            size: [0; 2],
            reparse_tag: 0,
            reserved: 0,
            name: [0; 260],
            short_name: [0; 14],
        };
        let wide: Vec<u16> = verbatim(&path).encode_wide().chain([0]).collect();
        // SAFETY: the name ends in a zero and `found` has the layout the call fills.
        let search = unsafe { FindFirstFileW(wide.as_ptr(), &raw mut found) };
        if search.addr().cast_signed() == INVALID_HANDLE_VALUE {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(code) if NO_ENTRY.contains(&code) => Ok(None),
                _ => Err(error),
            };
        }
        // SAFETY: the call returned this search handle, which is closed once.
        unsafe { FindClose(search) };
        let length = found
            .name
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(found.name.len());
        let stored = OsString::from_wide(&found.name[..length])
            .into_string()
            .map_err(|name| io::Error::new(io::ErrorKind::InvalidData, format!("{name:?} is not valid Unicode")))?;
        let link = found.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && found.reparse_tag & NAME_SURROGATE != 0;
        let regular = !link && found.attributes & FILE_ATTRIBUTE_DIRECTORY == 0;
        Ok(Some((stored, regular, link)))
    }

    /// The verbatim spelling of an absolute path, which Windows takes at any length. The path went through the plain
    /// path rules already, so it names the same entry.
    fn verbatim(path: &Path) -> OsString {
        let mut components = path.components();
        let prefix = match components.next() {
            Some(Component::Prefix(prefix)) => prefix.kind(),
            _ => return path.as_os_str().to_owned(),
        };
        let mut spelled = match prefix {
            Prefix::Disk(disk) => OsString::from(format!(r"\\?\{}:", char::from(disk))),
            Prefix::UNC(server, share) => {
                let mut spelled = OsString::from(r"\\?\UNC\");
                spelled.push(server);
                spelled.push(OsStr::new(r"\"));
                spelled.push(share);
                spelled
            }
            _ => return path.as_os_str().to_owned(),
        };
        spelled.push(components.as_path());
        spelled
    }

    #[cfg(test)]
    mod tests {
        use super::{named_entry, verbatim};
        use std::path::Path;

        type TestResult = Result<(), Box<dyn std::error::Error>>;

        /// Other spellings give the stored name; a pattern, a missing entry and one below a file give none.
        #[test]
        fn another_spelling_gives_the_stored_name() -> TestResult {
            let directory = std::env::temp_dir().join(format!("incan-named-{}", std::process::id()));
            std::fs::create_dir_all(&directory)?;
            let result = cases(&directory);
            std::fs::remove_dir_all(&directory)?;
            result
        }

        /// The lookups, in a folder the caller removes.
        fn cases(directory: &Path) -> TestResult {
            let deep = directory.join("d".repeat(130)).join("e".repeat(130));
            std::fs::create_dir_all(&deep)?;
            let folder = Some(("Ordner Ä".to_owned(), false, false));
            let file = Some(("Loaf.toml".to_owned(), true, false));
            for parent in [directory, deep.as_path()] {
                std::fs::write(parent.join("Loaf.toml"), "")?;
                std::fs::create_dir(parent.join("Ordner Ä"))?;
                for asked in ["Loaf.toml", "loaf.TOML", "LOAF.TOML", "loaf.toml."] {
                    assert_eq!(named_entry(&parent.join(asked))?, file, "{asked}");
                }
                for asked in ["Ordner Ä", "ordner ä"] {
                    assert_eq!(named_entry(&parent.join(asked))?, folder, "{asked}");
                }
                for asked in [
                    "absent",
                    "loaf.*",
                    "loaf.tom?",
                    "loaf.toml/inner",
                    "absent/inner",
                    "a|b",
                    "loaf<",
                ] {
                    assert_eq!(named_entry(&parent.join(asked))?, None, "{asked}");
                }
            }
            assert_eq!(named_entry(&directory.canonicalize()?.join("loaf.toml"))?, file);
            assert_eq!(named_entry(Path::new(r"C:\"))?, None);
            Ok(())
        }

        /// A junction that every Windows has is a link, not a file.
        #[test]
        fn a_junction_is_a_link() -> TestResult {
            let drive = std::env::var("SystemDrive")?;
            let entry = named_entry(Path::new(&format!(r"{drive}\DOCUMENTS and settings")))?;
            assert_eq!(entry, Some(("Documents and Settings".to_owned(), false, true)));
            Ok(())
        }

        /// A short 8.3 name finds the entry and gives the stored one. A volume can be told to make none, and then there
        /// is nothing to ask for.
        #[test]
        fn a_short_name_gives_the_stored_name() -> TestResult {
            let drive = std::env::var("SystemDrive")?;
            let short = format!(r"{drive}\PROGRA~1");
            if std::fs::metadata(&short).is_ok() {
                let stored = named_entry(Path::new(&short))?.ok_or("the short name names nothing")?.0;
                assert!(!stored.contains('~'), "{stored}");
                assert!(std::fs::metadata(format!(r"{drive}\{stored}"))?.is_dir());
            }
            Ok(())
        }

        /// The long form of both kinds of absolute path; one that is verbatim already stays.
        #[test]
        fn an_absolute_path_has_a_verbatim_spelling() {
            for (path, spelled) in [
                (r"C:\a\b", r"\\?\C:\a\b"),
                (r"\\server\share\a", r"\\?\UNC\server\share\a"),
                (r"\\?\C:\a", r"\\?\C:\a"),
            ] {
                assert_eq!(verbatim(Path::new(path)), spelled);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod darwin {
    //! Darwin's documented object attributes, boot snapshot flags, and Foundation scratch lookup.

    use std::ffi::{CStr, CString};
    use std::fmt::Write as _;
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::sync::OnceLock;

    // sys/attr.h and getattrlist(2). The returned attribute set precedes the requested fields in wire order.
    const COMMON: u32 = 0x8000_0000 | 0x0200_0000 | 0x0002_0000 | 0x0000_0c00 | 0x0000_000a;
    const REAL_FSID: u32 = 0x80;
    const DIRECTORY_LENGTH: u32 = 0x20;
    const FILE_LENGTH: u32 = 0x200;
    const EXTENDED_COMMON: u32 = 0x20;
    const RETURNED: u32 = 0x8000_0000;
    const VOLUME_UUID: u32 = 0x8004_0000;
    // ATTR_CMN_NAME, ATTR_CMN_OBJTYPE, FSOPT_NOFOLLOW, and the VREG and VLNK object types. A name reply holds
    // 16 fixed bytes and a name of at most NAME_MAX UTF-8 code points, each up to 3 bytes, with its NUL.
    const NAME: u32 = 0x1;
    const OBJECT_TYPE: u32 = 0x8;
    const NO_FOLLOW: u32 = 0x1;
    const REGULAR: u32 = 1;
    const SYMBOLIC_LINK: u32 = 5;
    const NAMED_ENTRY_REPLY: usize = 16 + 255 * 3 + 1;
    /// The volume of an object whose real filesystem ID was not confirmed.
    const UNVERIFIED: &str = "darwin/unverified";

    // The SDK's statfs structure stores the two fsid_t words in native order.
    type Fsid = [u8; 8];
    type Snapshot = (Fsid, String);

    /// The device, inode and physical volume one attribute reply reports.
    type Volume = (i64, i64, String);

    /// Select the same attributes through either a path or an already opened file.
    pub(super) enum AttributeSource<'a> {
        Path(&'a CStr),
        File(&'a File),
    }

    /// The volume label for an object a status observed as `device` and `inode`: the reply's own volume when the
    /// reply describes that object, else the label that cannot certify reuse.
    pub(super) fn label(found: Option<Volume>, device: i64, inode: i64) -> String {
        match found {
            Some((found_device, found_inode, volume)) if found_device == device && found_inode == inode => volume,
            _ => UNVERIFIED.to_owned(),
        }
    }

    /// Query an object's device, inode and real FSID together, so the volume names the object the reply describes.
    /// A refused query or an incomplete reply gives none.
    pub(super) fn volume(source: AttributeSource<'_>) -> Option<Volume> {
        let data = attributes(
            source,
            [COMMON, 0, DIRECTORY_LENGTH, FILE_LENGTH, REAL_FSID],
            EXTENDED_COMMON,
        )
        .ok()?;
        decode_volume(&data)
    }

    /// Return the leaf's stored spelling and whether it is a regular file or a symbolic link.
    pub(super) fn named_entry(path: &str) -> io::Result<Option<(String, bool, bool)>> {
        // The reply holds its length, the name's attribute reference (offset from the reference, then length with
        // the terminating NUL) and the object type, in that order.
        let path = CString::new(path)?;
        let data = attributes::<NAMED_ENTRY_REPLY>(
            AttributeSource::Path(&path),
            [NAME | OBJECT_TYPE, 0, 0, 0, 0],
            NO_FOLLOW,
        )?;
        let length = usize::try_from(u32_at::<0>(&data)).map_err(io::Error::other)?;
        let offset = usize::try_from(u32_at::<4>(&data)).map_err(io::Error::other)?;
        let name_length = usize::try_from(u32_at::<8>(&data)).map_err(io::Error::other)?;
        let kind = u32_at::<12>(&data);
        let name = 4usize
            .checked_add(offset)
            .and_then(|start| Some((start, start.checked_add(name_length)?)))
            .and_then(|(start, end)| data.get(..length)?.get(start..end))
            .and_then(|bytes| CStr::from_bytes_with_nul(bytes).ok())
            .and_then(|name| name.to_str().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid named-entry attributes"))?;
        Ok(Some((name.to_owned(), kind == REGULAR, kind == SYMBOLIC_LINK)))
    }

    /// Decode only a complete reply for a regular file or a directory, with the length attribute of its vnode type.
    fn decode_volume(data: &[u8; 92]) -> Option<Volume> {
        if u32_at::<0>(data) != 92 || u32_at::<4>(data) != COMMON || u32_at::<20>(data) != REAL_FSID {
            return None;
        }
        match u32_at::<28>(data) {
            1 if u32_at::<16>(data) == FILE_LENGTH => (),
            2 if u32_at::<12>(data) == DIRECTORY_LENGTH => (),
            _ => return None,
        }
        let fsid: Fsid = data[84..92].try_into().ok()?;
        let volume = match boot_snapshot() {
            Some((root_fsid, generation)) if *root_fsid == fsid => generation.clone(),
            _ => format!("darwin/{:08x}{:08x}", u32_at::<84>(data), u32_at::<88>(data)),
        };
        Some((i64::from(u32_at::<24>(data)), i64_at(data, 68)?, volume))
    }

    /// Write a fixed-size attribute buffer using the public Darwin description and retain the OS error on refusal.
    fn attributes<const N: usize>(source: AttributeSource<'_>, fields: [u32; 5], options: u32) -> io::Result<[u8; N]> {
        let mut list = libc::attrlist {
            bitmapcount: 5,
            reserved: 0,
            commonattr: fields[0],
            volattr: fields[1],
            dirattr: fields[2],
            fileattr: fields[3],
            forkattr: fields[4],
        };
        let mut data = [0; N];
        // SAFETY: the source holds a terminated path or a live file descriptor, the attrlist has the SDK layout,
        // and the kernel writes at most N bytes.
        let result = unsafe {
            let list = (&raw mut list).cast();
            let buffer = data.as_mut_ptr().cast();
            match source {
                AttributeSource::Path(path) => libc::getattrlist(path.as_ptr(), list, buffer, N, options),
                AttributeSource::File(file) => libc::fgetattrlist(file.as_raw_fd(), list, buffer, N, options),
            }
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(data)
    }

    /// The mounted boot snapshot stays the root for this process. Verify the kernel's snapshot flag, the APFS
    /// volume type and the snapshot UUID. Compare its real FSID with each followed object before using its
    /// generation.
    fn boot_snapshot() -> Option<&'static Snapshot> {
        static ROOT: OnceLock<Option<Snapshot>> = OnceLock::new();
        ROOT.get_or_init(read_boot_snapshot).as_ref()
    }

    /// Read the root mount's snapshot flags and its independently returned volume generation.
    fn read_boot_snapshot() -> Option<Snapshot> {
        // MNT_SNAPSHOT is a visible flag in the macOS SDK's sys/mount.h.
        const REQUIRED_FLAGS: u32 = libc::MNT_ROOTFS as u32 | libc::MNT_RDONLY as u32 | 0x4000_0000;
        let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: the terminated root path and writable statfs buffer meet statfs's requirements.
        if unsafe { libc::statfs(c"/".as_ptr(), info.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: a successful statfs initialized the structure.
        let info = unsafe { info.assume_init() };
        if info.f_flags & REQUIRED_FLAGS != REQUIRED_FLAGS || info.f_fstypename[..5] != [97, 112, 102, 115, 0] {
            return None;
        }
        let uuid = attributes::<40>(AttributeSource::Path(c"/"), [RETURNED, VOLUME_UUID, 0, 0, 0], 0).ok()?;
        let bytes = &uuid[24..40];
        if u32_at::<0>(&uuid) != 40 || u32_at::<8>(&uuid) & 0x0004_0000 == 0 || bytes.iter().all(|&b| b == 0) {
            return None;
        }
        // SAFETY: Darwin's public fsid_t consists of two consecutive native-endian int32 values.
        let fsid = unsafe { std::mem::transmute::<libc::fsid_t, Fsid>(info.f_fsid) };
        let mut generation = String::from("snapshot/");
        for byte in bytes {
            write!(generation, "{byte:02x}").ok()?;
        }
        Some((fsid, generation))
    }

    /// Decode a native-endian integer from an attribute whose offset is fixed by the requested attribute mask.
    fn u32_at<const OFFSET: usize>(data: &[u8]) -> u32 {
        u32::from_ne_bytes([data[OFFSET], data[OFFSET + 1], data[OFFSET + 2], data[OFFSET + 3]])
    }

    /// Read an unaligned 64-bit field from the four-byte-aligned getattrlist wire layout.
    fn i64_at(data: &[u8], offset: usize) -> Option<i64> {
        Some(i64::from_ne_bytes(data.get(offset..offset + 8)?.try_into().ok()?))
    }

    type Object = *mut libc::c_void;
    type Selector = *const libc::c_void;

    #[link(name = "Foundation", kind = "framework")]
    #[link(name = "objc")]
    unsafe extern "C" {
        /// Resolve a registered public Objective-C class by its name.
        fn objc_getClass(name: *const libc::c_char) -> Object;
        /// Register the selector of a public Objective-C method.
        fn sel_registerName(name: *const libc::c_char) -> Selector;
        /// Dispatch an Objective-C method using the selected method's ABI.
        fn objc_msgSend();
    }

    /// Resolve a public Foundation selector before dispatch.
    unsafe fn selector(name: &CStr) -> Selector {
        // SAFETY: name is a terminated selector spelling.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    /// Create Foundation's item-replacement scratch for the object's volume, returning the path to its owner in
    /// Incan.
    pub(super) fn volume_scratch(path: &str) -> Option<String> {
        let path = fs_path(path)?;
        // SAFETY: each message uses the declared ABI of its public Foundation method. The autorelease pool remains
        // alive while the file URL and its filesystem representation are used.
        unsafe {
            let send: unsafe extern "C" fn(Object, Selector) -> Object = std::mem::transmute(objc_msgSend as *const ());
            let pool = send(objc_getClass(c"NSAutoreleasePool".as_ptr()), selector(c"new"));
            let result = replacement_path(&path, send);
            let drain: unsafe extern "C" fn(Object, Selector) = std::mem::transmute(objc_msgSend as *const ());
            drain(pool, selector(c"drain"));
            result
        }
    }

    /// Resolve symlinks before asking Foundation to choose the object's volume.
    fn fs_path(path: &str) -> Option<CString> {
        use std::os::unix::ffi::OsStrExt as _;

        let resolved = std::fs::canonicalize(path).ok()?;
        CString::new(resolved.as_os_str().as_bytes()).ok()
    }

    /// Call the public URL and scratch APIs with NSItemReplacementDirectory and NSUserDomainMask.
    unsafe fn replacement_path(path: &CStr, send: unsafe extern "C" fn(Object, Selector) -> Object) -> Option<String> {
        // SAFETY: these function pointer signatures match the public Objective-C methods selected below. The caller
        // holds the autorelease pool through the copy of the returned path.
        unsafe {
            let url: unsafe extern "C" fn(Object, Selector, *const libc::c_char, bool, Object) -> Object =
                std::mem::transmute(objc_msgSend as *const ());
            let target = url(
                objc_getClass(c"NSURL".as_ptr()),
                selector(c"fileURLWithFileSystemRepresentation:isDirectory:relativeToURL:"),
                path.as_ptr(),
                false,
                std::ptr::null_mut(),
            );
            let manager = send(objc_getClass(c"NSFileManager".as_ptr()), selector(c"defaultManager"));
            let replacement: unsafe extern "C" fn(Object, Selector, usize, usize, Object, bool, *mut Object) -> Object =
                std::mem::transmute(objc_msgSend as *const ());
            let scratch = replacement(
                manager,
                selector(c"URLForDirectory:inDomain:appropriateForURL:create:error:"),
                99, // NSItemReplacementDirectory
                1,  // NSUserDomainMask
                target,
                true,
                std::ptr::null_mut(),
            );
            let representation: unsafe extern "C" fn(Object, Selector) -> *const libc::c_char =
                std::mem::transmute(objc_msgSend as *const ());
            let name = representation(scratch, selector(c"fileSystemRepresentation"));
            if name.is_null() {
                return None;
            }
            let name = CStr::from_ptr(name);
            name.to_str().ok().map(str::to_owned)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::timestamp_ns;

    /// A time is joined exactly up to the last nanosecond that fits, and is 0 beyond it: also for the year 1601, which
    /// Windows gives a file with no time set.
    #[test]
    fn a_time_out_of_range_is_unknown() {
        assert_eq!(timestamp_ns(-1, 5), -999_999_995);
        assert_eq!(timestamp_ns(9_223_372_036, 854_775_807), i64::MAX);
        for (seconds, nanos) in [
            (-11_644_473_600, 0),
            (9_223_372_036, 854_775_808),
            (9_223_372_037, 0),
            (i64::MIN, 0),
        ] {
            assert_eq!(timestamp_ns(seconds, nanos), 0, "{seconds} {nanos}");
        }
    }
}
