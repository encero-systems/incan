//! Copy compiler record values from verified baked Loaf publications (RFC 179).
//!
//! The frontend owns the record models and digests. This module copies the publisher's exact values.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use incan_frontend::library_manifest::{
    capabilities::CapabilityCatalog,
    compiler_records::{RecordContentVerification, RecordFamily},
    fact_set::{LibraryPublicationHeader, PublishedFactSet},
};
use internal_models_native::library_fact_archive::FactExport;
use sha2::{Digest, Sha256};

mod signature_pack;
use signature_pack::SignaturePack;
mod body_report;
pub(crate) use body_report::report as body_report;

/// Register the linked Incan contributor codec before reading or exporting compiler records. CLI dispatch and
/// in-process callers share this setup; the frontend retains the first callback pair for the process.
pub(crate) fn install_contributor_codec() {
    incan_frontend::library_manifest::capabilities::install_codec(
        |value| {
            internal_models::encode_compiler_contributors(&internal_models::CompilerContributors {
                profile: value.profile,
                scope: value.scope,
                vocabulary: value.vocabulary,
                operations: value.operations,
            })
        },
        |bytes| {
            let facts = internal_models::decode_compiler_contributors(&bytes.to_vec())?;
            Ok(incan_frontend::library_manifest::capabilities::Contributors {
                profile: facts.profile,
                scope: facts.scope,
                vocabulary: facts.vocabulary,
                operations: facts.operations,
            })
        },
    );
}

/// Report whether every selected library is present in the record forms this driver writes. This is the descriptor
/// handoff boundary used before a different compiler reads seed-prepared publications. No record payload is decoded;
/// a form miss asks its caller to prepare the unit with the reading compiler through the normal producer keys.
pub(crate) fn library_forms(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("usage: incan-rustc-driver --library-forms UNIT".into());
    };
    let unit = incan_driver::unit::UnitDescription::read(Path::new(path)).map_err(|error| error.message)?;
    let mut seen = BTreeSet::new();
    for loaf in &unit.loaves {
        if !seen.insert((loaf.dir.as_path(), loaf.name.as_str())) {
            continue;
        }
        let manifest = loaf
            .dir
            .join(format!("{}.incnlib", incan_loaf_names::artifact_stem(&loaf.name)));
        // An ambient but unused standard package need not have an artifact; the checker owns its demand.
        if !manifest.is_file() {
            continue;
        }
        if !internal_models_native::library_fact_archive::publication_is_current(&manifest)? {
            println!("absent");
            return Ok(());
        }
    }
    println!("current");
    Ok(())
}

/// Return the checked registry projection to the Oven inspection command that selected its library.
pub(crate) fn registry(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("usage: incan-rustc-driver --library-registry PATH".into());
    };
    let registry = incan_frontend::library_manifest::compiler_records::read_registry_metadata(Path::new(path))?;
    println!("{}", serde_json::to_string(&registry)?);
    Ok(())
}

/// Print the actual admitted library, declaration and optional documentation records in COMIC.
pub(crate) fn facts(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use internal_models_native::library_declaration_rows::{LibraryDeclarationKind, inspect_library_declaration};
    use internal_models_native::library_documentation::{documentation_anchor, inspect_library_documentation};
    use internal_models_native::library_metadata::inspect_library_metadata;

    let docs = arguments.last().is_some_and(|argument| argument == "--docs");
    let operands = &arguments[..arguments.len() - usize::from(docs)];
    let (path, selected) = match operands {
        [path] => (path, None),
        [path, name] => (path, Some(name.as_str())),
        _ => return Err("usage: incan-rustc-driver --library-facts PATH [DECLARATION] [--docs]".into()),
    };
    let (mut set, marker) = PublishedFactSet::from_publication(Path::new(path))?;
    let selected_key = selected
        .map(|name| incan_frontend::library_manifest::select_rust_declaration(&mut set, &marker.name, name))
        .transpose()?
        .flatten();
    let address = selected.map(|name| format!("{:x}", Sha256::digest(name.as_bytes())));
    let keys = set
        .keys()
        .filter(|key| {
            let family = key.split('/').next().unwrap_or_default();
            (selected.is_none() && family == RecordFamily::Metadata.as_str())
                || (docs && family == RecordFamily::Documentation.as_str())
                || (LibraryDeclarationKind::from_name(family).is_some()
                    && selected_key.as_deref().map_or_else(
                        || {
                            address
                                .as_deref()
                                .is_none_or(|address| key.rsplit('/').next() == Some(address))
                        },
                        |selected| *key == selected,
                    ))
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut records = Vec::new();
    let mut found = false;
    for key in keys {
        let value = set
            .read(&key)?
            .ok_or_else(|| format!("missing library record `{key}`"))?;
        let family = key
            .split('/')
            .next()
            .ok_or_else(|| format!("malformed library record `{key}`"))?;
        if family == RecordFamily::Metadata.as_str() {
            records.insert(0, inspect_library_metadata(&value, &key)?);
        } else if family == RecordFamily::Documentation.as_str() {
            let documentation = inspect_library_documentation(&value, &key)?;
            if let Some(selected) = selected {
                let anchor = documentation_anchor(&documentation.1)?;
                if anchor != selected && anchor.rsplit("::").next() != Some(selected) {
                    continue;
                }
            }
            records.push(documentation);
        } else if let Some(kind) = LibraryDeclarationKind::from_name(family) {
            records.push(inspect_library_declaration(kind, &key, &value)?);
            found = true;
        }
    }
    if let Some(selected) = selected
        && !found
    {
        return Err(format!("library `{}` has no declaration named `{selected}`", marker.name).into());
    }
    print!("{}", internal_models_native::render_compiler_facts(&records)?);
    Ok(())
}

/// Copy the exact baked records of every standard Loaf below `loaves` into the portable record export.
pub(crate) fn export(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [installed, output] = arguments else {
        return Err("usage: incan-rustc-driver --compiler-records INSTALLED OUTPUT".into());
    };
    let installed = Path::new(installed);
    let output = Path::new(output);
    addressable_output(output, std::path::MAIN_SEPARATOR)?;
    match output.symlink_metadata() {
        Ok(_) => return Err(format!("compiler-record export already exists: {}", output.display()).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".compiler-records-")
        .tempdir_in(parent)?;
    build_export(installed, staging.path())?;
    publish_export(staging.path(), output)?;
    let _ = staging.keep();
    Ok(())
}

/// Refuse a destination Windows cannot address by its plain spelling, such as `out.`, which the publish would resolve
/// to another name (`out`), or a name that is not valid Unicode, which the compiler cannot read back. The path
/// helper owns both rules; where `separator` is `/` every name is accepted.
fn addressable_output(output: &Path, separator: char) -> io::Result<()> {
    incan_loaf_names::path_spelling::check_addressable(output, separator)
        .map_err(|refusal| io::Error::new(io::ErrorKind::InvalidInput, refusal))
}

/// Build all selected objects and their index inside the unpublished export directory.
fn build_export(installed: &Path, output: &Path) -> Result<(), Box<dyn std::error::Error>> {
    // ---- Inventory: selected manifests and one shared membership roster ----
    fs::create_dir_all(output.join("objects"))?;
    let mut manifests = manifest_paths(installed)?;
    manifests.sort();
    let mut records = Vec::new();
    let mut catalogs = BTreeMap::<String, CapabilityCatalog>::new();
    let mut sharing = SignaturePack::select(installed)?;

    // ---- Objects: verified library values and their profile catalogs ----
    for path in manifests {
        let marker = fs::read(&path)?;
        let manifest_digest = format!("{:x}", Sha256::digest(&marker));
        let name = LibraryPublicationHeader::decode(&marker)?.name;
        let directory = path
            .parent()
            .ok_or_else(|| format!("manifest has no directory: {}", path.display()))?;
        let scope = incan_frontend::library_manifest::record_scope::record_scope(directory)?;
        let profile = scope.namespace.as_ref();
        let catalog = scope.standard.then(|| catalogs.entry(profile.to_owned()).or_default());
        export_manifest(
            output,
            profile,
            &path,
            &manifest_digest,
            &name,
            &mut records,
            catalog,
            sharing.as_mut(),
        )?;
    }

    // ---- Publication: finish signatures and encode the complete typed roster ----
    if let Some(sharing) = sharing {
        sharing.finish()?;
    }
    for (profile, catalog) in catalogs {
        let (key, value) = catalog.encode(&profile)?;
        write_object(output, key, &value, &mut records)?;
    }
    records.sort_by(|left, right| left.key.cmp(&right.key));
    let encoded = internal_models::encode_compiler_export(&records)?;
    fs::write(output.join("index.crumb"), encoded)?;
    Ok(())
}

/// Publish the completed tree without replacing a destination another invocation has claimed.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn publish_export(staged: &Path, output: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let from = CString::new(staged.as_os_str().as_bytes())?;
    let to = CString::new(output.as_os_str().as_bytes())?;
    // Both paths are live C strings. The exclusive flag makes an existing destination a refusal.
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Windows errors of a move that a handle held open by another process refuses for a moment: access denied (5) for a
/// file open inside the staged tree, a sharing violation (32) for a process whose working folder is the staged tree.
/// A scanner or indexer that opens a fresh file causes them too. No other error is retried.
#[cfg(target_os = "windows")]
const TRANSIENT_MOVE_ERRORS: [i32; 2] = [5, 32];
/// Moves tried before a transient refusal is returned: enough to outlast a scanner's brief look, bounded so that a
/// handle held for good fails the export within about half a second.
#[cfg(target_os = "windows")]
const PUBLISH_ATTEMPTS: u32 = 10;
/// The pause between two moves after a transient refusal.
#[cfg(target_os = "windows")]
const PUBLISH_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

/// Publish the completed tree without replacing a destination another invocation has claimed.
///
/// A plain rename is not exclusive on Windows: it replaces an empty directory and a file. `MoveFileExW` without
/// flags refuses every existing destination, and Rust reports that refusal as `AlreadyExists`. Both paths are passed
/// in verbatim form, so a path of any length moves as it did through `fs::rename`. A refusal in
/// [`TRANSIENT_MOVE_ERRORS`] is tried again, at most [`PUBLISH_ATTEMPTS`] times in all; the operating system's error
/// is returned unchanged.
#[cfg(target_os = "windows")]
fn publish_export(staged: &Path, output: &Path) -> io::Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Move a file or directory to a free name; with no flags an existing destination is refused.
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let from = wide_path(staged)?;
    let to = wide_path(output)?;
    let mut attempt = 1;
    loop {
        // SAFETY: both are live, zero-terminated UTF-16 paths; flags 0 neither replaces nor copies across volumes.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        let transient = error
            .raw_os_error()
            .is_some_and(|code| TRANSIENT_MOVE_ERRORS.contains(&code));
        if !transient || attempt == PUBLISH_ATTEMPTS {
            return Err(error);
        }
        attempt += 1;
        std::thread::sleep(PUBLISH_PAUSE);
    }
}

/// Encode a path as the zero-terminated, verbatim UTF-16 text a wide Windows call reads.
///
/// `std::path::absolute` applies the host's own rule for separators and dot components and resolves no link.
#[cfg(target_os = "windows")]
fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;

    if path.as_os_str().encode_wide().any(|unit| unit == 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("path contains a zero character: {}", path.display()),
        ));
    }
    let absolute = std::path::absolute(path)?;
    let mut wide = verbatim_units(&absolute.as_os_str().encode_wide().collect::<Vec<_>>());
    wide.push(0);
    Ok(wide)
}

/// Give an absolute Windows path its verbatim form: `\\?\` before a drive path, `\\?\UNC\` in place of a network
/// path's leading `\\`, and a verbatim or device path unchanged. Works on UTF-16 units, so no name is lost.
#[cfg(any(target_os = "windows", test))]
fn verbatim_units(absolute: &[u16]) -> Vec<u16> {
    const SEPARATOR: u16 = b'\\' as u16;
    let verbatim = [SEPARATOR, SEPARATOR, u16::from(b'?'), SEPARATOR];
    let device = [SEPARATOR, SEPARATOR, u16::from(b'.'), SEPARATOR];
    if absolute.starts_with(&verbatim) || absolute.starts_with(&device) {
        return absolute.to_vec();
    }
    let (prefix, rest) = match absolute.strip_prefix(&[SEPARATOR, SEPARATOR]) {
        Some(rest) => (r"\\?\UNC\", rest),
        None => (r"\\?\", absolute),
    };
    prefix.encode_utf16().chain(rest.iter().copied()).collect()
}

#[cfg(test)]
mod export_tests {
    use super::{addressable_output, export, fs, install_contributor_codec, io, publish_export, verbatim_units};

    /// A failed export leaves the requested destination free for a retry, and a publish never replaces a competitor.
    #[test]
    fn compiler_record_export_is_retryable_and_exclusive() -> Result<(), Box<dyn std::error::Error>> {
        install_contributor_codec();
        let parent = tempfile::tempdir()?;
        let installed = parent.path().join("installed");
        let output = parent.path().join("export");
        fs::create_dir(&installed)?;
        let malformed = installed.join("malformed.incnlib");
        fs::write(&malformed, b"not a library manifest")?;
        let arguments = [
            installed.to_string_lossy().into_owned(),
            output.to_string_lossy().into_owned(),
        ];
        assert!(export(&arguments).is_err());
        assert!(!output.exists());
        assert_eq!(fs::read_dir(parent.path())?.count(), 1);
        verify_digest_gates(&malformed, &arguments, &output)?;
        export(&arguments)?;
        let encoded = fs::read(output.join("index.crumb"))?;
        assert!(!internal_models::decode_compiler_export(&encoded)?.is_empty());
        let mut obsolete = arguments.to_vec();
        obsolete.push("--crumb-index".into());
        let refusal = export(&obsolete).err().ok_or("obsolete index flag was accepted")?;
        assert!(refusal.to_string().starts_with("usage:"));
        assert!(!output.join("index.json").exists());
        verify_registry_namespace(parent.path())?;
        verify_exclusive_publish(parent.path())
    }

    /// One registry library keeps its entry namespace and cannot change the standard contribution roster.
    fn verify_registry_namespace(parent: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        use incan_frontend::library_manifest::{LibraryManifest, capabilities};
        use std::collections::BTreeSet;

        let installed = parent.join("scoped-installation");
        for relative in ["loaves/probe/release", "registry/entries/sha256-producer/artifacts"] {
            let directory = installed.join(relative);
            fs::create_dir_all(&directory)?;
            let library = LibraryManifest::from_checked_exports("probe", "0.1.0", &[]);
            library.write_checked_interface(&directory.join("probe.incnlib"))?;
        }
        let output = parent.join("scoped-export");
        export(&[
            installed.to_string_lossy().into_owned(),
            output.to_string_lossy().into_owned(),
        ])?;
        let members = internal_models::decode_compiler_export(&fs::read(output.join("index.crumb"))?)?;
        assert!(
            members
                .iter()
                .any(|row| row.key.starts_with("loaf/registry-sha256-producer/probe/metadata/"))
        );
        assert!(
            members
                .iter()
                .any(|row| row.key.starts_with("loaf/release/probe/metadata/"))
        );
        let roster = BTreeSet::from(["probe".to_owned()]);
        let expected = capabilities::key("release", &roster);
        let catalogs: Vec<_> = members
            .iter()
            .filter(|row| row.key.contains("/@compiler/capabilities/"))
            .collect();
        assert_eq!(catalogs.len(), 1);
        assert_eq!(catalogs[0].key, expected);
        Ok(())
    }

    /// Every existing destination is refused and left as it was: an empty directory, a file and a directory with
    /// content. A path with a zero character is invalid input. Only a free name receives the staged tree.
    fn verify_exclusive_publish(parent: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        let staged = parent.join("staged");
        fs::create_dir(&staged)?;
        fs::write(staged.join("index.crumb"), b"staged")?;
        let empty = parent.join("empty");
        fs::create_dir(&empty)?;
        let file = parent.join("file");
        fs::write(&file, b"competitor")?;
        let filled = parent.join("filled");
        fs::create_dir(&filled)?;
        fs::write(filled.join("index.crumb"), b"competitor")?;
        for competitor in [&empty, &file, &filled] {
            let error = publish_export(&staged, competitor)
                .err()
                .ok_or_else(|| format!("publish replaced {}", competitor.display()))?;
            assert_eq!(
                error.kind(),
                io::ErrorKind::AlreadyExists,
                "{}: {error}",
                competitor.display()
            );
        }
        assert_eq!(fs::read(staged.join("index.crumb"))?, b"staged");
        assert_eq!(fs::read_dir(&empty)?.count(), 0);
        assert_eq!(fs::read(&file)?, b"competitor");
        assert_eq!(fs::read_dir(&filled)?.count(), 1);
        assert_eq!(fs::read(filled.join("index.crumb"))?, b"competitor");
        let zero = publish_export(&staged, &parent.join("free\0name"))
            .err()
            .ok_or("publish accepted a path with a zero character")?;
        assert_eq!(zero.kind(), io::ErrorKind::InvalidInput);
        let free = parent.join("free");
        publish_export(&staged, &free)?;
        assert!(!staged.exists());
        assert_eq!(fs::read(free.join("index.crumb"))?, b"staged");
        Ok(())
    }

    /// A destination Windows would resolve to another name, or one that is not valid Unicode, is refused before any
    /// work with the path helper's reason; a plain name is accepted, and a host whose separator is `/` accepts all.
    #[test]
    fn a_destination_windows_cannot_address_is_refused() {
        for name in [r"C:\work\out.", r"C:\work\out ", r"C:\work\nul", r"C:\work.\out"] {
            let error = addressable_output(std::path::Path::new(name), '\\')
                .err()
                .unwrap_or_else(|| panic!("{name} was accepted"));
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{name}");
            assert!(error.to_string().contains("no plain spelling"), "{name}: {error}");
            assert!(addressable_output(std::path::Path::new(name), '/').is_ok(), "{name}");
        }
        #[cfg(unix)]
        let not_unicode = {
            use std::os::unix::ffi::OsStrExt;
            std::path::Path::new(std::ffi::OsStr::from_bytes(b"work/a\xffb/out")).to_path_buf()
        };
        #[cfg(windows)]
        let not_unicode = {
            use std::os::windows::ffi::OsStringExt;
            let mut units = r"C:\work\a".encode_utf16().collect::<Vec<_>>();
            units.extend([0xD800, u16::from(b'b')]);
            std::path::PathBuf::from(std::ffi::OsString::from_wide(&units))
        };
        let error = addressable_output(&not_unicode, '\\')
            .err()
            .unwrap_or_else(|| panic!("{} was accepted", not_unicode.display()));
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("is not valid Unicode"), "{error}");
        assert!(addressable_output(&not_unicode, '/').is_ok());
        for name in [r"C:\work\out", r"\\server\share\out", r"\\?\C:\work\out", "out"] {
            assert!(addressable_output(std::path::Path::new(name), '\\').is_ok(), "{name}");
        }
    }

    /// Drive and network paths take the verbatim prefix; verbatim and device paths are kept; a unit that is not
    /// Unicode passes through.
    #[test]
    fn windows_paths_take_the_verbatim_form() {
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        for (absolute, expected) in [
            (r"C:\work\export", r"\\?\C:\work\export"),
            (r"\\server\share\export", r"\\?\UNC\server\share\export"),
            (r"\\.\pipe\export", r"\\.\pipe\export"),
            (r"\\?\C:\work\export", r"\\?\C:\work\export"),
            (r"\\?\UNC\server\share", r"\\?\UNC\server\share"),
        ] {
            assert_eq!(verbatim_units(&units(absolute)), units(expected), "{absolute}");
        }
        let mut lone = units(r"C:\work\");
        lone.push(0xD800);
        let mut expected = units(r"\\?\C:\work\");
        expected.push(0xD800);
        assert_eq!(verbatim_units(&lone), expected);
    }

    /// A destination whose full path passes 260 characters is published onto a free name and refused when an empty
    /// directory, a file or a directory with content holds that name.
    #[cfg(target_os = "windows")]
    #[test]
    fn long_destinations_are_published_exclusively() -> Result<(), Box<dyn std::error::Error>> {
        let parent = tempfile::tempdir()?;
        let segment = "d".repeat(100);
        let root = parent.path().join(&segment);
        let output = root.join(&segment).join(&segment).join("export");
        assert!(output.as_os_str().len() > 260);
        fs::create_dir_all(output.parent().ok_or("long destination has no parent")?)?;
        let staged = parent.path().join("staged");
        fs::create_dir(&staged)?;
        fs::write(staged.join("index.crumb"), b"staged")?;
        let refused = |competitor: &str| -> Result<(), Box<dyn std::error::Error>> {
            let error = publish_export(&staged, &output)
                .err()
                .ok_or_else(|| format!("publish replaced a long {competitor}"))?;
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{competitor}: {error}");
            assert_eq!(fs::read(staged.join("index.crumb"))?, b"staged");
            Ok(())
        };
        fs::create_dir(&output)?;
        refused("empty directory")?;
        assert_eq!(fs::read_dir(&output)?.count(), 0);
        fs::remove_dir(&output)?;
        fs::write(&output, b"competitor")?;
        refused("file")?;
        assert_eq!(fs::read(&output)?, b"competitor");
        fs::remove_file(&output)?;
        fs::create_dir(&output)?;
        fs::write(output.join("index.crumb"), b"competitor")?;
        refused("filled directory")?;
        assert_eq!(fs::read(output.join("index.crumb"))?, b"competitor");
        fs::remove_dir_all(&output)?;
        publish_export(&staged, &output)?;
        assert!(!staged.exists());
        assert_eq!(fs::read(output.join("index.crumb"))?, b"staged");
        fs::remove_dir_all(verbatim_path(&root)?)?;
        Ok(())
    }

    /// A handle another thread holds open inside the staged tree delays the publish while it is shorter than the
    /// retry bound, and fails it with the operating system's error, leaving the staged tree whole, when it is longer.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_briefly_held_staged_file_delays_the_publish() -> Result<(), Box<dyn std::error::Error>> {
        use super::{PUBLISH_ATTEMPTS, PUBLISH_PAUSE, TRANSIENT_MOVE_ERRORS};
        use std::os::windows::fs::OpenOptionsExt;
        use std::sync::mpsc;

        let parent = tempfile::tempdir()?;
        let staged = parent.path().join("staged");
        fs::create_dir(&staged)?;
        let held = staged.join("index.crumb");
        fs::write(&held, b"staged")?;
        let bound = PUBLISH_PAUSE * (PUBLISH_ATTEMPTS - 1);
        let hold = |release: mpsc::Receiver<()>| -> Result<std::thread::JoinHandle<()>, Box<dyn std::error::Error>> {
            let (opened, wait) = mpsc::channel();
            let held = held.clone();
            let holder = std::thread::spawn(move || {
                let file = fs::OpenOptions::new().read(true).share_mode(0).open(&held);
                let _ = opened.send(file.is_ok());
                let _ = release.recv();
            });
            assert!(wait.recv()?, "the holder could not open the staged file");
            Ok(holder)
        };
        let (release, released) = mpsc::channel();
        let holder = hold(released)?;
        let error = publish_export(&staged, &parent.path().join("late"))
            .err()
            .ok_or("publish moved a tree with a file held open past the bound")?;
        assert!(
            error
                .raw_os_error()
                .is_some_and(|code| TRANSIENT_MOVE_ERRORS.contains(&code)),
            "{error}"
        );
        release.send(())?;
        holder.join().map_err(|_| "the holder panicked")?;
        assert_eq!(fs::read(&held)?, b"staged");
        let (release, released) = mpsc::channel();
        let holder = hold(released)?;
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(bound / 3);
            let _ = release.send(());
        });
        let published = parent.path().join("published");
        publish_export(&staged, &published)?;
        releaser.join().map_err(|_| "the releaser panicked")?;
        holder.join().map_err(|_| "the holder panicked")?;
        assert_eq!(fs::read(published.join("index.crumb"))?, b"staged");
        Ok(())
    }

    /// On Windows an export to `out.` is refused before anything is staged; it is never published as `out`.
    #[cfg(target_os = "windows")]
    #[test]
    fn an_export_to_a_trailing_dot_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let parent = tempfile::tempdir()?;
        let installed = parent.path().join("installed");
        fs::create_dir(&installed)?;
        let output = parent.path().join("out.");
        let arguments = [
            installed.to_string_lossy().into_owned(),
            output.to_string_lossy().into_owned(),
        ];
        let error = export(&arguments).err().ok_or("export accepted a trailing dot")?;
        assert!(error.to_string().contains("ends in a dot"), "{error}");
        assert!(!parent.path().join("out").exists());
        assert_eq!(fs::read_dir(parent.path())?.count(), 1);
        Ok(())
    }

    /// The verbatim form of a path, which every file operation accepts at any length.
    #[cfg(target_os = "windows")]
    fn verbatim_path(path: &std::path::Path) -> io::Result<std::path::PathBuf> {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        let absolute = std::path::absolute(path)?;
        let units = verbatim_units(&absolute.as_os_str().encode_wide().collect::<Vec<_>>());
        Ok(std::ffi::OsString::from_wide(&units).into())
    }
    /// A valid transport and a valid logical roster are independently required before objects become visible.
    fn verify_digest_gates(
        manifest: &std::path::Path,
        arguments: &[String],
        output: &std::path::Path,
    ) -> Result<(), Box<dyn std::error::Error>> {
        use incan_frontend::library_manifest::LibraryManifest;

        let library = LibraryManifest::from_checked_exports("probe", "0.1.0", &[]);
        let marker = library.publication_header()?;
        let prepared = library.prepare_loaf_facts(&marker, None)?;
        fs::write(manifest, marker)?;
        fs::write(
            manifest.with_extension(internal_models_native::library_fact_archive::FACT_SET_EXTENSION),
            prepared.records,
        )?;
        let sidecar = manifest.with_extension("incnfacts");
        use internal_models_native::library_fact_archive::FactSetReceipt;
        assert!(prepared.receipt.starts_with(b"CRMB"));
        let facts = FactSetReceipt::decode(&prepared.receipt)?;
        for (field, expected) in [
            (
                "record_set_payload",
                "payload digest differs from its publication receipt",
            ),
            (
                "record_content",
                "record-content digest differs from its publication receipt",
            ),
        ] {
            let mut altered = facts.clone();
            let digest = match field {
                "record_set_payload" => &mut altered.record_set_payload,
                _ => &mut altered.record_content,
            };
            *digest = "0".repeat(64);
            fs::write(&sidecar, altered.encode()?)?;
            let error = export(arguments).err().ok_or("export accepted a mismatched receipt")?;
            assert!(error.to_string().contains(expected), "{error}");
            assert!(!output.exists());
        }
        fs::write(&sidecar, prepared.receipt)?;
        let sidecar = sidecar.to_str().ok_or("receipt path is not UTF-8")?;
        use internal_models_native::library_fact_archive::published_archive_semantic_facts;
        assert_eq!(
            published_archive_semantic_facts(sidecar, &facts.manifest_digest)?,
            Some(facts.semantic_facts)
        );
        assert_eq!(published_archive_semantic_facts(sidecar, &"0".repeat(64))?, None);
        Ok(())
    }
}

/// Inventory ordinary manifest files without following directory symlinks or accepting another artifact suffix.
fn manifest_paths(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut pending = vec![root.to_path_buf()];
    let mut manifests = Vec::new();
    while let Some(directory) = pending.pop() {
        let mut entries = fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() && entry.path().extension().is_some_and(|extension| extension == "incnlib") {
                manifests.push(entry.path());
            }
        }
    }
    Ok(manifests)
}

/// Copy the verified values of one baked Loaf as content-named objects and list their keys.
fn export_manifest(
    output: &Path,
    profile: &str,
    path: &Path,
    manifest_digest: &str,
    name: &str,
    records: &mut Vec<internal_models::CompilerExportMember>,
    mut catalog: Option<&mut CapabilityCatalog>,
    sharing: Option<&mut SignaturePack>,
) -> Result<(), Box<dyn std::error::Error>> {
    let prefix = format!("loaf/{profile}/{name}");
    let export = FactExport::open(path, manifest_digest)?;
    let mut verification = RecordContentVerification::default();
    let destination = sharing
        .as_ref()
        .and_then(|sharing| sharing.destination(path))
        .filter(|_| export.has_declarations());
    let mut packed = Vec::new();
    let receipt = export.stage_records(|key, value, revision| -> Result<(), Box<dyn std::error::Error>> {
        verification.record(&key, &value)?;
        if key.split('/').next() == Some(RecordFamily::Metadata.as_str())
            && let Some(catalog) = catalog.as_deref_mut()
        {
            catalog.insert(name, &value)?;
        }
        write_verified_object(
            output,
            format!("{prefix}/{key}"),
            &value,
            hex::encode(revision),
            records,
        )?;
        if destination.is_some() {
            let kind = key.split('/').next().ok_or("missing shared signature record kind")?;
            let family = RecordFamily::ALL
                .into_iter()
                .find(|family| family.as_str() == kind)
                .ok_or("unregistered packed compiler record kind")?;
            packed.push((key, family, value));
        }
        Ok(())
    })?;
    verification.verify(&receipt.record_content)?;
    if let (Some(sharing), Some(destination)) = (sharing, destination) {
        sharing.publish(&destination, packed, receipt)?;
    }
    Ok(())
}

/// Address and write one encoded record value without combining it with sibling records.
fn write_object(
    output: &Path,
    key: String,
    bytes: &[u8],
    records: &mut Vec<internal_models::CompilerExportMember>,
) -> Result<(), Box<dyn std::error::Error>> {
    write_verified_object(output, key, bytes, hex::encode(Sha256::digest(bytes)), records)
}

/// Write bytes whose revision the archive reader has already verified.
fn write_verified_object(
    output: &Path,
    key: String,
    bytes: &[u8],
    revision: String,
    records: &mut Vec<internal_models::CompilerExportMember>,
) -> Result<(), Box<dyn std::error::Error>> {
    let object = format!("objects/{revision}");
    let path = output.join(&object);
    if path.exists() {
        if fs::read(&path)? != bytes {
            return Err(format!("compiler-record object collision at {}", path.display()).into());
        }
    } else {
        fs::write(&path, bytes)?;
    }
    records.push(internal_models::CompilerExportMember { key, revision });
    Ok(())
}
