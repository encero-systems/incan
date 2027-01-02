//! Derive immutable shared native libraries from exact rlibs for local development executables.
//!
//! The carrier reexports the original crate; it does not redeclare a type or change a checked callee identity. Rustc
//! selects dynamic dependency formats from the carrier's metadata. Every cached carrier retains witnesses for all
//! native metadata it loaded, including earlier shared libraries and the pinned standard library.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use rustc_ast as ast;
use rustc_interface::interface;
use rustc_middle::middle::dependency_format::Linkage;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{CrateType, Input};
use rustc_span::{FileName, Ident, sym};
use sha2::{Digest, Sha256};

use crate::adapter::DriverError;
use crate::identity::DriverIdentity;

type Inputs = Vec<(PathBuf, String)>;

/// Content identities already proved for an exact filesystem generation in this resident compiler worker.
static CONTENT_IDENTITIES: LazyLock<Mutex<HashMap<(PathBuf, String), String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) mod governed;
pub(crate) mod wire;

/// One shared carrier and the exact native inputs whose implementations it already carries.
struct Library {
    path: PathBuf,
    inputs: Inputs,
}

/// The exact native recipe and the input generations that must survive a carrier's compilation.
struct Recipe {
    key: String,
    inputs: Inputs,
    /// The absolute C driver selected for a non-Darwin carrier link.
    linker: Option<PathBuf>,
}

/// What the caller's installation supplies to development carriers. Oven selects it from the home and the toolchain
/// manifest (`--installed-native`, `--installed-home`, `--installed-extern`, `--link-tool`); this driver only applies
/// it, because a carrier's recipe and index name the inputs rustc reports while the carrier compiles in this process.
#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub(crate) struct InstalledNative {
    /// The home's carrier store. Without it, only the pinned test harness gets a carrier, in the development store.
    pub(crate) store: Option<PathBuf>,
    /// The directory an index names files relative to, so a moved home reads its carriers.
    pub(crate) home: Option<PathBuf>,
    /// The crates the toolchain manifest installs.
    pub(crate) externs: BTreeSet<String>,
    /// Programs rustc runs by search path for a carrier's link, as that invocation selects them.
    pub(crate) tools: Vec<PathBuf>,
}

/// Prepare reached installed native roots in dependency-compatible order, building a reached Loaf only when an
/// earlier carrier does not already contain it. Only the crates the installation provides and the pinned test harness
/// get a carrier, and the runtime and the harness come first, so every executable of one installation shares their
/// carriers whatever else it reaches and whatever its sources say. An authored library changes with its sources and
/// links into the executable, which is linked again anyway, instead of making one more new shared library each edit.
/// On Darwin a link without a selected SDK leaves rustc to discover one, which no carrier key can name, so such an
/// executable links its natives statically. Rustc validates all crate identities again when compiling the
/// executable; no source acceptance or decoded type context is cached here.
pub(crate) fn libraries(
    roots: BTreeSet<&str>,
    externs: &[(String, PathBuf)],
    directories: &[PathBuf],
    identity: &DriverIdentity,
    store: &Path,
    installed: &InstalledNative,
) -> Result<Vec<(String, PathBuf)>, DriverError> {
    // ---- Carrier store, selected SDK and dependency-compatible root order ----
    if !crate::adapter::development_link::shares_carriers(&identity.target) {
        return Ok(Vec::new());
    }
    let carriers = installed.store.as_deref().unwrap_or(store);
    if !store.is_absolute() || !carriers.is_absolute() {
        return Err(refusal("the shared native store must be absolute"));
    }
    fs::create_dir_all(carriers).map_err(io_error)?;
    select_libraries(roots, externs, identity, installed, |root, artifact, shared| {
        prepared(
            root,
            artifact,
            externs,
            directories,
            identity,
            carriers,
            installed,
            shared,
        )
        .map(Some)
    })
}

/// Walk the installed roots once in recipe order, withholding later roots until a missing carrier is ready.
fn select_libraries(
    roots: BTreeSet<&str>,
    externs: &[(String, PathBuf)],
    identity: &DriverIdentity,
    installed: &InstalledNative,
    mut select: impl FnMut(&str, &Path, &[(String, PathBuf)]) -> Result<Option<Library>, DriverError>,
) -> Result<Vec<(String, PathBuf)>, DriverError> {
    if identity.target.ends_with("-apple-darwin") && std::env::var_os("SDKROOT").is_none_or(|sdk| sdk.is_empty()) {
        return Ok(Vec::new());
    }
    let mut roots = roots.into_iter().collect::<Vec<_>>();
    roots.sort_by_key(|root| (shared_rank(root), *root));
    let mut shared = Vec::new();
    let mut covered = BTreeSet::new();
    for root in roots {
        let Some(artifact) = native_library(root, externs, identity)? else {
            continue;
        };
        let artifact = artifact.as_ref();
        if artifact.extension().is_none_or(|extension| extension != "rlib")
            || covered.contains(artifact)
            || (root != "test" && !installed.externs.contains(root))
        {
            continue;
        }
        let Some(library) = select(root, artifact, &shared)? else {
            break;
        };
        covered.extend(library.inputs.into_iter().map(|(path, _)| path));
        shared.push((format!("incan_debug_shared_{}", shared.len()), library.path));
    }
    Ok(shared)
}

/// Carrier order: the runtime, then the pinned test harness, then installed Loaves by name.
fn shared_rank(root: &str) -> u8 {
    match root {
        "incan_native_runtime" => 0,
        "test" => 1,
        _ => 2,
    }
}

/// Select an explicit native input, or the pinned test-harness archive that rustc ordinarily injects implicitly.
fn native_library<'a>(
    root: &str,
    externs: &'a [(String, PathBuf)],
    identity: &DriverIdentity,
) -> Result<Option<Cow<'a, Path>>, DriverError> {
    if let Some((_, path)) = externs.iter().find(|(name, _)| name == root) {
        return Ok(Some(Cow::Borrowed(path.as_path())));
    }
    if root != "test" {
        return Ok(None);
    }
    let directory = identity.sysroot.join("lib/rustlib").join(&identity.target).join("lib");
    let mut candidates = Vec::new();
    for entry in fs::read_dir(directory).map_err(io_error)? {
        let path = entry.map_err(io_error)?.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("libtest-") && name.ends_with(".rlib"))
        {
            candidates.push(path);
        }
    }
    if candidates.len() != 1 {
        return Err(refusal("the pinned sysroot must name exactly one test-harness archive"));
    }
    Ok(candidates.pop().map(Cow::Owned))
}

/// Observe only the dylibs selected by the same executable dependency formats that rustc's linker consumes.
pub(crate) fn loaded(tcx: TyCtxt<'_>) -> Result<Inputs, DriverError> {
    let formats = tcx
        .dependency_formats(())
        .get(&CrateType::Executable)
        .ok_or_else(|| refusal("rustc did not select executable dependency formats"))?;
    formats
        .iter_enumerated()
        .filter(|(_, linkage)| **linkage == Linkage::Dynamic)
        .map(|(number, _)| {
            let path = tcx
                .used_crate_source(number)
                .dylib
                .as_deref()
                .ok_or_else(|| refusal("rustc selected a dynamic dependency without a file"))?;
            observed(path)
        })
        .collect()
}

/// Publish loader names, embedded locations and content after the selected files survive codegen and linking.
/// Filesystem observations stay private. Oven checks only the recorded paths when restoring a program.
pub(crate) fn write_witness(
    output: &Path,
    inputs: &Inputs,
    carriers: &[(String, PathBuf)],
    store: &Path,
    darwin: bool,
) -> Result<(), DriverError> {
    if !unchanged(inputs) {
        return Err(refusal(
            "dynamic native inputs are missing or changed during compilation",
        ));
    }
    let libraries = witness_libraries(inputs, carriers, store, darwin)?;
    let bytes = internal_models::encode_native_loader_witness(&internal_models::NativeLoaderWitness { libraries })
        .map_err(|error| refusal(&error))?;
    fs::write(format!("{}.native-shared.crumb", output.display()), bytes).map_err(io_error)
}

/// The carrier publisher names its already verified bytes by digest. Other dylibs use the generation digest memo.
fn witness_libraries(
    inputs: &Inputs,
    carriers: &[(String, PathBuf)],
    store: &Path,
    darwin: bool,
) -> Result<Vec<internal_models::NativeLoaderLibrary>, DriverError> {
    let mut libraries = Vec::with_capacity(inputs.len());
    for input in inputs {
        let path = &input.0;
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| refusal("selected dynamic library has no filename"))?;
        let name = if darwin {
            format!("@rpath/{filename}")
        } else {
            filename.to_owned()
        };
        let digest = if carriers.iter().any(|(_, carrier)| carrier == path) {
            path.parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .ok_or_else(|| refusal("selected carrier has no content name"))?
                .to_owned()
        } else {
            content_identity(store, input)?
        };
        let library = internal_models::NativeLoaderLibrary {
            name,
            path: wire::path(path)?,
            sha256: digest,
        };
        libraries.push(library);
    }
    libraries.sort_by(|left, right| left.name.cmp(&right.name));
    if libraries.windows(2).any(|pair| pair[0].name == pair[1].name) {
        return Err(refusal("duplicate selected dynamic library loader name"));
    }
    Ok(libraries)
}

/// Serialize preparation for one exact root and earlier shared dependencies. A stale or corrupt witness causes a
/// fresh build; a failed build publishes no usable index and cannot authorize another request.
fn prepared(
    root: &str,
    artifact: &Path,
    externs: &[(String, PathBuf)],
    directories: &[PathBuf],
    identity: &DriverIdentity,
    store: &Path,
    installed: &InstalledNative,
    shared: &[(String, PathBuf)],
) -> Result<Library, DriverError> {
    // ---- Exact recipe and publication lock ----
    let home = installed.home.as_deref();
    let recipe = recipe(root, artifact, identity, store, installed, shared)?;
    let index = store.join(format!("{}.carrier.crumb", recipe.key));
    let lock = File::options()
        .create(true)
        .read(true)
        .write(true)
        .open(store.join(format!(".{}.carrier.crumb.incan.lock", recipe.key)))
        .map_err(io_error)?;
    lock.lock().map_err(io_error)?;

    // ---- Completed native evidence ----
    if let Some(library) = cached(&index, &recipe, home, &identity.target)? {
        return Ok(library);
    }

    // ---- New shared library ----
    let staging = staging_folder(store).map_err(io_error)?;
    let built = build(
        root,
        recipe,
        externs,
        directories,
        identity,
        store,
        staging.path(),
        shared,
    );
    let result = built.and_then(|library| publish(store, &index, library, home));
    // This directory and every file in it belong to this invocation; no completed store entry is removed here.
    drop(staging);
    result
}

/// Make a folder in `store` that only this preparation uses, whatever a stopped one with the same process id left. It
/// goes with the result.
fn staging_folder(store: &Path) -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new().prefix(".staged-").tempdir_in(store)
}

/// Install a completed carrier's index in one step, also while another process reads the earlier one.
fn write_index(index: &Path, path: &Path, stamp: String, inputs: &Inputs) -> Result<(), DriverError> {
    let record = internal_models::CarrierIndex {
        path: wire::path(path)?,
        stamp,
        inputs: wire::inputs(inputs)?,
    };
    let encoded = incan_semantics_core::incan_call!(internal_models::encode_carrier_index(&record))
        .map_err(|why| refusal(&why))?;
    crate::adapter::stable_link::whole_file::publish(index, [encoded]).map_err(io_error)
}

/// Bind a carrier recipe to its exact input generation, pinned compiler, target, SDK and preceding carriers.
fn recipe(
    root: &str,
    artifact: &Path,
    identity: &DriverIdentity,
    store: &Path,
    installed: &InstalledNative,
    shared: &[(String, PathBuf)],
) -> Result<Recipe, DriverError> {
    // ---- Pinned compiler and exact native inputs ----
    let executable = std::env::current_exe().map_err(io_error)?;
    let artifact_input = observed(artifact)?;
    let artifact_content = content_identity(store, &artifact_input)?;
    let executable_input = observed(&executable)?;
    let executable_content = content_identity(store, &executable_input)?;
    let mut inputs = vec![artifact_input, executable_input];
    let mut content = vec![artifact_content, executable_content];
    let mut system = Vec::new();
    let mut system_content = Vec::new();
    for (_, path) in shared {
        let input = observed(path)?;
        content.push(content_identity(store, &input)?);
        inputs.push(input);
    }

    // ---- Selected SDK, named by the directory it resolves to ----
    let sdk = std::env::var("SDKROOT").unwrap_or_default();
    let resolved = if sdk.is_empty() {
        PathBuf::new()
    } else {
        fs::canonicalize(&sdk).map_err(io_error)?
    };
    if !sdk.is_empty() {
        let sdk_input = observed(&resolved)?;
        inputs.push(sdk_input.clone());
        system.push(sdk_input);
        if let Some(parent) = resolved.parent() {
            let parent_input = observed(parent)?;
            inputs.push(parent_input.clone());
            system.push(parent_input);
        }
        let settings = resolved.join("SDKSettings.json");
        if settings.is_file() {
            let input = observed(&settings)?;
            system_content.push(content_identity(store, &input)?);
            inputs.push(input);
        }
    }

    // ---- Selected link tools, target and inherited native link configuration ----
    let mut tools = Vec::new();
    let selected_tools = link_tools(&sdk, &identity.target, installed)?;
    for tool in &selected_tools {
        let input = observed(tool)?;
        tools.push(content_identity(store, &input)?);
        inputs.push(input);
    }
    let environment = link_environment(&identity.target)
        .iter()
        .map(|&name| (name, std::env::var_os(name)))
        .collect::<Vec<_>>();
    let description = format!(
        "incan.native-shared/5\n{root}\n{}\n{}\n{}\n{}\n{environment:?}\n{content:?}\n{tools:?}\n{system:?}\n{system_content:?}",
        identity.sysroot.display(),
        identity.toolchain,
        identity.target,
        resolved.display()
    );
    Ok(Recipe {
        key: hex::encode(Sha256::digest(description.as_bytes())),
        inputs,
        linker: if identity.target.ends_with("-apple-darwin") {
            None
        } else {
            selected_tools.into_iter().next()
        },
    })
}

/// The environment a carrier's link reads where nothing else in its recipe names it: on Apple and Linux targets the
/// deployment target, the developer folder, the library search path and the selected toolchain; on Windows the
/// library and reference search paths and the selected Visual C++ tools and Windows SDK, which `link.exe` and rustc's
/// own search for them read.
fn link_environment(target: &str) -> &'static [&'static str] {
    if target.ends_with("-windows-msvc") {
        &[
            "LIB",
            "LIBPATH",
            "VCINSTALLDIR",
            "VCToolsInstallDir",
            "VCToolsVersion",
            "WindowsSdkDir",
            "WindowsSDKVersion",
        ]
    } else {
        &[
            "MACOSX_DEPLOYMENT_TARGET",
            "DEVELOPER_DIR",
            "LIBRARY_PATH",
            "TOOLCHAINS",
        ]
    }
}

/// The programs a carrier's link runs, as that link selects them, so the caller's raw search path is not itself an
/// input. On Darwin they are the development linker beside this driver, which rustc runs by path, and the `ld` the
/// stable linker selects for the SDK. Elsewhere rustc runs the search path's `cc`, which Oven names as an invocation
/// selects it.
fn link_tools(sdk: &str, target: &str, installed: &InstalledNative) -> Result<Vec<PathBuf>, DriverError> {
    if !target.ends_with("-apple-darwin") {
        return Ok(installed.tools.clone());
    }
    let selection = vec!["-syslibroot".to_owned(), sdk.to_owned()];
    Ok(vec![
        crate::adapter::development_linker().map_err(io_error)?,
        crate::adapter::stable_link::linker(&selection, std::env::var_os("TOOLCHAINS").is_some()),
    ])
}

/// Name the index that stops the build, so its reader knows which file to remove.
fn unreadable_index(index: &Path, why: &str) -> DriverError {
    refusal(&format!(
        "{}: unreadable native carrier index: {why}; remove this file to build the carrier again",
        index.display()
    ))
}

/// Reuse only a completed carrier and transitive native inputs whose complete filesystem generations still match.
fn cached(index: &Path, recipe: &Recipe, home: Option<&Path>, target: &str) -> Result<Option<Library>, DriverError> {
    let encoded = match fs::read(index) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable_index(index, &error.to_string())),
    };
    // Earlier stored forms are absent. They never reach a value decoder.
    if !encoded.starts_with(b"CRMB") {
        return Ok(None);
    }
    let record = incan_semantics_core::incan_call!(internal_models::decode_carrier_index(&encoded))
        .map_err(|why| unreadable_index(index, &why))?;
    let path = located(Path::new(&record.path), home);
    let inputs = record
        .inputs
        .into_iter()
        .map(|(input, generation)| (located(Path::new(&input), home), generation))
        .collect::<Inputs>();
    if path.file_name().and_then(|name| name.to_str()) != Some(carrier_file_name(&recipe.key, target).as_str())
        || path.parent().and_then(Path::parent) != index.parent()
        || !recipe.inputs.iter().all(|input| inputs.contains(input))
        || observed(&path).ok().is_none_or(|(_, stamp)| stamp != record.stamp)
        || !unchanged(&inputs)
    {
        return Ok(None);
    }
    Ok(Some(Library { path, inputs }))
}

/// A shared carrier has one public native root; earlier carriers enter as ordinary extern crates for rustc's
/// dependency-format selection. Its declarations are AST nodes, never generated Rust source.
struct Carrier {
    root: String,
    shared: Vec<String>,
    search: Vec<rustc_session::search_paths::SearchPath>,
    inputs: Inputs,
}

impl rustc_driver::Callbacks for Carrier {
    /// Install a source-free crate and current native search indexes. Only the implicit test carrier receives the
    /// pinned `test` feature; authored Incan and Rust compilation retain their ordinary feature permissions.
    fn config(&mut self, config: &mut interface::Config) {
        config.input = Input::Str {
            name: FileName::Custom("incan-shared-native".into()),
            input: String::new(),
        };
        config.opts.search_paths = std::mem::take(&mut self.search);
        if self.root == "test" {
            // Only this source-free compiler-owned carrier imports libtest. No authored AST or source receives it.
            config.opts.unstable_features = rustc_feature::UnstableFeatures::Allow;
        }
    }

    /// Reexport the original root and load earlier shared carriers without copying any native declarations.
    fn after_crate_root_parsing(
        &mut self,
        compiler: &interface::Compiler,
        krate: &mut ast::Crate,
    ) -> rustc_driver::Compilation {
        let span = krate.spans.inner_span;
        if self.root == "test" {
            krate.attrs.push(ast::attr::mk_attr_nested_word(
                &compiler.sess.psess.attr_id_generator,
                ast::AttrStyle::Inner,
                ast::Safety::Default,
                sym::feature,
                sym::test,
                span,
            ));
        }
        let mut item = crate::declarations::external_crate(&self.root, span);
        item.kind = ast::ItemKind::ExternCrate(None, Ident::from_str_and_span(&self.root, span));
        item.vis.kind = ast::VisibilityKind::Public;
        krate.items.push(item);
        for name in &self.shared {
            krate.items.push(crate::declarations::external_crate(name, span));
        }
        rustc_driver::Compilation::Continue
    }

    /// Record actual metadata sources chosen by rustc, including transitive archives and shared dependencies.
    fn after_expansion(&mut self, _compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> rustc_driver::Compilation {
        let mut paths = BTreeSet::new();
        for number in tcx.crates(()) {
            let source = tcx.used_crate_source(*number);
            paths.extend(source.paths().cloned());
        }
        for path in paths {
            match observed(&path) {
                Ok(input) => self.inputs.push(input),
                Err(error) => tcx.dcx().fatal(error.to_string()),
            }
        }
        rustc_driver::Compilation::Continue
    }
}

/// Compile one native carrier with ordinary rustc dynamic linking, against exact existing rlibs and prior carriers.
fn build(
    root: &str,
    recipe: Recipe,
    externs: &[(String, PathBuf)],
    directories: &[PathBuf],
    identity: &DriverIdentity,
    store: &Path,
    staging: &Path,
    shared: &[(String, PathBuf)],
) -> Result<Library, DriverError> {
    let (_, filename) = carrier_name(&recipe, identity);
    let output = staging.join(&filename);
    let args = carrier_arguments(&recipe, identity, store, &output, shared)?;
    let inputs = compile_carrier(args, root, recipe.inputs, externs, directories, shared)?;
    Ok(Library { path: output, inputs })
}

/// The compiler invocation of a source-free carrier of `recipe` written to `output`, before its externs.
fn carrier_arguments(
    recipe: &Recipe,
    identity: &DriverIdentity,
    store: &Path,
    output: &Path,
    shared: &[(String, PathBuf)],
) -> Result<Vec<String>, DriverError> {
    // ---- Source-free shared-library invocation ----
    let (name, filename) = carrier_name(recipe, identity);
    let darwin = identity.target.ends_with("-apple-darwin");
    let mut args = vec![
        "incan-rustc-driver".into(),
        "--sysroot".into(),
        identity.sysroot.display().to_string(),
        "--crate-name".into(),
        name,
        "--crate-type=dylib".into(),
        "--edition=2024".into(),
        "-Cprefer-dynamic".into(),
        "-Cdebuginfo=0".into(),
        "--cap-lints=allow".into(),
        "-o".into(),
        output.display().to_string(),
        "incan-shared-native".into(),
    ];
    // The compiler hashes its working directory into the crate's hash, which the carrier's metadata carries. The
    // carrier has no source there, so it is named the same from whichever directory provisions it; otherwise one
    // recipe would give other bytes for each requester's directory, and so would every executable that links it.
    let directory = std::env::current_dir().map_err(io_error)?;
    args.push(format!("--remap-path-prefix={}=.", directory.display()));
    if darwin {
        let linker = crate::adapter::development_linker().map_err(io_error)?;
        args.push(format!("-Clinker={}", linker.display()));
        args.push("-Clinker-flavor=ld".into());
        // The published carrier moves out of staging. Its consumers search the admitted content directory.
        args.push("-Clink-arg=-install_name".into());
        args.push(format!("-Clink-arg=@rpath/{filename}"));
        args.push(format!(
            "-Clink-arg={}{}",
            crate::adapter::stable_link::STORE_ARGUMENT,
            store.display()
        ));
        // A carrier keeps no debug map. Its own crate has no debug information, and the map of its sysroot archives
        // would name the store of whichever process provisioned it first, so its bytes would follow that process
        // instead of its recipe. The symbol table stays.
        args.push("-Clink-arg=-S".into());
    } else if let Some(linker) = &recipe.linker {
        args.push(format!("-Clinker={}", linker.display()));
    }
    args.extend(crate::adapter::absolute_rpaths(shared, identity, darwin));
    Ok(args)
}

/// Compile a carrier that reexports `root` and loads the preceding `shared` carriers; the native inputs it followed.
fn compile_carrier(
    mut args: Vec<String>,
    root: &str,
    inputs: Inputs,
    externs: &[(String, PathBuf)],
    directories: &[PathBuf],
    shared: &[(String, PathBuf)],
) -> Result<Inputs, DriverError> {
    // ---- Existing implementations and preceding shared carriers ----
    let all = externs.iter().chain(shared).cloned().collect::<Vec<_>>();
    for (name, path) in &all {
        args.push(format!("--extern={name}={}", path.display()));
    }
    let mut callbacks = Carrier {
        root: root.into(),
        shared: shared.iter().map(|(name, _)| name.clone()).collect(),
        search: crate::native_search::dependencies(&all, directories),
        inputs,
    };

    // ---- Native compilation and input stability ----
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks))
        .map_err(|_| DriverError::Compilation)?;
    if !unchanged(&callbacks.inputs) {
        return Err(refusal("native inputs changed while building a shared library"));
    }
    Ok(callbacks.inputs)
}

/// Derive rustc's crate and file names from the exact selected recipe, for the target of `identity`.
fn carrier_name(recipe: &Recipe, identity: &DriverIdentity) -> (String, String) {
    (
        carrier_crate_name(&recipe.key),
        carrier_file_name(&recipe.key, &identity.target),
    )
}

/// The crate name of the carrier of recipe `key`.
fn carrier_crate_name(key: &str) -> String {
    format!("incan_debug_shared_{}", &key[..16])
}

/// The file name of the carrier of recipe `key` for `target`, with the prefix and suffix the target gives a shared
/// library: `libX.dylib` on Apple targets, `libX.so` on Linux, `X.dll` on Windows.
fn carrier_file_name(key: &str, target: &str) -> String {
    let Some(described) = crate::adapter::development_link::described(target) else {
        let extension = if target.ends_with("-apple-darwin") {
            "dylib"
        } else {
            "so"
        };
        return format!("lib{}.{extension}", carrier_crate_name(key));
    };
    format!(
        "{}{}{}",
        described.options.dll_prefix,
        carrier_crate_name(key),
        described.options.dll_suffix
    )
}

/// The files the linker writes beside a carrier for a target whose consumers link through them: on Windows the
/// import library (`X.dll.lib`) and the debug file (`X.pdb`). They are published with the carrier.
fn carrier_companions(carrier: &Path) -> Vec<PathBuf> {
    let mut companions = Vec::new();
    if let Some(name) = carrier.file_name().and_then(|name| name.to_str())
        && name.ends_with(".dll")
    {
        companions.push(carrier.with_file_name(format!("{name}.lib")));
        companions.push(carrier.with_extension("pdb"));
    }
    companions
}

/// Publish by the completed library's content digest, then atomically install its generation-guarded index.
fn publish(store: &Path, index: &Path, library: Library, home: Option<&Path>) -> Result<Library, DriverError> {
    // ---- Content-addressed native output ----
    let digest = crate::adapter::stable_link::file_digest(&library.path).map_err(io_error)?;
    let directory = store.join(&digest);
    fs::create_dir_all(&directory).map_err(io_error)?;
    let name = library
        .path
        .file_name()
        .ok_or_else(|| refusal("shared library has no filename"))?;
    let path = directory.join(name);
    if path.exists() {
        if crate::adapter::stable_link::file_digest(&path).map_err(io_error)? != digest {
            // A content-addressed cache entry is regenerable: atomically repair exactly these verified bytes. A
            // Windows carrier may be loaded by a running program, so it is replaced aside.
            crate::adapter::replace_program(&library.path, &path).map_err(io_error)?;
        }
    } else {
        crate::adapter::rename_staged(&library.path, &path).map_err(io_error)?;
    }
    // The files consumers link through and debug with go beside the carrier, wherever it was placed from.
    for companion in carrier_companions(&library.path) {
        if companion.is_file()
            && let Some(name) = companion.file_name()
        {
            crate::adapter::replace_program(&companion, &directory.join(name)).map_err(io_error)?;
        }
    }

    // ---- Completed recipe witness ----
    let (_, stamp) = observed(&path)?;
    let inputs = library
        .inputs
        .iter()
        .map(|(input, generation)| (recorded(input, home), generation.clone()))
        .collect::<Inputs>();
    write_index(index, &recorded(&path, home), stamp, &inputs)?;
    Ok(Library {
        path,
        inputs: library.inputs,
    })
}

/// The prefix an index gives a file of the home, so the home's carriers are read again, not derived again, after the
/// home moves: a move keeps every file's generation and changes only the home's path.
const HOME_RELATIVE: &str = "$INCAN_HOME";

/// Name a file of the home relative to it in an index; any other file keeps its absolute path.
fn recorded(path: &Path, home: Option<&Path>) -> PathBuf {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => Path::new(HOME_RELATIVE).join(rest),
        None => path.to_path_buf(),
    }
}

/// Resolve an index's file against the current home.
fn located(path: &Path, home: Option<&Path>) -> PathBuf {
    match (home, path.strip_prefix(HOME_RELATIVE)) {
        (Some(home), Ok(rest)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

/// Observe each followed native file; unsupported filesystem observations never authorize reuse.
fn observed(path: &Path) -> Result<(PathBuf, String), DriverError> {
    let stamp = crate::native_search::file_identity(path)
        .ok_or_else(|| refusal(&format!("cannot observe native input {}", path.display())))?;
    Ok((path.to_owned(), stamp))
}

/// Name a file input only by bytes for a reproducible carrier recipe, reading an exact filesystem generation once
/// per file identity: the native store records each digest with the file's identity, so a fresh worker reads nothing
/// the store already named, and a resident worker answers from memory. The generation witness remains the cache key
/// and is checked again after a read.
fn content_identity(store: &Path, input: &(PathBuf, String)) -> Result<String, DriverError> {
    let mut identities = CONTENT_IDENTITIES.lock().map_err(|_| DriverError::State)?;
    if let Some(identity) = identities.get(input) {
        return Ok(identity.to_owned());
    }
    let identity =
        crate::adapter::stable_link::identified_digest(store, &input.0, native_input_digest).map_err(io_error)?;
    if observed(&input.0)? != *input {
        return Err(refusal("native input changed while computing its content identity"));
    }
    identities.insert(input.to_owned(), identity.to_owned());
    Ok(identity)
}

/// Reject changed or missing native generations before or after a carrier build.
fn unchanged(inputs: &Inputs) -> bool {
    inputs
        .iter()
        .all(|(path, stamp)| crate::native_search::file_identity(path).as_ref() == Some(stamp))
}

/// Preserve a native-store failure at the adapter's typed invocation boundary.
fn io_error(error: std::io::Error) -> DriverError {
    refusal(&format!("shared native store: {error}"))
}

/// Name invalid store evidence without disguising it as a source-language diagnostic.
fn refusal(message: &str) -> DriverError {
    DriverError::Invocation(message.into())
}

/// Hash one carrier input, as an invocation span a test can count: a worker's every read of a native input's bytes.
fn native_input_digest(path: &Path) -> std::io::Result<String> {
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::native_input_digest", input = %path.display()).entered();
    crate::adapter::stable_link::file_digest(path)
}

#[cfg(test)]
#[path = "native_shared_carrier_tests.rs"]
mod carrier_tests;

#[cfg(test)]
mod staging_tests {
    use super::staging_folder;
    #[cfg(windows)]
    use super::write_index;
    use std::path::PathBuf;

    /// A preparation gets a folder of its own beside those that stopped ones with the same process id left.
    #[test]
    fn a_leftover_folder_stops_no_preparation() -> Result<(), Box<dyn std::error::Error>> {
        let store = tempfile::tempdir()?;
        let leftovers = (0..64).map(|number| store.path().join(format!(".staged-{}-{number}", std::process::id())));
        let leftovers: Vec<PathBuf> = leftovers.collect();
        for leftover in &leftovers {
            std::fs::create_dir(leftover)?;
        }
        let (first, second) = (staging_folder(store.path())?, staging_folder(store.path())?);
        assert_ne!(first.path(), second.path());
        drop((first, second));
        assert_eq!(std::fs::read_dir(store.path())?.count(), leftovers.len());
        Ok(())
    }

    /// An index that another process holds open for a moment, as a scanner does, is replaced once it lets go.
    #[cfg(windows)]
    #[test]
    fn an_index_held_for_a_moment_is_replaced() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        let store = tempfile::tempdir()?;
        let index = store.path().join("key.carrier.crumb");
        std::fs::write(&index, "old")?;
        // Read sharing alone: the holder lets nobody replace the file.
        let holder = std::fs::OpenOptions::new().read(true).share_mode(1).open(&index)?;
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(holder);
        });
        write_index(&index, std::path::Path::new("carrier"), "stamp".into(), &Vec::new())?;
        let encoded = std::fs::read(&index)?;
        let record = incan_semantics_core::incan_call!(internal_models::decode_carrier_index(&encoded))?;
        assert_eq!(record.path, "carrier");
        assert_eq!(record.stamp, "stamp");
        assert!(record.inputs.is_empty());
        release.join().map_err(|_| "the holder failed")?;
        Ok(())
    }
}

#[cfg(test)]
mod relocation_tests {
    use super::{
        Library, Recipe, cached, carrier_companions, carrier_file_name, fs, link_environment, observed, publish,
    };

    /// A carrier is named as its target names a shared library, Windows carriers publish their import library and
    /// debug file with them, and a Windows carrier's key names the Windows tool selection, not the Apple variables.
    #[test]
    fn a_carrier_takes_its_targets_names_and_environment() {
        let key = "0123456789abcdef".repeat(4);
        assert_eq!(
            carrier_file_name(&key, "aarch64-apple-darwin"),
            "libincan_debug_shared_0123456789abcdef.dylib"
        );
        assert_eq!(
            carrier_file_name(&key, "x86_64-unknown-linux-gnu"),
            "libincan_debug_shared_0123456789abcdef.so"
        );
        assert_eq!(
            carrier_file_name(&key, "x86_64-pc-windows-msvc"),
            "incan_debug_shared_0123456789abcdef.dll"
        );
        let carrier = std::path::Path::new("staged").join("incan_debug_shared_0123456789abcdef.dll");
        assert_eq!(
            carrier_companions(&carrier),
            [
                std::path::Path::new("staged").join("incan_debug_shared_0123456789abcdef.dll.lib"),
                std::path::Path::new("staged").join("incan_debug_shared_0123456789abcdef.pdb"),
            ]
        );
        assert!(carrier_companions(std::path::Path::new("libx.so")).is_empty());
        assert!(link_environment("x86_64-pc-windows-msvc").contains(&"LIB"));
        assert!(!link_environment("x86_64-pc-windows-msvc").contains(&"LIBRARY_PATH"));
        assert_eq!(
            link_environment("aarch64-apple-darwin"),
            [
                "MACOSX_DEPLOYMENT_TARGET",
                "DEVELOPER_DIR",
                "LIBRARY_PATH",
                "TOOLCHAINS"
            ]
        );
    }

    /// A carrier published in one home is read, not derived again, after that home moves to another path.
    #[test]
    fn a_moved_home_reads_its_carriers() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let installed = scratch.path().join("install-home");
        let input = installed.join("toolchains/0.6.0/native/libincan_native_runtime.rlib");
        let staged = installed.join("cache/native-shared/.staged");
        fs::create_dir_all(input.parent().ok_or("input has no directory")?)?;
        fs::create_dir_all(&staged)?;
        fs::write(&input, b"runtime")?;
        let transitive = installed.join("toolchains/0.6.0/native/libtransitive.rlib");
        fs::write(&transitive, b"transitive")?;
        let key = "0".repeat(64);
        let name = format!("libincan_debug_shared_{}.dylib", &key[..16]);
        fs::write(staged.join(&name), b"carrier")?;
        let store = installed.join("cache/native-shared");
        let index = store.join(format!("{key}.carrier.crumb"));
        let library = Library {
            path: staged.join(&name),
            inputs: vec![observed(&input)?, observed(&transitive)?],
        };
        // A former index is absent even when it occupies the current selector; only this carrier is reproduced.
        fs::write(&index, b"[\"old carrier\",\"generation\",[]]")?;
        let recipe_before = Recipe {
            key: key.clone(),
            inputs: vec![observed(&input)?],
            linker: None,
        };
        assert!(cached(&index, &recipe_before, Some(&installed), "aarch64-apple-darwin")?.is_none());
        publish(&store, &index, library, Some(&installed))?;
        let encoded = fs::read(&index)?;
        let record = incan_semantics_core::incan_call!(internal_models::decode_carrier_index(&encoded))?;
        let home = installed.to_str().ok_or("home is not text")?;
        assert_eq!(record.inputs.len(), 2);
        for path in std::iter::once(&record.path).chain(record.inputs.iter().map(|(path, _)| path)) {
            assert!(!path.contains(home), "{path} names the home it was recorded in");
        }
        assert!(cached(&index, &recipe_before, Some(&installed), "aarch64-apple-darwin")?.is_some());
        fs::write(&index, &encoded[..encoded.len() - 1])?;
        let refused = match cached(&index, &recipe_before, Some(&installed), "aarch64-apple-darwin") {
            Ok(_) => return Err("a truncated current index was read".into()),
            Err(error) => format!("{error:?}"),
        };
        assert!(refused.contains(&format!("{key}.carrier.crumb")), "{refused}");
        fs::write(&index, &encoded)?;

        let moved = scratch.path().join("home");
        fs::rename(&installed, &moved)?;
        let recipe = Recipe {
            key,
            inputs: vec![observed(
                &moved.join("toolchains/0.6.0/native/libincan_native_runtime.rlib"),
            )?],
            linker: None,
        };
        let store = moved.join("cache/native-shared");
        let read = cached(
            &store.join(format!("{}.carrier.crumb", recipe.key)),
            &recipe,
            Some(&moved),
            "aarch64-apple-darwin",
        )?
        .ok_or("carrier derived again")?;
        assert!(read.path.starts_with(&store) && read.path.ends_with(&name));
        Ok(())
    }
}
