//! Select installed carriers before granting an executable compiler access to their exact files.

use std::io;
use std::path::{Path, PathBuf};

use std::io::Write;

use super::wire;

use super::{
    DriverError, DriverIdentity, Inputs, InstalledNative, Library, Recipe, build, cached, carrier_name, fs, io_error,
    link_tools, observed, publish, recipe, refusal, select_libraries, unchanged,
};
use crate::native_macro_reach::NativeMacroReach;

/// The already selected native roots of one development executable, independent of its lowered bodies.
pub(crate) struct Request<'a> {
    pub(super) roots: Vec<String>,
    pub(super) externs: std::borrow::Cow<'a, [(String, PathBuf)]>,
    pub(super) directories: std::borrow::Cow<'a, [PathBuf]>,
    pub(super) installed: std::borrow::Cow<'a, InstalledNative>,
    pub(super) store: std::borrow::Cow<'a, Path>,
    pub(super) sysroot: std::borrow::Cow<'a, Path>,
}

/// Exact completed carriers, followed by at most one producer whose predecessors are already complete.
pub(crate) struct Selection {
    carriers: Vec<(String, PathBuf)>,
    missing: Option<Producer>,
}

impl Selection {
    /// Warm handoffs need only their selected files, without serializing the provider lookup inputs again.
    pub(crate) fn needs_producer(&self) -> bool {
        self.missing.is_some()
    }
}

/// One source-free compile of an installed provider under the reach of that provider and earlier carriers.
struct Producer {
    root: String,
    recipe: Recipe,
    externs: Vec<(String, PathBuf)>,
    directories: Vec<PathBuf>,
    shared: Vec<(String, PathBuf)>,
    sysroot: PathBuf,
    store: PathBuf,
    home: Option<PathBuf>,
    reads: Vec<PathBuf>,
    tools: Vec<PathBuf>,
}

/// Select the carriers used by the governed executable. A miss carries only the provider's metadata reach.
pub(crate) fn for_program<'a>(
    mut roots: std::collections::BTreeSet<&str>,
    includes_test: bool,
    externs: &'a [(String, PathBuf)],
    directories: &'a [PathBuf],
    installed: &'a InstalledNative,
    store: &'a Path,
    sysroot: &'a Path,
) -> Request<'a> {
    if includes_test {
        roots.insert("test");
    }
    Request {
        roots: roots.into_iter().map(str::to_owned).collect(),
        externs: externs.into(),
        directories: directories.into(),
        installed: std::borrow::Cow::Borrowed(installed),
        store: store.into(),
        sysroot: sysroot.into(),
    }
}

impl Request<'_> {
    /// Resolve recipes in link order from trusted indexes. Only a miss needs a provider metadata walk.
    pub(crate) fn select(&self, identity: &DriverIdentity) -> Result<Selection, DriverError> {
        let store = self.installed.store.as_deref().unwrap_or(&self.store);
        if !store.is_absolute() {
            return Err(refusal("the shared native store must be absolute"));
        }
        fs::create_dir_all(store).map_err(io_error)?;
        let mut missing = None;
        let carriers = select_libraries(
            self.roots.iter().map(String::as_str).collect(),
            &self.externs,
            identity,
            &self.installed,
            |root, artifact, shared| {
                let recipe = recipe(root, artifact, identity, store, &self.installed, shared)?;
                let index = store.join(format!("{}.carrier.crumb", recipe.key));
                if let Some(library) = cached(&index, &recipe, self.installed.home.as_deref(), &identity.target)? {
                    return Ok(Some(library));
                }
                missing = Some(self.producer(root, artifact, shared, recipe, identity, store)?);
                Ok(None)
            },
        )?;
        Ok(Selection { carriers, missing })
    }

    /// Build a production request from the installed provider's own root and its admitted predecessors.
    fn producer(
        &self,
        root: &str,
        artifact: &Path,
        shared: &[(String, PathBuf)],
        recipe: Recipe,
        identity: &DriverIdentity,
        store: &Path,
    ) -> Result<Producer, DriverError> {
        let reach = NativeMacroReach::select(
            std::iter::once(artifact.to_path_buf()).chain(shared.iter().map(|(_, path)| path.clone())),
            &self.externs,
            &self.directories,
            &identity.sysroot,
            &identity.target,
        )
        .map_err(|error| refusal(&error))?;
        let mut reads = reach.artifacts;
        reads.extend(
            recipe
                .inputs
                .iter()
                .filter(|(path, _)| path.is_file())
                .map(|(path, _)| path.clone()),
        );
        let directories = reads
            .iter()
            .filter_map(|path| path.parent().map(Path::to_owned))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let externs = self.externs.iter().filter(|(name, _)| name == root).cloned().collect();
        let tools = link_tools(
            &std::env::var("SDKROOT").unwrap_or_default(),
            &identity.target,
            &self.installed,
        )?;
        Ok(Producer {
            root: root.into(),
            recipe,
            externs,
            directories,
            shared: shared.to_vec(),
            sysroot: identity.sysroot.clone(),
            store: store.to_owned(),
            home: self.installed.home.clone(),
            reads: reads.into_iter().collect(),
            tools,
        })
    }
}

impl Producer {
    /// Run the existing source-free carrier compiler with only provider inputs and private output paths.
    fn produce(self, scratch: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let identity = crate::identity::verify(&self.sysroot)?;
        let objects = scratch.join("link");
        let library = build(
            &self.root,
            self.recipe,
            &self.externs,
            &self.directories,
            &identity,
            &objects,
            scratch,
            &self.shared,
        )?;
        let receipt = internal_models::CarrierProduced {
            inputs: wire::inputs(&library.inputs)?,
        };
        fs::write(
            scratch.join("produced.crumb"),
            incan_semantics_core::incan_call!(internal_models::encode_carrier_produced(&receipt))?,
        )?;
        Ok(())
    }

    /// Admit the completed carrier under the independently selected recipe and atomically publish its index.
    fn publish(self, scratch: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let identity = crate::identity::verify(&self.sysroot)?;
        let index = self.store.join(format!("{}.carrier.crumb", self.recipe.key));
        let receipt = scratch.join("produced.crumb");
        let metadata = fs::symlink_metadata(&receipt)?;
        if !metadata.is_file() || metadata.len() > 4 * 1024 * 1024 {
            return Err("carrier producer did not write a regular receipt".into());
        }
        let encoded = fs::read(receipt)?;
        let produced = incan_semantics_core::incan_call!(internal_models::decode_carrier_produced(&encoded))?;
        let inputs = wire::native_inputs(produced.inputs);
        if !receipt_within_selection(&self.recipe.inputs, &inputs, &self.reads, &identity.sysroot)?
            || !unchanged(&inputs)
        {
            return Err("carrier producer changed or exceeded its selected native inputs".into());
        }
        let (_, filename) = carrier_name(&self.recipe, &identity);
        let path = scratch.join(filename);
        if !fs::symlink_metadata(&path)?.is_file() || observed(&path).is_err() {
            return Err("carrier producer did not write its selected regular library".into());
        }
        publish(&self.store, &index, Library { path, inputs }, self.home.as_deref())?;
        Ok(())
    }
}

/// Admit the producer's observed paths against the metadata-selected archives. rustc follows archive links in its
/// dependency report, while library search still needs the original installed names.
fn receipt_within_selection(
    required: &Inputs,
    observed: &Inputs,
    selected: &[PathBuf],
    sysroot: &Path,
) -> io::Result<bool> {
    if !required.iter().all(|input| observed.contains(input)) {
        return Ok(false);
    }
    use crate::frontend::source_keys::plain;
    // rustc reports plain paths; the sysroot and the resolved selection are canonical, which on Windows carries the
    // verbatim prefix. Both sides are compared in their physical spelling.
    let sysroot = plain(sysroot);
    let mut resolved_paths = observed
        .iter()
        .map(|(path, _)| path)
        .filter(|path| {
            !required.iter().any(|(expected, _)| expected == *path)
                && !plain(path).starts_with(&sysroot)
                && !selected.contains(path)
        })
        .peekable();
    if resolved_paths.peek().is_none() {
        return Ok(true);
    }
    let allowed = selected
        .iter()
        .map(|path| incan_loaf_names::physical(path))
        .collect::<io::Result<std::collections::BTreeSet<_>>>()?;
    Ok(resolved_paths.all(|path| allowed.contains(plain(path).as_ref())))
}

#[cfg(test)]
mod tests {
    use super::{Inputs, receipt_within_selection};
    use std::{fs, io};

    /// A selected library link authorizes its resolved archive and leaves an unrelated archive outside the grant. On
    /// Windows the link is the folder that holds the archive.
    #[test]
    fn carrier_admits_the_canonical_target_of_a_selected_recipe_input() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        #[cfg(unix)]
        let (archive, link) = (
            directory.path().join("payload"),
            directory.path().join("libselected.rlib"),
        );
        #[cfg(windows)]
        let (archive, link) = {
            let (payload, installed) = (directory.path().join("payload"), directory.path().join("installed"));
            fs::create_dir(&payload)?;
            crate::test_junction::make_junction(&installed, &payload)?;
            (payload.join("libselected.rlib"), installed.join("libselected.rlib"))
        };
        let unrelated = directory.path().join("libunrelated.rlib");
        let sysroot = directory.path().join("sysroot");
        fs::write(&archive, b"archive")?;
        fs::write(&unrelated, b"archive")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&archive, &link)?;
        let required: Inputs = vec![(directory.path().join("recipe"), "selected".into())];
        let mut receipt = required.clone();
        receipt.push((archive.canonicalize()?, "observed".into()));
        assert!(receipt_within_selection(
            &required,
            &receipt,
            std::slice::from_ref(&link),
            &sysroot
        )?);
        receipt.push((unrelated, "unrelated".into()));
        assert!(!receipt_within_selection(&required, &receipt, &[link], &sysroot)?);
        Ok(())
    }
}

/// Reopen a compact request after its owner has published one missing carrier.
pub(crate) fn select(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [request] = arguments else {
        return Err("usage: incan-rustc-driver --select-native-carriers REQUEST".into());
    };
    let encoded = fs::read(request)?;
    let request = Request::from_record(incan_semantics_core::incan_call!(
        internal_models::decode_carrier_request(&encoded)
    )?);
    let identity = crate::identity::verify(&request.sysroot)?;
    let selection = request.select(&identity)?.record()?;
    io::stdout().lock().write_all(&incan_semantics_core::incan_call!(
        internal_models::encode_carrier_selection(&selection)
    )?)?;
    Ok(())
}

/// Execute or publish the same provider request. Only Oven calls publication, outside the provider process.
pub(crate) fn carrier(arguments: &[String], publication: bool) -> Result<(), Box<dyn std::error::Error>> {
    let [request, scratch] = arguments else {
        return Err("native carrier operation needs a provider request and its scratch directory".into());
    };
    let encoded = fs::read(request)?;
    let request = Producer::from_record(incan_semantics_core::incan_call!(
        internal_models::decode_carrier_producer(&encoded)
    )?);
    if publication {
        request.publish(Path::new(scratch))
    } else {
        request.produce(Path::new(scratch))
    }
}

impl Request<'_> {
    /// Retain the selected native request as typed facts, never as serialized compiler structures.
    pub(crate) fn record(&self) -> Result<internal_models::CarrierRequest, DriverError> {
        Ok(internal_models::CarrierRequest {
            roots: self.roots.clone(),
            externs: wire::bindings(&self.externs)?,
            directories: wire::path_list(self.directories.iter())?,
            installed: wire::installed(&self.installed)?,
            store: wire::path(&self.store)?,
            sysroot: wire::path(&self.sysroot)?,
        })
    }

    /// Own the admitted request for the lifetime of one trusted carrier lookup.
    fn from_record(value: internal_models::CarrierRequest) -> Request<'static> {
        Request {
            roots: value.roots,
            externs: wire::native_bindings(value.externs).into(),
            directories: wire::paths(value.directories).into(),
            installed: std::borrow::Cow::Owned(wire::native_installed(value.installed)),
            store: PathBuf::from(value.store).into(),
            sysroot: PathBuf::from(value.sysroot).into(),
        }
    }
}

impl Selection {
    /// Nest the one optional producer directly in the complete current selection.
    pub(crate) fn record(self) -> Result<internal_models::CarrierSelection, DriverError> {
        Ok(internal_models::CarrierSelection {
            carriers: wire::bindings(&self.carriers)?,
            missing: self.missing.as_ref().map(Producer::record).transpose()?,
        })
    }
}

impl Producer {
    /// Keep the recipe and exact grant facts in the same typed production request.
    fn record(&self) -> Result<internal_models::CarrierProducer, DriverError> {
        Ok(internal_models::CarrierProducer {
            root: self.root.clone(),
            recipe: wire::recipe(&self.recipe)?,
            externs: wire::bindings(&self.externs)?,
            directories: wire::path_list(self.directories.iter())?,
            shared: wire::bindings(&self.shared)?,
            sysroot: wire::path(&self.sysroot)?,
            store: wire::path(&self.store)?,
            home: wire::optional(self.home.as_deref())?,
            reads: wire::path_list(&self.reads)?,
            tools: wire::path_list(&self.tools)?,
        })
    }

    /// Move admitted facts into one source-free provider invocation without broadening its reach.
    fn from_record(value: internal_models::CarrierProducer) -> Self {
        Self {
            root: value.root,
            recipe: wire::native_recipe(value.recipe),
            externs: wire::native_bindings(value.externs),
            directories: wire::paths(value.directories),
            shared: wire::native_bindings(value.shared),
            sysroot: value.sysroot.into(),
            store: value.store.into(),
            home: value.home.map(PathBuf::from),
            reads: wire::paths(value.reads),
            tools: wire::paths(value.tools),
        }
    }
}
