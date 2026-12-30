//! Snapshot descriptors staged the way Oven stages them, then resolved, read and written through by the Rust worker
//! host over a real store; ported from Oven's `test_compiler_snapshot.incn`.

use std::path::{Path, PathBuf};

use incan_worker_host_bindings::{
    Lookup, Snapshot, StoreError, begin, commit, disk_root, fork, get, home_view_descriptor, lease_token, owned, put,
    store_error_text, store_identity, store_snapshot,
};

use crate::record_snapshot::{
    SNAPSHOT_FORMAT_PROFILE, SnapshotFaultKind, SnapshotHandle, StoreView, canonical_roots, digest,
    encode_snapshot_record, encode_store_binding, portable_store_view, resolve_snapshot, select_store_view,
    snapshot_record_key, staged_key,
};

const ALLOWED: &str = "compiler.input\tallowed";
const NO_DESCRIPTOR: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// One test's private directory tree, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    /// Create an empty directory for this process and `name` under the system temporary directory, clearing what an
    /// earlier run left there.
    fn new(name: &str) -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("iwhn-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).map_err(|error| format!("cannot create {}: {error}", path.display()))?;
        Ok(Self(path))
    }

    /// Create the named subdirectory if it is missing and return its path.
    fn dir(&self, name: &str) -> Result<PathBuf, String> {
        let path = self.0.join(name);
        std::fs::create_dir_all(&path).map_err(|error| format!("cannot create {}: {error}", path.display()))?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A staged descriptor digest whose selected view and publication stay leased while the value lives.
struct Staged {
    digest: String,
    _selected: Snapshot,
    _published: Snapshot,
}

/// Spell a path as the text the store and binding entries take, replacing any invalid UTF-8.
fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Turn a store failure into its error text, so store calls fit the cases' string errors.
fn store_text(error: StoreError) -> String {
    store_error_text(&error)
}

/// Open the current snapshot of the named view in the disk store at `store`.
fn open(store: &Path, view: &str) -> Result<Snapshot, String> {
    store_snapshot(disk_root(text(store)), view.to_owned()).map_err(store_text)
}

/// Put every entry over `view` in one transaction, with no expectation about each key's state, and return the
/// committed snapshot.
fn write(view: &Snapshot, entries: &[(&str, &[u8])]) -> Result<Snapshot, String> {
    let mut transaction = begin(view);
    for (key, value) in entries {
        transaction = put(transaction, (*key).to_owned(), &value.to_vec(), 0);
    }
    commit(transaction).map_err(store_text)
}

/// Read a found value as UTF-8 text, failing when the read selected a tombstone or nothing.
fn found_text(found: Lookup) -> Result<String, String> {
    match found {
        Lookup::Found(value) => {
            String::from_utf8(owned(&value)).map_err(|error| format!("the found value is not UTF-8 text: {error}"))
        }
        Lookup::Deleted => Err("snapshot read selected a tombstone".to_owned()),
        Lookup::Absent => Err("snapshot read selected absence".to_owned()),
    }
}

/// The home's own view of `store`, bound once through its generation descriptor as Oven's `home_view` binds it.
fn home_view(home: &Path, store: &Path, identity: &str) -> Result<String, String> {
    let name = home_view_descriptor();
    let descriptor = home.join(&name);
    if descriptor.is_file() {
        let bound = select_store_view(&text(&descriptor))?.binding;
        if bound.store_id != identity {
            return Err(format!("{} binds another bakery", text(&descriptor)));
        }
        return Ok(bound.home_view);
    }
    let view = format!("home-{}", &digest(text(home).as_bytes())[..32]);
    write(&open(store, &view)?, &[("incan.home-view", view.as_bytes())])?;
    let binding = StoreView {
        store_id: identity.to_owned(),
        locator: text(store),
        home_view: view.clone(),
    };
    let crumb = home.join(format!("{name}.crumb"));
    std::fs::write(&crumb, encode_store_binding(&binding)?)
        .map_err(|error| format!("cannot write {}: {error}", crumb.display()))?;
    std::fs::write(&descriptor, portable_store_view(&binding)?)
        .map_err(|error| format!("cannot write {}: {error}", descriptor.display()))?;
    Ok(view)
}

/// Stage one content-named descriptor in the home's own view, as Oven's `stage_snapshot` stages it.
fn stage_snapshot(
    home: &Path,
    store: &Path,
    selected: &Snapshot,
    roots: &[&str],
    profile: &str,
) -> Result<Staged, String> {
    let identity = store_identity(&disk_root(text(store))).map_err(store_text)?;
    let roots: Vec<String> = roots.iter().map(|root| (*root).to_owned()).collect();
    let handle = SnapshotHandle {
        store_id: identity.clone(),
        generation: selected.generation,
        manifest: selected.digest.clone(),
        view: selected.view.clone(),
        view_revision: selected.index.clone(),
        allowed_roots: canonical_roots(&roots)?,
        lease: lease_token(selected),
        format_profile: profile.to_owned(),
    };
    let encoded = encode_snapshot_record(&handle)?;
    let digest = digest(&encoded);
    let view = home_view(home, store, &identity)?;
    let published = write(&open(store, &view)?, &[(&snapshot_record_key(&digest), &encoded)])?;
    Ok(Staged {
        digest,
        _selected: selected.clone(),
        _published: published,
    })
}

/// Keep only the kind of a snapshot fault; `None` when the call succeeded.
fn fault_kind<T>(result: Result<T, crate::record_snapshot::SnapshotFault>) -> Option<SnapshotFaultKind> {
    result.err().map(|fault| fault.kind)
}

/// Select the store view that the current generation's home descriptor binds.
fn bound(home: &Path) -> Result<StoreView, String> {
    Ok(select_store_view(&text(&home.join(home_view_descriptor())))?.binding)
}

/// Pins that a staged descriptor resolves by its digest to the revision it leased even after the project head moves;
/// refuses keys outside its roots, an unknown digest and another format profile; and stages compiler outputs.
#[test]
fn snapshot_descriptors_are_staged_resolved_and_scoped_by_digest() -> Result<(), String> {
    let scratch = Scratch::new("scoped")?;
    let home = scratch.dir("home")?;
    let store = scratch.dir("bakery")?;
    let base = write(&open(&store, "head")?, &[("home", b"ready")])?;
    let project = fork(&base, "project".to_owned()).map_err(store_text)?;
    let project = write(&project, &[(ALLOWED, b"old"), ("compiler.other\toutside", b"outside")])?;

    let staged = stage_snapshot(&home, &store, &project, &["compiler.input"], SNAPSHOT_FORMAT_PROFILE)?;
    assert_eq!(staged.digest.len(), 64);
    let opened = resolve_snapshot(&text(&home), &staged.digest).map_err(|fault| fault.message())?;
    assert_eq!(
        found_text(opened.read(ALLOWED).map_err(|fault| fault.message())?)?,
        "old"
    );

    let project = write(&project, &[(ALLOWED, b"new")])?;
    let retained = found_text(opened.read(ALLOWED).map_err(|fault| fault.message())?)?;
    assert_eq!(retained, "old", "worker followed the mutable project head");
    assert_eq!(
        fault_kind(opened.read("compiler.other\toutside")),
        Some(SnapshotFaultKind::RootOutside)
    );
    assert_eq!(
        fault_kind(resolve_snapshot(&text(&home), NO_DESCRIPTOR)),
        Some(SnapshotFaultKind::MissingDescriptor)
    );

    let output_view = resolve_snapshot(&text(&home), &staged.digest).map_err(|fault| fault.message())?;
    let outputs = output_view
        .stage_compiler_outputs(b"local-value", b"read-receipt", b"", b"evaluations=1")
        .map_err(|fault| fault.message())?;
    for (kind, root, expected) in [
        ("value", &outputs.value, b"local-value".as_slice()),
        ("receipt", &outputs.receipt, b"read-receipt".as_slice()),
        ("counter", &outputs.counter, b"evaluations=1".as_slice()),
    ] {
        let stored = get(&outputs.snapshot, staged_key(kind, root)).map_err(store_text)?;
        assert_eq!(stored.as_deref(), Some(expected));
    }
    // An Incan caller reads the same values as bytes, with no platform store type crossing the binding.
    assert_eq!(
        opened.read_value(ALLOWED).map_err(|fault| fault.message())?.as_deref(),
        Some(b"old".as_slice())
    );
    assert_eq!(
        opened
            .read_value("compiler.input\tmissing")
            .map_err(|fault| fault.message())?,
        None
    );
    // The index entry that authenticates a value also fixes its length, so a bound needs none of its bytes.
    assert_eq!(
        opened.value_length(ALLOWED).map_err(|fault| fault.message())?,
        Some(b"old".len())
    );
    assert_eq!(
        opened
            .value_length("compiler.input\tmissing")
            .map_err(|fault| fault.message())?,
        None
    );
    assert_eq!(
        fault_kind(opened.value_length("compiler.other\toutside")),
        Some(SnapshotFaultKind::RootOutside)
    );
    assert_eq!(
        outputs.staged_page("value")?.as_deref(),
        Some(b"local-value".as_slice())
    );
    assert_eq!(
        outputs.staged_page("counter")?.as_deref(),
        Some(b"evaluations=1".as_slice())
    );
    assert_eq!(
        outputs.staged_page("other").err().as_deref(),
        Some("compiler outputs stage no `other` page")
    );

    let wrong = stage_snapshot(
        &home,
        &store,
        &project,
        &["compiler.input"],
        "incan.compiler-records/wrong",
    )?;
    assert_eq!(
        fault_kind(resolve_snapshot(&text(&home), &wrong.digest)),
        Some(SnapshotFaultKind::ProfileMismatch)
    );
    Ok(())
}

/// Pins that two homes over one bakery bind different home views and resolve only their own descriptors, and that
/// staging again or copying the portable binding keeps the bound view.
#[test]
fn two_homes_over_one_bakery_keep_their_own_views() -> Result<(), String> {
    let scratch = Scratch::new("two-homes")?;
    let store = scratch.dir("bakery")?;
    let first = scratch.dir("first")?;
    let second = scratch.dir("second")?;
    let base = write(&open(&store, "head")?, &[("seed", b"ready")])?;
    let project = fork(&base, "project".to_owned()).map_err(store_text)?;
    let project = write(&project, &[(ALLOWED, b"old")])?;
    // The two descriptors differ in their roots, so they are different content-named records.
    let first_staged = stage_snapshot(&first, &store, &project, &["compiler.input"], SNAPSHOT_FORMAT_PROFILE)?;
    let second_roots = ["compiler.input", "compiler.other"];
    let second_staged = stage_snapshot(&second, &store, &project, &second_roots, SNAPSHOT_FORMAT_PROFILE)?;
    // One store, two views.
    let first_binding = bound(&first)?;
    let second_binding = bound(&second)?;
    assert_eq!(first_binding.store_id, second_binding.store_id);
    assert_eq!(first_binding.locator, second_binding.locator);
    assert_ne!(
        first_binding.home_view, second_binding.home_view,
        "two homes share one home view"
    );
    // A home resolves only its own descriptors.
    assert_eq!(
        fault_kind(resolve_snapshot(&text(&second), &first_staged.digest)),
        Some(SnapshotFaultKind::MissingDescriptor)
    );
    // The first home's project advances; the second home still reads its own revision.
    let project = write(&project, &[(ALLOWED, b"new")])?;
    let _restaged = stage_snapshot(&first, &store, &project, &["compiler.input"], SNAPSHOT_FORMAT_PROFILE)?;
    let opened = resolve_snapshot(&text(&second), &second_staged.digest).map_err(|fault| fault.message())?;
    assert_eq!(
        found_text(opened.read(ALLOWED).map_err(|fault| fault.message())?)?,
        "old"
    );
    // Staging again keeps a home's view, and a copied portable descriptor names the same view.
    assert_eq!(bound(&first)?.home_view, first_binding.home_view);
    let copy = scratch.dir("copy")?;
    let descriptor = home_view_descriptor();
    std::fs::copy(first.join(&descriptor), copy.join(&descriptor))
        .map_err(|error| format!("cannot copy the bakery view descriptor: {error}"))?;
    let copied = stage_snapshot(&copy, &store, &project, &["compiler.input"], SNAPSHOT_FORMAT_PROFILE)?;
    assert_eq!(bound(&copy)?.home_view, first_binding.home_view);
    let reopened = resolve_snapshot(&text(&copy), &copied.digest).map_err(|fault| fault.message())?;
    assert_eq!(
        found_text(reopened.read(ALLOWED).map_err(|fault| fault.message())?)?,
        "new"
    );
    Ok(())
}

/// Cold execution selects only ordinary declaration families in the real multi-page installed directory.
#[test]
fn installed_directory_selects_only_cold_execution_rows() -> Result<(), String> {
    use crate::record_directory::{
        classed_directory_name, classed_directory_pin, directory_member_key, read_directory,
    };
    use internal_models_native::library_fact_families::REACHABLE_DECLARATION_ORDINAL;

    let scratch = Scratch::new("execution-directory")?;
    let predecessor = scratch.dir("selection")?;
    let classed = scratch.dir(&classed_directory_name())?;
    let seal = digest(b"installed execution selection");
    let group = "loaf/release/probe/";
    let model = format!("{group}model/");
    let metadata = format!("{group}metadata/");
    let revision = digest(b"selected ordinary declaration");
    let mut keys = vec![
        format!("{metadata}00000000/{revision}"),
        format!("{model}00000000/{revision}"),
    ];
    for ordinal in 0..320 {
        let reachable = REACHABLE_DECLARATION_ORDINAL + ordinal;
        keys.push(format!("{model}{reachable:08}/{revision}"));
        keys.push(format!("{group}documentation/{ordinal:08}/{revision}"));
    }

    // ---- Publish equal logical memberships under the old and current physical key orders ----
    let empty = Vec::new();
    let mut previous = put(begin(&open(&predecessor, "view")?), format!("@{seal}"), &empty, 0);
    let mut current = put(begin(&open(&classed, "view")?), format!("@{seal}"), &empty, 0);
    for key in keys {
        let (facet_and_ordinal, name) = key.rsplit_once('/').ok_or("missing fixture member")?;
        let (facet, ordinal) = facet_and_ordinal.rsplit_once('/').ok_or("missing fixture ordinal")?;
        previous = put(
            previous,
            format!("{seal}\t{facet}/{name}/{ordinal}/{revision}"),
            &empty,
            0,
        );
        current = put(current, directory_member_key(&seal, &key, &revision)?, &empty, 0);
    }
    let previous = commit(previous).map_err(store_text)?;
    let current = commit(current).map_err(store_text)?;

    // ---- Compare the first narrow read with the predecessor's whole Loaf range ----
    let pin = classed_directory_pin(&current.index);
    let old = read_directory(
        &text(&predecessor),
        &previous.index,
        &seal,
        vec![group.into()],
        None,
        false,
        0,
    )?;
    let prefixes = vec![metadata.clone(), model.clone()];
    let cold = read_directory(&text(&predecessor), &pin, &seal, prefixes.clone(), None, true, 0)?;
    assert_eq!(old.members.len(), 642);
    assert_eq!(cold.members.len(), 2);
    assert!(cold.checked_bytes > 0 && cold.checked_bytes < old.checked_bytes);
    let limited = read_directory(&text(&predecessor), &pin, &seal, prefixes, None, true, 1)?;
    assert_eq!(limited.members.len(), 1);
    Ok(())
}
